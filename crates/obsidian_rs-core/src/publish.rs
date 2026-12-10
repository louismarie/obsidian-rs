use crate::bases::{evaluate_base_view, is_base_path, render_base_view_to_html};
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::parser::Note;
use crate::render::{escape_html, render_note_to_html, RenderOptions};
use crate::yaml::YamlValue;
use crate::{build_vault_index_from_vec, VaultIndex};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Configuration for the Obsidian Publish-style static site generator (`obsidian-rs publish`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishConfig {
    /// Website title displayed in the header and `<title>` tags.
    pub site_title: String,
    /// Canonical base URL used in `sitemap.xml` (e.g. `"https://notes.example.com"`).
    pub base_url: String,
    /// If `true`, ONLY notes with frontmatter `publish: true` (and not `draft: true`) are exported.
    /// If `false` (default), all notes are exported except those with `draft: true` or `publish: false`.
    pub only_publish_true: bool,
    /// Whether to include the frontmatter properties box on published pages.
    pub include_frontmatter: bool,
    /// Maximum recursive transclusion depth for `![[Note]]` embeds.
    pub max_embed_depth: usize,
}

impl Default for PublishConfig {
    fn default() -> Self {
        Self {
            site_title: "Obsidian Publish".to_string(),
            base_url: "https://example.com".to_string(),
            only_publish_true: false,
            include_frontmatter: true,
            max_embed_depth: 4,
        }
    }
}

/// Summary report returned after generating a static website.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishReport {
    pub site_title: String,
    pub output_dir: String,
    pub published_notes: usize,
    pub skipped_drafts: usize,
    pub skipped_unpublished: usize,
    pub tag_pages: usize,
    pub copied_assets: usize,
    pub output_files: Vec<String>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SearchIndexDoc {
    path: String,
    url: String,
    title: String,
    folder: String,
    tags: Vec<String>,
    headings: Vec<String>,
    excerpt: String,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StaticGraphNode {
    id: String,
    url: String,
    label: String,
    folder: String,
    tags: Vec<String>,
    degree: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StaticGraphEdge {
    source: String,
    target: String,
}

/// Compile an Obsidian vault on disk into a zero-dependency static HTML site in `out_dir`.
pub fn publish_vault(
    vault_root: impl AsRef<Path>,
    out_dir: impl AsRef<Path>,
    config: &PublishConfig,
) -> Result<PublishReport, VaultError> {
    let t0 = Instant::now();
    let vault_root = vault_root.as_ref();
    let out_dir = out_dir.as_ref();
    if !vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
    }

    let raw_idx = index_directory(vault_root)?;
    let mut attachments = BTreeSet::new();
    collect_vault_attachments(vault_root, vault_root, &mut attachments)?;

    let (pub_idx, skipped_drafts, skipped_unpublished) =
        filter_published_vault(&raw_idx, &attachments, config.only_publish_true);

    let generated = build_static_site_files(&pub_idx, &attachments, config);

    fs::create_dir_all(out_dir).map_err(|source| VaultError::Io {
        path: out_dir.to_path_buf(),
        source,
    })?;

    let mut output_files: BTreeSet<String> = BTreeSet::new();
    for (rel, content) in &generated {
        let dest = out_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|source| VaultError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&dest, content.as_bytes())
            .map_err(|source| VaultError::Io { path: dest, source })?;
        output_files.insert(rel.clone());
    }

    // Copy referenced attachments into `<out_dir>/assets/<vault-rel-path>`
    let referenced = collect_referenced_attachments(&pub_idx, &attachments);
    let mut copied_assets = 0usize;
    for att in &referenced {
        let src = vault_root.join(att);
        if !src.is_file() {
            continue;
        }
        let dest_rel = format!("assets/{att}");
        let dest = out_dir.join(&dest_rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|source| VaultError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::copy(&src, &dest).map_err(|source| VaultError::Io { path: dest, source })?;
        output_files.insert(dest_rel);
        copied_assets += 1;
    }

    let tag_pages = pub_idx.tags.len();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    Ok(PublishReport {
        site_title: config.site_title.clone(),
        output_dir: out_dir.display().to_string(),
        published_notes: pub_idx.note_count,
        skipped_drafts,
        skipped_unpublished,
        tag_pages,
        copied_assets,
        output_files: output_files.into_iter().collect(),
        elapsed_ms,
    })
}

/// Compile an in-memory vault map (`path -> content`) into a deterministic map of generated static site files.
pub fn publish_vault_in_memory(
    files: &BTreeMap<String, String>,
    config: &PublishConfig,
) -> (BTreeMap<String, String>, PublishReport) {
    let t0 = Instant::now();
    let raw_idx = index_vault(files);
    let mut attachments = BTreeSet::new();
    for path in files.keys() {
        let norm = crate::parser::normalize_vault_path(path);
        if !norm.to_lowercase().ends_with(".md")
            && !crate::canvas::is_canvas_path(&norm)
            && !is_base_path(&norm)
        {
            attachments.insert(norm);
        }
    }
    let (pub_idx, skipped_drafts, skipped_unpublished) =
        filter_published_vault(&raw_idx, &attachments, config.only_publish_true);

    let generated = build_static_site_files(&pub_idx, &attachments, config);
    let output_files: Vec<String> = generated.keys().cloned().collect();
    let report = PublishReport {
        site_title: config.site_title.clone(),
        output_dir: "<memory>".to_string(),
        published_notes: pub_idx.note_count,
        skipped_drafts,
        skipped_unpublished,
        tag_pages: pub_idx.tags.len(),
        copied_assets: 0,
        output_files,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    };
    (generated, report)
}

/// Decide whether a note should be included in the published site.
/// Returns `(include, is_draft, is_explicitly_unpublished)`.
pub fn should_publish_note(note: &Note, only_publish_true: bool) -> (bool, bool, bool) {
    let is_draft = note.get_property("draft").is_some_and(is_yaml_truthy_flag);
    if is_draft {
        return (false, true, false);
    }

    let publish_prop = note.get_property("publish");
    if let Some(val) = publish_prop {
        if is_yaml_falsy_flag(val) {
            return (false, false, true);
        }
        if is_yaml_truthy_flag(val) {
            return (true, false, false);
        }
    }

    if only_publish_true {
        (false, false, true)
    } else {
        (true, false, false)
    }
}

fn is_yaml_truthy_flag(v: &YamlValue) -> bool {
    match v {
        YamlValue::Bool(b) => *b,
        YamlValue::String(s) => s.trim().eq_ignore_ascii_case("true"),
        YamlValue::Int(i) => *i != 0,
        _ => false,
    }
}

fn is_yaml_falsy_flag(v: &YamlValue) -> bool {
    match v {
        YamlValue::Bool(b) => !*b,
        YamlValue::String(s) => s.trim().eq_ignore_ascii_case("false"),
        YamlValue::Int(i) => *i == 0,
        _ => false,
    }
}

fn filter_published_vault(
    raw_idx: &VaultIndex,
    attachments: &BTreeSet<String>,
    only_publish_true: bool,
) -> (VaultIndex, usize, usize) {
    let mut kept_notes: Vec<Note> = Vec::new();
    let mut skipped_drafts = 0usize;
    let mut skipped_unpublished = 0usize;

    for note in raw_idx.notes.values() {
        let (keep, is_draft, is_unpub) = should_publish_note(note, only_publish_true);
        if keep {
            // Re-parse cleanly so links & embeds resolve strictly against the published set
            kept_notes.push(crate::parser::parse_note(&note.path, &note.content));
        } else if is_draft {
            skipped_drafts += 1;
        } else if is_unpub {
            skipped_unpublished += 1;
        }
    }

    let mut pub_attachments = attachments.clone();
    for bpath in raw_idx.bases.keys() {
        pub_attachments.insert(bpath.clone());
    }
    let filtered = build_vault_index_from_vec(
        kept_notes,
        BTreeMap::new(),
        raw_idx.bases.clone(),
        &pub_attachments,
    );
    (filtered, skipped_drafts, skipped_unpublished)
}

fn build_static_site_files(
    idx: &VaultIndex,
    _attachments: &BTreeSet<String>,
    config: &PublishConfig,
) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();

    // Shared CSS & vanilla client-side search script
    out.insert("assets/style.css".to_string(), STATIC_SITE_CSS.to_string());
    out.insert("assets/search.js".to_string(), STATIC_SITE_JS.to_string());

    // Build deterministic tag -> sorted Vec<&Note> map (lowercased tag slugs for clean URLs)
    let mut tag_map: BTreeMap<String, Vec<&Note>> = BTreeMap::new();
    for note in idx.notes.values() {
        for tag in &note.tags {
            tag_map.entry(tag.to_lowercase()).or_default().push(note);
        }
    }

    // Build sidebar navigation list once
    let nav_entries: Vec<(String, String, String)> = idx
        .notes
        .values()
        .map(|n| {
            (
                n.path.clone(),
                note_html_rel_path(&n.path),
                note_display_title(n),
            )
        })
        .collect();

    // 1. Render every published note page
    let mut search_docs: Vec<SearchIndexDoc> = Vec::with_capacity(idx.notes.len());
    let mut graph_nodes: Vec<StaticGraphNode> = Vec::with_capacity(idx.notes.len());
    let mut sitemap_urls: BTreeSet<String> = BTreeSet::new();
    sitemap_urls.insert("index.html".to_string());

    for note in idx.notes.values() {
        let html_rel = note_html_rel_path(&note.path);
        let rel_root = relative_root_prefix(&html_rel);
        let render_opts = RenderOptions {
            include_frontmatter: config.include_frontmatter,
            eval_dataview: true,
            note_link_prefix: rel_root.clone(),
            note_link_suffix: ".html".to_string(),
            strip_md_extension: true,
            tag_link_prefix: format!("{rel_root}tags/"),
            tag_link_suffix: ".html".to_string(),
            asset_link_prefix: format!("{rel_root}assets/"),
            max_embed_depth: config.max_embed_depth,
            include_table_sort_meta: false,
            ..RenderOptions::default()
        };

        let body_html = render_note_to_html(note, Some(idx), &render_opts);
        let backlinks_html = render_backlinks_footer(note, idx, &rel_root);
        let tags_bar_html = render_note_tags_bar(note, &rel_root);
        let title = note_display_title(note);

        let page_html = wrap_html_shell(
            &title,
            &config.site_title,
            &rel_root,
            &nav_entries,
            Some(&html_rel),
            &format!(
                "<article class=\"note-article\">{tags_bar_html}<div class=\"markdown-body\">{body_html}</div>{backlinks_html}</article>"
            ),
        );

        out.insert(html_rel.clone(), page_html);
        sitemap_urls.insert(html_rel.clone());

        // Search index entry
        let plain_body = strip_frontmatter_for_search(&note.content);
        let excerpt: String = plain_body.chars().take(220).collect();
        search_docs.push(SearchIndexDoc {
            path: note.path.clone(),
            url: html_rel.clone(),
            title: title.clone(),
            folder: note.folder.clone(),
            tags: note.tags.iter().cloned().collect(),
            headings: note.headings.iter().map(|h| h.text.clone()).collect(),
            excerpt,
            body: plain_body,
        });

        let out_deg = idx
            .graph
            .outgoing_links
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let in_deg = idx
            .graph
            .backlinks
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        graph_nodes.push(StaticGraphNode {
            id: note.path.clone(),
            url: html_rel,
            label: title,
            folder: note.folder.clone(),
            tags: note.tags.iter().cloned().collect(),
            degree: out_deg + in_deg,
        });
    }

    // 2. Render home `index.html`
    let home_note = find_home_note(idx);
    let home_body = if let Some(note) = home_note {
        let render_opts = RenderOptions {
            include_frontmatter: config.include_frontmatter,
            eval_dataview: true,
            note_link_prefix: String::new(),
            note_link_suffix: ".html".to_string(),
            strip_md_extension: true,
            tag_link_prefix: "tags/".to_string(),
            tag_link_suffix: ".html".to_string(),
            asset_link_prefix: "assets/".to_string(),
            max_embed_depth: config.max_embed_depth,
            include_table_sort_meta: false,
            ..RenderOptions::default()
        };
        let rendered = render_note_to_html(note, Some(idx), &render_opts);
        let backlinks = render_backlinks_footer(note, idx, "");
        let tags_bar = render_note_tags_bar(note, "");
        format!(
            "<article class=\"note-article\">{tags_bar}<div class=\"markdown-body\">{rendered}</div>{backlinks}</article>"
        )
    } else {
        render_generated_home_body(idx, &tag_map, &config.site_title)
    };

    let index_html = wrap_html_shell(
        &config.site_title,
        &config.site_title,
        "",
        &nav_entries,
        Some("index.html"),
        &home_body,
    );
    out.insert("index.html".to_string(), index_html);

    // 3. Render tag pages (`/tags/<tag>.html` + `/tags/index.html`)
    let mut tags_index_items = String::from("<ul class=\"tag-index-list\">");
    for (tag, notes) in &tag_map {
        let tag_rel = format!("tags/{tag}.html");
        let rel_root = relative_root_prefix(&tag_rel);
        let mut list_html = format!(
            "<article class=\"tag-page\"><h1>#{}</h1><p class=\"muted\">{} note(s)</p><ul class=\"note-list\">",
            escape_html(tag),
            notes.len()
        );
        for n in notes {
            let url = format!(
                "{}{}",
                rel_root,
                encode_url_segments(&note_html_rel_path(&n.path))
            );
            list_html.push_str(&format!(
                "<li><a class=\"internal-link\" href=\"{}\">{}</a> <span class=\"muted\">({})</span></li>",
                escape_html(&url),
                escape_html(&note_display_title(n)),
                escape_html(&n.path)
            ));
        }
        list_html.push_str("</ul></article>");

        let tag_page_html = wrap_html_shell(
            &format!("#{tag}"),
            &config.site_title,
            &rel_root,
            &nav_entries,
            None,
            &list_html,
        );
        out.insert(tag_rel.clone(), tag_page_html);
        sitemap_urls.insert(tag_rel);

        tags_index_items.push_str(&format!(
            "<li><a class=\"tag\" href=\"{}.html\">#{}</a> <span class=\"muted\">({})</span></li>",
            escape_html(&encode_url_segments(tag)),
            escape_html(tag),
            notes.len()
        ));
    }
    tags_index_items.push_str("</ul>");
    let tags_index_html = wrap_html_shell(
        "Tags",
        &config.site_title,
        "../",
        &nav_entries,
        None,
        &format!("<article class=\"tag-page\"><h1>All Tags</h1>{tags_index_items}</article>"),
    );
    out.insert("tags/index.html".to_string(), tags_index_html);
    sitemap_urls.insert("tags/index.html".to_string());

    // 3b. Render dedicated static pages for `.base` database views
    for (base_path, base_doc) in &idx.bases {
        let base_html_rel = format!("{base_path}.html");
        let rel_root = relative_root_prefix(&base_html_rel);
        let render_opts = RenderOptions {
            include_frontmatter: config.include_frontmatter,
            eval_dataview: true,
            note_link_prefix: rel_root.clone(),
            note_link_suffix: ".html".to_string(),
            strip_md_extension: true,
            tag_link_prefix: format!("{rel_root}tags/"),
            tag_link_suffix: ".html".to_string(),
            asset_link_prefix: format!("{rel_root}assets/"),
            max_embed_depth: config.max_embed_depth,
            include_table_sort_meta: false,
            ..RenderOptions::default()
        };
        let mut sections = format!(
            "<article class=\"note-article base-page\"><h1>{}</h1>",
            escape_html(base_path)
        );
        for view in &base_doc.views {
            match evaluate_base_view(base_doc, Some(&view.name), &idx.notes, &idx.graph) {
                Ok(res) => {
                    sections.push_str(&render_base_view_to_html(&res, &render_opts));
                }
                Err(err) => {
                    sections.push_str(&format!(
                        "<div class=\"base-error\">{}</div>",
                        escape_html(&err.to_string())
                    ));
                }
            }
        }
        sections.push_str("</article>");
        let page_html = wrap_html_shell(
            base_path,
            &config.site_title,
            &rel_root,
            &nav_entries,
            None,
            &sections,
        );
        out.insert(base_html_rel.clone(), page_html);
        sitemap_urls.insert(base_html_rel);
    }

    // 4. Write `search-index.json`
    let search_json =
        serde_json::to_string_pretty(&search_docs).unwrap_or_else(|_| "[]".to_string());
    out.insert("search-index.json".to_string(), search_json);

    // 5. Write `graph.json`
    let mut graph_edges: Vec<StaticGraphEdge> = Vec::new();
    for (src, targets) in &idx.graph.outgoing_links {
        if !idx.notes.contains_key(src) {
            continue;
        }
        for dst in targets {
            if idx.notes.contains_key(dst) {
                graph_edges.push(StaticGraphEdge {
                    source: src.clone(),
                    target: dst.clone(),
                });
            }
        }
    }
    let graph_payload = serde_json::json!({
        "nodes": graph_nodes,
        "edges": graph_edges,
    });
    let graph_json =
        serde_json::to_string_pretty(&graph_payload).unwrap_or_else(|_| "{}".to_string());
    out.insert("graph.json".to_string(), graph_json);

    // 6. Write `sitemap.xml`
    let sitemap_xml = build_sitemap_xml(&config.base_url, &sitemap_urls);
    out.insert("sitemap.xml".to_string(), sitemap_xml);

    out
}

fn find_home_note(idx: &VaultIndex) -> Option<&Note> {
    for candidate in [
        "Index.md",
        "index.md",
        "Home.md",
        "home.md",
        "README.md",
        "readme.md",
    ] {
        if let Some(note) = idx.notes.get(candidate) {
            return Some(note);
        }
    }
    None
}

fn note_display_title(note: &Note) -> String {
    if let Some(t) = note.get_property("title").and_then(YamlValue::as_str) {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(h1) = note.headings.iter().find(|h| h.level == 1) {
        if !h1.text.trim().is_empty() {
            return h1.text.clone();
        }
    }
    note.name.clone()
}

pub(crate) fn note_html_rel_path(md_path: &str) -> String {
    let base = if md_path.len() >= 3
        && md_path
            .get(md_path.len() - 3..)
            .is_some_and(|e| e.eq_ignore_ascii_case(".md"))
    {
        md_path.get(..md_path.len() - 3).unwrap_or(md_path)
    } else {
        md_path
    };
    format!("{base}.html")
}

fn relative_root_prefix(rel_html_path: &str) -> String {
    let depth = rel_html_path.matches('/').count();
    "../".repeat(depth)
}

fn render_note_tags_bar(note: &Note, rel_root: &str) -> String {
    if note.tags.is_empty() {
        return String::new();
    }
    let mut out = String::from("<div class=\"note-tags\">");
    for tag in &note.tags {
        let slug = tag.to_lowercase();
        let href = format!("{rel_root}tags/{}.html", encode_url_segments(&slug));
        out.push_str(&format!(
            "<a class=\"tag\" href=\"{}\">#{}</a> ",
            escape_html(&href),
            escape_html(tag)
        ));
    }
    out.push_str("</div>\n");
    out
}

fn render_backlinks_footer(note: &Note, idx: &VaultIndex, rel_root: &str) -> String {
    let backlinks: Vec<&str> = idx
        .graph
        .backlinks
        .get(&note.path)
        .map(|set| {
            set.iter()
                .filter(|p| idx.notes.contains_key(*p))
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();

    let mut out = String::from("<footer class=\"backlinks-footer\"><h2>Backlinks</h2>");
    if backlinks.is_empty() {
        out.push_str("<p class=\"muted\">No backlinks yet.</p>");
    } else {
        out.push_str("<ul class=\"backlinks-list\">");
        for src in backlinks {
            let label = idx
                .notes
                .get(src)
                .map(note_display_title)
                .unwrap_or_else(|| src.to_string());
            let href = format!(
                "{rel_root}{}",
                encode_url_segments(&note_html_rel_path(src))
            );
            out.push_str(&format!(
                "<li><a class=\"internal-link\" href=\"{}\">{}</a> <span class=\"muted\">({})</span></li>",
                escape_html(&href),
                escape_html(&label),
                escape_html(src)
            ));
        }
        out.push_str("</ul>");
    }
    out.push_str("</footer>\n");
    out
}

fn render_generated_home_body(
    idx: &VaultIndex,
    tag_map: &BTreeMap<String, Vec<&Note>>,
    site_title: &str,
) -> String {
    let mut out = format!(
        "<article class=\"note-article\"><h1>{}</h1><p class=\"muted\">{} published note(s) · {} tag(s)</p>",
        escape_html(site_title),
        idx.note_count,
        tag_map.len()
    );
    out.push_str("<h2>Notes</h2><ul class=\"note-list\">");
    for note in idx.notes.values() {
        let url = encode_url_segments(&note_html_rel_path(&note.path));
        out.push_str(&format!(
            "<li><a class=\"internal-link\" href=\"{}\">{}</a> <span class=\"muted\">({})</span></li>",
            escape_html(&url),
            escape_html(&note_display_title(note)),
            escape_html(&note.path)
        ));
    }
    out.push_str("</ul>");
    if !tag_map.is_empty() {
        out.push_str("<h2>Tags</h2><div class=\"note-tags\">");
        for (tag, notes) in tag_map {
            let href = format!("tags/{}.html", encode_url_segments(tag));
            out.push_str(&format!(
                "<a class=\"tag\" href=\"{}\">#{} ({})</a> ",
                escape_html(&href),
                escape_html(tag),
                notes.len()
            ));
        }
        out.push_str("</div>");
    }
    out.push_str("</article>");
    out
}

fn wrap_html_shell(
    page_title: &str,
    site_title: &str,
    rel_root: &str,
    nav_entries: &[(String, String, String)],
    active_rel_html: Option<&str>,
    main_html: &str,
) -> String {
    let mut nav_html = String::from("<ul class=\"nav-list\">");
    for (_path, rel_html, label) in nav_entries {
        let active_cls = if active_rel_html == Some(rel_html.as_str()) {
            " class=\"active\""
        } else {
            ""
        };
        let href = format!("{rel_root}{}", encode_url_segments(rel_html));
        nav_html.push_str(&format!(
            "<li{active_cls}><a href=\"{}\">{}</a></li>",
            escape_html(&href),
            escape_html(label)
        ));
    }
    nav_html.push_str("</ul>");

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\" data-theme=\"dark\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{title} — {site}</title>\n\
<link rel=\"stylesheet\" href=\"{root}assets/style.css\">\n\
</head>\n\
<body data-root=\"{root}\">\n\
<header class=\"site-header\">\n\
  <a class=\"site-brand\" href=\"{root}index.html\">◆ {site}</a>\n\
  <nav class=\"site-links\"><a href=\"{root}index.html\">Home</a><a href=\"{root}tags/index.html\">Tags</a><a href=\"{root}graph.json\">Graph JSON</a></nav>\n\
  <div class=\"search-box\"><input id=\"siteSearch\" type=\"search\" placeholder=\"Search published notes…\" autocomplete=\"off\"><div id=\"siteSearchResults\" class=\"search-results\"></div></div>\n\
  <button id=\"themeToggle\" class=\"theme-btn\" type=\"button\">◐</button>\n\
</header>\n\
<div class=\"layout\">\n\
  <aside class=\"sidebar\"><div class=\"sidebar-title\">Vault Explorer</div>{nav_html}</aside>\n\
  <main class=\"content\">{main_html}</main>\n\
</div>\n\
<script src=\"{root}assets/search.js\"></script>\n\
</body>\n\
</html>\n",
        title = escape_html(page_title),
        site = escape_html(site_title),
        root = escape_html(rel_root),
    )
}

fn build_sitemap_xml(base_url: &str, urls: &BTreeSet<String>) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for rel in urls {
        let full = format!("{base}/{}", encode_url_segments(rel));
        out.push_str(&format!("  <url><loc>{}</loc></url>\n", escape_xml(&full)));
    }
    out.push_str("</urlset>\n");
    out
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn encode_url_segments(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn strip_frontmatter_for_search(content: &str) -> String {
    let stripped = crate::parser::strip_obsidian_comments(content);
    let lines: Vec<&str> = stripped.lines().collect();
    let (_, body_start) = crate::yaml::parse_frontmatter(&lines);
    lines
        .get(body_start..)
        .unwrap_or(&[])
        .join("\n")
        .trim()
        .to_string()
}

fn collect_referenced_attachments(
    idx: &VaultIndex,
    attachments: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    for note in idx.notes.values() {
        for embed in &note.embeds {
            if let Some(res) = &embed.resolved_path {
                if attachments.contains(res) {
                    refs.insert(res.clone());
                }
            }
        }
        for link in &note.links {
            if let Some(res) = &link.resolved_path {
                if attachments.contains(res) {
                    refs.insert(res.clone());
                }
            }
        }
    }
    refs
}

fn collect_vault_attachments(
    root: &Path,
    dir: &Path,
    attachments: &mut BTreeSet<String>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_dir() {
            dirs.push(path);
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = crate::parser::normalize_vault_path(&rel);
            if !norm.to_lowercase().ends_with(".md")
                && !crate::canvas::is_canvas_path(&norm)
                && !is_base_path(&norm)
            {
                attachments.insert(norm);
            }
        }
    }
    for d in dirs {
        collect_vault_attachments(root, &d, attachments)?;
    }
    Ok(())
}

const STATIC_SITE_CSS: &str = r#":root[data-theme="dark"] {
  --bg: #1e1e2e; --sidebar: #181825; --elevated: #26263a; --border: #313244;
  --text: #cdd6f4; --muted: #9399b2; --accent: #a78bfa; --accent-soft: rgba(167,139,250,0.16);
  --code: #11111b; --green: #a6e3a1; --red: #f38ba8; --blue: #89b4fa;
}
:root[data-theme="light"] {
  --bg: #ffffff; --sidebar: #f6f7fa; --elevated: #eef0f5; --border: #e2e4ea;
  --text: #1e2030; --muted: #646a82; --accent: #7c3aed; --accent-soft: rgba(124,58,237,0.12);
  --code: #f1f3f8; --green: #15803d; --red: #be123c; --blue: #2563eb;
}
* { box-sizing: border-box; }
body { margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif; background: var(--bg); color: var(--text); line-height: 1.65; }
.site-header { display: flex; align-items: center; gap: 14px; padding: 10px 20px; background: var(--sidebar); border-bottom: 1px solid var(--border); position: sticky; top: 0; z-index: 20; }
.site-brand { font-weight: 700; color: var(--accent); text-decoration: none; white-space: nowrap; }
.site-links { display: flex; gap: 12px; font-size: 13px; }
.site-links a { color: var(--muted); text-decoration: none; }
.site-links a:hover { color: var(--text); }
.search-box { margin-left: auto; position: relative; width: 320px; max-width: 45vw; }
.search-box input { width: 100%; padding: 6px 10px; border-radius: 6px; border: 1px solid var(--border); background: var(--bg); color: var(--text); }
.search-results { display: none; position: absolute; top: 36px; left: 0; right: 0; max-height: 360px; overflow-y: auto; background: var(--elevated); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 10px 28px rgba(0,0,0,0.35); z-index: 40; }
.search-results.open { display: block; }
.search-item { display: block; padding: 8px 12px; border-bottom: 1px solid var(--border); text-decoration: none; color: var(--text); }
.search-item:hover { background: var(--accent-soft); }
.theme-btn { background: var(--elevated); border: 1px solid var(--border); color: var(--text); padding: 5px 10px; border-radius: 6px; cursor: pointer; }
.layout { display: grid; grid-template-columns: 260px 1fr; min-height: calc(100vh - 52px); }
.sidebar { background: var(--sidebar); border-right: 1px solid var(--border); padding: 16px 12px; }
.sidebar-title { font-size: 11px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); font-weight: 700; margin-bottom: 10px; }
.nav-list { list-style: none; padding: 0; margin: 0; }
.nav-list li a { display: block; padding: 5px 8px; border-radius: 5px; color: var(--text); text-decoration: none; font-size: 13.5px; }
.nav-list li a:hover, .nav-list li.active a { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
.content { padding: 28px 40px; max-width: 900px; }
.muted { color: var(--muted); font-size: 12.5px; }
.note-tags { margin-bottom: 12px; }
a.tag { display: inline-block; background: var(--accent-soft); color: var(--accent); padding: 1px 8px; border-radius: 99px; font-size: 12px; text-decoration: none; margin-right: 4px; }
a.internal-link { color: var(--accent); text-decoration: none; border-bottom: 1px dashed var(--accent); }
a.internal-link.is-unresolved { color: var(--muted); border-bottom-style: dotted; }
pre { background: var(--code); padding: 12px 14px; border-radius: 8px; overflow-x: auto; border: 1px solid var(--border); }
code { background: var(--code); padding: 1px 5px; border-radius: 4px; font-size: 12.5px; }
pre code { background: transparent; padding: 0; }
table { border-collapse: collapse; width: 100%; margin: 14px 0; }
th, td { border: 1px solid var(--border); padding: 6px 10px; text-align: left; }
th { background: var(--elevated); }
.callout { border-left: 4px solid var(--blue); background: var(--elevated); border-radius: 6px; padding: 10px 14px; margin: 12px 0; }
.callout-warning, .callout-danger { border-left-color: var(--red); }
.callout-tip, .callout-success { border-left-color: var(--green); }
.callout-title { font-weight: 700; margin-bottom: 4px; }
.frontmatter-properties { background: var(--elevated); border: 1px solid var(--border); border-radius: 8px; padding: 10px 14px; margin-bottom: 16px; font-size: 12.5px; }
.prop-row { display: flex; gap: 12px; }
.prop-key { color: var(--muted); min-width: 110px; font-weight: 600; }
.internal-embed.note-embed { border: 1px solid var(--border); border-left: 3px solid var(--accent); border-radius: 6px; padding: 10px 14px; margin: 12px 0; }
.internal-embed.embed-cycle { border: 1px solid var(--red); border-left: 3px solid var(--red); border-radius: 6px; padding: 8px 12px; margin: 10px 0; color: var(--red); font-size: 13px; }
.base-view { margin: 16px 0; }
.base-view-header { display: flex; justify-content: space-between; align-items: baseline; margin-bottom: 8px; font-weight: 600; }
.base-table { width: 100%; border-collapse: collapse; margin: 8px 0; }
.base-table th, .base-table td { border: 1px solid var(--border); padding: 6px 10px; text-align: left; }
.base-cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 12px; }
.base-card { border: 1px solid var(--border); border-radius: 8px; padding: 12px; background: var(--elevated); }
.base-card-image img { width: 100%; border-radius: 6px; margin-bottom: 8px; }
.base-card-props { display: grid; gap: 4px; margin: 8px 0 0; font-size: 13px; }
.base-card-prop { display: flex; justify-content: space-between; gap: 8px; }
.base-card-prop dt { color: var(--muted); }
.base-card-prop dd { margin: 0; font-weight: 500; }
.backlinks-footer { margin-top: 36px; padding-top: 16px; border-top: 1px solid var(--border); }
@media (max-width: 820px) { .layout { grid-template-columns: 1fr; } .sidebar { display: none; } .content { padding: 18px; } }
"#;

const STATIC_SITE_JS: &str = r#"(function() {
  const root = document.body.dataset.root || '';
  const toggle = document.getElementById('themeToggle');
  function applyTheme(t) {
    document.documentElement.setAttribute('data-theme', t);
    try { localStorage.setItem('obsidian-publish-theme', t); } catch {}
  }
  try { const saved = localStorage.getItem('obsidian-publish-theme'); if (saved) applyTheme(saved); } catch {}
  if (toggle) toggle.onclick = () => applyTheme(document.documentElement.getAttribute('data-theme') === 'dark' ? 'light' : 'dark');

  let indexPromise = null;
  function loadIndex() {
    if (!indexPromise) indexPromise = fetch(root + 'search-index.json').then(r => r.json()).catch(() => []);
    return indexPromise;
  }
  const input = document.getElementById('siteSearch');
  const box = document.getElementById('siteSearchResults');
  if (!input || !box) return;
  input.addEventListener('input', async () => {
    const q = input.value.trim().toLowerCase();
    if (!q) { box.classList.remove('open'); box.innerHTML = ''; return; }
    const docs = await loadIndex();
    const terms = q.split(/\s+/).filter(Boolean);
    const hits = docs.filter(d => {
      const hay = (d.title + ' ' + d.path + ' ' + (d.tags || []).join(' ') + ' ' + d.body).toLowerCase();
      return terms.every(t => hay.includes(t));
    }).slice(0, 15);
    if (!hits.length) {
      box.innerHTML = '<div class="search-item muted">No matches</div>';
    } else {
      box.innerHTML = hits.map(h =>
        '<a class="search-item" href="' + escapeHtml(root + encodeURI(h.url)) + '"><strong>' +
        escapeHtml(h.title) + '</strong><div class="muted">' + escapeHtml(h.path) + '</div></a>'
      ).join('');
    }
    box.classList.add('open');
  });
  document.addEventListener('click', e => { if (!e.target.closest('.search-box')) box.classList.remove('open'); });
  function escapeHtml(s) { return String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;'); }
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_in_memory_filters_drafts_and_builds_links_tags_backlinks_search_sitemap() {
        let mut files = BTreeMap::new();
        files.insert(
            "Home.md".into(),
            "---\npublish: true\ntags: [guide]\n---\n# Welcome\nRead [[Projects/Alpha]] and ![[Projects/Beta]].\n\n```dataview\nTABLE status FROM \"Projects\" SORT file.name ASC\n```\n".into(),
        );
        files.insert(
            "Projects/Alpha.md".into(),
            "---\npublish: true\nstatus: active\ntags: [rust]\n---\n# Alpha\nBack to [[Home]].\n"
                .into(),
        );
        files.insert(
            "Projects/Beta.md".into(),
            "---\nstatus: ready\ntags: [rust]\n---\nEmbedded snippet text.\n".into(),
        );
        files.insert(
            "Projects/Secret.md".into(),
            "---\ndraft: true\nstatus: secret\ntags: [private]\n---\nTop secret draft.\n".into(),
        );

        let (site, report) = publish_vault_in_memory(&files, &PublishConfig::default());
        assert_eq!(report.published_notes, 3);
        assert_eq!(report.skipped_drafts, 1);
        assert!(!site.contains_key("Projects/Secret.html"));
        assert!(!site.contains_key("tags/private.html"));

        let index_html = site.get("index.html").map(String::as_str).unwrap_or("");
        assert!(index_html.contains("Projects/Alpha.html"));
        assert!(index_html.contains("Embedded snippet text."));
        assert!(index_html.contains("dataview-table"));
        assert!(!index_html.contains("Secret"));

        let alpha_html = site
            .get("Projects/Alpha.html")
            .map(String::as_str)
            .unwrap_or("");
        assert!(alpha_html.contains("backlinks-footer"));
        assert!(alpha_html.contains("../Home.html"));
        assert!(alpha_html.contains("../tags/rust.html"));

        let rust_tag = site.get("tags/rust.html").map(String::as_str).unwrap_or("");
        assert!(rust_tag.contains("../Projects/Alpha.html"));
        assert!(rust_tag.contains("../Projects/Beta.html"));

        let search_json = site
            .get("search-index.json")
            .map(String::as_str)
            .unwrap_or("");
        assert!(search_json.contains("Projects/Alpha.html"));
        assert!(!search_json.contains("Secret"));

        let sitemap = site.get("sitemap.xml").map(String::as_str).unwrap_or("");
        assert!(sitemap.contains("<urlset"));
        assert!(sitemap.contains("Projects/Alpha.html"));
        assert!(sitemap.contains("tags/rust.html"));
        assert!(!sitemap.contains("Secret"));
    }
}
