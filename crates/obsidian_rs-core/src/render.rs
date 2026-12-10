use crate::bases::render_base_view_to_html;
use crate::dataview::DataviewResult;
use crate::graph::LinkResolver;
use crate::parser::{
    heading_slug, infer_table_sort_types, parse_table_separator_alignments,
    strip_obsidian_comments, Note, TableAlign, TaskStatus,
};
use crate::yaml::parse_frontmatter;
use crate::VaultIndex;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct FootnoteRenderState {
    ref_counts: BTreeMap<String, usize>,
    inline_footnotes: Vec<(String, String)>,
}

fn footnote_id_slug(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "fn".to_string()
    } else {
        trimmed
    }
}

/// Options controlling Obsidian Flavored Markdown to HTML rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOptions {
    /// Whether to include a rendered properties table for YAML frontmatter.
    pub include_frontmatter: bool,
    /// Whether to execute ` ```dataview ` code blocks live against the vault index.
    pub eval_dataview: bool,
    /// URL prefix for internal note links (default: `"/note/"`).
    pub note_link_prefix: String,
    /// URL suffix appended to internal note links (default: `""`; static publish uses `".html"`).
    pub note_link_suffix: String,
    /// Whether to strip `.md` extension before appending `note_link_suffix` (default: `false`).
    pub strip_md_extension: bool,
    /// URL prefix for inline `#tag` links (default: `"#tag:"`; static publish uses `"{rel}tags/"`).
    pub tag_link_prefix: String,
    /// URL suffix for inline `#tag` links (default: `""`; static publish uses `".html"`).
    pub tag_link_suffix: String,
    /// URL prefix for embedded image/media assets (default: `"/raw/"`).
    pub asset_link_prefix: String,
    /// Maximum recursive transclusion depth for `![[Note]]` embeds.
    pub max_embed_depth: usize,
    /// Emit `data-sortable="true"` and per-column `data-sort-type` metadata on rendered GFM tables.
    pub include_table_sort_meta: bool,
    /// Optional prefix prepended to heading, block, and footnote HTML `id` attributes (used by single-file book export to prevent cross-chapter ID collisions).
    pub id_prefix: Option<String>,
    /// Optional mapping `canonical_note_path -> (chapter_anchor_id, chapter_id_prefix)` for rewriting internal links into single-file anchor links (used by `export-book`).
    pub note_anchor_map: Option<BTreeMap<String, (String, String)>>,
    /// Render supported ` ```mermaid ` flowcharts/sequence diagrams natively to inline standalone SVGs (enabled automatically in `publish` and `export-book`).
    pub render_diagrams_svg: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            include_frontmatter: true,
            eval_dataview: true,
            note_link_prefix: "/note/".to_string(),
            note_link_suffix: String::new(),
            strip_md_extension: false,
            tag_link_prefix: "#tag:".to_string(),
            tag_link_suffix: String::new(),
            asset_link_prefix: "/raw/".to_string(),
            max_embed_depth: 4,
            include_table_sort_meta: false,
            id_prefix: None,
            note_anchor_map: None,
            render_diagrams_svg: false,
        }
    }
}

fn prefixed_id(opts: &RenderOptions, raw: &str) -> String {
    match opts.id_prefix.as_deref() {
        Some(p) if !p.is_empty() => format!("{p}{raw}"),
        _ => raw.to_string(),
    }
}

fn resolve_book_or_note_href(
    resolved_path: &str,
    anchor_raw: Option<&str>,
    opts: &RenderOptions,
) -> (String, bool) {
    if let Some(map) = &opts.note_anchor_map {
        if let Some((chapter_id, ch_prefix)) = map.get(resolved_path) {
            let href = match anchor_raw.map(str::trim).filter(|s| !s.is_empty()) {
                Some(a) if a.starts_with('^') => {
                    format!("#{ch_prefix}block-{}", encode_uri_path(&a[1..]))
                }
                Some(a) => format!("#{ch_prefix}{}", heading_slug(a)),
                None => format!("#{chapter_id}"),
            };
            return (href, true);
        }
    }
    let frag = match anchor_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) if a.starts_with('^') => format!("#block-{}", encode_uri_path(&a[1..])),
        Some(a) => format!("#{}", heading_slug(a)),
        None => String::new(),
    };
    (
        format!("{}{}", format_note_href(resolved_path, opts), frag),
        false,
    )
}

pub(crate) fn format_note_href(path: &str, opts: &RenderOptions) -> String {
    let base = if opts.strip_md_extension {
        strip_md_ext(path)
    } else {
        path
    };
    format!(
        "{}{}{}",
        opts.note_link_prefix,
        encode_uri_path(base),
        opts.note_link_suffix
    )
}

fn strip_md_ext(path: &str) -> &str {
    if path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
    {
        path.get(..path.len() - 3).unwrap_or(path)
    } else {
        path
    }
}

/// Render a parsed `Note` into safe, HTML-escaped & XSS-sanitized Obsidian Flavored Markdown HTML.
pub fn render_note_to_html(
    note: &Note,
    vault: Option<&VaultIndex>,
    opts: &RenderOptions,
) -> String {
    let resolver = vault.map(|v| {
        let mut attachments: BTreeSet<String> = BTreeSet::new();
        for c in v.canvases.keys() {
            attachments.insert(c.clone());
        }
        for b in v.bases.keys() {
            attachments.insert(b.clone());
        }
        LinkResolver::new(&v.notes, &attachments)
    });
    let mut embed_stack: Vec<(String, Option<String>)> = vec![(note.path.clone(), None)];
    let raw = render_note_inner(note, vault, resolver.as_ref(), opts, 0, &mut embed_stack);
    sanitize_html(&raw)
}

/// Render a `DataviewResult` into clean HTML (`<table>`, `<ul>`, or task list).
pub fn render_dataview_to_html(result: &DataviewResult, note_link_prefix: &str) -> String {
    let opts = RenderOptions {
        note_link_prefix: note_link_prefix.to_string(),
        ..RenderOptions::default()
    };
    render_dataview_to_html_with_opts(result, &opts)
}

/// Render a `DataviewResult` into clean, XSS-sanitized HTML (`<table>`, `<ul>`, or task list).
pub fn render_dataview_to_html_with_opts(result: &DataviewResult, opts: &RenderOptions) -> String {
    let html = match result {
        DataviewResult::Table { headers, rows } => {
            if headers.is_empty() {
                return String::new();
            }
            let mut out = String::from("<table class=\"dataview-table\"><thead><tr>");
            for h in headers {
                out.push_str("<th>");
                out.push_str(&escape_html(h));
                out.push_str("</th>");
            }
            out.push_str("</tr></thead><tbody>");
            for row in rows {
                out.push_str("<tr>");
                for (col_idx, cell) in row.iter().enumerate() {
                    out.push_str("<td>");
                    let disp = cell.display_string();
                    if let Some(link_html) = try_render_dataview_wikilink(&disp, opts) {
                        out.push_str(&link_html);
                    } else if col_idx == 0 && disp.ends_with(".md") {
                        let href = format_note_href(&disp, opts);
                        out.push_str(&format!(
                            "<a class=\"internal-link\" href=\"{}\">{}</a>",
                            escape_html(&href),
                            escape_html(&disp)
                        ));
                    } else {
                        out.push_str(&escape_html(&disp));
                    }
                    out.push_str("</td>");
                }
                out.push_str("</tr>");
            }
            out.push_str("</tbody></table>");
            out
        }
        DataviewResult::List { items } => {
            let mut out = String::from("<ul class=\"dataview-list\">");
            for item in items {
                out.push_str("<li>");
                if item.file.ends_with(".md") {
                    let href = format_note_href(&item.file, opts);
                    out.push_str(&format!(
                        "<a class=\"internal-link\" href=\"{}\">{}</a>",
                        escape_html(&href),
                        escape_html(&item.file)
                    ));
                } else {
                    out.push_str(&escape_html(&item.file));
                }
                if let Some(val) = &item.value {
                    out.push_str(": ");
                    let disp = val.display_string();
                    if let Some(link_html) = try_render_dataview_wikilink(&disp, opts) {
                        out.push_str(&link_html);
                    } else {
                        out.push_str(&escape_html(&disp));
                    }
                }
                out.push_str("</li>");
            }
            out.push_str("</ul>");
            out
        }
        DataviewResult::Task { tasks } => {
            let mut out = String::from("<ul class=\"dataview-tasks task-list\">");
            for task in tasks {
                let checked = if task.completed { " checked" } else { "" };
                let href = format_note_href(&task.path, opts);
                out.push_str(&format!(
                    "<li class=\"task-list-item\" data-task=\"{}\"><input type=\"checkbox\" disabled{checked}> <span>{}</span> <a class=\"internal-link task-source\" href=\"{}\">({}:{})</a></li>",
                    escape_html(&task.status_char.to_string()),
                    escape_html(&task.text),
                    escape_html(&href),
                    escape_html(&task.path),
                    task.line
                ));
            }
            out.push_str("</ul>");
            out
        }
    };
    sanitize_html(&html)
}

fn try_render_dataview_wikilink(disp: &str, opts: &RenderOptions) -> Option<String> {
    let inner = disp.strip_prefix("[[")?.strip_suffix("]]")?;
    let (target, alias) = split_alias(inner);
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    let label = alias
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(target);
    if !is_safe_url(target) {
        return Some(escape_html(label));
    }
    let href = format_note_href(target, opts);
    if !is_safe_url(&href) {
        return Some(escape_html(label));
    }
    Some(format!(
        "<a class=\"internal-link\" href=\"{}\" data-target=\"{}\">{}</a>",
        escape_html(&href),
        escape_html(target),
        escape_html(label)
    ))
}

fn render_note_inner(
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
    embed_stack: &mut Vec<(String, Option<String>)>,
) -> String {
    let mut out = String::with_capacity(note.content.len() + 256);

    if opts.include_frontmatter && !note.frontmatter.is_empty() {
        out.push_str("<div class=\"frontmatter-properties\">");
        for (k, v) in &note.frontmatter {
            out.push_str(&format!(
                "<div class=\"prop-row\"><span class=\"prop-key\">{}</span><span class=\"prop-val\">{}</span></div>",
                escape_html(k),
                escape_html(&v.display_string())
            ));
        }
        out.push_str("</div>\n");
    }

    let stripped_content = strip_obsidian_comments(&note.content);
    if crate::diagrams::is_excalidraw_note(note) {
        if let Ok(doc) = crate::diagrams::parse_excalidraw_from_markdown(&note.path, &note.content)
        {
            out.push_str(&format!(
                "<div class=\"excalidraw-diagram\" data-diagram=\"excalidraw\" data-source=\"{}\"><div class=\"excalidraw-svg-wrap\">{}</div></div>\n",
                escape_html(&note.path),
                crate::diagrams::render_excalidraw_to_svg(&doc)
            ));
            return out;
        }
    }

    let lines: Vec<&str> = stripped_content.lines().collect();
    let (_, body_start) = parse_frontmatter(&lines);
    let body_lines = lines.get(body_start..).unwrap_or(&[]);

    let mut fn_state = FootnoteRenderState::default();
    render_blocks(
        body_lines,
        note,
        vault,
        resolver,
        opts,
        depth,
        embed_stack,
        &mut fn_state,
        &mut out,
    );

    if !note.footnote_defs.is_empty() || !fn_state.inline_footnotes.is_empty() {
        out.push_str("<section class=\"footnotes\"><hr><ol>");
        let mut seen_defs: BTreeSet<String> = BTreeSet::new();
        for fdef in &note.footnote_defs {
            if !seen_defs.insert(fdef.id.clone()) {
                continue;
            }
            let slug = footnote_id_slug(&fdef.id);
            let ref_count = fn_state.ref_counts.get(&fdef.id).copied().unwrap_or(0);
            let unused_attr = if ref_count == 0 {
                " data-unused=\"true\""
            } else {
                ""
            };
            let mut dummy_fn = FootnoteRenderState::default();
            let rendered_def = render_inline(
                &fdef.text,
                note,
                vault,
                resolver,
                opts,
                depth,
                embed_stack,
                &mut dummy_fn,
            );
            let fn_id = prefixed_id(opts, &format!("fn-{slug}"));
            out.push_str(&format!(
                "<li id=\"{}\"{unused_attr}>{rendered_def}",
                escape_html(&fn_id),
            ));
            if ref_count > 0 {
                for r_idx in 1..=ref_count {
                    let raw_ref = if r_idx == 1 {
                        format!("fnref-{slug}")
                    } else {
                        format!("fnref-{slug}-{r_idx}")
                    };
                    let href = format!("#{}", prefixed_id(opts, &raw_ref));
                    out.push_str(&format!(
                        " <a class=\"footnote-backref\" href=\"{}\" aria-label=\"Back to reference {}\">↩</a>",
                        escape_html(&href),
                        escape_html(&fdef.id)
                    ));
                }
            }
            out.push_str("</li>");
        }
        for (inline_id, raw_text) in &fn_state.inline_footnotes {
            let mut dummy_fn = FootnoteRenderState::default();
            let rendered_inline = render_inline(
                raw_text,
                note,
                vault,
                resolver,
                opts,
                depth,
                embed_stack,
                &mut dummy_fn,
            );
            let fn_id = prefixed_id(opts, &format!("fn-{inline_id}"));
            let fnref_id = prefixed_id(opts, &format!("fnref-{inline_id}"));
            out.push_str(&format!(
                "<li id=\"{}\">{rendered_inline} <a class=\"footnote-backref\" href=\"#{}\" aria-label=\"Back to inline footnote\">↩</a></li>",
                escape_html(&fn_id),
                escape_html(&fnref_id),
            ));
        }
        out.push_str("</ol></section>\n");
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn render_blocks(
    lines: &[&str],
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
    embed_stack: &mut Vec<(String, Option<String>)>,
    fn_state: &mut FootnoteRenderState,
    out: &mut String,
) {
    let n = lines.len();
    let mut i = 0usize;

    while i < n {
        let line = lines.get(i).copied().unwrap_or("");
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Skip footnote definition lines (rendered in footnote section)
        if trimmed.starts_with("[^") && trimmed.contains("]:") {
            i += 1;
            while i < n {
                let next = lines.get(i).copied().unwrap_or("");
                if next.starts_with("  ") || next.starts_with('\t') {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }

        // Fenced code blocks (` ``` ` or ` ~~~ `)
        if let Some((fchar, flen, lang)) = parse_opening_fence(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("");
                if is_closing_fence(cur.trim_start(), fchar, flen) {
                    i += 1;
                    break;
                }
                code_lines.push(cur);
                i += 1;
            }
            let code_body = code_lines.join("\n");

            if lang.eq_ignore_ascii_case("dataview") && opts.eval_dataview {
                if let Some(v) = vault {
                    out.push_str(&format!(
                        "<div class=\"dataview-block\" data-query=\"{}\">",
                        escape_html(&code_body)
                    ));
                    match v.query_dataview(&code_body) {
                        Ok(res) => {
                            out.push_str(&render_dataview_to_html_with_opts(&res, opts));
                        }
                        Err(err) => {
                            out.push_str(&format!(
                                "<div class=\"dataview-error\">Dataview error: {}</div>",
                                escape_html(&err.to_string())
                            ));
                        }
                    }
                    out.push_str("</div>\n");
                    continue;
                }
            }

            if lang.eq_ignore_ascii_case("base") && opts.eval_dataview {
                if let Some(v) = vault {
                    out.push_str("<div class=\"base-block\">");
                    match v.evaluate_base_yaml(&note.path, &code_body, None) {
                        Ok(res) => {
                            out.push_str(&render_base_view_to_html(&res, opts));
                        }
                        Err(err) => {
                            out.push_str(&format!(
                                "<div class=\"base-error\">Base error: {}</div>",
                                escape_html(&err.to_string())
                            ));
                        }
                    }
                    out.push_str("</div>\n");
                    continue;
                }
            }

            if lang.eq_ignore_ascii_case("mermaid") {
                if opts.render_diagrams_svg {
                    if let Ok(svg) = crate::diagrams::render_mermaid_to_svg(&code_body) {
                        out.push_str(
                            "<div class=\"mermaid-diagram mermaid-svg-diagram\" data-diagram=\"mermaid\" data-rendered=\"svg\"><div class=\"mermaid-svg-wrap\">",
                        );
                        out.push_str(&svg);
                        out.push_str("</div></div>\n");
                        continue;
                    }
                }
                out.push_str("<div class=\"mermaid-diagram\" data-diagram=\"mermaid\"><pre class=\"mermaid\">");
                out.push_str(&escape_html(&code_body));
                out.push_str("</pre></div>\n");
                continue;
            }

            if lang.is_empty() {
                out.push_str("<pre><code>");
            } else {
                out.push_str(&format!(
                    "<pre><code class=\"language-{}\">",
                    escape_html(&lang)
                ));
            }
            out.push_str(&escape_html(&code_body));
            out.push_str("</code></pre>\n");
            continue;
        }

        // Block math `$$ ... $$`
        if trimmed.starts_with("$$") {
            if trimmed.len() > 4 && trimmed.ends_with("$$") {
                let expr = trimmed.get(2..trimmed.len() - 2).unwrap_or("").trim();
                out.push_str(&format!(
                    "<div class=\"math-block\" data-math=\"{}\">$${}$$</div>\n",
                    escape_html(expr),
                    escape_html(expr)
                ));
                i += 1;
                continue;
            }
            i += 1;
            let mut math_lines = Vec::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("");
                if cur.trim() == "$$" {
                    i += 1;
                    break;
                }
                math_lines.push(cur);
                i += 1;
            }
            let expr = math_lines.join("\n");
            out.push_str(&format!(
                "<div class=\"math-block\" data-math=\"{}\">$$\n{}\n$$</div>\n",
                escape_html(expr.trim()),
                escape_html(&expr)
            ));
            continue;
        }

        // Headings `#`..`######`
        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            let clean = strip_trailing_block_id(heading_text);
            let slug = prefixed_id(opts, &heading_slug(clean.0));
            out.push_str(&format!(
                "<h{level} id=\"{}\">{}",
                escape_html(&slug),
                render_inline(
                    clean.0,
                    note,
                    vault,
                    resolver,
                    opts,
                    depth,
                    embed_stack,
                    fn_state,
                )
            ));
            if let Some(bid) = clean.1 {
                let block_dom_id = prefixed_id(opts, &format!("block-{bid}"));
                out.push_str(&format!(
                    " <span class=\"block-id\" id=\"{}\">^{}</span>",
                    escape_html(&block_dom_id),
                    escape_html(bid)
                ));
            }
            out.push_str(&format!("</h{level}>\n"));
            i += 1;
            continue;
        }

        // Horizontal rule (`---`, `***`, `___`)
        if is_horizontal_rule(trimmed) {
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }

        // Callouts & Blockquotes (`> ...`, supporting nested `> > [!note]` and consecutive sibling callouts)
        if trimmed.starts_with('>') {
            let mut quote_lines: Vec<&str> = Vec::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("");
                let ct = cur.trim_start();
                if let Some(rest) = ct.strip_prefix('>') {
                    let body_line = rest.strip_prefix(' ').unwrap_or(rest);
                    // Start a new block if a consecutive top-level sibling callout header appears
                    if !quote_lines.is_empty()
                        && quote_lines
                            .first()
                            .is_some_and(|first| parse_callout_header(first).is_some())
                        && !body_line.trim_start().starts_with('>')
                        && parse_callout_header(body_line).is_some()
                    {
                        break;
                    }
                    quote_lines.push(body_line);
                    i += 1;
                } else {
                    break;
                }
            }

            if let Some(first) = quote_lines.first().copied() {
                if let Some((ctype, fold, title)) = parse_callout_header(first) {
                    let inner_lines = quote_lines.get(1..).unwrap_or(&[]);
                    let mut inner_html = String::new();
                    render_blocks(
                        inner_lines,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                        &mut inner_html,
                    );
                    let title_html = if title.is_empty() {
                        capitalize(&ctype)
                    } else {
                        render_inline(
                            title,
                            note,
                            vault,
                            resolver,
                            opts,
                            depth,
                            embed_stack,
                            fn_state,
                        )
                    };
                    let ctype_esc = escape_html(&ctype);
                    match fold {
                        Some('-') => {
                            out.push_str(&format!(
                                "<details class=\"callout callout-{ctype_esc}\" data-callout=\"{ctype_esc}\"><summary class=\"callout-title\">{title_html}</summary><div class=\"callout-content\">{inner_html}</div></details>\n"
                            ));
                        }
                        Some('+') => {
                            out.push_str(&format!(
                                "<details class=\"callout callout-{ctype_esc}\" data-callout=\"{ctype_esc}\" open><summary class=\"callout-title\">{title_html}</summary><div class=\"callout-content\">{inner_html}</div></details>\n"
                            ));
                        }
                        _ => {
                            out.push_str(&format!(
                                "<div class=\"callout callout-{ctype_esc}\" data-callout=\"{ctype_esc}\"><div class=\"callout-title\">{title_html}</div><div class=\"callout-content\">{inner_html}</div></div>\n"
                            ));
                        }
                    }
                    continue;
                }
            }

            out.push_str("<blockquote>");
            render_blocks(
                &quote_lines,
                note,
                vault,
                resolver,
                opts,
                depth,
                embed_stack,
                fn_state,
                out,
            );
            out.push_str("</blockquote>\n");
            continue;
        }

        // GFM Tables (`| a | b |` followed by `| :--- | :---: | ---: |`)
        if trimmed.contains('|') && i + 1 < n {
            if let Some(mut alignments) =
                parse_table_separator_alignments(lines.get(i + 1).copied().unwrap_or(""))
            {
                let headers = split_table_cells(trimmed);
                let col_count = headers.len();
                alignments.resize(col_count, TableAlign::None);
                i += 2; // skip header and separator

                let mut body_rows: Vec<Vec<String>> = Vec::new();
                while i < n {
                    let row_line = lines.get(i).copied().unwrap_or("").trim();
                    if row_line.is_empty() || !row_line.contains('|') {
                        break;
                    }
                    let mut cells = split_table_cells(row_line);
                    cells.resize(col_count, String::new());
                    body_rows.push(cells);
                    i += 1;
                }

                let sort_types = if opts.include_table_sort_meta {
                    infer_table_sort_types(col_count, &body_rows)
                } else {
                    Vec::new()
                };

                if opts.include_table_sort_meta {
                    out.push_str("<table class=\"gfm-table\" data-sortable=\"true\"><thead><tr>");
                } else {
                    out.push_str("<table><thead><tr>");
                }
                for (col_idx, h) in headers.iter().enumerate() {
                    let align_attr = table_align_attr(
                        alignments.get(col_idx).copied().unwrap_or(TableAlign::None),
                    );
                    if opts.include_table_sort_meta {
                        let st = sort_types
                            .get(col_idx)
                            .map(|s| s.as_str())
                            .unwrap_or("string");
                        out.push_str(&format!(
                            "<th{align_attr} data-col-index=\"{col_idx}\" data-sort-type=\"{st}\">"
                        ));
                    } else {
                        out.push_str(&format!("<th{align_attr}>"));
                    }
                    out.push_str(&render_inline(
                        h,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</th>");
                }
                out.push_str("</tr></thead><tbody>");
                for cells in &body_rows {
                    out.push_str("<tr>");
                    for (col_idx, cell) in cells.iter().enumerate() {
                        let align_attr = table_align_attr(
                            alignments.get(col_idx).copied().unwrap_or(TableAlign::None),
                        );
                        out.push_str(&format!("<td{align_attr}>"));
                        out.push_str(&render_inline(
                            cell,
                            note,
                            vault,
                            resolver,
                            opts,
                            depth,
                            embed_stack,
                            fn_state,
                        ));
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</tbody></table>\n");
                continue;
            }
        }

        // Unordered / Task lists (`- `, `* `, `+ `)
        if is_unordered_list_item(trimmed) {
            let mut is_task_list = false;
            let mut items_html = String::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("").trim();
                if let Some(rest) = strip_unordered_marker(cur) {
                    if let Some((status_ch, task_body)) = parse_task_checkbox(rest) {
                        is_task_list = true;
                        let st = TaskStatus::from_char(status_ch);
                        let checked = if st.is_completed() { " checked" } else { "" };
                        let (body_clean, bid) = strip_trailing_block_id(task_body);
                        items_html.push_str(&format!(
                            "<li class=\"task-list-item\" data-task=\"{}\"><input type=\"checkbox\" disabled{checked}> <span>{}</span>",
                            escape_html(&status_ch.to_string()),
                            render_inline(
                                body_clean,
                                note,
                                vault,
                                resolver,
                                opts,
                                depth,
                                embed_stack,
                                fn_state,
                            )
                        ));
                        if let Some(b) = bid {
                            let block_dom_id = prefixed_id(opts, &format!("block-{b}"));
                            items_html.push_str(&format!(
                                " <span class=\"block-id\" id=\"{}\">^{}</span>",
                                escape_html(&block_dom_id),
                                escape_html(b)
                            ));
                        }
                        items_html.push_str("</li>");
                    } else {
                        items_html.push_str("<li>");
                        items_html.push_str(&render_inline(
                            rest,
                            note,
                            vault,
                            resolver,
                            opts,
                            depth,
                            embed_stack,
                            fn_state,
                        ));
                        items_html.push_str("</li>");
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            if is_task_list {
                out.push_str("<ul class=\"task-list\">");
            } else {
                out.push_str("<ul>");
            }
            out.push_str(&items_html);
            out.push_str("</ul>\n");
            continue;
        }

        // Ordered lists (`1. `)
        if is_ordered_list_item(trimmed) {
            out.push_str("<ol>");
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("").trim();
                if let Some(rest) = strip_ordered_marker(cur) {
                    out.push_str("<li>");
                    out.push_str(&render_inline(
                        rest,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</li>");
                    i += 1;
                } else {
                    break;
                }
            }
            out.push_str("</ol>\n");
            continue;
        }

        // Standalone block ID line (`^block-id`)
        if let Some(bid) = parse_standalone_block_id(trimmed) {
            let block_dom_id = prefixed_id(opts, &format!("block-{bid}"));
            out.push_str(&format!(
                "<span class=\"block-id\" id=\"{}\">^{}</span>\n",
                escape_html(&block_dom_id),
                escape_html(bid)
            ));
            i += 1;
            continue;
        }

        // Paragraph: accumulate contiguous plain lines
        let mut para_lines: Vec<&str> = Vec::new();
        while i < n {
            let cur = lines.get(i).copied().unwrap_or("");
            let ct = cur.trim();
            if ct.is_empty()
                || parse_opening_fence(ct).is_some()
                || parse_heading_line(ct).is_some()
                || is_horizontal_rule(ct)
                || ct.starts_with('>')
                || ct.starts_with("$$")
                || is_unordered_list_item(ct)
                || is_ordered_list_item(ct)
                || (ct.contains('|')
                    && i + 1 < n
                    && is_table_separator(lines.get(i + 1).copied().unwrap_or("")))
            {
                break;
            }
            para_lines.push(ct);
            i += 1;
        }
        let joined = para_lines.join(" ");
        let (clean, bid) = strip_trailing_block_id(&joined);
        out.push_str("<p>");
        out.push_str(&render_inline(
            clean,
            note,
            vault,
            resolver,
            opts,
            depth,
            embed_stack,
            fn_state,
        ));
        if let Some(b) = bid {
            let block_dom_id = prefixed_id(opts, &format!("block-{b}"));
            out.push_str(&format!(
                " <span class=\"block-id\" id=\"{}\">^{}</span>",
                escape_html(&block_dom_id),
                escape_html(b)
            ));
        }
        out.push_str("</p>\n");
    }
}

fn table_align_attr(align: TableAlign) -> &'static str {
    match align {
        TableAlign::None => "",
        TableAlign::Left => " style=\"text-align:left\"",
        TableAlign::Center => " style=\"text-align:center\"",
        TableAlign::Right => " style=\"text-align:right\"",
    }
}

#[allow(clippy::too_many_arguments)]
fn render_inline(
    text: &str,
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
    embed_stack: &mut Vec<(String, Option<String>)>,
    fn_state: &mut FootnoteRenderState,
) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0usize;

    while i < len {
        // 0. Escaped dollar sign `\$` -> literal `$` (never starts math)
        if bytes.get(i) == Some(&b'\\') && bytes.get(i + 1) == Some(&b'$') {
            out.push('$');
            i += 2;
            continue;
        }

        // 1. Inline code `` `...` ``
        if bytes.get(i) == Some(&b'`') {
            let mut ticks = 0usize;
            let start = i;
            while bytes.get(i) == Some(&b'`') {
                ticks += 1;
                i += 1;
            }
            let content_start = i;
            let mut found = None;
            while i < len {
                if bytes.get(i) == Some(&b'`') {
                    let close_start = i;
                    let mut ct = 0usize;
                    while bytes.get(i) == Some(&b'`') {
                        ct += 1;
                        i += 1;
                    }
                    if ct == ticks {
                        found = Some(close_start);
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if let Some(close_start) = found {
                let code = text.get(content_start..close_start).unwrap_or("");
                out.push_str("<code>");
                out.push_str(&escape_html(code));
                out.push_str("</code>");
            } else {
                out.push_str(&escape_html(text.get(start..content_start).unwrap_or("")));
                i = content_start;
            }
            continue;
        }

        // 2a. Inline display math `$$...$$`
        if bytes.get(i) == Some(&b'$') && bytes.get(i + 1) == Some(&b'$') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find("$$")) {
                let math_expr = text.get(i + 2..i + 2 + rel_end).unwrap_or("").trim();
                if !math_expr.is_empty() {
                    out.push_str(&format!(
                        "<span class=\"math-block\" data-math=\"{}\">$${}$$</span>",
                        escape_html(math_expr),
                        escape_html(math_expr)
                    ));
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 2b. Inline math `$...$` (not `$$`)
        if bytes.get(i) == Some(&b'$') && bytes.get(i + 1) != Some(&b'$') {
            if let Some(end_rel) = find_closing_inline_math(text.get(i + 1..).unwrap_or("")) {
                let math_expr = text.get(i + 1..i + 1 + end_rel).unwrap_or("");
                out.push_str(&format!(
                    "<span class=\"math-inline\" data-math=\"{}\">${}$</span>",
                    escape_html(math_expr),
                    escape_html(math_expr)
                ));
                i = i + 1 + end_rel + 1;
                continue;
            }
        }

        // 3. Embed `![[...]]`
        if bytes.get(i) == Some(&b'!')
            && bytes.get(i + 1) == Some(&b'[')
            && bytes.get(i + 2) == Some(&b'[')
        {
            if let Some(rel_end) = text.get(i + 3..).and_then(|s| s.find("]]")) {
                let inner = text.get(i + 3..i + 3 + rel_end).unwrap_or("");
                out.push_str(&render_embed_html(
                    inner,
                    note,
                    vault,
                    resolver,
                    opts,
                    depth,
                    embed_stack,
                ));
                i = i + 3 + rel_end + 2;
                continue;
            }
        }

        // 4. Wikilink `[[...]]`
        if bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'[') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find("]]")) {
                let inner = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                out.push_str(&render_wikilink_html(inner, note, resolver, opts));
                i = i + 2 + rel_end + 2;
                continue;
            }
        }

        // 5a. Footnote ref `[^id]` with deterministic bi-directional anchor `fnref-*` -> `#fn-*`
        if bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'^') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find(']')) {
                let id = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                if !id.is_empty() && !id.contains(char::is_whitespace) {
                    let slug = footnote_id_slug(id);
                    let cnt = fn_state.ref_counts.entry(id.to_string()).or_insert(0);
                    *cnt += 1;
                    let raw_ref = if *cnt == 1 {
                        format!("fnref-{slug}")
                    } else {
                        format!("fnref-{slug}-{}", *cnt)
                    };
                    let ref_id = prefixed_id(opts, &raw_ref);
                    let fn_target = prefixed_id(opts, &format!("fn-{slug}"));
                    out.push_str(&format!(
                        "<sup class=\"footnote-ref\" id=\"{}\"><a href=\"#{}\">[{}]</a></sup>",
                        escape_html(&ref_id),
                        escape_html(&fn_target),
                        escape_html(id)
                    ));
                    i = i + 2 + rel_end + 1;
                    continue;
                }
            }
        }

        // 5b. Inline footnote `^[note text]`
        if bytes.get(i) == Some(&b'^') && bytes.get(i + 1) == Some(&b'[') {
            if let Some((body, end_idx)) = parse_inline_footnote_span(text, i) {
                let idx_num = fn_state.inline_footnotes.len() + 1;
                let inline_id = format!("inline-{idx_num}");
                fn_state
                    .inline_footnotes
                    .push((inline_id.clone(), body.to_string()));
                let fnref_id = prefixed_id(opts, &format!("fnref-{inline_id}"));
                let fn_id = prefixed_id(opts, &format!("fn-{inline_id}"));
                out.push_str(&format!(
                    "<sup class=\"footnote-ref\" id=\"{}\"><a href=\"#{}\">[{idx_num}]</a></sup>",
                    escape_html(&fnref_id),
                    escape_html(&fn_id)
                ));
                i = end_idx;
                continue;
            }
        }

        // 6. Markdown image `![alt](url)` or link `[label](url)`
        let is_img = bytes.get(i) == Some(&b'!') && bytes.get(i + 1) == Some(&b'[');
        let is_lnk = bytes.get(i) == Some(&b'[');
        if is_img || is_lnk {
            let bstart = if is_img { i + 1 } else { i };
            if let Some((label, dest, end_idx)) = parse_md_inline_link(text, bstart) {
                if is_img {
                    let clean_dest = dest.trim().trim_matches(|c| c == '<' || c == '>');
                    if is_safe_url(clean_dest) {
                        out.push_str(&format!(
                            "<img src=\"{}\" alt=\"{}\">",
                            escape_html(clean_dest),
                            escape_html(label)
                        ));
                    } else {
                        out.push_str(&escape_html(label));
                    }
                } else {
                    out.push_str(&render_md_link_html(label, dest, note, resolver, opts));
                }
                i = end_idx;
                continue;
            }
        }

        // 7. Bold `**...**`
        if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'*') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find("**")) {
                if rel_end > 0 {
                    let inner = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                    out.push_str("<strong>");
                    out.push_str(&render_inline(
                        inner,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</strong>");
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 8. Highlight `==...==`
        if bytes.get(i) == Some(&b'=') && bytes.get(i + 1) == Some(&b'=') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find("==")) {
                if rel_end > 0 {
                    let inner = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                    out.push_str("<mark>");
                    out.push_str(&render_inline(
                        inner,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</mark>");
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 9. Strikethrough `~~...~~`
        if bytes.get(i) == Some(&b'~') && bytes.get(i + 1) == Some(&b'~') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find("~~")) {
                if rel_end > 0 {
                    let inner = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                    out.push_str("<del>");
                    out.push_str(&render_inline(
                        inner,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</del>");
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 10. Italic `*...*`
        if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) != Some(&b' ') {
            if let Some(rel_end) = text.get(i + 1..).and_then(|s| s.find('*')) {
                if rel_end > 0 {
                    let inner = text.get(i + 1..i + 1 + rel_end).unwrap_or("");
                    out.push_str("<em>");
                    out.push_str(&render_inline(
                        inner,
                        note,
                        vault,
                        resolver,
                        opts,
                        depth,
                        embed_stack,
                        fn_state,
                    ));
                    out.push_str("</em>");
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
        }

        // 11. Inline `#tag/nested`
        if bytes.get(i) == Some(&b'#')
            && (i == 0
                || bytes
                    .get(i - 1)
                    .is_some_and(|&b| b.is_ascii_whitespace() || matches!(b, b'(' | b'[' | b',')))
        {
            let tag_start = i + 1;
            let mut j = tag_start;
            let mut has_non_hex_or_alpha = false;
            while let Some(ch) = text.get(j..).and_then(|s| s.chars().next()) {
                if ch.is_alphanumeric() || matches!(ch, '/' | '-' | '_') {
                    if ch.is_alphabetic() && !ch.is_ascii_hexdigit() || ch == '/' || ch == '_' {
                        has_non_hex_or_alpha = true;
                    }
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            let tag = text.get(tag_start..j).unwrap_or("");
            let is_hex_color = !has_non_hex_or_alpha
                && matches!(tag.len(), 3 | 6 | 8)
                && tag.chars().all(|c| c.is_ascii_hexdigit());
            let has_alpha = tag.chars().any(char::is_alphabetic);
            if !tag.is_empty() && has_alpha && !is_hex_color {
                let tag_href = if opts.tag_link_prefix == "#tag:" && opts.tag_link_suffix.is_empty()
                {
                    format!("#tag:{tag}")
                } else {
                    format!(
                        "{}{}{}",
                        opts.tag_link_prefix,
                        encode_uri_path(&tag.to_lowercase()),
                        opts.tag_link_suffix
                    )
                };
                out.push_str(&format!(
                    "<a class=\"tag\" href=\"{}\">#{}</a>",
                    escape_html(&tag_href),
                    escape_html(tag)
                ));
                i = j;
                continue;
            }
        }

        // Default: HTML-escape next UTF-8 character
        if let Some(ch) = text.get(i..).and_then(|s| s.chars().next()) {
            push_escaped_char(&mut out, ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn render_wikilink_html(
    inner: &str,
    note: &Note,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
) -> String {
    let (left, alias) = split_alias(inner);
    let (target_raw, anchor_raw) = match left.find('#') {
        Some(pos) => (left.get(..pos).unwrap_or(""), left.get(pos + 1..)),
        None => (left, None),
    };
    let target = target_raw.trim();

    let resolved = if target.is_empty() {
        Some(note.path.clone())
    } else if let Some(res) = resolver {
        res.resolve(&note.path, target)
    } else {
        note.links
            .iter()
            .find(|l| l.target == target)
            .and_then(|l| l.resolved_path.clone())
    };

    let display = alias
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if target.is_empty() {
                anchor_raw
                    .map(|a| a.trim_start_matches('^').to_string())
                    .unwrap_or_default()
            } else {
                left.trim().to_string()
            }
        });

    match resolved {
        Some(path) => {
            let (href, is_book_ref) = resolve_book_or_note_href(&path, anchor_raw, opts);
            let cls = if is_book_ref {
                "internal-link book-cross-ref"
            } else {
                "internal-link"
            };
            format!(
                "<a class=\"{cls}\" href=\"{}\" data-target=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(&path),
                escape_html(&display)
            )
        }
        None => {
            let anchor_frag = match anchor_raw {
                Some(a) if a.starts_with('^') => format!("#block-{}", encode_uri_path(&a[1..])),
                Some(a) => format!("#{}", heading_slug(a)),
                None => String::new(),
            };
            let href = format!("{}{}", format_note_href(target, opts), anchor_frag);
            format!(
                "<a class=\"internal-link is-unresolved\" href=\"{}\" data-target=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(target),
                escape_html(&display)
            )
        }
    }
}

enum EmbedAnchor<'a> {
    Full,
    Heading(&'a str),
    Block(&'a str),
}

#[allow(clippy::too_many_arguments)]
fn render_embed_html(
    inner: &str,
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
    embed_stack: &mut Vec<(String, Option<String>)>,
) -> String {
    let (left, alias) = split_alias(inner);
    let (target_raw, anchor_raw) = match left.find('#') {
        Some(pos) => (left.get(..pos).unwrap_or(""), left.get(pos + 1..)),
        None => (left, None),
    };
    let target = target_raw.trim();
    let anchor = match anchor_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) => {
            if let Some(bid) = a.strip_prefix('^') {
                let bid = bid.trim();
                if bid.is_empty() {
                    EmbedAnchor::Full
                } else {
                    EmbedAnchor::Block(bid)
                }
            } else {
                EmbedAnchor::Heading(a)
            }
        }
        None => EmbedAnchor::Full,
    };

    let resolved = if target.is_empty() && !matches!(anchor, EmbedAnchor::Full) {
        Some(note.path.clone())
    } else if let Some(res) = resolver {
        res.resolve(&note.path, target)
    } else {
        note.embeds
            .iter()
            .find(|e| e.target == target)
            .and_then(|e| e.resolved_path.clone())
    };

    let target_for_ext = resolved.as_deref().unwrap_or(target);
    if is_image_ext(target_for_ext) {
        let width_attr = alias
            .and_then(|a| a.trim().split('x').next())
            .and_then(|w| w.parse::<u32>().ok())
            .map(|w| format!(" width=\"{w}\""))
            .unwrap_or_default();
        return format!(
            "<img class=\"internal-embed\" src=\"{}{}\" alt=\"{}\"{width_attr}>",
            escape_html(&opts.asset_link_prefix),
            escape_html(&encode_uri_path(target_for_ext)),
            escape_html(alias.unwrap_or(target))
        );
    }

    if let (Some(res_path), Some(v)) = (&resolved, vault) {
        let frame_key = match anchor {
            EmbedAnchor::Full => None,
            EmbedAnchor::Heading(h) => Some(format!("h:{}", heading_slug(h))),
            EmbedAnchor::Block(b) => Some(format!("b:{}", b.to_lowercase())),
        };

        let is_cycle = match &anchor {
            EmbedAnchor::Full => embed_stack.iter().any(|(p, _)| p == res_path),
            EmbedAnchor::Heading(_) | EmbedAnchor::Block(_) => embed_stack.iter().any(|(p, k)| {
                p == res_path
                    && (k == &frame_key
                        || (k.is_none()
                            && embed_stack.len() > 1
                            && embed_stack.first().map(|f| f.0.as_str())
                                != Some(res_path.as_str())))
            }),
        };

        let data_target = match anchor {
            EmbedAnchor::Full => res_path.clone(),
            EmbedAnchor::Heading(h) => format!("{res_path}#{h}"),
            EmbedAnchor::Block(b) => format!("{res_path}#^{b}"),
        };

        if is_cycle {
            let mut chain: Vec<&str> = embed_stack.iter().map(|(p, _)| p.as_str()).collect();
            chain.push(res_path.as_str());
            let chain_display = chain.join(" → ");
            return format!(
                "<div class=\"internal-embed embed-cycle\" data-target=\"{}\" data-cycle=\"true\">Circular embed detected: {}</div>",
                escape_html(&data_target),
                escape_html(&chain_display)
            );
        }

        if let Some(canvas_doc) = v.canvases.get(res_path) {
            return format!(
                "<div class=\"internal-embed canvas-embed\" data-target=\"{}\"><div class=\"embed-title\">{}</div><div class=\"embed-body canvas-svg-wrap\">{}</div></div>",
                escape_html(&data_target),
                escape_html(alias.unwrap_or(res_path)),
                crate::canvas::render_canvas_to_svg(canvas_doc)
            );
        }

        if let Some(base_doc) = v.bases.get(res_path) {
            let requested_view = match anchor {
                EmbedAnchor::Heading(h) => Some(h),
                _ => None,
            };
            return match crate::bases::evaluate_base_view(
                base_doc,
                requested_view,
                &v.notes,
                &v.graph,
            ) {
                Ok(res) => format!(
                    "<div class=\"internal-embed base-embed\" data-target=\"{}\">{}</div>",
                    escape_html(&data_target),
                    render_base_view_to_html(&res, opts)
                ),
                Err(err) => format!(
                    "<div class=\"internal-embed base-embed base-error\" data-target=\"{}\">Base error: {}</div>",
                    escape_html(&data_target),
                    escape_html(&err.to_string())
                ),
            };
        }

        if depth < opts.max_embed_depth {
            if let Some(target_note) = v.notes.get(res_path) {
                if matches!(anchor, EmbedAnchor::Full)
                    && crate::diagrams::is_excalidraw_note(target_note)
                {
                    if let Ok(doc) = crate::diagrams::parse_excalidraw_from_markdown(
                        &target_note.path,
                        &target_note.content,
                    ) {
                        return format!(
                            "<div class=\"internal-embed excalidraw-embed\" data-target=\"{}\" data-diagram=\"excalidraw\"><div class=\"embed-title\">{}</div><div class=\"embed-body excalidraw-svg-wrap\">{}</div></div>",
                            escape_html(&data_target),
                            escape_html(alias.unwrap_or(res_path)),
                            crate::diagrams::render_excalidraw_to_svg(&doc)
                        );
                    }
                }

                let mut child_opts = opts.clone();
                child_opts.include_frontmatter = false;

                embed_stack.push((res_path.clone(), frame_key));
                let rendered_fragment = match anchor {
                    EmbedAnchor::Full => Some((
                        "internal-embed note-embed",
                        String::new(),
                        render_note_inner(
                            target_note,
                            vault,
                            resolver,
                            &child_opts,
                            depth + 1,
                            embed_stack,
                        ),
                        String::new(),
                    )),
                    EmbedAnchor::Heading(h) => {
                        let stripped = strip_obsidian_comments(&target_note.content);
                        let lines: Vec<&str> = stripped.lines().collect();
                        let (_, body_start) = parse_frontmatter(&lines);
                        let body_lines = lines.get(body_start..).unwrap_or(&[]);
                        extract_heading_section_lines(body_lines, h).map(|slice| {
                            let mut html = String::new();
                            let mut child_fn = FootnoteRenderState::default();
                            render_blocks(
                                slice,
                                target_note,
                                vault,
                                resolver,
                                &child_opts,
                                depth + 1,
                                embed_stack,
                                &mut child_fn,
                                &mut html,
                            );
                            let slug = heading_slug(h);
                            (
                                "internal-embed note-embed heading-embed",
                                format!("#{slug}"),
                                html,
                                format!(" data-heading=\"{}\"", escape_html(&slug)),
                            )
                        })
                    }
                    EmbedAnchor::Block(bid) => {
                        let stripped = strip_obsidian_comments(&target_note.content);
                        let lines: Vec<&str> = stripped.lines().collect();
                        let (_, body_start) = parse_frontmatter(&lines);
                        let body_lines = lines.get(body_start..).unwrap_or(&[]);
                        extract_block_lines(body_lines, bid).map(|slice| {
                            let mut html = String::new();
                            let mut child_fn = FootnoteRenderState::default();
                            render_blocks(
                                slice,
                                target_note,
                                vault,
                                resolver,
                                &child_opts,
                                depth + 1,
                                embed_stack,
                                &mut child_fn,
                                &mut html,
                            );
                            (
                                "internal-embed note-embed block-embed",
                                format!("#block-{}", encode_uri_path(bid)),
                                html,
                                format!(" data-block=\"{}\"", escape_html(bid)),
                            )
                        })
                    }
                };
                embed_stack.pop();

                if let Some((classes, frag, inner_html, extra_attr)) = rendered_fragment {
                    let href = if opts.note_anchor_map.is_some() {
                        let (resolved_href, _) =
                            resolve_book_or_note_href(res_path, anchor_raw, opts);
                        resolved_href
                    } else {
                        format!("{}{}", format_note_href(res_path, opts), frag)
                    };
                    let default_title = match anchor {
                        EmbedAnchor::Full => target_note.name.clone(),
                        EmbedAnchor::Heading(h) => format!("{} > {}", target_note.name, h),
                        EmbedAnchor::Block(b) => format!("{} > ^{}", target_note.name, b),
                    };
                    let title = alias
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&default_title);
                    return format!(
                        "<div class=\"{classes}\" data-target=\"{}\"{extra_attr}><div class=\"embed-title\"><a class=\"internal-link\" href=\"{}\">{}</a></div><div class=\"embed-body\">{}</div></div>",
                        escape_html(&data_target),
                        escape_html(&href),
                        escape_html(title),
                        inner_html
                    );
                } else {
                    return format!(
                        "<div class=\"internal-embed is-unresolved\" data-target=\"{}\">{}</div>",
                        escape_html(&data_target),
                        escape_html(alias.unwrap_or(&data_target))
                    );
                }
            }
        }
        let href = format_note_href(res_path, opts);
        return format!(
            "<div class=\"internal-embed\" data-target=\"{}\"><a class=\"internal-link\" href=\"{}\">{}</a></div>",
            escape_html(&data_target),
            escape_html(&href),
            escape_html(alias.unwrap_or(res_path))
        );
    }

    format!(
        "<div class=\"internal-embed is-unresolved\" data-target=\"{}\">{}</div>",
        escape_html(left.trim()),
        escape_html(alias.unwrap_or(left.trim()))
    )
}

/// Extract exact lines belonging to a heading section (from the matching heading through all nested
/// subheadings until the next heading of equal or higher level), ignoring headings inside fences.
pub(crate) fn extract_heading_section_lines<'a>(
    body_lines: &'a [&'a str],
    heading_query: &str,
) -> Option<&'a [&'a str]> {
    let target_lower = heading_query.trim().to_lowercase();
    let target_slug = heading_slug(heading_query);
    if target_lower.is_empty() && target_slug.is_empty() {
        return None;
    }

    let mut fence: Option<(char, usize)> = None;
    let mut start_idx: Option<usize> = None;
    let mut start_level: u8 = 0;

    for (i, &raw) in body_lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some((fc, fl)) = fence {
            if is_closing_fence(trimmed, fc, fl) {
                fence = None;
            }
            continue;
        }
        if let Some((fc, fl, _)) = parse_opening_fence(trimmed) {
            fence = Some((fc, fl));
            continue;
        }

        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            let (clean_text, _) = strip_trailing_block_id(heading_text);
            if let Some(s) = start_idx {
                if level <= start_level {
                    return body_lines.get(s..i);
                }
            } else if clean_text.to_lowercase() == target_lower
                || (!target_slug.is_empty() && heading_slug(clean_text) == target_slug)
            {
                start_idx = Some(i);
                start_level = level;
            }
        }
    }

    start_idx.and_then(|s| body_lines.get(s..))
}

/// Extract exact lines belonging to a block tagged with `^block-id` (either trailing on a paragraph,
/// heading, list item, or blockquote, OR standalone immediately following a block such as a table,
/// callout, fenced code block, list, or paragraph).
pub(crate) fn extract_block_lines<'a>(
    body_lines: &'a [&'a str],
    block_id: &str,
) -> Option<&'a [&'a str]> {
    let needle = block_id.trim();
    if needle.is_empty() {
        return None;
    }

    let mut fence: Option<(char, usize)> = None;
    for (i, &raw) in body_lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some((fc, fl)) = fence {
            if is_closing_fence(trimmed, fc, fl) {
                fence = None;
            }
            continue;
        }
        if let Some((fc, fl, _)) = parse_opening_fence(trimmed) {
            fence = Some((fc, fl));
            continue;
        }

        // Case 1: Standalone `^block-id` attached to immediately preceding block
        if let Some(id) = parse_standalone_block_id(trimmed) {
            if id.eq_ignore_ascii_case(needle) {
                if i == 0 {
                    return body_lines.get(0..=0);
                }
                // Walk back over at most one blank line to reach preceding block
                let mut end = i - 1;
                if body_lines.get(end).is_some_and(|l| l.trim().is_empty()) {
                    if end == 0 {
                        return body_lines.get(i..=i);
                    }
                    end -= 1;
                }
                let prev_trimmed = body_lines.get(end).copied().unwrap_or("").trim();
                if prev_trimmed.is_empty() {
                    return body_lines.get(i..=i);
                }
                let start = find_preceding_block_start(body_lines, end);
                return body_lines.get(start..=end);
            }
            continue;
        }

        // Case 2: Trailing ` ^block-id` on a line
        let (_, bid_opt) = strip_trailing_block_id(trimmed);
        if bid_opt.is_some_and(|id| id.eq_ignore_ascii_case(needle)) {
            if parse_heading_line(trimmed).is_some() {
                return body_lines.get(i..=i);
            }
            if is_unordered_list_item(trimmed) || is_ordered_list_item(trimmed) {
                let mut end = i;
                while let Some(&next) = body_lines.get(end + 1) {
                    if next.starts_with("  ") || next.starts_with('\t') {
                        end += 1;
                    } else {
                        break;
                    }
                }
                return body_lines.get(i..=end);
            }
            if trimmed.starts_with('>') {
                let mut start = i;
                while start > 0
                    && body_lines
                        .get(start - 1)
                        .is_some_and(|l| l.trim_start().starts_with('>'))
                {
                    start -= 1;
                }
                let mut end = i;
                while body_lines
                    .get(end + 1)
                    .is_some_and(|l| l.trim_start().starts_with('>'))
                {
                    end += 1;
                }
                return body_lines.get(start..=end);
            }
            // Paragraph: expand upward and downward across contiguous paragraph lines
            let mut start = i;
            while start > 0 {
                let prev = body_lines.get(start - 1).copied().unwrap_or("").trim();
                if is_paragraph_boundary(prev) {
                    break;
                }
                start -= 1;
            }
            let mut end = i;
            while let Some(&next) = body_lines.get(end + 1) {
                if is_paragraph_boundary(next.trim()) {
                    break;
                }
                end += 1;
            }
            return body_lines.get(start..=end);
        }
    }

    None
}

fn find_preceding_block_start(body_lines: &[&str], end: usize) -> usize {
    let last = body_lines.get(end).copied().unwrap_or("").trim();
    // Fenced code block ending at `end`
    if let Some((fc, fl, _)) = parse_opening_fence(last) {
        if last.chars().all(|c| c == fc) {
            let mut cur = end;
            while cur > 0 {
                cur -= 1;
                let t = body_lines.get(cur).copied().unwrap_or("").trim();
                if let Some((oc, ol, _)) = parse_opening_fence(t) {
                    if oc == fc && ol <= fl {
                        return cur;
                    }
                }
            }
            return 0;
        }
    }
    // Blockquote / callout
    if last.starts_with('>') {
        let mut cur = end;
        while cur > 0
            && body_lines
                .get(cur - 1)
                .is_some_and(|l| l.trim_start().starts_with('>'))
        {
            cur -= 1;
        }
        return cur;
    }
    // Table
    if last.contains('|') {
        let mut cur = end;
        while cur > 0 {
            let prev = body_lines.get(cur - 1).copied().unwrap_or("").trim();
            if prev.is_empty() || !prev.contains('|') {
                break;
            }
            cur -= 1;
        }
        return cur;
    }
    // List
    if is_unordered_list_item(last) || is_ordered_list_item(last) {
        let mut cur = end;
        while cur > 0 {
            let prev = body_lines.get(cur - 1).copied().unwrap_or("").trim();
            if is_unordered_list_item(prev) || is_ordered_list_item(prev) {
                cur -= 1;
            } else {
                break;
            }
        }
        return cur;
    }
    // Paragraph
    let mut cur = end;
    while cur > 0 {
        let prev = body_lines.get(cur - 1).copied().unwrap_or("").trim();
        if is_paragraph_boundary(prev) {
            break;
        }
        cur -= 1;
    }
    cur
}

fn is_paragraph_boundary(trimmed: &str) -> bool {
    trimmed.is_empty()
        || parse_opening_fence(trimmed).is_some()
        || parse_heading_line(trimmed).is_some()
        || is_horizontal_rule(trimmed)
        || trimmed.starts_with('>')
        || trimmed.starts_with("$$")
        || is_unordered_list_item(trimmed)
        || is_ordered_list_item(trimmed)
        || parse_standalone_block_id(trimmed).is_some()
}

fn render_md_link_html(
    label: &str,
    dest: &str,
    note: &Note,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
) -> String {
    let trimmed = dest.trim().trim_matches(|c| c == '<' || c == '>');
    let lower = trimmed.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return format!(
            "<a class=\"external-link\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>",
            escape_html(trimmed),
            escape_html(label)
        );
    }
    if !is_safe_url(trimmed) {
        return escape_html(label);
    }

    let (raw_path, anchor) = match trimmed.find('#') {
        Some(pos) => (trimmed.get(..pos).unwrap_or(""), trimmed.get(pos + 1..)),
        None => (trimmed, None),
    };
    let resolved = if raw_path.is_empty() {
        Some(note.path.clone())
    } else if let Some(res) = resolver {
        res.resolve(&note.path, &raw_path.replace("%20", " "))
    } else {
        None
    };

    match resolved {
        Some(path) => {
            let (href, is_book_ref) = resolve_book_or_note_href(&path, anchor, opts);
            let cls = if is_book_ref {
                "internal-link book-cross-ref"
            } else {
                "internal-link"
            };
            format!(
                "<a class=\"{cls}\" href=\"{}\" data-target=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(&path),
                escape_html(label)
            )
        }
        None => {
            let frag = match anchor {
                Some(a) if a.starts_with('^') => format!("#block-{}", encode_uri_path(&a[1..])),
                Some(a) => format!("#{}", heading_slug(a)),
                None => String::new(),
            };
            let href = format!("{}{}", format_note_href(raw_path, opts), frag);
            format!(
                "<a class=\"internal-link is-unresolved\" href=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(label)
            )
        }
    }
}

fn split_alias(inner: &str) -> (&str, Option<&str>) {
    let bytes = inner.as_bytes();
    for i in 0..bytes.len() {
        if bytes.get(i) == Some(&b'|') {
            if i > 0 && bytes.get(i - 1) == Some(&b'\\') {
                return (
                    inner.get(..i - 1).unwrap_or(""),
                    Some(inner.get(i + 1..).unwrap_or("")),
                );
            }
            return (
                inner.get(..i).unwrap_or(""),
                Some(inner.get(i + 1..).unwrap_or("")),
            );
        }
    }
    (inner, None)
}

fn find_closing_inline_math(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    if bytes.is_empty() || matches!(bytes.first(), Some(&b' ') | Some(&b'\t')) {
        return None;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'\\') {
            i += 2;
            continue;
        }
        if bytes.get(i) == Some(&b'$') {
            let prev_ok = i > 0 && !matches!(bytes.get(i - 1), Some(&b' ') | Some(&b'\t'));
            let next_not_digit = !bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
            if prev_ok && next_not_digit {
                return Some(i);
            }
            return None;
        }
        i += 1;
    }
    None
}

fn parse_inline_footnote_span(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'^') || bytes.get(start + 1) != Some(&b'[') {
        return None;
    }
    let mut j = start + 2;
    let mut depth = 1usize;
    while j < bytes.len() {
        match bytes.get(j) {
            Some(&b'\\') => {
                j += 2;
                continue;
            }
            Some(&b'[') => depth += 1,
            Some(&b']') => {
                depth -= 1;
                if depth == 0 {
                    let body = text.get(start + 2..j)?.trim();
                    if body.is_empty() {
                        return None;
                    }
                    return Some((body, j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn parse_md_inline_link(text: &str, bracket_start: usize) -> Option<(&str, &str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(bracket_start) != Some(&b'[') {
        return None;
    }
    let mut i = bracket_start + 1;
    while i < bytes.len() && bytes.get(i) != Some(&b']') {
        if bytes.get(i) == Some(&b'\\') {
            i += 2;
            continue;
        }
        i += 1;
    }
    if bytes.get(i) != Some(&b']') || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = text.get(bracket_start + 1..i)?;
    let dstart = i + 2;
    let mut j = dstart;
    let mut depth = 1usize;
    while j < bytes.len() {
        match bytes.get(j) {
            Some(&b'\\') => {
                j += 2;
                continue;
            }
            Some(&b'(') => depth += 1,
            Some(&b')') => {
                depth -= 1;
                if depth == 0 {
                    let dest = text.get(dstart..j)?;
                    return Some((label, dest, j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Check whether a URL is safe for `href`/`src` attributes (strictly blocking `javascript:`,
/// `vbscript:`, `data:`, `file:`, `blob:`, control-char/whitespace obfuscation, and entity-encoded schemes).
pub fn is_safe_url(url: &str) -> bool {
    let decoded = decode_basic_html_entities(url);
    let mut cleaned = String::with_capacity(decoded.len());
    for ch in decoded.chars() {
        let code = ch as u32;
        if code <= 0x20 || code == 0x7f {
            continue;
        }
        for lc in ch.to_lowercase() {
            cleaned.push(lc);
        }
    }

    if cleaned.starts_with("javascript:")
        || cleaned.starts_with("vbscript:")
        || cleaned.starts_with("data:")
        || cleaned.starts_with("file:")
        || cleaned.starts_with("blob:")
    {
        return false;
    }

    // If a scheme colon appears before any path/query/fragment delimiter, only allow safe schemes
    if let Some(colon_pos) = cleaned.find(':') {
        let first_delim = cleaned.find(['/', '?', '#']).unwrap_or(cleaned.len());
        if colon_pos < first_delim {
            let scheme = cleaned.get(..colon_pos).unwrap_or("");
            return matches!(scheme, "http" | "https" | "mailto" | "tel" | "obsidian");
        }
    }

    true
}

fn decode_basic_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after_amp = rest.get(amp + 1..).unwrap_or("");
        if let Some(semi) = after_amp.find(';').filter(|&p| p <= 12) {
            let entity = after_amp.get(..semi).unwrap_or("");
            if let Some(decoded_ch) = decode_entity_token(entity) {
                out.push(decoded_ch);
                rest = after_amp.get(semi + 1..).unwrap_or("");
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_entity_token(entity: &str) -> Option<char> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code);
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code);
    }
    match entity.to_ascii_lowercase().as_str() {
        "colon" => Some(':'),
        "tab" => Some('\t'),
        "newline" => Some('\n'),
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}

/// Defense-in-depth HTML XSS sanitizer: strips dangerous tags (`<script>`, `<iframe>`, `<object>`,
/// `<embed>`, `<applet>`, `<style>`, `<form>`, `<base>`, `<meta>`, `<link>`), strips all inline
/// `on*=` event handlers & `srcdoc`, and neutralizes unsafe `href`/`src`/`data`/`action` URLs.
pub fn sanitize_html(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut drop_until_tag: Option<&'static str> = None;

    while i < len {
        if bytes.get(i) != Some(&b'<') {
            if drop_until_tag.is_none() {
                if let Some(ch) = html.get(i..).and_then(|s| s.chars().next()) {
                    out.push(ch);
                    i += ch.len_utf8();
                    continue;
                }
            } else {
                i += 1;
                continue;
            }
            break;
        }

        // Find end of tag `>` respecting quoted attribute values
        let tag_start = i;
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < len {
            let b = bytes.get(j).copied().unwrap_or(0);
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }

        if j >= len {
            // Unclosed `<...`: escape safely if not inside dropped block
            if drop_until_tag.is_none() {
                out.push_str(&escape_html(html.get(tag_start..).unwrap_or("")));
            }
            break;
        }

        let tag_inner = html.get(tag_start + 1..j).unwrap_or("").trim();
        let next_i = j + 1;

        // Strip HTML comments `<!-- ... -->`
        if tag_inner.starts_with("!--") {
            i = next_i;
            continue;
        }

        let is_closing = tag_inner.starts_with('/');
        let after_slash = if is_closing {
            tag_inner.get(1..).unwrap_or("").trim_start()
        } else {
            tag_inner
        };

        let name_end = after_slash
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(after_slash.len());
        let tag_name = after_slash
            .get(..name_end)
            .unwrap_or("")
            .to_ascii_lowercase();

        if let Some(active_drop) = drop_until_tag {
            if is_closing && tag_name == active_drop {
                drop_until_tag = None;
            }
            i = next_i;
            continue;
        }

        if let Some(block_name) = dangerous_container_tag(&tag_name) {
            if !is_closing && !tag_inner.ends_with('/') {
                drop_until_tag = Some(block_name);
            }
            i = next_i;
            continue;
        }

        if is_dangerous_void_tag(&tag_name) || tag_name.is_empty() {
            i = next_i;
            continue;
        }

        if is_closing {
            out.push_str("</");
            out.push_str(&tag_name);
            out.push('>');
            i = next_i;
            continue;
        }

        // Rebuild opening tag with sanitized attributes
        let rest_attrs = after_slash.get(name_end..).unwrap_or("");
        let self_closing = rest_attrs.trim_end().ends_with('/');
        let attr_src = if self_closing {
            rest_attrs.trim_end().trim_end_matches('/').trim()
        } else {
            rest_attrs.trim()
        };

        out.push('<');
        out.push_str(&tag_name);
        append_sanitized_attributes(attr_src, &mut out);
        if self_closing {
            out.push_str(" /");
        }
        out.push('>');
        i = next_i;
    }

    out
}

fn dangerous_container_tag(name: &str) -> Option<&'static str> {
    match name {
        "script" => Some("script"),
        "iframe" => Some("iframe"),
        "object" => Some("object"),
        "applet" => Some("applet"),
        "style" => Some("style"),
        "noscript" => Some("noscript"),
        "template" => Some("template"),
        "foreignobject" => Some("foreignobject"),
        _ => None,
    }
}

fn is_dangerous_void_tag(name: &str) -> bool {
    matches!(
        name,
        "embed" | "base" | "meta" | "link" | "form" | "frame" | "frameset"
    )
}

fn append_sanitized_attributes(src: &str, out: &mut String) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        while i < len && bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if i >= len {
            break;
        }
        let name_start = i;
        while i < len
            && !bytes.get(i).is_some_and(u8::is_ascii_whitespace)
            && bytes.get(i) != Some(&b'=')
            && bytes.get(i) != Some(&b'/')
        {
            i += 1;
        }
        let attr_name = src.get(name_start..i).unwrap_or("");
        if attr_name.is_empty() {
            i += 1;
            continue;
        }
        let attr_lower = attr_name.to_ascii_lowercase();

        while i < len && bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }

        let attr_val: Option<String> = if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < len && bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            if i >= len {
                Some(String::new())
            } else if bytes.get(i) == Some(&b'"') || bytes.get(i) == Some(&b'\'') {
                let q = bytes.get(i).copied().unwrap_or(b'"');
                i += 1;
                let vstart = i;
                while i < len && bytes.get(i) != Some(&q) {
                    i += 1;
                }
                let val = src.get(vstart..i).unwrap_or("").to_string();
                if i < len {
                    i += 1;
                }
                Some(val)
            } else {
                let vstart = i;
                while i < len && !bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                    i += 1;
                }
                Some(src.get(vstart..i).unwrap_or("").to_string())
            }
        } else {
            None
        };

        // Drop all inline event handlers (`on*=`) and dangerous attributes
        if attr_lower.starts_with("on")
            || matches!(
                attr_lower.as_str(),
                "srcdoc" | "formaction" | "dynsrc" | "lowsrc"
            )
        {
            continue;
        }

        // Validate URL-bearing attributes strictly
        if matches!(
            attr_lower.as_str(),
            "href" | "src" | "xlink:href" | "action" | "poster" | "data" | "cite" | "background"
        ) {
            if let Some(ref val) = attr_val {
                if !is_safe_url(val) {
                    continue;
                }
            } else {
                continue;
            }
        }

        // Keep only clean attribute names
        if !attr_lower
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
        {
            continue;
        }

        let canonical_attr = match attr_lower.as_str() {
            "viewbox" => "viewBox",
            "markerwidth" => "markerWidth",
            "markerheight" => "markerHeight",
            "refx" => "refX",
            "refy" => "refY",
            "preserveaspectratio" => "preserveAspectRatio",
            other => other,
        };
        out.push(' ');
        out.push_str(canonical_attr);
        if let Some(val) = attr_val {
            out.push_str("=\"");
            // Preserve already-escaped entities cleanly by avoiding double-escaping `&` inside valid attribute values,
            // while ensuring quotes and angle brackets are always escaped
            for ch in val.chars() {
                match ch {
                    '"' => out.push_str("&quot;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    other => out.push(other),
                }
            }
            out.push('"');
        }
    }
}

fn is_image_ext(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".svg")
        || lower.ends_with(".webp")
}

fn parse_opening_fence(trimmed: &str) -> Option<(char, usize, String)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed.get(count..)?.trim();
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = rest.split_whitespace().next().unwrap_or("").to_string();
    Some((first, count, lang))
}

fn is_closing_fence(trimmed: &str, fchar: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fchar).count();
    count >= min_len && trimmed.get(count..).is_some_and(|r| r.trim().is_empty())
}

fn parse_heading_line(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    Some((hashes as u8, text))
}

fn parse_callout_header(line: &str) -> Option<(String, Option<char>, &str)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("[!")?;
    let end_bracket = rest.find(']')?;
    let ctype = rest.get(..end_bracket)?.trim().to_lowercase();
    if ctype.is_empty()
        || !ctype
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let after = rest.get(end_bracket + 1..)?;
    let (fold, title) = if let Some(r) = after.strip_prefix('-') {
        if r.is_empty() || r.starts_with(char::is_whitespace) {
            (Some('-'), r.trim())
        } else {
            (None, after.trim())
        }
    } else if let Some(r) = after.strip_prefix('+') {
        if r.is_empty() || r.starts_with(char::is_whitespace) {
            (Some('+'), r.trim())
        } else {
            (None, after.trim())
        }
    } else {
        (None, after.trim())
    };
    Some((ctype, fold, title))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let clean: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    clean.len() >= 3
        && (clean.chars().all(|c| c == '-')
            || clean.chars().all(|c| c == '*')
            || clean.chars().all(|c| c == '_'))
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return false;
    }
    t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn split_table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim().trim_matches('|');
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            if let Some(p) = chars.next() {
                cur.push(p);
            }
        } else if c == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_unordered_list_item(trimmed: &str) -> bool {
    strip_unordered_marker(trimmed).is_some()
}

fn strip_unordered_marker(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
}

fn parse_task_checkbox(rest: &str) -> Option<(char, &str)> {
    let bytes = rest.as_bytes();
    if bytes.first() == Some(&b'[') && bytes.get(2) == Some(&b']') {
        let ch = rest.chars().nth(1)?;
        let after = rest.get(3..)?.strip_prefix(' ')?;
        return Some((ch, after));
    }
    None
}

fn is_ordered_list_item(trimmed: &str) -> bool {
    strip_ordered_marker(trimmed).is_some()
}

fn strip_ordered_marker(trimmed: &str) -> Option<&str> {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let after = trimmed.get(digits..)?;
    after
        .strip_prefix(". ")
        .or_else(|| after.strip_prefix(") "))
}

fn strip_trailing_block_id(text: &str) -> (&str, Option<&str>) {
    let trimmed = text.trim_end();
    if let Some((before, after)) = trimmed.rsplit_once(" ^") {
        if !after.is_empty()
            && after
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return (before.trim_end(), Some(after));
        }
    }
    (trimmed, None)
}

fn parse_standalone_block_id(trimmed: &str) -> Option<&str> {
    let id = trimmed.strip_prefix('^')?;
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Some(id)
    } else {
        None
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Escape HTML special characters (`&`, `<`, `>`, `"`, `'`).
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        push_escaped_char(&mut out, ch);
    }
    out
}

fn push_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        '\'' => out.push_str("&#39;"),
        other => out.push(other),
    }
}

fn encode_uri_path(path: &str) -> String {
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
