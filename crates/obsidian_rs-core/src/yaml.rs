use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Dynamic YAML value parsed from Obsidian frontmatter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum YamlValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    List(Vec<YamlValue>),
    Map(BTreeMap<String, YamlValue>),
}

impl YamlValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            YamlValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            YamlValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            YamlValue::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            YamlValue::Int(i) => Some(*i as f64),
            YamlValue::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[YamlValue]> {
        match self {
            YamlValue::List(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&BTreeMap<String, YamlValue>> {
        match self {
            YamlValue::Map(map) => Some(map),
            _ => None,
        }
    }

    /// Resolve a dotted property path such as `meta.owner` inside nested YAML maps.
    pub fn get_path(&self, dotted: &str) -> Option<&YamlValue> {
        let mut cur = self;
        for segment in dotted.split('.') {
            let map = cur.as_map()?;
            if let Some(next) = map.get(segment) {
                cur = next;
            } else {
                // Case-insensitive fallback for Obsidian / Dataview property lookups
                let lower = segment.to_lowercase();
                let found = map
                    .iter()
                    .find(|(k, _)| k.to_lowercase() == lower)
                    .map(|(_, v)| v)?;
                cur = found;
            }
        }
        Some(cur)
    }

    /// Convert a scalar or list into a flat list of non-empty strings (for tags/aliases/cssclasses).
    pub fn to_string_list(&self) -> Vec<String> {
        match self {
            YamlValue::Null => Vec::new(),
            YamlValue::String(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Vec::new()
                } else {
                    vec![trimmed.to_string()]
                }
            }
            YamlValue::Bool(b) => vec![b.to_string()],
            YamlValue::Int(i) => vec![i.to_string()],
            YamlValue::Float(f) => vec![f.to_string()],
            YamlValue::List(items) => {
                let mut out = Vec::new();
                for item in items {
                    out.extend(item.to_string_list());
                }
                out
            }
            YamlValue::Map(_) => Vec::new(),
        }
    }

    pub fn display_string(&self) -> String {
        match self {
            YamlValue::Null => String::new(),
            YamlValue::Bool(b) => b.to_string(),
            YamlValue::Int(i) => i.to_string(),
            YamlValue::Float(f) => {
                if f.fract() == 0.0 {
                    format!("{f:.1}")
                } else {
                    f.to_string()
                }
            }
            YamlValue::String(s) => s.clone(),
            YamlValue::List(items) => items
                .iter()
                .map(YamlValue::display_string)
                .collect::<Vec<_>>()
                .join(", "),
            YamlValue::Map(map) => {
                let parts: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.display_string()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }
}

/// Extract YAML frontmatter lines (if present at the very top of a note) and return
/// `(parsed_properties, body_start_line_index)`.
///
/// Supports UTF-8 BOM, `\r\n` line endings, and `---` or `...` closing fence.
pub fn parse_frontmatter(lines: &[&str]) -> (BTreeMap<String, YamlValue>, usize) {
    let first = match lines.first() {
        Some(line) => line.strip_prefix('\u{feff}').unwrap_or(line).trim_end(),
        None => return (BTreeMap::new(), 0),
    };
    if first != "---" {
        return (BTreeMap::new(), 0);
    }

    let mut close_idx = None;
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            close_idx = Some(idx);
            break;
        }
    }

    let Some(end) = close_idx else {
        // Unclosed frontmatter fence: treat the whole file as body (matches Obsidian behavior)
        return (BTreeMap::new(), 0);
    };

    let yaml_lines = match lines.get(1..end) {
        Some(slice) => slice,
        None => return (BTreeMap::new(), end + 1),
    };

    let props = parse_yaml_document(yaml_lines);
    (props, end + 1)
}

/// Parse a YAML mapping document from lines. Never panics on malformed input.
pub fn parse_yaml_document(lines: &[&str]) -> BTreeMap<String, YamlValue> {
    let mut parser = YamlParser { lines, pos: 0 };
    parser.parse_mapping(0, 0)
}

const MAX_YAML_DEPTH: usize = 32;

struct YamlParser<'a> {
    lines: &'a [&'a str],
    pos: usize,
}

impl<'a> YamlParser<'a> {
    fn skip_blank_and_comments(&mut self) {
        while let Some(line) = self.lines.get(self.pos) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn current_indent(&self) -> Option<usize> {
        let line = self.lines.get(self.pos)?;
        Some(leading_spaces(line))
    }

    fn parse_mapping(&mut self, min_indent: usize, depth: usize) -> BTreeMap<String, YamlValue> {
        let mut map = BTreeMap::new();
        if depth > MAX_YAML_DEPTH {
            return map;
        }

        let mut expected_indent: Option<usize> = None;

        while self.pos < self.lines.len() {
            self.skip_blank_and_comments();
            let Some(line) = self.lines.get(self.pos).copied() else {
                break;
            };
            let indent = leading_spaces(line);
            if indent < min_indent {
                break;
            }
            if let Some(exp) = expected_indent {
                if indent < exp {
                    break;
                }
                if indent > exp {
                    // Stray over-indented line inside mapping; consume safely
                    self.pos += 1;
                    continue;
                }
            }

            let trimmed = line.trim();
            if trimmed.starts_with("- ") || trimmed == "-" {
                // Sequence item at mapping level ends this mapping
                break;
            }

            let Some((raw_key, rest)) = split_yaml_key_value(trimmed) else {
                self.pos += 1;
                continue;
            };

            let key = unquote_yaml_key(raw_key);
            if key.is_empty() {
                self.pos += 1;
                continue;
            }

            if expected_indent.is_none() {
                expected_indent = Some(indent);
            }

            self.pos += 1;
            let value = self.parse_value_after_colon(rest, indent, depth + 1);
            map.insert(key, value);
        }

        map
    }

    fn parse_value_after_colon(
        &mut self,
        rest: &str,
        parent_indent: usize,
        depth: usize,
    ) -> YamlValue {
        if depth > MAX_YAML_DEPTH {
            return YamlValue::Null;
        }

        let clean = strip_inline_comment(rest).trim();

        // Block scalar indicators: |, |-, |+, >, >-, >+
        if matches!(clean, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            let folded = clean.starts_with('>');
            let chomp_strip = clean.ends_with('-');
            return YamlValue::String(self.parse_block_scalar(parent_indent, folded, chomp_strip));
        }

        if !clean.is_empty() {
            return parse_flow_or_scalar(clean);
        }

        // Value is on subsequent lines (or null if next line is dedented / another key)
        self.skip_blank_and_comments();
        let Some(next_line) = self.lines.get(self.pos).copied() else {
            return YamlValue::Null;
        };
        let next_indent = leading_spaces(next_line);
        let next_trimmed = next_line.trim();

        // YAML allows sequences at the same indent as the parent key (`tags:\n- foo`)
        if next_indent >= parent_indent && (next_trimmed.starts_with("- ") || next_trimmed == "-") {
            return YamlValue::List(self.parse_sequence(next_indent, depth + 1));
        }

        if next_indent > parent_indent {
            return YamlValue::Map(self.parse_mapping(next_indent, depth + 1));
        }

        YamlValue::Null
    }

    fn parse_sequence(&mut self, seq_indent: usize, depth: usize) -> Vec<YamlValue> {
        let mut items = Vec::new();
        if depth > MAX_YAML_DEPTH {
            return items;
        }

        while self.pos < self.lines.len() {
            self.skip_blank_and_comments();
            let Some(line) = self.lines.get(self.pos).copied() else {
                break;
            };
            let indent = leading_spaces(line);
            if indent != seq_indent {
                break;
            }
            let trimmed = line.trim();
            let after_dash = if trimmed == "-" {
                ""
            } else if let Some(rest) = trimmed.strip_prefix("- ") {
                rest
            } else {
                break;
            };

            self.pos += 1;
            let clean = strip_inline_comment(after_dash).trim();

            if clean.is_empty() {
                self.skip_blank_and_comments();
                if let Some(child_indent) = self.current_indent() {
                    if child_indent > seq_indent {
                        let child_trimmed = self
                            .lines
                            .get(self.pos)
                            .map(|l| l.trim())
                            .unwrap_or_default();
                        if child_trimmed.starts_with("- ") || child_trimmed == "-" {
                            items.push(YamlValue::List(
                                self.parse_sequence(child_indent, depth + 1),
                            ));
                        } else {
                            items.push(YamlValue::Map(self.parse_mapping(child_indent, depth + 1)));
                        }
                        continue;
                    }
                }
                items.push(YamlValue::Null);
            } else if let Some((raw_key, rest)) = split_yaml_key_value(clean) {
                // Inline map entry inside a sequence item: `- key: val\n  key2: val2`
                let key = unquote_yaml_key(raw_key);
                let item_indent = seq_indent + 2;
                let mut item_map = BTreeMap::new();
                let first_val = self.parse_value_after_colon(rest, item_indent, depth + 1);
                if !key.is_empty() {
                    item_map.insert(key, first_val);
                }
                // Merge any subsequent indented keys belonging to this sequence item
                let extra = self.parse_mapping(item_indent, depth + 1);
                for (k, v) in extra {
                    item_map.insert(k, v);
                }
                items.push(YamlValue::Map(item_map));
            } else {
                items.push(parse_flow_or_scalar(clean));
            }
        }

        items
    }

    fn parse_block_scalar(
        &mut self,
        parent_indent: usize,
        folded: bool,
        chomp_strip: bool,
    ) -> String {
        let mut block_lines: Vec<String> = Vec::new();
        let mut content_indent: Option<usize> = None;

        while let Some(line) = self.lines.get(self.pos).copied() {
            if line.trim().is_empty() {
                block_lines.push(String::new());
                self.pos += 1;
                continue;
            }
            let indent = leading_spaces(line);
            if indent <= parent_indent {
                break;
            }
            let ci = *content_indent.get_or_insert(indent);
            let slice = line.get(ci.min(line.len())..).unwrap_or("");
            block_lines.push(slice.trim_end().to_string());
            self.pos += 1;
        }

        while block_lines.last().is_some_and(|l| l.is_empty()) {
            block_lines.pop();
        }

        let mut out = if folded {
            block_lines.join(" ")
        } else {
            block_lines.join("\n")
        };
        if !chomp_strip && !out.is_empty() {
            // Keep clean trimmed value without trailing newline for Obsidian ergonomics
            out = out.trim_end().to_string();
        }
        out
    }
}

fn leading_spaces(line: &str) -> usize {
    line.bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .map(|b| if b == b'\t' { 2 } else { 1 })
        .sum()
}

/// Split `key: value` respecting single and double quotes around keys.
fn split_yaml_key_value(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if in_double && b == b'\\' {
            escape = true;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && b == b':' {
            let next = bytes.get(idx + 1).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                let key = s.get(..idx)?;
                let rest = s.get(idx + 1..).unwrap_or("");
                return Some((key.trim(), rest));
            }
        }
    }
    None
}

fn unquote_yaml_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        if let (Some(first), Some(last)) = (trimmed.as_bytes().first(), trimmed.as_bytes().last()) {
            if (*first == b'"' && *last == b'"') || (*first == b'\'' && *last == b'\'') {
                return trimmed.get(1..trimmed.len() - 1).unwrap_or("").to_string();
            }
        }
    }
    trimmed.to_string()
}

fn strip_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;

    for (idx, &b) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if in_double && b == b'\\' {
            escape = true;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        match b {
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            b'#' if depth_bracket == 0 && depth_brace == 0 => {
                let prev = idx.checked_sub(1).and_then(|p| bytes.get(p).copied());
                if matches!(prev, Some(b' ' | b'\t')) {
                    return s.get(..idx).unwrap_or(s);
                }
            }
            _ => {}
        }
    }
    s
}

/// Parse a flow sequence `[...]`, flow map `{...}`, or scalar YAML value.
pub fn parse_flow_or_scalar(raw: &str) -> YamlValue {
    let s = raw.trim();
    if s.is_empty() {
        return YamlValue::Null;
    }

    if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
        let inner = s.get(1..s.len() - 1).unwrap_or("").trim();
        if inner.is_empty() {
            return YamlValue::List(Vec::new());
        }
        let parts = split_flow_items(inner);
        let items = parts
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .map(parse_flow_or_scalar)
            .collect();
        return YamlValue::List(items);
    }

    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        let inner = s.get(1..s.len() - 1).unwrap_or("").trim();
        let mut map = BTreeMap::new();
        if !inner.is_empty() {
            for entry in split_flow_items(inner) {
                if let Some((k, v)) = split_yaml_key_value(entry.trim()) {
                    let key = unquote_yaml_key(k);
                    if !key.is_empty() {
                        map.insert(key, parse_flow_or_scalar(v));
                    }
                }
            }
        }
        return YamlValue::Map(map);
    }

    parse_scalar(s)
}

fn split_flow_items(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if in_double && b == b'\\' {
            escape = true;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        match b {
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            b',' if depth_bracket == 0 && depth_brace == 0 => {
                if let Some(part) = s.get(start..idx) {
                    parts.push(part);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }

    if let Some(tail) = s.get(start..) {
        parts.push(tail);
    }
    parts
}

pub fn parse_scalar(s: &str) -> YamlValue {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return YamlValue::Null;
    }

    // Quoted strings always stay strings
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = trimmed.get(1..trimmed.len() - 1).unwrap_or("");
        return YamlValue::String(unescape_double_quoted(inner));
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        let inner = trimmed.get(1..trimmed.len() - 1).unwrap_or("");
        return YamlValue::String(inner.replace("''", "'"));
    }

    match trimmed {
        "null" | "Null" | "NULL" | "~" => return YamlValue::Null,
        "true" | "True" | "TRUE" => return YamlValue::Bool(true),
        "false" | "False" | "FALSE" => return YamlValue::Bool(false),
        _ => {}
    }

    // Preserve ISO dates (YYYY-MM-DD...) as strings
    if is_iso_date(trimmed) {
        return YamlValue::String(trimmed.to_string());
    }

    // Parse integer (avoid leading zeros like "007" which users expect as strings/IDs)
    if is_plain_integer(trimmed) {
        if let Ok(i) = trimmed.parse::<i64>() {
            return YamlValue::Int(i);
        }
    }

    // Parse finite float
    if is_plain_float(trimmed) {
        if let Ok(f) = trimmed.parse::<f64>() {
            if f.is_finite() {
                return YamlValue::Float(f);
            }
        }
    }

    YamlValue::String(trimmed.to_string())
}

fn unescape_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 10 {
        return false;
    }
    let digits_ok = b
        .get(0..4)
        .is_some_and(|y| y.iter().all(u8::is_ascii_digit))
        && b.get(4) == Some(&b'-')
        && b.get(5..7)
            .is_some_and(|m| m.iter().all(u8::is_ascii_digit))
        && b.get(7) == Some(&b'-')
        && b.get(8..10)
            .is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    digits_ok
}

fn is_plain_integer(s: &str) -> bool {
    let digits = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !(digits.len() > 1 && digits.starts_with('0'))
}

fn is_plain_float(s: &str) -> bool {
    let body = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    if body.is_empty() || !body.contains('.') {
        return false;
    }
    let mut seen_dot = false;
    let mut digits = 0usize;
    for b in body.bytes() {
        if b == b'.' {
            if seen_dot {
                return false;
            }
            seen_dot = true;
        } else if b.is_ascii_digit() {
            digits += 1;
        } else {
            return false;
        }
    }
    digits > 0
}

/// Parsed frontmatter block: `(raw_yaml_inner, parsed_properties)`.
pub type FrontmatterSection = (String, BTreeMap<String, YamlValue>);

/// Split a Markdown note into `(Option<(raw_yaml_inner, parsed_map)>, body_after_frontmatter)`.
/// Line endings are normalized to `\n`.
pub fn split_frontmatter_and_body(content: &str) -> (Option<FrontmatterSection>, String) {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
    let lines: Vec<&str> = stripped.split('\n').collect();
    let (props, body_start) = parse_frontmatter(&lines);
    if body_start == 0 {
        return (None, stripped.to_string());
    }
    let raw_yaml = lines
        .get(1..body_start.saturating_sub(1))
        .map(|slice| slice.join("\n"))
        .unwrap_or_default();
    let body = lines
        .get(body_start..)
        .map(|slice| slice.join("\n"))
        .unwrap_or_default();
    (Some((raw_yaml, props)), body)
}

/// Deterministically serialize a `BTreeMap<String, YamlValue>` into clean YAML frontmatter body
/// (without `---` fences). Keys are emitted in canonical sorted `BTreeMap` order.
pub fn serialize_yaml_document(map: &BTreeMap<String, YamlValue>) -> String {
    let mut out = String::new();
    for (k, v) in map {
        out.push_str(&serialize_yaml_entry(k, v, 0));
    }
    out
}

/// Serialize a single `key: value` YAML entry at `indent` spaces (always ending with `\n`).
pub fn serialize_yaml_entry(key: &str, value: &YamlValue, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let safe_key = format_yaml_key(key);
    match value {
        YamlValue::Null => format!("{pad}{safe_key}: null\n"),
        YamlValue::Bool(b) => format!("{pad}{safe_key}: {b}\n"),
        YamlValue::Int(i) => format!("{pad}{safe_key}: {i}\n"),
        YamlValue::Float(f) => {
            if f.is_finite() {
                if f.fract() == 0.0 {
                    format!("{pad}{safe_key}: {f:.1}\n")
                } else {
                    format!("{pad}{safe_key}: {f}\n")
                }
            } else {
                format!("{pad}{safe_key}: null\n")
            }
        }
        YamlValue::String(s) => {
            if s.contains('\n') {
                let mut block = format!("{pad}{safe_key}: |\n");
                let child_pad = " ".repeat(indent + 2);
                for line in s.split('\n') {
                    if line.is_empty() {
                        block.push('\n');
                    } else {
                        block.push_str(&child_pad);
                        block.push_str(line);
                        block.push('\n');
                    }
                }
                block
            } else {
                format!("{pad}{safe_key}: {}\n", format_yaml_scalar_str(s))
            }
        }
        YamlValue::List(items) => {
            if items.is_empty() {
                return format!("{pad}{safe_key}: []\n");
            }
            let all_simple = items.iter().all(|it| {
                matches!(
                    it,
                    YamlValue::Bool(_) | YamlValue::Int(_) | YamlValue::Float(_) | YamlValue::Null
                ) || matches!(it, YamlValue::String(s) if !s.contains('\n') && s.len() <= 48)
            });
            if all_simple && items.len() <= 6 {
                let rendered: Vec<String> = items.iter().map(format_yaml_inline_scalar).collect();
                let inline = format!("[{}]", rendered.join(", "));
                if inline.len() <= 80 {
                    return format!("{pad}{safe_key}: {inline}\n");
                }
            }
            let mut out = format!("{pad}{safe_key}:\n");
            let child_pad = " ".repeat(indent + 2);
            for item in items {
                match item {
                    YamlValue::Map(m) => {
                        if m.is_empty() {
                            out.push_str(&format!("{child_pad}- {{}}\n"));
                        } else {
                            for (idx, (mk, mv)) in m.iter().enumerate() {
                                let entry = serialize_yaml_entry(mk, mv, indent + 4);
                                if idx == 0 {
                                    let trimmed = entry.trim_start();
                                    out.push_str(&format!("{child_pad}- {trimmed}"));
                                } else {
                                    out.push_str(&entry);
                                }
                            }
                        }
                    }
                    YamlValue::List(_) => {
                        out.push_str(&format!(
                            "{child_pad}- {}\n",
                            format_yaml_inline_scalar(item)
                        ));
                    }
                    _ => {
                        out.push_str(&format!(
                            "{child_pad}- {}\n",
                            format_yaml_inline_scalar(item)
                        ));
                    }
                }
            }
            out
        }
        YamlValue::Map(m) => {
            if m.is_empty() {
                return format!("{pad}{safe_key}: {{}}\n");
            }
            let mut out = format!("{pad}{safe_key}:\n");
            for (mk, mv) in m {
                out.push_str(&serialize_yaml_entry(mk, mv, indent + 2));
            }
            out
        }
    }
}

fn format_yaml_key(key: &str) -> String {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && b != b'_' && b != b'-' && b != b'.')
    {
        format!("\"{}\"", escape_yaml_double_quoted(key))
    } else {
        key.to_string()
    }
}

fn format_yaml_inline_scalar(val: &YamlValue) -> String {
    match val {
        YamlValue::Null => "null".to_string(),
        YamlValue::Bool(b) => b.to_string(),
        YamlValue::Int(i) => i.to_string(),
        YamlValue::Float(f) => {
            if f.is_finite() {
                if f.fract() == 0.0 {
                    format!("{f:.1}")
                } else {
                    f.to_string()
                }
            } else {
                "null".to_string()
            }
        }
        YamlValue::String(s) => format_yaml_scalar_str(s),
        YamlValue::List(items) => {
            let parts: Vec<String> = items.iter().map(format_yaml_inline_scalar).collect();
            format!("[{}]", parts.join(", "))
        }
        YamlValue::Map(m) => {
            let parts: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{}: {}", format_yaml_key(k), format_yaml_inline_scalar(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// Format a YAML string scalar safely so that re-parsing yields the exact same `YamlValue::String`.
pub fn format_yaml_scalar_str(s: &str) -> String {
    if needs_yaml_quotes(s) {
        format!("\"{}\"", escape_yaml_double_quoted(s))
    } else {
        s.to_string()
    }
}

fn needs_yaml_quotes(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with(' ') || s.ends_with(' ') || s.starts_with('\t') || s.ends_with('\t') {
        return true;
    }
    if matches!(
        s,
        "null" | "Null" | "NULL" | "~" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
    ) {
        return true;
    }
    if !is_iso_date(s) && (is_plain_integer(s) || is_plain_float(s)) {
        return true;
    }
    if s.starts_with('-')
        || s.starts_with('?')
        || s.starts_with(':')
        || s.starts_with('#')
        || s.starts_with('&')
        || s.starts_with('*')
        || s.starts_with('!')
        || s.starts_with('|')
        || s.starts_with('>')
        || s.starts_with('\'')
        || s.starts_with('"')
        || s.starts_with('%')
        || s.starts_with('@')
        || s.starts_with('`')
        || s.starts_with('[')
        || s.starts_with(']')
        || s.starts_with('{')
        || s.starts_with('}')
    {
        return true;
    }
    s.contains(": ")
        || s.contains(" #")
        || s.contains('\n')
        || s.contains('\r')
        || s.contains('\t')
        || s.contains(',')
        || s.contains('[')
        || s.contains(']')
        || s.contains('{')
        || s.contains('}')
        || s.contains('"')
        || s.ends_with(':')
}

fn escape_yaml_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}
