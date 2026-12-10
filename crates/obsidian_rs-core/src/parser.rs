use crate::yaml::{parse_flow_or_scalar, parse_frontmatter, YamlValue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Wikilink,
    Markdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub raw: String,
    pub target: String,
    pub heading: Option<String>,
    pub block_id: Option<String>,
    pub alias: Option<String>,
    pub kind: LinkKind,
    pub line: usize,
    pub resolved_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Embed {
    pub raw: String,
    pub target: String,
    pub heading: Option<String>,
    pub block_id: Option<String>,
    pub alias: Option<String>,
    pub kind: LinkKind,
    pub line: usize,
    pub resolved_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub slug: String,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldState {
    Expanded,
    Collapsed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Callout {
    pub callout_type: String,
    pub title: String,
    pub foldable: Option<FoldState>,
    pub line: usize,
    pub body: String,
    #[serde(default = "default_callout_depth")]
    pub depth: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Callout>,
}

fn default_callout_depth() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootnoteDef {
    pub id: String,
    pub text: String,
    pub line: usize,
}

/// Deterministic diagnostics for Obsidian footnotes within a note.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootnoteDiagnostics {
    /// Referenced via `[^id]` but missing a `[^id]: ...` definition.
    pub missing_definitions: Vec<String>,
    /// Defined via `[^id]: ...` but never referenced in the note body.
    pub unused_definitions: Vec<String>,
    /// Defined more than once with the same identifier.
    pub duplicate_definitions: Vec<String>,
}

impl FootnoteDiagnostics {
    pub fn is_clean(&self) -> bool {
        self.missing_definitions.is_empty()
            && self.unused_definitions.is_empty()
            && self.duplicate_definitions.is_empty()
    }
}

/// Parsed LaTeX math expression (`$inline$` or `$$block$$`) preserved untouched by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MathExpr {
    pub expr: String,
    pub is_block: bool,
    pub line: usize,
}

/// Parsed fenced ` ```mermaid ` diagram block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MermaidBlock {
    pub code: String,
    pub line: usize,
}

/// GFM table column alignment parsed from the separator row (`:---`, `:---:`, `---:`, `---`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

/// Deterministic column sorting type inferred from GFM table cell values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableSortType {
    String,
    Number,
    Date,
}

impl TableSortType {
    pub fn as_str(self) -> &'static str {
        match self {
            TableSortType::String => "string",
            TableSortType::Number => "number",
            TableSortType::Date => "date",
        }
    }
}

/// Structured GFM table extracted during Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownTable {
    pub line: usize,
    pub headers: Vec<String>,
    pub alignments: Vec<TableAlign>,
    pub sort_types: Vec<TableSortType>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockId {
    pub id: String,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Open,
    Done,
    InProgress,
    Cancelled,
    Other(char),
}

impl TaskStatus {
    pub fn from_char(c: char) -> Self {
        match c {
            ' ' => TaskStatus::Open,
            'x' | 'X' => TaskStatus::Done,
            '/' => TaskStatus::InProgress,
            '-' => TaskStatus::Cancelled,
            other => TaskStatus::Other(other),
        }
    }

    pub fn status_char(self) -> char {
        match self {
            TaskStatus::Open => ' ',
            TaskStatus::Done => 'x',
            TaskStatus::InProgress => '/',
            TaskStatus::Cancelled => '-',
            TaskStatus::Other(c) => c,
        }
    }

    pub fn is_completed(self) -> bool {
        matches!(self, TaskStatus::Done)
    }

    pub fn is_open(self) -> bool {
        matches!(self, TaskStatus::Open)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub path: String,
    pub line: usize,
    pub status: TaskStatus,
    pub status_char: char,
    pub completed: bool,
    pub text: String,
    pub tags: Vec<String>,
    pub inline_fields: BTreeMap<String, YamlValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub path: String,
    pub name: String,
    pub folder: String,
    pub size_bytes: usize,
    #[serde(default)]
    pub mtime_ns: i64,
    pub frontmatter: BTreeMap<String, YamlValue>,
    pub inline_fields: BTreeMap<String, YamlValue>,
    pub aliases: Vec<String>,
    pub cssclasses: Vec<String>,
    pub frontmatter_tags: Vec<String>,
    pub inline_tags: Vec<String>,
    pub tags: BTreeSet<String>,
    pub headings: Vec<Heading>,
    pub links: Vec<Link>,
    pub embeds: Vec<Embed>,
    pub callouts: Vec<Callout>,
    pub footnote_refs: Vec<String>,
    pub footnote_defs: Vec<FootnoteDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline_footnotes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub math_blocks: Vec<MathExpr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mermaid_blocks: Vec<MermaidBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<MarkdownTable>,
    pub block_ids: Vec<BlockId>,
    pub tasks: Vec<Task>,
    #[serde(skip_serializing)]
    pub content: String,
}

impl Note {
    /// Look up a property by key (supporting dotted paths like `meta.owner`), checking frontmatter
    /// first and then inline fields (case-insensitive fallback).
    pub fn get_property(&self, key: &str) -> Option<&YamlValue> {
        if let Some(v) = lookup_map_path(&self.frontmatter, key) {
            return Some(v);
        }
        lookup_map_path(&self.inline_fields, key)
    }

    /// Check whether this note has a tag (exact match or nested child: `#project` matches `project/rust`).
    pub fn has_tag(&self, query_tag: &str) -> bool {
        let needle = query_tag.trim().trim_start_matches('#').to_lowercase();
        if needle.is_empty() {
            return false;
        }
        self.tags.iter().any(|t| {
            let tl = t.to_lowercase();
            tl == needle
                || (tl.starts_with(&needle) && tl.as_bytes().get(needle.len()) == Some(&b'/'))
        })
    }

    /// Return a deterministic depth-first pre-order list of all callouts including nested children.
    pub fn all_callouts_flat(&self) -> Vec<&Callout> {
        let mut out = Vec::new();
        fn walk<'a>(items: &'a [Callout], out: &mut Vec<&'a Callout>) {
            for c in items {
                out.push(c);
                walk(&c.children, out);
            }
        }
        walk(&self.callouts, &mut out);
        out
    }

    /// Diagnose missing, unused, and duplicate footnote definitions in this note.
    pub fn footnote_diagnostics(&self) -> FootnoteDiagnostics {
        diagnose_footnotes(self)
    }
}

/// Compute deterministic missing, unused, and duplicate footnote diagnostics for a parsed note.
pub fn diagnose_footnotes(note: &Note) -> FootnoteDiagnostics {
    let mut ref_set: BTreeSet<String> = BTreeSet::new();
    for r in &note.footnote_refs {
        ref_set.insert(r.clone());
    }
    let mut def_counts: BTreeMap<String, usize> = BTreeMap::new();
    for d in &note.footnote_defs {
        *def_counts.entry(d.id.clone()).or_insert(0) += 1;
    }

    let missing_definitions: Vec<String> = ref_set
        .iter()
        .filter(|id| !def_counts.contains_key(*id))
        .cloned()
        .collect();
    let unused_definitions: Vec<String> = def_counts
        .keys()
        .filter(|id| !ref_set.contains(*id))
        .cloned()
        .collect();
    let duplicate_definitions: Vec<String> = def_counts
        .iter()
        .filter(|(_, &cnt)| cnt > 1)
        .map(|(id, _)| id.clone())
        .collect();

    FootnoteDiagnostics {
        missing_definitions,
        unused_definitions,
        duplicate_definitions,
    }
}

pub fn lookup_map_path<'a>(
    map: &'a BTreeMap<String, YamlValue>,
    dotted: &str,
) -> Option<&'a YamlValue> {
    let mut segments = dotted.split('.');
    let first = segments.next()?;
    let mut cur = if let Some(v) = map.get(first) {
        v
    } else {
        let lower = first.to_lowercase();
        map.iter()
            .find(|(k, _)| k.to_lowercase() == lower)
            .map(|(_, v)| v)?
    };

    for seg in segments {
        let nested = cur.as_map()?;
        if let Some(v) = nested.get(seg) {
            cur = v;
        } else {
            let lower = seg.to_lowercase();
            cur = nested
                .iter()
                .find(|(k, _)| k.to_lowercase() == lower)
                .map(|(_, v)| v)?;
        }
    }
    Some(cur)
}

/// Normalize a vault-relative path to use forward slashes and no leading `./` or `/`.
pub fn normalize_vault_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./").trim_start_matches('/');
    trimmed.to_string()
}

/// Generate a deterministic Obsidian-compatible heading anchor slug.
pub fn heading_slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_dash = false;
    for ch in text.trim().chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Parse a single Obsidian Flavored Markdown note into structured metadata.
pub fn parse_note(raw_path: &str, content: &str) -> Note {
    parse_note_owned(raw_path, content.to_string())
}

/// Parse an owned Markdown note string without cloning the body.
pub fn parse_note_owned(raw_path: &str, content: String) -> Note {
    let path = normalize_vault_path(raw_path);
    let (folder, file_name) = match path.rsplit_once('/') {
        Some((dir, file)) => (dir.to_string(), file),
        None => (String::new(), path.as_str()),
    };
    let name = strip_md_extension(file_name).to_string();

    let lines: Vec<&str> = content.lines().collect();
    let (frontmatter, body_start) = parse_frontmatter(&lines);

    let frontmatter_tags = extract_frontmatter_tags(&frontmatter);
    let aliases = extract_frontmatter_list(&frontmatter, &["aliases", "alias"]);
    let cssclasses = extract_frontmatter_list(&frontmatter, &["cssclasses", "cssclass"]);

    let mut inline_fields: BTreeMap<String, YamlValue> = BTreeMap::new();
    let mut inline_tags: Vec<String> = Vec::new();
    let mut headings: Vec<Heading> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut embeds: Vec<Embed> = Vec::new();
    let mut callouts: Vec<Callout> = Vec::new();
    let mut callout_stack: Vec<Callout> = Vec::new();
    let mut footnote_refs: Vec<String> = Vec::new();
    let mut footnote_defs: Vec<FootnoteDef> = Vec::new();
    let mut inline_footnotes: Vec<String> = Vec::new();
    let mut math_blocks: Vec<MathExpr> = Vec::new();
    let mut mermaid_blocks: Vec<MermaidBlock> = Vec::new();
    let mut tables: Vec<MarkdownTable> = Vec::new();
    let mut block_ids: Vec<BlockId> = Vec::new();
    let mut tasks: Vec<Task> = Vec::new();

    let mut fence: Option<(u8, usize, bool, usize, Vec<String>)> = None;
    let mut in_math_block: Option<(usize, Vec<String>)> = None;
    let mut in_comment_block = false;
    let mut active_footnote: Option<usize> = None;
    let mut code_spans: Vec<(usize, usize)> = Vec::new();
    let mut comment_spans: Vec<(usize, usize)> = Vec::new();
    let mut excluded_spans: Vec<(usize, usize)> = Vec::new();
    let mut pending_table: Option<PendingTable> = None;

    for (idx, &raw_line) in lines.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        // Handle fenced code blocks (``` or ~~~), including inside blockquotes
        let fence_check_line = strip_blockquote_prefix_for_fence(line);
        if let Some((fence_ch, fence_len, is_mermaid, start_line, ref mut buf)) = fence {
            if is_closing_fence(fence_check_line, fence_ch, fence_len) {
                if is_mermaid {
                    mermaid_blocks.push(MermaidBlock {
                        code: buf.join("\n"),
                        line: start_line,
                    });
                }
                fence = None;
            } else if is_mermaid {
                buf.push(fence_check_line.to_string());
            }
            continue;
        }

        // Handle multiline `%% ... %%` Obsidian comments (outside fences & math blocks)
        if in_comment_block {
            if let Some(close_pos) = line.find("%%") {
                in_comment_block = false;
                let after = line.get(close_pos + 2..).unwrap_or("");
                if after.trim().is_empty() {
                    continue;
                }
            } else {
                continue;
            }
        }

        // Handle multiline `$$ ... $$` LaTeX block math (outside fences & comments)
        if let Some((start_line, ref mut mbuf)) = in_math_block {
            if fence_check_line.trim() == "$$" {
                math_blocks.push(MathExpr {
                    expr: mbuf.join("\n"),
                    is_block: true,
                    line: start_line,
                });
                in_math_block = None;
            } else {
                mbuf.push(fence_check_line.to_string());
            }
            continue;
        }

        if let Some((fc, fl, lang)) = detect_opening_fence_with_lang(fence_check_line) {
            flush_pending_table(&mut pending_table, &mut tables);
            fence = Some((
                fc,
                fl,
                lang.eq_ignore_ascii_case("mermaid"),
                line_no,
                Vec::new(),
            ));
            // Keep open callout stack if fence is nested inside blockquote, otherwise flush
            if !line.trim_start().starts_with('>') {
                flush_callout_stack(&mut callout_stack, &mut callouts, 0);
            }
            active_footnote = None;
            continue;
        }

        // Standalone opening `$$` for multiline block math
        let trimmed_bq = fence_check_line.trim();
        if trimmed_bq == "$$" {
            flush_pending_table(&mut pending_table, &mut tables);
            in_math_block = Some((line_no, Vec::new()));
            active_footnote = None;
            continue;
        }

        // Compute inline code spans on this line once (reusing buffer)
        code_spans.clear();
        if line.contains('`') {
            find_inline_code_spans_into(line, &mut code_spans);
        }

        // Compute excluded spans: code spans + inline/display math spans + inline `%%...%%` comments
        excluded_spans.clear();
        excluded_spans.extend_from_slice(&code_spans);

        if line.contains('$') {
            find_math_spans_into(
                line,
                line_no,
                &code_spans,
                &mut excluded_spans,
                &mut math_blocks,
            );
        }

        comment_spans.clear();
        if line.contains("%%") {
            let opened_multiline =
                find_comment_spans_into(line, &excluded_spans, &mut comment_spans);
            if opened_multiline {
                in_comment_block = true;
            }
        }

        // If the entire non-whitespace content of this line is inside a comment, skip structural parsing
        if is_entire_line_commented(line, &comment_spans) {
            flush_pending_table(&mut pending_table, &mut tables);
            continue;
        }

        // If this line had inline `%%...%%` comments alongside visible content, strip them so
        // headings, callouts, tasks, tables, and footnotes never leak hidden comment text.
        let cleaned_owned: String;
        let line: &str = if !comment_spans.is_empty() {
            let mut buf = String::with_capacity(line.len());
            let mut cursor = 0usize;
            for &(s, e) in &comment_spans {
                if s > cursor {
                    buf.push_str(line.get(cursor..s).unwrap_or(""));
                }
                cursor = e.max(cursor);
            }
            if cursor < line.len() {
                buf.push_str(line.get(cursor..).unwrap_or(""));
            }
            cleaned_owned = buf;
            // Recompute code + math spans on the comment-stripped line
            code_spans.clear();
            if cleaned_owned.contains('`') {
                find_inline_code_spans_into(&cleaned_owned, &mut code_spans);
            }
            excluded_spans.clear();
            excluded_spans.extend_from_slice(&code_spans);
            if cleaned_owned.contains('$') {
                let mut dummy = Vec::new();
                find_math_spans_into(
                    &cleaned_owned,
                    0,
                    &code_spans,
                    &mut excluded_spans,
                    &mut dummy,
                );
            }
            cleaned_owned.as_str()
        } else {
            line
        };

        // Accumulate or start GFM tables (outside fences/math/comments)
        let trimmed = line.trim();
        if let Some(ref mut pt) = pending_table {
            if !trimmed.is_empty() && trimmed.contains('|') {
                let mut cells = split_table_cells_parser(trimmed);
                cells.resize(pt.headers.len(), String::new());
                pt.rows.push(cells);
            } else {
                flush_pending_table(&mut pending_table, &mut tables);
            }
        } else if trimmed.contains('|') {
            if let Some(&next_raw) = lines.get(idx + 1) {
                let next_line = next_raw.strip_suffix('\r').unwrap_or(next_raw);
                if let Some(alignments) = parse_table_separator_alignments(next_line) {
                    let headers = split_table_cells_parser(trimmed);
                    let mut norm_align = alignments;
                    norm_align.resize(headers.len(), TableAlign::None);
                    pending_table = Some(PendingTable {
                        line: line_no,
                        headers,
                        alignments: norm_align,
                        rows: Vec::new(),
                    });
                }
            }
        }
        // Skip the separator row itself from being counted as a table data row
        if let Some(ref mut pt) = pending_table {
            if line_no == pt.line + 1 {
                pt.rows.pop();
            }
        }

        // Footnote continuation lines (indented by >= 2 spaces or tab)
        if let Some(fn_idx) = active_footnote {
            if (line.starts_with("  ") || line.starts_with('\t')) && !line.trim().is_empty() {
                if let Some(def) = footnote_defs.get_mut(fn_idx) {
                    if !def.text.is_empty() {
                        def.text.push(' ');
                    }
                    def.text.push_str(line.trim());
                }
            } else if !line.trim().is_empty() {
                active_footnote = None;
            }
        }

        // Callouts: `> [!note] Title`, nested `> > [!tip]- Sub`, and continuation lines
        let (bq_depth, bq_rest) = count_blockquote_depth(line);
        if bq_depth > 0 {
            if let Some(callout) = parse_callout_header_at_depth(bq_rest, bq_depth, line_no) {
                // Close any callouts at depth >= new depth
                flush_callout_stack(&mut callout_stack, &mut callouts, bq_depth);
                callout_stack.push(callout);
            } else if !callout_stack.is_empty() {
                // Close callouts deeper than current blockquote depth
                flush_callout_stack(&mut callout_stack, &mut callouts, bq_depth + 1);
                if let Some(active) = callout_stack.last_mut() {
                    if !active.body.is_empty() {
                        active.body.push('\n');
                    }
                    active.body.push_str(bq_rest);
                }
            }
        } else if !callout_stack.is_empty() {
            flush_callout_stack(&mut callout_stack, &mut callouts, 0);
        }

        // Footnote definition: `[^id]: text`
        if line.contains("[^") {
            if let Some(def) = parse_footnote_def(line, line_no) {
                footnote_defs.push(def);
                active_footnote = Some(footnote_defs.len() - 1);
            }
        }

        // Block IDs: trailing `^my-block-id` or standalone `^my-block-id`
        if line.contains('^') {
            if let Some(bid) = parse_block_id(line, &excluded_spans) {
                block_ids.push(BlockId {
                    id: bid.to_string(),
                    line: line_no,
                });
            }
        }

        // Headings: H1-H6
        if line.contains('#') {
            if let Some(heading) = parse_heading(line, line_no) {
                headings.push(heading);
            }
        }

        // Wikilinks & Wiki-embeds (recording byte spans so tags/fields inside links are skipped)
        let pre_link_excluded = excluded_spans.clone();
        if line.contains("[[") {
            parse_wikilinks_and_embeds(
                line,
                line_no,
                &pre_link_excluded,
                &mut links,
                &mut embeds,
                &mut excluded_spans,
            );
        }

        // Markdown links & embeds
        if line.contains("](") {
            let existing = excluded_spans.clone();
            parse_markdown_links_and_embeds(
                line,
                line_no,
                &existing,
                &mut links,
                &mut embeds,
                &mut excluded_spans,
            );
        }

        // Footnote references `[^id]` and inline footnotes `^[text]`
        if line.contains("[^") {
            parse_footnote_refs(line, &excluded_spans, &mut footnote_refs);
        }
        if line.contains("^[") {
            parse_inline_footnotes(line, &excluded_spans, &mut inline_footnotes);
        }

        // Inline fields (`[key:: val]`, `(key:: val)`, bare `key:: val`)
        let line_fields = if line.contains("::") {
            let fields = parse_inline_fields(line, &excluded_spans);
            for (k, v) in &fields {
                insert_inline_field(&mut inline_fields, k.clone(), v.clone());
            }
            fields
        } else {
            Vec::new()
        };

        // Inline tags `#nested/tag`
        let line_tags = if line.contains('#') {
            let tags = parse_inline_tags(line, &excluded_spans);
            inline_tags.extend(tags.iter().cloned());
            tags
        } else {
            Vec::new()
        };

        // Tasks: `- [ ]`, `- [x]`, `- [/]`, `- [-]`, etc.
        if line.contains('[') {
            if let Some(task) = parse_task(line, &path, line_no, &line_tags, &line_fields) {
                tasks.push(task);
            }
        }
    }

    flush_callout_stack(&mut callout_stack, &mut callouts, 0);
    flush_pending_table(&mut pending_table, &mut tables);

    let mut all_tags: BTreeSet<String> = BTreeSet::new();
    for t in &frontmatter_tags {
        all_tags.insert(t.clone());
    }
    for t in &inline_tags {
        all_tags.insert(t.clone());
    }

    let size_bytes = content.len();
    Note {
        path,
        name,
        folder,
        size_bytes,
        mtime_ns: 0,
        frontmatter,
        inline_fields,
        aliases,
        cssclasses,
        frontmatter_tags,
        inline_tags,
        tags: all_tags,
        headings,
        links,
        embeds,
        callouts,
        footnote_refs,
        footnote_defs,
        inline_footnotes,
        math_blocks,
        mermaid_blocks,
        tables,
        block_ids,
        tasks,
        content,
    }
}

pub fn strip_md_extension(s: &str) -> &str {
    if s.len() >= 3 {
        if let Some(tail) = s.get(s.len() - 3..) {
            if tail.eq_ignore_ascii_case(".md") {
                return s.get(..s.len() - 3).unwrap_or(s);
            }
        }
    }
    s
}

fn extract_frontmatter_tags(fm: &BTreeMap<String, YamlValue>) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["tags", "tag"] {
        if let Some(val) = lookup_map_path(fm, key) {
            match val {
                YamlValue::String(s) => {
                    for part in s.split([',', ' ']) {
                        let clean = part.trim().trim_start_matches('#');
                        if !clean.is_empty() {
                            out.push(clean.to_string());
                        }
                    }
                }
                _ => {
                    for item in val.to_string_list() {
                        let clean = item.trim().trim_start_matches('#');
                        if !clean.is_empty() {
                            out.push(clean.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

fn extract_frontmatter_list(fm: &BTreeMap<String, YamlValue>, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys {
        if let Some(val) = lookup_map_path(fm, key) {
            for item in val.to_string_list() {
                let clean = item.trim();
                if !clean.is_empty() {
                    out.push(clean.to_string());
                }
            }
        }
    }
    out
}

fn insert_inline_field(map: &mut BTreeMap<String, YamlValue>, key: String, val: YamlValue) {
    match map.get_mut(&key) {
        None => {
            map.insert(key, val);
        }
        Some(existing) => match existing {
            YamlValue::List(items) => items.push(val),
            other => {
                let prev = other.clone();
                *other = YamlValue::List(vec![prev, val]);
            }
        },
    }
}

fn strip_blockquote_prefix_for_fence(line: &str) -> &str {
    let mut cur = line.trim_start();
    while let Some(rest) = cur.strip_prefix('>') {
        cur = rest.trim_start();
    }
    cur
}

fn detect_opening_fence_with_lang(line: &str) -> Option<(u8, usize, String)> {
    let bytes = line.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == first).count();
    if count < 3 {
        return None;
    }
    // Backtick fence info string cannot contain backticks (CommonMark spec)
    let rest = line.get(count..).unwrap_or("");
    if first == b'`' && rest.contains('`') {
        return None;
    }
    let lang = rest.split_whitespace().next().unwrap_or("").to_string();
    Some((first, count, lang))
}

/// Strip Obsidian comments (`%%inline%%` and multiline `%%\n...\n%%`) from a Markdown note while
/// preserving YAML frontmatter, fenced code blocks, inline code spans, and LaTeX math blocks.
/// Line breaks are preserved so line numbers remain aligned with the source note.
pub fn strip_obsidian_comments(content: &str) -> String {
    if !content.contains("%%") {
        return content.to_string();
    }
    let has_trailing_nl = content.ends_with('\n');
    let lines: Vec<&str> = content.lines().collect();
    let (_, body_start) = parse_frontmatter(&lines);

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    for line in lines.iter().take(body_start) {
        out_lines.push((*line).to_string());
    }

    let mut fence: Option<(u8, usize)> = None;
    let mut in_math_block = false;
    let mut in_comment_block = false;
    let mut code_spans: Vec<(usize, usize)> = Vec::new();
    let mut protected_spans: Vec<(usize, usize)> = Vec::new();
    let mut dummy_math: Vec<MathExpr> = Vec::new();

    for &raw_line in lines.iter().skip(body_start) {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let fence_check = strip_blockquote_prefix_for_fence(line);

        if let Some((fc, fl)) = fence {
            if is_closing_fence(fence_check, fc, fl) {
                fence = None;
            }
            out_lines.push(line.to_string());
            continue;
        }

        if in_math_block {
            if fence_check.trim() == "$$" {
                in_math_block = false;
            }
            out_lines.push(line.to_string());
            continue;
        }

        if in_comment_block {
            if let Some(close_pos) = line.find("%%") {
                in_comment_block = false;
                let after = line.get(close_pos + 2..).unwrap_or("");
                let (cleaned, reopened) = strip_comments_on_single_line(
                    after,
                    &mut code_spans,
                    &mut protected_spans,
                    &mut dummy_math,
                );
                if reopened {
                    in_comment_block = true;
                }
                out_lines.push(cleaned);
            } else {
                out_lines.push(String::new());
            }
            continue;
        }

        if let Some((fc, fl, _)) = detect_opening_fence_with_lang(fence_check) {
            fence = Some((fc, fl));
            out_lines.push(line.to_string());
            continue;
        }

        if fence_check.trim() == "$$" {
            in_math_block = true;
            out_lines.push(line.to_string());
            continue;
        }

        if !line.contains("%%") {
            out_lines.push(line.to_string());
            continue;
        }

        let (cleaned, opened_multiline) = strip_comments_on_single_line(
            line,
            &mut code_spans,
            &mut protected_spans,
            &mut dummy_math,
        );
        if opened_multiline {
            in_comment_block = true;
        }
        out_lines.push(cleaned);
    }

    let mut joined = out_lines.join("\n");
    if has_trailing_nl {
        joined.push('\n');
    }
    joined
}

fn strip_comments_on_single_line(
    line: &str,
    code_spans: &mut Vec<(usize, usize)>,
    protected_spans: &mut Vec<(usize, usize)>,
    dummy_math: &mut Vec<MathExpr>,
) -> (String, bool) {
    if !line.contains("%%") {
        return (line.to_string(), false);
    }
    code_spans.clear();
    if line.contains('`') {
        find_inline_code_spans_into(line, code_spans);
    }
    protected_spans.clear();
    protected_spans.extend_from_slice(code_spans);
    if line.contains('$') {
        dummy_math.clear();
        find_math_spans_into(line, 0, code_spans, protected_spans, dummy_math);
    }

    let mut comment_spans = Vec::new();
    let opened_multiline = find_comment_spans_into(line, protected_spans, &mut comment_spans);
    if comment_spans.is_empty() {
        return (line.to_string(), false);
    }

    let mut out = String::with_capacity(line.len());
    let mut cursor = 0usize;
    for (s, e) in comment_spans {
        if s > cursor {
            out.push_str(line.get(cursor..s).unwrap_or(""));
        }
        cursor = e.max(cursor);
    }
    if cursor < line.len() {
        out.push_str(line.get(cursor..).unwrap_or(""));
    }
    (out, opened_multiline)
}

/// Find single-line `$$...$$` and inline `$...$` LaTeX math spans outside `code_spans`.
fn find_math_spans_into(
    line: &str,
    line_no: usize,
    code_spans: &[(usize, usize)],
    excluded_spans: &mut Vec<(usize, usize)>,
    math_blocks: &mut Vec<MathExpr>,
) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes.get(i) != Some(&b'$') || is_in_spans(i, code_spans) {
            i += 1;
            continue;
        }
        // Skip escaped `\$`
        if i > 0 && is_preceded_by_odd_backslashes(bytes, i) {
            i += 1;
            continue;
        }

        // Single-line display math `$$ ... $$`
        if bytes.get(i + 1) == Some(&b'$') {
            let content_start = i + 2;
            let mut j = content_start;
            let mut found_end = None;
            while j + 1 < len {
                if bytes.get(j) == Some(&b'\\') {
                    j += 2;
                    continue;
                }
                if bytes.get(j) == Some(&b'$')
                    && bytes.get(j + 1) == Some(&b'$')
                    && !is_in_spans(j, code_spans)
                {
                    found_end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end_pos) = found_end {
                let expr = line.get(content_start..end_pos).unwrap_or("").trim();
                let span_end = end_pos + 2;
                if !expr.is_empty() && !overlaps_spans(i, span_end, code_spans) {
                    excluded_spans.push((i, span_end));
                    if line_no > 0 {
                        math_blocks.push(MathExpr {
                            expr: expr.to_string(),
                            is_block: true,
                            line: line_no,
                        });
                    }
                    i = span_end;
                    continue;
                }
            }
            i += 2;
            continue;
        }

        // Inline math `$...$` (Obsidian/Pandoc rules: no space after opening `$`,
        // no space before closing `$`, closing `$` not followed by ASCII digit e.g. `$5 and $10`)
        let content_start = i + 1;
        if bytes
            .get(content_start)
            .is_some_and(|&b| b == b' ' || b == b'\t' || b == b'$')
        {
            i += 1;
            continue;
        }
        let mut j = content_start;
        let mut found_end = None;
        while j < len {
            if bytes.get(j) == Some(&b'\\') {
                j += 2;
                continue;
            }
            if bytes.get(j) == Some(&b'$') {
                let prev_ok =
                    j > content_start && bytes.get(j - 1).is_some_and(|&b| b != b' ' && b != b'\t');
                let next_not_digit = !bytes.get(j + 1).is_some_and(u8::is_ascii_digit);
                if prev_ok && next_not_digit && !is_in_spans(j, code_spans) {
                    found_end = Some(j);
                    break;
                }
                // Hit a `$` that cannot close this inline math span (e.g. `$5 and $10`)
                break;
            }
            j += 1;
        }
        if let Some(end_pos) = found_end {
            let span_end = end_pos + 1;
            if !overlaps_spans(i, span_end, code_spans) {
                let expr = line.get(content_start..end_pos).unwrap_or("");
                excluded_spans.push((i, span_end));
                if line_no > 0 {
                    math_blocks.push(MathExpr {
                        expr: expr.to_string(),
                        is_block: false,
                        line: line_no,
                    });
                }
                i = span_end;
                continue;
            }
        }
        i += 1;
    }
}

fn is_preceded_by_odd_backslashes(bytes: &[u8], pos: usize) -> bool {
    let mut count = 0usize;
    let mut cur = pos;
    while cur > 0 && bytes.get(cur - 1) == Some(&b'\\') {
        count += 1;
        cur -= 1;
    }
    count % 2 == 1
}

/// Find inline and multiline-opening `%%...%%` comment spans outside `protected_spans`.
/// Returns `true` if a `%%` comment was opened and not closed on this line.
fn find_comment_spans_into(
    line: &str,
    protected_spans: &[(usize, usize)],
    out: &mut Vec<(usize, usize)>,
) -> bool {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i + 1 < len {
        if bytes.get(i) == Some(&b'%')
            && bytes.get(i + 1) == Some(&b'%')
            && !is_in_spans(i, protected_spans)
            && !is_preceded_by_odd_backslashes(bytes, i)
        {
            if let Some(rel_close) = line.get(i + 2..).and_then(|s| s.find("%%")) {
                let end = i + 2 + rel_close + 2;
                out.push((i, end));
                i = end;
                continue;
            } else {
                out.push((i, len));
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_entire_line_commented(line: &str, comment_spans: &[(usize, usize)]) -> bool {
    if comment_spans.is_empty() {
        return false;
    }
    for (idx, b) in line.bytes().enumerate() {
        if !b.is_ascii_whitespace() && !is_in_spans(idx, comment_spans) {
            return false;
        }
    }
    true
}

fn is_closing_fence(line: &str, fence_ch: u8, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
    if count < min_len {
        return false;
    }
    line.get(count..).is_some_and(|rest| rest.trim().is_empty())
}

/// Find byte spans `(start, end)` of inline code spans (supporting N-backtick spans).
fn find_inline_code_spans_into(line: &str, spans: &mut Vec<(usize, usize)>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes.get(i) == Some(&b'`') {
            let open_start = i;
            let mut tick_count = 0usize;
            while bytes.get(i) == Some(&b'`') {
                tick_count += 1;
                i += 1;
            }
            // Search for matching exact tick_count closing sequence
            let mut j = i;
            let mut closed = false;
            while j < bytes.len() {
                if bytes.get(j) == Some(&b'`') {
                    let mut close_count = 0usize;
                    while bytes.get(j) == Some(&b'`') {
                        close_count += 1;
                        j += 1;
                    }
                    if close_count == tick_count {
                        spans.push((open_start, j));
                        i = j;
                        closed = true;
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            if !closed {
                // Unmatched backticks: not a code span
            }
        } else {
            i += 1;
        }
    }
}

fn is_in_spans(pos: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| pos >= s && pos < e)
}

fn overlaps_spans(start: usize, end: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| start < e && end > s)
}

fn count_blockquote_depth(line: &str) -> (usize, &str) {
    let mut cur = line.trim_start();
    let mut depth = 0usize;
    while let Some(rest) = cur.strip_prefix('>') {
        depth += 1;
        cur = rest.strip_prefix(' ').unwrap_or(rest);
        // Handle consecutive `> >` with optional leading spaces before the next `>`
        if cur.trim_start().starts_with('>') {
            cur = cur.trim_start();
        }
    }
    (depth, cur)
}

fn parse_callout_header_at_depth(rest: &str, depth: usize, line_no: usize) -> Option<Callout> {
    let trimmed = rest.trim_start();
    let after_open = trimmed.strip_prefix("[!")?;
    let close_bracket = after_open.find(']')?;
    let raw_type = after_open.get(..close_bracket)?.trim();
    if raw_type.is_empty()
        || !raw_type
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }

    let mut after = after_open.get(close_bracket + 1..).unwrap_or("");
    let foldable = if let Some(after_fold) = after.strip_prefix('-') {
        if after_fold.is_empty() || after_fold.starts_with(char::is_whitespace) {
            after = after_fold;
            Some(FoldState::Collapsed)
        } else {
            None
        }
    } else if let Some(after_fold) = after.strip_prefix('+') {
        if after_fold.is_empty() || after_fold.starts_with(char::is_whitespace) {
            after = after_fold;
            Some(FoldState::Expanded)
        } else {
            None
        }
    } else {
        None
    };

    let callout_type = raw_type.to_lowercase();
    let title = after.trim().to_string();

    Some(Callout {
        callout_type,
        title,
        foldable,
        line: line_no,
        body: String::new(),
        depth,
        children: Vec::new(),
    })
}

fn flush_callout_stack(
    stack: &mut Vec<Callout>,
    top_level: &mut Vec<Callout>,
    min_depth_to_pop: usize,
) {
    while stack.last().is_some_and(|c| c.depth >= min_depth_to_pop) {
        if let Some(finished) = stack.pop() {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(finished);
            } else {
                top_level.push(finished);
            }
        }
    }
}

fn parse_inline_footnotes(line: &str, excluded_spans: &[(usize, usize)], out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i + 2 < len {
        if bytes.get(i) == Some(&b'^')
            && bytes.get(i + 1) == Some(&b'[')
            && !is_in_spans(i, excluded_spans)
        {
            let mut j = i + 2;
            let mut bracket_depth = 1usize;
            while j < len {
                match bytes.get(j) {
                    Some(&b'\\') => {
                        j += 2;
                        continue;
                    }
                    Some(&b'[') => bracket_depth += 1,
                    Some(&b']') => {
                        bracket_depth -= 1;
                        if bracket_depth == 0 {
                            let body = line.get(i + 2..j).unwrap_or("").trim();
                            if !body.is_empty() {
                                out.push(body.to_string());
                            }
                            i = j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if bracket_depth != 0 {
                i += 2;
            }
            continue;
        }
        i += 1;
    }
}

pub(crate) fn parse_table_separator_alignments(line: &str) -> Option<Vec<TableAlign>> {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return None;
    }
    if !t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
        return None;
    }
    let trimmed = t.trim_matches('|');
    let mut aligns = Vec::new();
    for seg in trimmed.split('|') {
        let cell = seg.trim();
        if cell.is_empty() || !cell.contains('-') {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let inner = cell.trim_matches(':');
        if inner.is_empty() || !inner.chars().all(|c| c == '-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (true, false) => TableAlign::Left,
            (false, true) => TableAlign::Right,
            (false, false) => TableAlign::None,
        });
    }
    if aligns.is_empty() {
        None
    } else {
        Some(aligns)
    }
}

fn split_table_cells_parser(line: &str) -> Vec<String> {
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

struct PendingTable {
    line: usize,
    headers: Vec<String>,
    alignments: Vec<TableAlign>,
    rows: Vec<Vec<String>>,
}

fn flush_pending_table(pending: &mut Option<PendingTable>, tables: &mut Vec<MarkdownTable>) {
    if let Some(pt) = pending.take() {
        let sort_types = infer_table_sort_types(pt.headers.len(), &pt.rows);
        tables.push(MarkdownTable {
            line: pt.line,
            headers: pt.headers,
            alignments: pt.alignments,
            sort_types,
            rows: pt.rows,
        });
    }
}

pub(crate) fn infer_table_sort_types(col_count: usize, rows: &[Vec<String>]) -> Vec<TableSortType> {
    let mut out = Vec::with_capacity(col_count);
    for col in 0..col_count {
        let mut seen_any = false;
        let mut all_dates = true;
        let mut all_numbers = true;
        for row in rows {
            let val = row.get(col).map(String::as_str).unwrap_or("").trim();
            if val.is_empty() {
                continue;
            }
            seen_any = true;
            if !is_iso_date_cell(val) {
                all_dates = false;
            }
            if !is_numeric_cell(val) {
                all_numbers = false;
            }
        }
        if !seen_any {
            out.push(TableSortType::String);
        } else if all_dates {
            out.push(TableSortType::Date);
        } else if all_numbers {
            out.push(TableSortType::Number);
        } else {
            out.push(TableSortType::String);
        }
    }
    out
}

fn is_iso_date_cell(val: &str) -> bool {
    let b = val.as_bytes();
    if b.len() != 10 {
        return false;
    }
    extract_leading_iso_date(val) == Some(val)
}

fn is_numeric_cell(val: &str) -> bool {
    let cleaned = val
        .trim()
        .trim_start_matches(['$', '€', '£', '+'])
        .trim_end_matches('%')
        .replace(',', "");
    !cleaned.is_empty() && cleaned.parse::<f64>().is_ok_and(f64::is_finite)
}

fn parse_footnote_def(line: &str, line_no: usize) -> Option<FootnoteDef> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("[^")?;
    let close = rest.find("]:")?;
    let id = rest.get(..close)?;
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    let text = rest.get(close + 2..).unwrap_or("").trim().to_string();
    Some(FootnoteDef {
        id: id.to_string(),
        text,
        line: line_no,
    })
}

fn parse_footnote_refs(line: &str, excluded_spans: &[(usize, usize)], out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes.get(i) == Some(&b'[')
            && bytes.get(i + 1) == Some(&b'^')
            && !is_in_spans(i, excluded_spans)
        {
            if let Some(rel_close) = line.get(i + 2..).and_then(|s| s.find(']')) {
                let close = i + 2 + rel_close;
                // Exclude footnote definition `[^id]:`
                if bytes.get(close + 1) != Some(&b':') {
                    if let Some(id) = line.get(i + 2..close) {
                        if !id.is_empty() && !id.chars().any(char::is_whitespace) {
                            out.push(id.to_string());
                        }
                    }
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
}

fn parse_block_id<'a>(line: &'a str, code_spans: &[(usize, usize)]) -> Option<&'a str> {
    let trimmed_end = line.trim_end();
    if trimmed_end.is_empty() {
        return None;
    }
    let bytes = trimmed_end.as_bytes();
    let mut idx = bytes.len();
    while idx > 0 {
        let b = *bytes.get(idx - 1)?;
        if b.is_ascii_alphanumeric() || b == b'-' {
            idx -= 1;
        } else {
            break;
        }
    }
    if idx == bytes.len() || idx == 0 {
        return None;
    }
    if bytes.get(idx - 1) != Some(&b'^') {
        return None;
    }
    let caret_pos = idx - 1;
    if is_in_spans(caret_pos, code_spans) {
        return None;
    }
    // Caret must be at start of line or preceded by whitespace
    let preceded_ok = caret_pos == 0
        || bytes
            .get(caret_pos - 1)
            .is_some_and(|&b| b == b' ' || b == b'\t');
    if !preceded_ok {
        return None;
    }
    trimmed_end.get(idx..)
}

fn parse_heading(line: &str, line_no: usize) -> Option<Heading> {
    let trimmed = line.trim_start();
    let leading_indent = line.len().saturating_sub(trimmed.len());
    if leading_indent > 3 {
        return None;
    }
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after_hashes = trimmed.get(level..)?;
    if !after_hashes.starts_with(' ') && !after_hashes.starts_with('\t') {
        return None;
    }
    let mut text = after_hashes.trim();
    // Strip optional trailing block ID `^id`
    if let Some(bid) = parse_block_id(text, &[]) {
        let suffix_len = bid.len() + 1;
        if let Some(without_bid) = text.get(..text.len().saturating_sub(suffix_len)) {
            text = without_bid.trim_end();
        }
    }
    // Strip optional ATX closing hashes preceded by whitespace
    let trimmed_hashes = text.trim_end_matches('#');
    if trimmed_hashes.len() < text.len()
        && (trimmed_hashes.is_empty() || trimmed_hashes.ends_with(char::is_whitespace))
    {
        text = trimmed_hashes.trim_end();
    }

    Some(Heading {
        level: level as u8,
        text: text.to_string(),
        slug: heading_slug(text),
        line: line_no,
    })
}

fn parse_wikilinks_and_embeds(
    line: &str,
    line_no: usize,
    code_spans: &[(usize, usize)],
    links: &mut Vec<Link>,
    embeds: &mut Vec<Embed>,
    excluded_spans: &mut Vec<(usize, usize)>,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i + 1 < bytes.len() {
        if bytes.get(i) == Some(&b'[')
            && bytes.get(i + 1) == Some(&b'[')
            && !is_in_spans(i, code_spans)
        {
            let is_embed = i > 0 && bytes.get(i - 1) == Some(&b'!');
            let span_start = if is_embed { i - 1 } else { i };
            let content_start = i + 2;

            if let Some(rel_end) = line.get(content_start..).and_then(|s| s.find("]]")) {
                let content_end = content_start + rel_end;
                let span_end = content_end + 2;

                if !overlaps_spans(span_start, span_end, code_spans) {
                    if let Some(inner) = line.get(content_start..content_end) {
                        let raw = line.get(span_start..span_end).unwrap_or("").to_string();
                        excluded_spans.push((span_start, span_end));

                        if let Some(parsed) = parse_wikilink_inner(inner) {
                            if is_embed {
                                embeds.push(Embed {
                                    raw,
                                    target: parsed.target,
                                    heading: parsed.heading,
                                    block_id: parsed.block_id,
                                    alias: parsed.alias,
                                    kind: LinkKind::Wikilink,
                                    line: line_no,
                                    resolved_path: None,
                                });
                            } else {
                                links.push(Link {
                                    raw,
                                    target: parsed.target,
                                    heading: parsed.heading,
                                    block_id: parsed.block_id,
                                    alias: parsed.alias,
                                    kind: LinkKind::Wikilink,
                                    line: line_no,
                                    resolved_path: None,
                                });
                            }
                        }
                    }
                    i = span_end;
                    continue;
                }
            }
        }
        i += 1;
    }
}

struct ParsedWikilink {
    target: String,
    heading: Option<String>,
    block_id: Option<String>,
    alias: Option<String>,
}

fn parse_wikilink_inner(inner: &str) -> Option<ParsedWikilink> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Split alias on unescaped `|` or escaped `\|` (used inside Markdown tables)
    let (target_part, alias) = if let Some((lhs, rhs)) = split_wikilink_alias(trimmed) {
        let alias_clean = rhs.trim();
        let alias_opt = if alias_clean.is_empty() {
            None
        } else {
            Some(alias_clean.to_string())
        };
        (lhs.trim(), alias_opt)
    } else {
        (trimmed, None)
    };

    let (target, heading, block_id) = split_target_subpath(target_part);
    if target.is_empty() && heading.is_none() && block_id.is_none() {
        return None;
    }
    Some(ParsedWikilink {
        target,
        heading,
        block_id,
        alias,
    })
}

fn split_wikilink_alias(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'|' {
            if idx > 0 && bytes.get(idx - 1) == Some(&b'\\') {
                // Escaped `\|` inside markdown table
                return Some((s.get(..idx - 1)?, s.get(idx + 1..)?));
            }
            return Some((s.get(..idx)?, s.get(idx + 1..)?));
        }
    }
    None
}

fn split_target_subpath(target_part: &str) -> (String, Option<String>, Option<String>) {
    if let Some((base, sub)) = target_part.split_once('#') {
        let target = base.trim().replace('\\', "/");
        let sub_trimmed = sub.trim();
        if let Some(bid) = sub_trimmed.strip_prefix('^') {
            let bid_clean = bid.trim();
            let block_id = if bid_clean.is_empty() {
                None
            } else {
                Some(bid_clean.to_string())
            };
            (target, None, block_id)
        } else if !sub_trimmed.is_empty() {
            (target, Some(sub_trimmed.to_string()), None)
        } else {
            (target, None, None)
        }
    } else {
        (target_part.trim().replace('\\', "/"), None, None)
    }
}

fn parse_markdown_links_and_embeds(
    line: &str,
    line_no: usize,
    existing_excluded: &[(usize, usize)],
    links: &mut Vec<Link>,
    embeds: &mut Vec<Embed>,
    excluded_spans: &mut Vec<(usize, usize)>,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes.get(i) == Some(&b'[')
            && bytes.get(i + 1) != Some(&b'[')
            && bytes.get(i + 1) != Some(&b'^')
            && !is_in_spans(i, existing_excluded)
        {
            let is_embed = i > 0 && bytes.get(i - 1) == Some(&b'!');
            let span_start = if is_embed { i - 1 } else { i };

            // Find matching `]`
            let Some(rel_close_bracket) = line.get(i + 1..).and_then(|s| s.find(']')) else {
                i += 1;
                continue;
            };
            let close_bracket = i + 1 + rel_close_bracket;
            if bytes.get(close_bracket + 1) != Some(&b'(') {
                i = close_bracket + 1;
                continue;
            }

            // Find matching `)` balancing nested parens
            let dest_start = close_bracket + 2;
            let Some(close_paren) = find_matching_paren(line, dest_start) else {
                i = dest_start;
                continue;
            };
            let span_end = close_paren + 1;

            if overlaps_spans(span_start, span_end, existing_excluded) {
                i = span_end;
                continue;
            }

            excluded_spans.push((span_start, span_end));

            let label = line.get(i + 1..close_bracket).unwrap_or("").trim();
            let raw_dest = line.get(dest_start..close_paren).unwrap_or("").trim();
            let cleaned_dest = extract_markdown_dest(raw_dest);

            if !cleaned_dest.is_empty() && !is_external_url(&cleaned_dest) {
                let decoded = percent_decode(&cleaned_dest);
                let (target, heading, block_id) = split_target_subpath(&decoded);
                let alias = if label.is_empty() {
                    None
                } else {
                    Some(label.to_string())
                };
                let raw = line.get(span_start..span_end).unwrap_or("").to_string();

                if !target.is_empty() || heading.is_some() || block_id.is_some() {
                    if is_embed {
                        embeds.push(Embed {
                            raw,
                            target,
                            heading,
                            block_id,
                            alias,
                            kind: LinkKind::Markdown,
                            line: line_no,
                            resolved_path: None,
                        });
                    } else {
                        links.push(Link {
                            raw,
                            target,
                            heading,
                            block_id,
                            alias,
                            kind: LinkKind::Markdown,
                            line: line_no,
                            resolved_path: None,
                        });
                    }
                }
            }

            i = span_end;
            continue;
        }
        i += 1;
    }
}

fn find_matching_paren(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 1usize;
    let mut i = start;
    let mut in_angle = false;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == b'<' && i == start {
            in_angle = true;
        } else if b == b'>' && in_angle {
            in_angle = false;
        } else if !in_angle {
            if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_markdown_dest(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        if let Some(end) = after_lt.find('>') {
            return after_lt.get(..end).unwrap_or("").trim().to_string();
        }
    }
    // Strip optional title after whitespace (e.g., `Note.md "My Title"`)
    if let Some((path_part, _)) = trimmed.split_once(char::is_whitespace) {
        path_part.to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_external_url(dest: &str) -> bool {
    let lower = dest.to_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
        || lower.starts_with("obsidian://")
        || lower.starts_with("tel:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|&b| hex_val(b)),
                bytes.get(i + 2).and_then(|&b| hex_val(b)),
            ) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Extract inline `#nested/tags`, strictly ignoring code blocks/spans, URLs, HTML entities,
/// pure numbers (`#123`), and hex color codes (`#ff00aa`, `#fff`).
fn parse_inline_tags(line: &str, excluded_spans: &[(usize, usize)]) -> Vec<String> {
    let mut tags = Vec::new();
    let url_spans = find_url_spans(line);

    let mut char_indices = line.char_indices().peekable();
    let mut prev_char: Option<char> = None;

    while let Some((idx, ch)) = char_indices.next() {
        if ch == '#'
            && !is_in_spans(idx, excluded_spans)
            && !is_in_spans(idx, &url_spans)
            && prev_char.is_none_or(char::is_whitespace)
        {
            let start = idx + ch.len_utf8();
            let mut end = start;
            while let Some(&(next_idx, next_ch)) = char_indices.peek() {
                if is_tag_char(next_ch) {
                    end = next_idx + next_ch.len_utf8();
                    prev_char = Some(next_ch);
                    char_indices.next();
                } else {
                    break;
                }
            }

            if end > start {
                if let Some(raw_tag) = line.get(start..end) {
                    let candidate = raw_tag.trim_end_matches('/');
                    if is_valid_obsidian_tag(candidate, line.get(..idx).unwrap_or("")) {
                        tags.push(candidate.to_string());
                    }
                }
            }
            continue;
        }
        prev_char = Some(ch);
    }

    tags
}

fn find_url_spans(line: &str) -> Vec<(usize, usize)> {
    if !line.contains("http") {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut search_from = 0usize;
    while let Some(tail) = line.get(search_from..) {
        let next_http = tail.find("http://");
        let next_https = tail.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(offset) = rel else {
            break;
        };
        let start = search_from + offset;
        let rest = line.get(start..).unwrap_or("");
        let len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\''))
            .unwrap_or(rest.len());
        let end = start + len;
        spans.push((start, end));
        search_from = end.max(start + 1);
    }
    spans
}

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '-' | '_')
}

fn is_valid_obsidian_tag(tag: &str, prefix_before_hash: &str) -> bool {
    if tag.is_empty() || tag.starts_with('/') || tag.contains("//") {
        return false;
    }
    // Must contain at least one non-digit character (Obsidian ignores `#123`)
    if tag.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    // Reject hex colors like `#ff00aa`, `#fff`, `#ffffff`, `#00ff0080`, `#1a2b3c`
    if is_hex_color(tag, prefix_before_hash) {
        return false;
    }
    true
}

fn is_hex_color(tag: &str, prefix_before_hash: &str) -> bool {
    let len = tag.len();
    if !matches!(len, 3 | 4 | 6 | 8) {
        return false;
    }
    if !tag.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let has_digit = tag.bytes().any(|b| b.is_ascii_digit());
    let all_same = tag
        .as_bytes()
        .first()
        .is_some_and(|&f| tag.bytes().all(|b| b.eq_ignore_ascii_case(&f)));
    if has_digit || all_same {
        return true;
    }
    // Pure hex letters (e.g. `#abcdef`) in CSS color context
    let lower_prefix = prefix_before_hash.trim_end().to_lowercase();
    lower_prefix.ends_with(':')
        || lower_prefix.ends_with('=')
        || lower_prefix.ends_with("color")
        || lower_prefix.ends_with("hex")
}

/// Parse Dataview inline fields: `[key:: value]`, `(key:: value)`, and bare `key:: value`.
fn parse_inline_fields(line: &str, excluded_spans: &[(usize, usize)]) -> Vec<(String, YamlValue)> {
    let mut fields = Vec::new();
    let mut used_spans: Vec<(usize, usize)> = Vec::new();

    // 1. Bracketed `[key:: value]` and parenthesized `(key:: value)`
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let open = match bytes.get(i) {
            Some(&b'[') => Some((b'[', b']')),
            Some(&b'(') => Some((b'(', b')')),
            _ => None,
        };
        if let Some((open_b, close_b)) = open {
            if !is_in_spans(i, excluded_spans) {
                if let Some(close_idx) = find_delimited_close(line, i + 1, open_b, close_b) {
                    if !overlaps_spans(i, close_idx + 1, excluded_spans) {
                        if let Some(inner) = line.get(i + 1..close_idx) {
                            if let Some((k, v)) = split_inline_field_pair(inner) {
                                fields.push((k, parse_flow_or_scalar(v)));
                                used_spans.push((i, close_idx + 1));
                                i = close_idx + 1;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }

    // 2. Bare line-level `key:: value` (excluding spans already matched or inside links/code)
    let mut trimmed = line.trim_start();
    // Strip optional list marker `- `, `* `, `+ `
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        // Don't treat task checkbox prefix as bare field key
        if !rest.starts_with('[') {
            trimmed = rest;
        }
    }
    let offset = line.len().saturating_sub(trimmed.len());
    if let Some(sep) = trimmed.find("::") {
        let abs_sep = offset + sep;
        let after_sep = trimmed.get(sep + 2..).unwrap_or("");
        // Require whitespace after `::` (or end-of-line) to avoid Rust `std::fmt` paths
        let sep_valid = after_sep.is_empty() || after_sep.starts_with(char::is_whitespace);
        if sep_valid && !is_in_spans(abs_sep, excluded_spans) && !is_in_spans(abs_sep, &used_spans)
        {
            if let Some(raw_key) = trimmed.get(..sep) {
                let key = strip_inline_key_emphasis(raw_key.trim());
                if is_valid_field_key(key) {
                    let val = after_sep.trim();
                    fields.push((key.to_string(), parse_flow_or_scalar(val)));
                }
            }
        }
    }

    fields
}

fn find_delimited_close(line: &str, start: usize, open_b: u8, close_b: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 1usize;
    let mut i = start;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == open_b {
            depth += 1;
        } else if b == close_b {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn strip_inline_key_emphasis(s: &str) -> &str {
    for marker in ["**", "__", "*", "_"] {
        if let Some(inner) = s.strip_prefix(marker).and_then(|t| t.strip_suffix(marker)) {
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    s
}

fn split_inline_field_pair(inner: &str) -> Option<(String, &str)> {
    let (raw_key, raw_val) = inner.split_once("::")?;
    let key = strip_inline_key_emphasis(raw_key.trim());
    if !is_valid_field_key(key) {
        return None;
    }
    Some((key.to_string(), raw_val.trim()))
}

fn is_valid_field_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 64 {
        return false;
    }
    let first_ok = key
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    first_ok
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
}

fn parse_task(
    line: &str,
    path: &str,
    line_no: usize,
    line_tags: &[String],
    line_fields: &[(String, YamlValue)],
) -> Option<Task> {
    let mut rest = line.trim_start();
    // Support tasks inside blockquotes/callouts
    while let Some(after_gt) = rest.strip_prefix('>') {
        rest = after_gt.trim_start();
    }

    // Match list bullet: `- `, `* `, `+ `, or `1. `
    let after_bullet = if let Some(r) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        r
    } else {
        let digit_count = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digit_count > 0 {
            let tail = rest.get(digit_count..)?;
            tail.strip_prefix(". ")
                .or_else(|| tail.strip_prefix(") "))?
        } else {
            return None;
        }
    };

    let after_open = after_bullet.strip_prefix('[')?;
    let mut chars = after_open.chars();
    let status_char = chars.next()?;
    if chars.next() != Some(']') {
        return None;
    }
    let remainder = chars.as_str();
    if !remainder.is_empty() && !remainder.starts_with(char::is_whitespace) {
        return None;
    }

    let status = TaskStatus::from_char(status_char);
    let mut fields_map = BTreeMap::new();
    for (k, v) in line_fields {
        fields_map.insert(k.clone(), v.clone());
    }

    let text = remainder.trim().to_string();
    let mut meta = parse_obsidian_tasks_emoji_meta(&text);

    // Sync emoji metadata into inline_fields (and vice-versa) so Dataview queries work uniformly
    sync_task_meta_field(&mut meta.due, &mut fields_map, "due");
    sync_task_meta_field(&mut meta.scheduled, &mut fields_map, "scheduled");
    sync_task_meta_field(&mut meta.start, &mut fields_map, "start");
    sync_task_meta_field(&mut meta.created, &mut fields_map, "created");
    sync_task_meta_field(&mut meta.completion, &mut fields_map, "completion");
    sync_task_meta_field(&mut meta.cancelled, &mut fields_map, "cancelled");
    sync_task_meta_field(&mut meta.priority, &mut fields_map, "priority");
    sync_task_meta_field(&mut meta.recurrence, &mut fields_map, "recurrence");

    Some(Task {
        path: path.to_string(),
        line: line_no,
        status,
        status_char: status.status_char(),
        completed: status.is_completed(),
        text,
        tags: line_tags.to_vec(),
        inline_fields: fields_map,
        due: meta.due,
        scheduled: meta.scheduled,
        start: meta.start,
        created: meta.created,
        completion: meta.completion,
        cancelled: meta.cancelled,
        priority: meta.priority,
        recurrence: meta.recurrence,
    })
}

#[derive(Default)]
struct TaskEmojiMeta {
    due: Option<String>,
    scheduled: Option<String>,
    start: Option<String>,
    created: Option<String>,
    completion: Option<String>,
    cancelled: Option<String>,
    priority: Option<String>,
    recurrence: Option<String>,
}

fn sync_task_meta_field(
    slot: &mut Option<String>,
    fields_map: &mut BTreeMap<String, YamlValue>,
    key: &str,
) {
    if let Some(val) = slot.as_ref() {
        if lookup_map_path(fields_map, key).is_none() {
            fields_map.insert(key.to_string(), YamlValue::String(val.clone()));
        }
    } else if let Some(v) = lookup_map_path(fields_map, key) {
        let disp = v.display_string();
        if !disp.is_empty() {
            *slot = Some(disp);
        }
    }
}

fn parse_obsidian_tasks_emoji_meta(text: &str) -> TaskEmojiMeta {
    let mut meta = TaskEmojiMeta::default();
    for (idx, ch) in text.char_indices() {
        let after_ch = idx + ch.len_utf8();
        // Skip optional variation selector-16 (U+FE0F)
        let after_emoji = if text
            .get(after_ch..)
            .is_some_and(|s| s.starts_with('\u{fe0f}'))
        {
            after_ch + '\u{fe0f}'.len_utf8()
        } else {
            after_ch
        };
        let rest = text.get(after_emoji..).unwrap_or("");
        match ch {
            '📅' | '📆' | '🗓' => {
                if meta.due.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.due = Some(date.to_string());
                    }
                }
            }
            '⏳' => {
                if meta.scheduled.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.scheduled = Some(date.to_string());
                    }
                }
            }
            '🛫' => {
                if meta.start.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.start = Some(date.to_string());
                    }
                }
            }
            '➕' => {
                if meta.created.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.created = Some(date.to_string());
                    }
                }
            }
            '✅' => {
                if meta.completion.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.completion = Some(date.to_string());
                    }
                }
            }
            '❌' => {
                if meta.cancelled.is_none() {
                    if let Some(date) = extract_leading_iso_date(rest) {
                        meta.cancelled = Some(date.to_string());
                    }
                }
            }
            '🔺' => {
                if meta.priority.is_none() {
                    meta.priority = Some("highest".to_string());
                }
            }
            '⏫' => {
                if meta.priority.is_none() {
                    meta.priority = Some("high".to_string());
                }
            }
            '🔼' => {
                if meta.priority.is_none() {
                    meta.priority = Some("medium".to_string());
                }
            }
            '🔽' => {
                if meta.priority.is_none() {
                    meta.priority = Some("low".to_string());
                }
            }
            '⏬' => {
                if meta.priority.is_none() {
                    meta.priority = Some("lowest".to_string());
                }
            }
            '🔁' if meta.recurrence.is_none() => {
                let rule = extract_recurrence_rule(rest);
                if !rule.is_empty() {
                    meta.recurrence = Some(rule);
                }
            }
            _ => {}
        }
    }
    meta
}

fn extract_leading_iso_date(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    let cand = trimmed.get(..10)?;
    let bytes = cand.as_bytes();
    let is_iso = bytes
        .get(0..4)
        .is_some_and(|b| b.iter().all(u8::is_ascii_digit))
        && bytes.get(4) == Some(&b'-')
        && bytes
            .get(5..7)
            .is_some_and(|b| b.iter().all(u8::is_ascii_digit))
        && bytes.get(7) == Some(&b'-')
        && bytes
            .get(8..10)
            .is_some_and(|b| b.iter().all(u8::is_ascii_digit));
    if !is_iso {
        return None;
    }
    // Ensure date isn't immediately followed by another digit
    if trimmed.as_bytes().get(10).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let m: u32 = cand.get(5..7)?.parse().ok()?;
    let d: u32 = cand.get(8..10)?.parse().ok()?;
    if (1..=12).contains(&m) && (1..=31).contains(&d) {
        Some(cand)
    } else {
        None
    }
}

fn extract_recurrence_rule(s: &str) -> String {
    let trimmed = s.trim_start();
    let mut end = trimmed.len();
    for (idx, ch) in trimmed.char_indices() {
        if matches!(
            ch,
            '📅' | '📆'
                | '🗓'
                | '⏳'
                | '🛫'
                | '➕'
                | '✅'
                | '❌'
                | '🔺'
                | '⏫'
                | '🔼'
                | '🔽'
                | '⏬'
                | '🔁'
                | '#'
                | '['
                | '('
        ) {
            end = idx;
            break;
        }
    }
    trimmed.get(..end).unwrap_or("").trim().to_string()
}
