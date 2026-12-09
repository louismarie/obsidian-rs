use crate::dataview::DataviewResult;
use crate::graph::LinkResolver;
use crate::parser::{heading_slug, Note, TaskStatus};
use crate::yaml::parse_frontmatter;
use crate::VaultIndex;
use std::collections::BTreeSet;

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
            max_embed_depth: 2,
        }
    }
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

/// Render a parsed `Note` into safe, HTML-escaped Obsidian Flavored Markdown HTML.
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
        LinkResolver::new(&v.notes, &attachments)
    });
    render_note_inner(note, vault, resolver.as_ref(), opts, 0)
}

/// Render a `DataviewResult` into clean HTML (`<table>`, `<ul>`, or task list).
pub fn render_dataview_to_html(result: &DataviewResult, note_link_prefix: &str) -> String {
    let opts = RenderOptions {
        note_link_prefix: note_link_prefix.to_string(),
        ..RenderOptions::default()
    };
    render_dataview_to_html_with_opts(result, &opts)
}

/// Render a `DataviewResult` into clean HTML using full `RenderOptions` (supporting static `.html` links).
pub fn render_dataview_to_html_with_opts(result: &DataviewResult, opts: &RenderOptions) -> String {
    match result {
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
    }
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
    let href = format_note_href(target, opts);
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

    let lines: Vec<&str> = note.content.lines().collect();
    let (_, body_start) = parse_frontmatter(&lines);
    let body_lines = lines.get(body_start..).unwrap_or(&[]);

    render_blocks(body_lines, note, vault, resolver, opts, depth, &mut out);

    if !note.footnote_defs.is_empty() {
        out.push_str("<section class=\"footnotes\"><hr><ol>");
        for fdef in &note.footnote_defs {
            out.push_str(&format!(
                "<li id=\"fn-{}\">{}</li>",
                escape_html(&fdef.id),
                render_inline(&fdef.text, note, vault, resolver, opts, depth)
            ));
        }
        out.push_str("</ol></section>\n");
    }

    out
}

fn render_blocks(
    lines: &[&str],
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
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
            let slug = heading_slug(clean.0);
            out.push_str(&format!(
                "<h{level} id=\"{}\">{}",
                escape_html(&slug),
                render_inline(clean.0, note, vault, resolver, opts, depth)
            ));
            if let Some(bid) = clean.1 {
                out.push_str(&format!(
                    " <span class=\"block-id\" id=\"block-{}\">^{}</span>",
                    escape_html(bid),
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

        // Callouts & Blockquotes (`> ...`)
        if trimmed.starts_with('>') {
            let mut quote_lines: Vec<&str> = Vec::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("");
                let ct = cur.trim_start();
                if let Some(rest) = ct.strip_prefix('>') {
                    let body_line = rest.strip_prefix(' ').unwrap_or(rest);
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
                        &mut inner_html,
                    );
                    let title_html = if title.is_empty() {
                        capitalize(&ctype)
                    } else {
                        render_inline(title, note, vault, resolver, opts, depth)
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
            render_blocks(&quote_lines, note, vault, resolver, opts, depth, out);
            out.push_str("</blockquote>\n");
            continue;
        }

        // GFM Tables (`| a | b |` followed by `| --- | --- |`)
        if trimmed.contains('|')
            && i + 1 < n
            && is_table_separator(lines.get(i + 1).copied().unwrap_or(""))
        {
            let headers = split_table_cells(trimmed);
            i += 2; // skip header and separator
            out.push_str("<table><thead><tr>");
            for h in &headers {
                out.push_str("<th>");
                out.push_str(&render_inline(h, note, vault, resolver, opts, depth));
                out.push_str("</th>");
            }
            out.push_str("</tr></thead><tbody>");
            while i < n {
                let row_line = lines.get(i).copied().unwrap_or("").trim();
                if row_line.is_empty() || !row_line.contains('|') {
                    break;
                }
                let cells = split_table_cells(row_line);
                out.push_str("<tr>");
                for cell in &cells {
                    out.push_str("<td>");
                    out.push_str(&render_inline(cell, note, vault, resolver, opts, depth));
                    out.push_str("</td>");
                }
                out.push_str("</tr>");
                i += 1;
            }
            out.push_str("</tbody></table>\n");
            continue;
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
                            render_inline(body_clean, note, vault, resolver, opts, depth)
                        ));
                        if let Some(b) = bid {
                            items_html.push_str(&format!(
                                " <span class=\"block-id\" id=\"block-{}\">^{}</span>",
                                escape_html(b),
                                escape_html(b)
                            ));
                        }
                        items_html.push_str("</li>");
                    } else {
                        items_html.push_str("<li>");
                        items_html
                            .push_str(&render_inline(rest, note, vault, resolver, opts, depth));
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
                    out.push_str(&render_inline(rest, note, vault, resolver, opts, depth));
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
            out.push_str(&format!(
                "<span class=\"block-id\" id=\"block-{}\">^{}</span>\n",
                escape_html(bid),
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
        out.push_str(&render_inline(clean, note, vault, resolver, opts, depth));
        if let Some(b) = bid {
            out.push_str(&format!(
                " <span class=\"block-id\" id=\"block-{}\">^{}</span>",
                escape_html(b),
                escape_html(b)
            ));
        }
        out.push_str("</p>\n");
    }
}

fn render_inline(
    text: &str,
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0usize;

    while i < len {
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

        // 2. Inline math `$...$` (not `$$`)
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
                    inner, note, vault, resolver, opts, depth,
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

        // 5. Footnote ref `[^id]`
        if bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'^') {
            if let Some(rel_end) = text.get(i + 2..).and_then(|s| s.find(']')) {
                let id = text.get(i + 2..i + 2 + rel_end).unwrap_or("");
                if !id.is_empty() && !id.contains(char::is_whitespace) {
                    out.push_str(&format!(
                        "<sup class=\"footnote-ref\"><a href=\"#fn-{}\">[{}]</a></sup>",
                        escape_html(id),
                        escape_html(id)
                    ));
                    i = i + 2 + rel_end + 1;
                    continue;
                }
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
                    out.push_str(&render_inline(inner, note, vault, resolver, opts, depth));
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
                    out.push_str(&render_inline(inner, note, vault, resolver, opts, depth));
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
                    out.push_str(&render_inline(inner, note, vault, resolver, opts, depth));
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
                    out.push_str(&render_inline(inner, note, vault, resolver, opts, depth));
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

    let anchor_frag = match anchor_raw {
        Some(a) if a.starts_with('^') => format!("#block-{}", encode_uri_path(&a[1..])),
        Some(a) => format!("#{}", heading_slug(a)),
        None => String::new(),
    };

    match resolved {
        Some(path) => {
            let href = format!("{}{}", format_note_href(&path, opts), anchor_frag);
            format!(
                "<a class=\"internal-link\" href=\"{}\" data-target=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(&path),
                escape_html(&display)
            )
        }
        None => {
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

fn render_embed_html(
    inner: &str,
    note: &Note,
    vault: Option<&VaultIndex>,
    resolver: Option<&LinkResolver>,
    opts: &RenderOptions,
    depth: usize,
) -> String {
    let (left, alias) = split_alias(inner);
    let (target_raw, _anchor) = match left.find('#') {
        Some(pos) => (left.get(..pos).unwrap_or(""), left.get(pos + 1..)),
        None => (left, None),
    };
    let target = target_raw.trim();

    let resolved = if let Some(res) = resolver {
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
        if depth < opts.max_embed_depth {
            if let Some(target_note) = v.notes.get(res_path) {
                let mut child_opts = opts.clone();
                child_opts.include_frontmatter = false;
                let inner_html =
                    render_note_inner(target_note, vault, resolver, &child_opts, depth + 1);
                let href = format_note_href(res_path, opts);
                return format!(
                    "<div class=\"internal-embed note-embed\" data-target=\"{}\"><div class=\"embed-title\"><a class=\"internal-link\" href=\"{}\">{}</a></div><div class=\"embed-body\">{}</div></div>",
                    escape_html(res_path),
                    escape_html(&href),
                    escape_html(alias.unwrap_or(&target_note.name)),
                    inner_html
                );
            }
        }
        let href = format_note_href(res_path, opts);
        return format!(
            "<div class=\"internal-embed\" data-target=\"{}\"><a class=\"internal-link\" href=\"{}\">{}</a></div>",
            escape_html(res_path),
            escape_html(&href),
            escape_html(alias.unwrap_or(res_path))
        );
    }

    format!(
        "<div class=\"internal-embed is-unresolved\" data-target=\"{}\">{}</div>",
        escape_html(target),
        escape_html(alias.unwrap_or(target))
    )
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

    let frag = match anchor {
        Some(a) if a.starts_with('^') => format!("#block-{}", encode_uri_path(&a[1..])),
        Some(a) => format!("#{}", heading_slug(a)),
        None => String::new(),
    };

    match resolved {
        Some(path) => {
            let href = format!("{}{}", format_note_href(&path, opts), frag);
            format!(
                "<a class=\"internal-link\" href=\"{}\" data-target=\"{}\">{}</a>",
                escape_html(&href),
                escape_html(&path),
                escape_html(label)
            )
        }
        None => {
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
    if bytes.is_empty() || bytes.first() == Some(&b' ') {
        return None;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'\\') {
            i += 2;
            continue;
        }
        if bytes.get(i) == Some(&b'$') {
            if i > 0 && bytes.get(i - 1) != Some(&b' ') {
                return Some(i);
            }
            return None;
        }
        i += 1;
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

fn is_safe_url(url: &str) -> bool {
    let lower = url.trim().to_lowercase();
    !lower.starts_with("javascript:")
        && !lower.starts_with("vbscript:")
        && !lower.starts_with("data:")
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
    if ctype.is_empty() {
        return None;
    }
    let after = rest.get(end_bracket + 1..)?;
    let (fold, title) = if let Some(r) = after.strip_prefix('-') {
        (Some('-'), r.trim())
    } else if let Some(r) = after.strip_prefix('+') {
        (Some('+'), r.trim())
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
