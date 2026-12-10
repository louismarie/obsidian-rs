use crate::discovery::resolve_note_path;
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::parser::{heading_slug, strip_obsidian_comments, Note};
use crate::publish::should_publish_note;
use crate::render::{escape_html, render_note_to_html, RenderOptions};
use crate::templates::atomic_write_file;
use crate::yaml::YamlValue;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

/// Configuration for the single-file print-ready book / knowledge-base HTML exporter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookExportConfig {
    /// Explicit book title override (defaults to root note YAML `title`, first H1 heading, or filename).
    pub title: Option<String>,
    /// Optional author line shown on the cover page (falls back to root note YAML `author`).
    pub author: Option<String>,
    /// Maximum MOC link traversal depth starting from root note at depth `0` (default: `6`).
    pub max_depth: usize,
    /// Hard upper bound on total chapters included in the exported book (default: `250`).
    pub max_chapters: usize,
    /// Maximum recursive transclusion depth for `![[Note]]` / `![[Note#Heading]]` / `![[Note#^block]]` embeds.
    pub max_embed_depth: usize,
    /// Include YAML frontmatter properties table inside each chapter (default: `false`).
    pub include_frontmatter: bool,
    /// Skip notes marked `draft: true` or `publish: false` when traversing the MOC graph (default: `false`).
    pub skip_drafts: bool,
}

impl Default for BookExportConfig {
    fn default() -> Self {
        Self {
            title: None,
            author: None,
            max_depth: 6,
            max_chapters: 250,
            max_embed_depth: 4,
            include_frontmatter: false,
            skip_drafts: false,
        }
    }
}

/// A heading entry inside a chapter listed in the generated Table of Contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookHeadingEntry {
    pub level: u8,
    pub text: String,
    pub anchor_id: String,
}

/// A single numbered chapter entry in the auto-generated Book Table of Contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookTocEntry {
    pub number: String,
    pub title: String,
    pub path: String,
    pub anchor_id: String,
    pub depth: usize,
    pub headings: Vec<BookHeadingEntry>,
}

/// Complete deterministic report returned by `export_book_*`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookExportReport {
    pub title: String,
    pub author: Option<String>,
    pub root_note: String,
    pub output_path: Option<String>,
    pub chapter_count: usize,
    pub total_words: usize,
    pub embedded_canvases: usize,
    #[serde(default)]
    pub rendered_diagrams: usize,
    pub transclusions_inlined: usize,
    pub cycles_detected: Vec<Vec<String>>,
    pub depth_truncated_links: usize,
    pub chapter_limit_reached: bool,
    pub toc: Vec<BookTocEntry>,
    pub chapters: Vec<String>,
    pub html_bytes: usize,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
struct PlannedChapter {
    index: usize,
    number: String,
    title: String,
    path: String,
    anchor_id: String,
    id_prefix: String,
    depth: usize,
}

/// Export a single-file print-ready HTML book starting from `root_note` in an indexed vault.
pub fn export_book_from_index(
    index: &VaultIndex,
    root_note: &str,
    config: &BookExportConfig,
) -> Result<(String, BookExportReport), VaultError> {
    let t0 = Instant::now();
    let root_path = resolve_note_path(index, root_note)
        .map_err(|_| VaultError::BookExport(format!("root note not found: {root_note}")))?;
    let root = index
        .notes
        .get(&root_path)
        .ok_or_else(|| VaultError::BookExport(format!("root note not indexed: {root_path}")))?;

    let book_title = config
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| note_display_title(root));
    let book_author = config
        .author
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            root.frontmatter
                .get("author")
                .map(YamlValue::display_string)
                .filter(|s| !s.trim().is_empty())
        });

    let max_chapters = config.max_chapters.max(1);

    // 1. Traverse MOC / TOC graph in deterministic document-link order with cycle detection & depth bounds
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut ancestry: Vec<String> = Vec::new();
    let mut planned: Vec<PlannedChapter> = Vec::new();
    let mut cycles_detected: Vec<Vec<String>> = Vec::new();
    let mut depth_truncated_links = 0usize;
    let mut chapter_limit_reached = false;

    traverse_moc(
        index,
        &root_path,
        0,
        "",
        config,
        max_chapters,
        &mut visited,
        &mut ancestry,
        &mut planned,
        &mut cycles_detected,
        &mut depth_truncated_links,
        &mut chapter_limit_reached,
    );

    // 2. Build deterministic chapter anchor map so cross-chapter links become `#chapter-...` / `#chN-heading`
    let mut note_anchor_map: BTreeMap<String, (String, String)> = BTreeMap::new();
    for ch in &planned {
        note_anchor_map.insert(
            ch.path.clone(),
            (ch.anchor_id.clone(), ch.id_prefix.clone()),
        );
    }

    // 3. Render every chapter with scoped IDs, inlined transclusions, Canvas SVGs, and strict XSS sanitization
    let mut toc: Vec<BookTocEntry> = Vec::with_capacity(planned.len());
    let mut chapters_html = String::new();
    let mut total_words = 0usize;
    let mut embedded_canvases = 0usize;
    let mut rendered_diagrams = 0usize;
    let mut transclusions_inlined = 0usize;

    for ch in &planned {
        let Some(note) = index.notes.get(&ch.path) else {
            continue;
        };
        let stripped = strip_obsidian_comments(&note.content);
        let words = count_markdown_words(&stripped);
        total_words += words;

        for emb in &note.embeds {
            if let Some(res) = emb.resolved_path.as_deref() {
                if index.canvases.contains_key(res) {
                    embedded_canvases += 1;
                } else if index.notes.contains_key(res) || index.bases.contains_key(res) {
                    transclusions_inlined += 1;
                }
            }
        }

        let headings: Vec<BookHeadingEntry> = note
            .headings
            .iter()
            .filter(|h| h.level <= 3)
            .map(|h| BookHeadingEntry {
                level: h.level,
                text: h.text.clone(),
                anchor_id: format!("{}{}", ch.id_prefix, h.slug),
            })
            .collect();

        toc.push(BookTocEntry {
            number: ch.number.clone(),
            title: ch.title.clone(),
            path: ch.path.clone(),
            anchor_id: ch.anchor_id.clone(),
            depth: ch.depth,
            headings,
        });

        let render_opts = RenderOptions {
            include_frontmatter: config.include_frontmatter,
            eval_dataview: true,
            note_link_prefix: "#external:".to_string(),
            note_link_suffix: String::new(),
            strip_md_extension: false,
            tag_link_prefix: "#tag:".to_string(),
            tag_link_suffix: String::new(),
            asset_link_prefix: "assets/".to_string(),
            max_embed_depth: config.max_embed_depth,
            include_table_sort_meta: false,
            id_prefix: Some(ch.id_prefix.clone()),
            note_anchor_map: Some(note_anchor_map.clone()),
            render_diagrams_svg: true,
        };

        let rendered_body = render_note_to_html(note, Some(index), &render_opts);
        rendered_diagrams += rendered_body
            .matches("class=\"obsidian-excalidraw-svg\"")
            .count()
            + rendered_body
                .matches("class=\"obsidian-mermaid-svg ")
                .count();

        let chapter_label = if ch.depth == 0 {
            "Overview".to_string()
        } else {
            format!("Chapter {}", ch.number)
        };
        let break_cls = if ch.index == 0 {
            "book-chapter book-chapter-root"
        } else {
            "book-chapter"
        };

        chapters_html.push_str(&format!(
            "<article id=\"{}\" class=\"{break_cls}\" data-chapter-number=\"{}\" data-note-path=\"{}\" data-depth=\"{}\">\n\
             <header class=\"chapter-header\">\n\
               <div class=\"chapter-kicker\">{}</div>\n\
               <h1 class=\"chapter-title\"><span class=\"chapter-num\">{}</span> {}</h1>\n\
               <div class=\"chapter-meta\">Source: <code>{}</code> &middot; {} words</div>\n\
             </header>\n\
             <div class=\"chapter-body\">\n{}\n</div>\n\
             </article>\n",
            escape_html(&ch.anchor_id),
            escape_html(&ch.number),
            escape_html(&ch.path),
            ch.depth,
            escape_html(&chapter_label),
            escape_html(&ch.number),
            escape_html(&ch.title),
            escape_html(&ch.path),
            words,
            rendered_body
        ));
    }

    let html = assemble_book_html(
        &book_title,
        book_author.as_deref(),
        &root_path,
        &toc,
        &chapters_html,
        total_words,
        embedded_canvases,
    );

    let chapter_paths: Vec<String> = planned.iter().map(|c| c.path.clone()).collect();
    let report = BookExportReport {
        title: book_title,
        author: book_author,
        root_note: root_path,
        output_path: None,
        chapter_count: chapter_paths.len(),
        total_words,
        embedded_canvases,
        rendered_diagrams,
        transclusions_inlined,
        cycles_detected,
        depth_truncated_links,
        chapter_limit_reached,
        toc,
        chapters: chapter_paths,
        html_bytes: html.len(),
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    };

    Ok((html, report))
}

/// Export a single-file print-ready HTML book from an in-memory vault (`path -> content`).
pub fn export_book_in_memory(
    files: &BTreeMap<String, String>,
    root_note: &str,
    config: &BookExportConfig,
) -> Result<(String, BookExportReport), VaultError> {
    let idx = index_vault(files);
    export_book_from_index(&idx, root_note, config)
}

/// Index a vault directory on disk, export a single-file print-ready HTML book starting at `root_note`,
/// and optionally write it atomically to `output_file`.
pub fn export_book_to_file(
    vault_root: impl AsRef<Path>,
    root_note: &str,
    output_file: Option<&Path>,
    config: &BookExportConfig,
) -> Result<(String, BookExportReport), VaultError> {
    let vault_root = vault_root.as_ref();
    if !vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
    }
    let idx = index_directory(vault_root)?;
    let (html, mut report) = export_book_from_index(&idx, root_note, config)?;
    if let Some(out) = output_file {
        atomic_write_file(out, html.as_bytes())?;
        report.output_path = Some(out.display().to_string());
    }
    Ok((html, report))
}

#[allow(clippy::too_many_arguments)]
fn traverse_moc(
    index: &VaultIndex,
    note_path: &str,
    depth: usize,
    number: &str,
    config: &BookExportConfig,
    max_chapters: usize,
    visited: &mut BTreeSet<String>,
    ancestry: &mut Vec<String>,
    planned: &mut Vec<PlannedChapter>,
    cycles_detected: &mut Vec<Vec<String>>,
    depth_truncated_links: &mut usize,
    chapter_limit_reached: &mut bool,
) {
    if planned.len() >= max_chapters {
        *chapter_limit_reached = true;
        return;
    }
    let Some(note) = index.notes.get(note_path) else {
        return;
    };
    if depth > 0 && config.skip_drafts {
        let (include, _, _) = should_publish_note(note, false);
        if !include {
            return;
        }
    }

    visited.insert(note_path.to_string());
    ancestry.push(note_path.to_string());

    let idx = planned.len();
    let slug = heading_slug(&note.name);
    let slug_clean = if slug.is_empty() {
        format!("note-{idx}")
    } else {
        slug
    };
    let display_num = if number.is_empty() {
        "0".to_string()
    } else {
        number.to_string()
    };
    planned.push(PlannedChapter {
        index: idx,
        number: display_num,
        title: note_display_title(note),
        path: note_path.to_string(),
        anchor_id: format!("chapter-{idx}-{slug_clean}"),
        id_prefix: format!("ch{idx}-"),
        depth,
    });

    // Follow resolved outgoing note links in exact authored document order
    let mut seen_children: BTreeSet<String> = BTreeSet::new();
    let mut child_seq = 0usize;

    for link in &note.links {
        let Some(target) = link.resolved_path.as_deref() else {
            continue;
        };
        if target == note_path || !index.notes.contains_key(target) {
            continue;
        }
        if !seen_children.insert(target.to_string()) {
            continue;
        }

        if let Some(pos) = ancestry.iter().position(|p| p == target) {
            let mut cycle = ancestry.get(pos..).unwrap_or(&[]).to_vec();
            cycle.push(target.to_string());
            cycles_detected.push(cycle);
            continue;
        }

        if visited.contains(target) {
            continue;
        }

        if depth >= config.max_depth {
            *depth_truncated_links += 1;
            continue;
        }

        if planned.len() >= max_chapters {
            *chapter_limit_reached = true;
            break;
        }

        child_seq += 1;
        let child_number = if number.is_empty() {
            child_seq.to_string()
        } else {
            format!("{number}.{child_seq}")
        };

        traverse_moc(
            index,
            target,
            depth + 1,
            &child_number,
            config,
            max_chapters,
            visited,
            ancestry,
            planned,
            cycles_detected,
            depth_truncated_links,
            chapter_limit_reached,
        );
    }

    ancestry.pop();
}

fn note_display_title(note: &Note) -> String {
    if let Some(val) = note.frontmatter.get("title") {
        let s = val.display_string();
        if !s.trim().is_empty() {
            return s.trim().to_string();
        }
    }
    if let Some(h1) = note.headings.iter().find(|h| h.level == 1) {
        if !h1.text.trim().is_empty() {
            return h1.text.trim().to_string();
        }
    }
    note.name.clone()
}

fn count_markdown_words(raw: &str) -> usize {
    let (_, body) = crate::yaml::split_frontmatter_and_body(raw);
    body.split_whitespace()
        .filter(|tok| tok.chars().any(char::is_alphanumeric))
        .count()
}

fn assemble_book_html(
    title: &str,
    author: Option<&str>,
    root_path: &str,
    toc: &[BookTocEntry],
    chapters_html: &str,
    total_words: usize,
    embedded_canvases: usize,
) -> String {
    let mut toc_html = String::new();
    toc_html
        .push_str("<nav id=\"book-toc\" class=\"book-toc\" aria-label=\"Table of Contents\">\n");
    toc_html.push_str("  <h2>Table of Contents</h2>\n  <ol class=\"toc-list\">\n");
    for entry in toc {
        let indent_cls = format!("toc-depth-{}", entry.depth.min(5));
        toc_html.push_str(&format!(
            "    <li class=\"toc-item {indent_cls}\">\n      <a class=\"toc-link\" href=\"#{}\"><span class=\"toc-num\">{}</span> <span class=\"toc-title\">{}</span></a>",
            escape_html(&entry.anchor_id),
            escape_html(&entry.number),
            escape_html(&entry.title)
        ));
        let sub_headings: Vec<&BookHeadingEntry> =
            entry.headings.iter().filter(|h| h.level >= 2).collect();
        if !sub_headings.is_empty() {
            toc_html.push_str("\n      <ul class=\"toc-subheadings\">\n");
            for h in sub_headings {
                toc_html.push_str(&format!(
                    "        <li class=\"toc-h{}\"><a href=\"#{}\">{}</a></li>\n",
                    h.level,
                    escape_html(&h.anchor_id),
                    escape_html(&h.text)
                ));
            }
            toc_html.push_str("      </ul>\n    ");
        }
        toc_html.push_str("</li>\n");
    }
    toc_html.push_str("  </ol>\n</nav>\n");

    let author_html = match author {
        Some(a) if !a.trim().is_empty() => {
            format!("<p class=\"book-author\">By {}</p>\n", escape_html(a))
        }
        _ => String::new(),
    };

    let canvas_note = if embedded_canvases > 0 {
        format!(" &middot; {embedded_canvases} embedded canvas diagram(s)")
    } else {
        String::new()
    };

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
  <meta charset=\"utf-8\">\n\
  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
  <title>{title_esc}</title>\n\
  <style>\n{BOOK_CSS}\n  </style>\n\
</head>\n\
<body>\n\
  <header class=\"book-cover\">\n\
    <div class=\"book-badge\">Knowledge Base Book Export</div>\n\
    <h1 class=\"book-title\">{title_esc}</h1>\n\
    {author_html}\
    <p class=\"book-stats\">{} chapters &middot; {} words{canvas_note} &middot; Root: <code>{}</code></p>\n\
  </header>\n\
  {toc_html}\
  <main class=\"book-content\">\n\
{chapters_html}\
  </main>\n\
  <footer class=\"book-footer\">\n\
    <p>Generated deterministically by <strong>obsidian-rs</strong> &middot; <a href=\"#book-toc\">Back to Table of Contents</a></p>\n\
  </footer>\n\
</body>\n\
</html>\n",
        toc.len(),
        total_words,
        escape_html(root_path),
        title_esc = escape_html(title),
    )
}

const BOOK_CSS: &str = r#"
:root {
  --ink: #0f172a;
  --muted: #475569;
  --border: #cbd5e1;
  --surface: #f8fafc;
  --accent: #2563eb;
  --accent-soft: #eff6ff;
}
* { box-sizing: border-box; }
html { font-size: 16px; }
body {
  margin: 0 auto;
  max-width: 860px;
  padding: 2.5rem 2rem 4rem;
  font-family: Georgia, "Iowan Old Style", "Liberation Serif", serif;
  line-height: 1.68;
  color: var(--ink);
  background: #ffffff;
}
h1, h2, h3, h4, h5, h6, .book-badge, .book-stats, .chapter-kicker, .chapter-meta, .book-toc {
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
}
.book-cover {
  padding: 2.5rem 0 2rem;
  border-bottom: 2px solid var(--ink);
  margin-bottom: 2rem;
}
.book-badge {
  text-transform: uppercase;
  letter-spacing: 0.08em;
  font-size: 0.75rem;
  font-weight: 700;
  color: var(--accent);
}
.book-title { margin: 0.4rem 0 0.5rem; font-size: 2.3rem; line-height: 1.15; }
.book-author { margin: 0.2rem 0 0.6rem; font-size: 1.05rem; color: var(--muted); }
.book-stats { margin: 0; font-size: 0.88rem; color: var(--muted); }
.book-toc {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 1.25rem 1.5rem;
  margin-bottom: 2.5rem;
}
.book-toc h2 { margin-top: 0; font-size: 1.15rem; }
.toc-list { list-style: none; padding-left: 0; margin: 0; }
.toc-item { margin: 0.35rem 0; }
.toc-depth-1 { padding-left: 0; font-weight: 600; }
.toc-depth-2 { padding-left: 1.25rem; }
.toc-depth-3 { padding-left: 2.5rem; font-size: 0.94rem; }
.toc-depth-4, .toc-depth-5 { padding-left: 3.5rem; font-size: 0.9rem; }
.toc-link { color: var(--ink); text-decoration: none; }
.toc-link:hover { color: var(--accent); text-decoration: underline; }
.toc-num { color: var(--accent); font-weight: 700; margin-right: 0.4rem; }
.toc-subheadings { list-style: none; padding-left: 1.5rem; margin: 0.2rem 0 0.4rem; font-weight: 400; font-size: 0.88rem; }
.toc-subheadings a { color: var(--muted); text-decoration: none; }
.toc-subheadings a:hover { color: var(--accent); text-decoration: underline; }
.book-chapter {
  margin-top: 3rem;
  padding-top: 1.5rem;
  border-top: 1px solid var(--border);
}
.chapter-header { margin-bottom: 1.25rem; }
.chapter-kicker { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.08em; color: var(--accent); font-weight: 700; }
.chapter-title { margin: 0.25rem 0 0.35rem; font-size: 1.75rem; line-height: 1.25; }
.chapter-num { color: var(--muted); font-weight: 600; margin-right: 0.35rem; }
.chapter-meta { font-size: 0.82rem; color: var(--muted); }
a.internal-link, a.book-cross-ref { color: var(--accent); text-decoration: none; border-bottom: 1px dotted var(--accent); }
a.is-unresolved { color: #94a3b8; border-bottom: 1px dashed #cbd5e1; }
code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.88em; }
pre { background: var(--surface); border: 1px solid var(--border); border-radius: 6px; padding: 0.85rem 1rem; overflow-x: auto; }
blockquote { margin: 1rem 0; padding: 0.5rem 1rem; border-left: 3px solid var(--border); color: var(--muted); }
.callout { border: 1px solid var(--border); border-left: 4px solid var(--accent); border-radius: 6px; padding: 0.75rem 1rem; margin: 1rem 0; background: var(--accent-soft); }
.callout-title { font-weight: 700; margin-bottom: 0.35rem; }
.callout-warning, .callout-caution { border-left-color: #d97706; background: #fffbeb; }
.callout-danger, .callout-error, .callout-bug { border-left-color: #dc2626; background: #fef2f2; }
.callout-tip, .callout-success { border-left-color: #059669; background: #ecfdf5; }
table { width: 100%; border-collapse: collapse; margin: 1rem 0; font-size: 0.92rem; }
th, td { border: 1px solid var(--border); padding: 0.45rem 0.65rem; text-align: left; }
th { background: var(--surface); font-weight: 600; }
.internal-embed { border: 1px solid var(--border); border-radius: 6px; padding: 0.75rem 1rem; margin: 1rem 0; background: var(--surface); }
.embed-title { font-size: 0.82rem; font-weight: 700; color: var(--muted); margin-bottom: 0.4rem; }
.canvas-svg-wrap, .excalidraw-svg-wrap, .mermaid-svg-wrap { overflow-x: auto; text-align: center; margin: 1rem 0; }
.obsidian-canvas-svg, .obsidian-excalidraw-svg, .obsidian-mermaid-svg { max-width: 100%; height: auto; display: block; margin: 0 auto; }
.math-block { margin: 1rem 0; padding: 0.65rem 1rem; background: var(--surface); border-radius: 6px; text-align: center; font-family: ui-monospace, monospace; }
.math-inline { font-family: ui-monospace, monospace; background: var(--surface); padding: 0.08rem 0.3rem; border-radius: 3px; }
.footnotes { margin-top: 1.5rem; font-size: 0.88rem; color: var(--muted); }
.footnote-backref { text-decoration: none; margin-left: 0.3rem; }
.book-footer { margin-top: 3rem; padding-top: 1rem; border-top: 1px solid var(--border); font-size: 0.84rem; color: var(--muted); text-align: center; }
@page {
  size: A4;
  margin: 20mm 18mm;
}
@media print {
  body { max-width: none; padding: 0; font-size: 11pt; color: #000000; background: #ffffff; }
  .book-cover { break-after: page; page-break-after: always; border-bottom-color: #000000; }
  .book-toc { break-after: page; page-break-after: always; background: #ffffff; }
  .book-chapter { break-before: page; page-break-before: always; border-top: none; margin-top: 0; padding-top: 0; }
  .book-chapter-root { break-before: auto; page-break-before: auto; }
  h1, h2, h3, h4 { break-after: avoid; page-break-after: avoid; }
  pre, blockquote, table, .callout, .internal-embed, .canvas-embed, .excalidraw-embed, .mermaid-svg-diagram, .obsidian-canvas-svg, .obsidian-excalidraw-svg, .obsidian-mermaid-svg {
    break-inside: avoid;
    page-break-inside: avoid;
  }
  a.external-link::after { content: " (" attr(href) ")"; font-size: 0.85em; color: #334155; }
  .book-footer, .no-print { display: none; }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn moc_book_export_traverses_chapters_with_toc_and_cycle_guard() {
        let mut files = BTreeMap::new();
        files.insert(
            "MOC.md".to_string(),
            "---\ntitle: Systems Handbook\nauthor: Ada Lovelace\n---\n# Systems Handbook\nSee [[Ch1]] and [[Ch2]].\n".to_string(),
        );
        files.insert(
            "Ch1.md".to_string(),
            "# Architecture\nDetails in [[Ch1a]] and back to [[MOC]].\n![[Diagram.canvas]]\n"
                .to_string(),
        );
        files.insert(
            "Ch1a.md".to_string(),
            "# Deep Dive\nCross ref [[Ch2#Summary]] and ![[Ch2#^key-block]].\n".to_string(),
        );
        files.insert(
            "Ch2.md".to_string(),
            "# Operations\n## Summary\nImportant metric ^key-block\n".to_string(),
        );
        files.insert(
            "Diagram.canvas".to_string(),
            r#"{"nodes":[{"id":"n1","type":"text","x":0,"y":0,"width":200,"height":80,"text":"API"},{"id":"n2","type":"file","x":260,"y":0,"width":200,"height":80,"file":"Ch2.md"}],"edges":[{"id":"e1","fromNode":"n1","toNode":"n2","label":"calls"}]}"#.to_string(),
        );

        let (html, report) =
            export_book_in_memory(&files, "MOC.md", &BookExportConfig::default()).expect("export");
        assert_eq!(report.title, "Systems Handbook");
        assert_eq!(report.author.as_deref(), Some("Ada Lovelace"));
        assert_eq!(report.chapter_count, 4);
        assert_eq!(
            report.chapters,
            vec!["MOC.md", "Ch1.md", "Ch1a.md", "Ch2.md"]
        );
        assert_eq!(report.cycles_detected.len(), 1);
        assert_eq!(report.embedded_canvases, 1);
        assert!(html.contains("@media print"));
        assert!(html.contains("<svg class=\"obsidian-canvas-svg\""));
        assert!(html.contains("href=\"#ch3-summary\""));
        assert!(html.contains("Important metric"));
        assert!(!html.contains("<script"));
    }

    proptest! {
        #[test]
        fn proptest_book_export_never_panics_and_blocks_xss(
            title in "[^\\x00]{0,60}",
            body_a in "[^\\x00]{0,160}",
            body_b in "[^\\x00]{0,160}",
        ) {
            let mut files = BTreeMap::new();
            files.insert(
                "Root.md".to_string(),
                format!("# {title}\n[[Child]]\n<script>alert(1)</script>\n{body_a}\n"),
            );
            files.insert(
                "Child.md".to_string(),
                format!("# Child\n[[Root]]\n<img src=x onerror=alert(2)>\n{body_b}\n"),
            );
            let cfg = BookExportConfig {
                title: Some(format!("{title}<script>alert(3)</script>")),
                max_depth: 3,
                max_chapters: 10,
                ..BookExportConfig::default()
            };
            let res = export_book_in_memory(&files, "Root.md", &cfg);
            prop_assert!(res.is_ok());
            if let Ok((html, rep)) = res {
                let lower = html.to_ascii_lowercase();
                prop_assert!(rep.chapter_count <= 2);
                prop_assert!(!lower.contains("<script"));
                prop_assert!(!lower.contains("<img src=x onerror"));
                prop_assert!(!lower.contains("<foreignobject"));
                prop_assert!(!lower.contains("href=\"javascript:"));
                prop_assert!(!lower.contains("src=\"javascript:"));
            }
        }
    }
}
