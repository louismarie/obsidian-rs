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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootnoteDef {
    pub id: String,
    pub text: String,
    pub line: usize,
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
    let mut footnote_refs: Vec<String> = Vec::new();
    let mut footnote_defs: Vec<FootnoteDef> = Vec::new();
    let mut block_ids: Vec<BlockId> = Vec::new();
    let mut tasks: Vec<Task> = Vec::new();

    let mut fence: Option<(u8, usize)> = None;
    let mut active_callout: Option<usize> = None;
    let mut active_footnote: Option<usize> = None;
    let mut code_spans: Vec<(usize, usize)> = Vec::new();
    let mut excluded_spans: Vec<(usize, usize)> = Vec::new();

    for (idx, &raw_line) in lines.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        // Handle fenced code blocks (``` or ~~~), including inside blockquotes
        let fence_check_line = strip_blockquote_prefix_for_fence(line);
        if let Some((fence_ch, fence_len)) = fence {
            if is_closing_fence(fence_check_line, fence_ch, fence_len) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = detect_opening_fence(fence_check_line) {
            fence = Some(opened);
            active_callout = None;
            active_footnote = None;
            continue;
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

        // Callouts: `> [!note] Title` and continuation `> body`
        if line.contains('>') {
            if let Some(callout) = parse_callout_header(line, line_no) {
                callouts.push(callout);
                active_callout = Some(callouts.len() - 1);
            } else if let Some(c_idx) = active_callout {
                let trimmed_start = line.trim_start();
                if let Some(rest) = trimmed_start.strip_prefix('>') {
                    let body_part = rest.strip_prefix(' ').unwrap_or(rest);
                    if let Some(c) = callouts.get_mut(c_idx) {
                        if !c.body.is_empty() {
                            c.body.push('\n');
                        }
                        c.body.push_str(body_part);
                    }
                } else {
                    active_callout = None;
                }
            }
        } else {
            active_callout = None;
        }

        // Footnote definition: `[^id]: text`
        if line.contains("[^") {
            if let Some(def) = parse_footnote_def(line, line_no) {
                footnote_defs.push(def);
                active_footnote = Some(footnote_defs.len() - 1);
            }
        }

        // Compute inline code spans on this line once (reusing buffer)
        code_spans.clear();
        if line.contains('`') {
            find_inline_code_spans_into(line, &mut code_spans);
        }

        // Block IDs: trailing `^my-block-id` or standalone `^my-block-id`
        if line.contains('^') {
            if let Some(bid) = parse_block_id(line, &code_spans) {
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
        excluded_spans.clear();
        excluded_spans.extend_from_slice(&code_spans);
        if line.contains("[[") {
            parse_wikilinks_and_embeds(
                line,
                line_no,
                &code_spans,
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

        // Footnote references `[^id]`
        if line.contains("[^") {
            parse_footnote_refs(line, &excluded_spans, &mut footnote_refs);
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

fn detect_opening_fence(line: &str) -> Option<(u8, usize)> {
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
    Some((first, count))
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

fn parse_callout_header(line: &str, line_no: usize) -> Option<Callout> {
    let trimmed = line.trim_start();
    let after_gt = trimmed.strip_prefix('>')?.trim_start();
    let after_open = after_gt.strip_prefix("[!")?;
    let close_bracket = after_open.find(']')?;
    let raw_type = after_open.get(..close_bracket)?.trim();
    if raw_type.is_empty()
        || !raw_type
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }

    let mut rest = after_open.get(close_bracket + 1..).unwrap_or("");
    let foldable = if let Some(after_fold) = rest.strip_prefix('-') {
        if after_fold.is_empty() || after_fold.starts_with(char::is_whitespace) {
            rest = after_fold;
            Some(FoldState::Collapsed)
        } else {
            None
        }
    } else if let Some(after_fold) = rest.strip_prefix('+') {
        if after_fold.is_empty() || after_fold.starts_with(char::is_whitespace) {
            rest = after_fold;
            Some(FoldState::Expanded)
        } else {
            None
        }
    } else {
        None
    };

    let callout_type = raw_type.to_lowercase();
    let title = rest.trim().to_string();

    Some(Callout {
        callout_type,
        title,
        foldable,
        line: line_no,
        body: String::new(),
    })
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
