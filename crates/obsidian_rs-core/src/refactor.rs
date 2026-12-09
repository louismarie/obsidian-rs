use crate::bases::is_base_path;
use crate::error::VaultError;
use crate::parser::normalize_vault_path;
use crate::templates::{atomic_write_file, resolve_confined_vault_path};
use crate::yaml::parse_frontmatter;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Kind of vault-wide refactoring operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefactorKind {
    Tag,
    Property,
}

/// A single recorded line-level rewrite performed by the vault-wide refactorer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefactorChange {
    pub file: String,
    pub line: usize,
    pub location: String,
    pub before: String,
    pub after: String,
}

/// Complete deterministic report of a vault-wide tag or property refactor (or `--dry-run`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefactorReport {
    pub kind: RefactorKind,
    pub old_value: String,
    pub new_value: String,
    pub dry_run: bool,
    pub files_modified: Vec<String>,
    pub total_replacements: usize,
    pub frontmatter_updates: usize,
    pub inline_field_updates: usize,
    pub body_tag_updates: usize,
    pub dataview_updates: usize,
    pub base_updates: usize,
    pub changes: Vec<RefactorChange>,
    /// Deterministic unified diff preview across all modified files.
    pub unified_diff: String,
}

/// Planned file updates produced by `plan_refactor_*_in_memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefactorPlan {
    pub report: RefactorReport,
    pub updated_contents: BTreeMap<String, String>,
}

/// Plan a deterministic vault-wide tag refactor (`#old/nested` -> `#new/path`) in memory.
pub fn plan_refactor_tag_in_memory(
    files: &BTreeMap<String, String>,
    raw_old_tag: &str,
    raw_new_tag: &str,
    dry_run: bool,
) -> Result<RefactorPlan, VaultError> {
    let old_tag = validate_tag_name(raw_old_tag)?;
    let new_tag = validate_tag_name(raw_new_tag)?;

    let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        norm_files.insert(normalize_vault_path(k), v.clone());
    }

    if old_tag == new_tag {
        return Ok(RefactorPlan {
            report: empty_report(RefactorKind::Tag, old_tag, new_tag, dry_run),
            updated_contents: BTreeMap::new(),
        });
    }

    let mut report = empty_report(RefactorKind::Tag, old_tag.clone(), new_tag.clone(), dry_run);
    let mut updated_contents: BTreeMap<String, String> = BTreeMap::new();
    let mut diffs: Vec<String> = Vec::new();

    for (path, content) in &norm_files {
        let lower = path.to_lowercase();
        let file_res = if is_base_path(path) {
            refactor_tag_in_base(path, content, &old_tag, &new_tag)
        } else if lower.ends_with(".md") {
            refactor_tag_in_markdown(path, content, &old_tag, &new_tag)
        } else {
            continue;
        };

        if file_res.changed {
            report.files_modified.push(path.clone());
            report.frontmatter_updates += file_res.frontmatter_updates;
            report.body_tag_updates += file_res.body_tag_updates;
            report.dataview_updates += file_res.dataview_updates;
            report.base_updates += file_res.base_updates;
            report.total_replacements += file_res.replacements;
            report.changes.extend(file_res.changes);
            diffs.push(build_unified_diff(path, content, &file_res.new_content));
            updated_contents.insert(path.clone(), file_res.new_content);
        }
    }

    report.unified_diff = diffs.concat();
    Ok(RefactorPlan {
        report,
        updated_contents,
    })
}

/// Apply (or preview with `dry_run = true`) a vault-wide tag refactor in memory.
pub fn apply_refactor_tag_in_memory(
    files: &mut BTreeMap<String, String>,
    old_tag: &str,
    new_tag: &str,
    dry_run: bool,
) -> Result<RefactorReport, VaultError> {
    let plan = plan_refactor_tag_in_memory(files, old_tag, new_tag, dry_run)?;
    if !dry_run {
        for (path, new_content) in plan.updated_contents {
            files.insert(path, new_content);
        }
    }
    Ok(plan.report)
}

/// Atomically refactor a tag (`#old/nested` -> `#new/path`) across an Obsidian vault on disk.
pub fn refactor_tag_in_vault(
    vault_root: impl AsRef<Path>,
    old_tag: &str,
    new_tag: &str,
    dry_run: bool,
) -> Result<RefactorReport, VaultError> {
    let root = vault_root.as_ref();
    let files = load_refactorable_vault_files(root)?;
    let plan = plan_refactor_tag_in_memory(&files, old_tag, new_tag, dry_run)?;
    if !dry_run {
        commit_refactor_plan_to_disk(root, &plan)?;
    }
    Ok(plan.report)
}

/// Plan a deterministic vault-wide property refactor (`old_key` -> `new_key`) in memory.
pub fn plan_refactor_prop_in_memory(
    files: &BTreeMap<String, String>,
    raw_old_key: &str,
    raw_new_key: &str,
    dry_run: bool,
) -> Result<RefactorPlan, VaultError> {
    let old_key = validate_prop_key(raw_old_key)?;
    let new_key = validate_prop_key(raw_new_key)?;

    let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        norm_files.insert(normalize_vault_path(k), v.clone());
    }

    if old_key == new_key {
        return Ok(RefactorPlan {
            report: empty_report(RefactorKind::Property, old_key, new_key, dry_run),
            updated_contents: BTreeMap::new(),
        });
    }

    let mut report = empty_report(
        RefactorKind::Property,
        old_key.clone(),
        new_key.clone(),
        dry_run,
    );
    let mut updated_contents: BTreeMap<String, String> = BTreeMap::new();
    let mut diffs: Vec<String> = Vec::new();

    for (path, content) in &norm_files {
        let lower = path.to_lowercase();
        let file_res = if is_base_path(path) {
            refactor_prop_in_base(path, content, &old_key, &new_key)
        } else if lower.ends_with(".md") {
            refactor_prop_in_markdown(path, content, &old_key, &new_key)?
        } else {
            continue;
        };

        if file_res.changed {
            report.files_modified.push(path.clone());
            report.frontmatter_updates += file_res.frontmatter_updates;
            report.inline_field_updates += file_res.inline_field_updates;
            report.dataview_updates += file_res.dataview_updates;
            report.base_updates += file_res.base_updates;
            report.total_replacements += file_res.replacements;
            report.changes.extend(file_res.changes);
            diffs.push(build_unified_diff(path, content, &file_res.new_content));
            updated_contents.insert(path.clone(), file_res.new_content);
        }
    }

    report.unified_diff = diffs.concat();
    Ok(RefactorPlan {
        report,
        updated_contents,
    })
}

/// Apply (or preview with `dry_run = true`) a vault-wide property refactor in memory.
pub fn apply_refactor_prop_in_memory(
    files: &mut BTreeMap<String, String>,
    old_key: &str,
    new_key: &str,
    dry_run: bool,
) -> Result<RefactorReport, VaultError> {
    let plan = plan_refactor_prop_in_memory(files, old_key, new_key, dry_run)?;
    if !dry_run {
        for (path, new_content) in plan.updated_contents {
            files.insert(path, new_content);
        }
    }
    Ok(plan.report)
}

/// Atomically refactor a property key (`old_key` -> `new_key`) across an Obsidian vault on disk.
pub fn refactor_prop_in_vault(
    vault_root: impl AsRef<Path>,
    old_key: &str,
    new_key: &str,
    dry_run: bool,
) -> Result<RefactorReport, VaultError> {
    let root = vault_root.as_ref();
    let files = load_refactorable_vault_files(root)?;
    let plan = plan_refactor_prop_in_memory(&files, old_key, new_key, dry_run)?;
    if !dry_run {
        commit_refactor_plan_to_disk(root, &plan)?;
    }
    Ok(plan.report)
}

fn empty_report(
    kind: RefactorKind,
    old_value: String,
    new_value: String,
    dry_run: bool,
) -> RefactorReport {
    RefactorReport {
        kind,
        old_value,
        new_value,
        dry_run,
        files_modified: Vec::new(),
        total_replacements: 0,
        frontmatter_updates: 0,
        inline_field_updates: 0,
        body_tag_updates: 0,
        dataview_updates: 0,
        base_updates: 0,
        changes: Vec::new(),
        unified_diff: String::new(),
    }
}

fn validate_tag_name(raw: &str) -> Result<String, VaultError> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if stripped.is_empty() {
        return Err(VaultError::Refactor("tag name cannot be empty".to_string()));
    }
    if stripped.starts_with('/') || stripped.ends_with('/') || stripped.contains("//") {
        return Err(VaultError::Refactor(format!(
            "invalid nested tag syntax: '{raw}'"
        )));
    }
    if !stripped.chars().all(is_valid_tag_char) {
        return Err(VaultError::Refactor(format!(
            "tag contains forbidden characters: '{raw}'"
        )));
    }
    if stripped.chars().all(|c| c.is_ascii_digit()) {
        return Err(VaultError::Refactor(format!(
            "purely numeric tag is invalid in Obsidian: '{raw}'"
        )));
    }
    Ok(stripped.to_string())
}

fn validate_prop_key(raw: &str) -> Result<String, VaultError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::Refactor(
            "property key cannot be empty".to_string(),
        ));
    }
    let first_ok = trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    let all_ok = trimmed
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if !first_ok || !all_ok {
        return Err(VaultError::Refactor(format!(
            "invalid property key '{raw}' (expected alphanumeric, '_', or '-')"
        )));
    }
    Ok(trimmed.to_string())
}

fn is_valid_tag_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-' || ch == '/'
}

fn rewrite_single_tag_value(tag_value: &str, old_tag: &str, new_tag: &str) -> Option<String> {
    let has_hash = tag_value.starts_with('#');
    let bare = tag_value.strip_prefix('#').unwrap_or(tag_value);

    let lower_bare = bare.to_lowercase();
    let lower_old = old_tag.to_lowercase();

    let replaced = if lower_bare == lower_old {
        new_tag.to_string()
    } else if lower_bare.starts_with(&lower_old)
        && bare.as_bytes().get(old_tag.len()) == Some(&b'/')
    {
        let suffix = bare.get(old_tag.len()..).unwrap_or("");
        format!("{new_tag}{suffix}")
    } else {
        return None;
    };

    if has_hash {
        Some(format!("#{replaced}"))
    } else {
        Some(replaced)
    }
}

struct FileRefactorResult {
    changed: bool,
    new_content: String,
    replacements: usize,
    frontmatter_updates: usize,
    inline_field_updates: usize,
    body_tag_updates: usize,
    dataview_updates: usize,
    base_updates: usize,
    changes: Vec<RefactorChange>,
}

fn refactor_tag_in_markdown(
    path: &str,
    content: &str,
    old_tag: &str,
    new_tag: &str,
) -> FileRefactorResult {
    let has_trailing_nl = content.ends_with('\n');
    let raw_lines: Vec<&str> = content.split('\n').collect();
    let lines_for_parse = if has_trailing_nl && raw_lines.last() == Some(&"") {
        raw_lines.get(..raw_lines.len() - 1).unwrap_or(&[])
    } else {
        raw_lines.as_slice()
    };

    let (_, body_start) = parse_frontmatter(lines_for_parse);

    let mut out_lines: Vec<String> = Vec::with_capacity(lines_for_parse.len());
    let mut changes: Vec<RefactorChange> = Vec::new();
    let mut fm_updates = 0usize;
    let mut body_updates = 0usize;
    let mut dv_updates = 0usize;

    // 1. Frontmatter lines (1..body_start - 1)
    let mut in_tags_seq = false;
    let mut tags_key_indent = 0usize;

    for (idx, &line) in lines_for_parse.iter().enumerate() {
        let line_no = idx + 1;
        if body_start > 0 && idx < body_start {
            if idx == 0 || idx == body_start - 1 {
                in_tags_seq = false;
                out_lines.push(line.to_string());
                continue;
            }
            let (rewritten, count, next_in_seq, next_indent) =
                rewrite_frontmatter_tag_line(line, old_tag, new_tag, in_tags_seq, tags_key_indent);
            in_tags_seq = next_in_seq;
            tags_key_indent = next_indent;
            if count > 0 {
                fm_updates += count;
                changes.push(RefactorChange {
                    file: path.to_string(),
                    line: line_no,
                    location: "frontmatter".to_string(),
                    before: line.to_string(),
                    after: rewritten.clone(),
                });
            }
            out_lines.push(rewritten);
            continue;
        }
        break;
    }

    // 2. Body lines (body_start..)
    let mut in_fence = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;
    let mut in_dataview_fence = false;

    for (idx, &line) in lines_for_parse.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let trimmed = line.trim_start();
        if let Some((fc, fl, info)) = detect_fence_open_or_close(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = fc;
                fence_len = fl;
                let lang = info.split_whitespace().next().unwrap_or("");
                in_dataview_fence = lang.eq_ignore_ascii_case("dataview");
                out_lines.push(line.to_string());
                continue;
            } else if fc == fence_char && fl >= fence_len && info.is_empty() {
                in_fence = false;
                in_dataview_fence = false;
                out_lines.push(line.to_string());
                continue;
            }
        }

        if in_fence {
            if in_dataview_fence {
                let (rewritten, count) = rewrite_dataview_tag_line(line, old_tag, new_tag);
                if count > 0 {
                    dv_updates += count;
                    changes.push(RefactorChange {
                        file: path.to_string(),
                        line: line_no,
                        location: "dataview".to_string(),
                        before: line.to_string(),
                        after: rewritten.clone(),
                    });
                }
                out_lines.push(rewritten);
            } else {
                // Strictly preserve all non-dataview fenced code blocks verbatim!
                out_lines.push(line.to_string());
            }
            continue;
        }

        let (rewritten, count) = rewrite_body_tags_line(line, old_tag, new_tag);
        if count > 0 {
            body_updates += count;
            changes.push(RefactorChange {
                file: path.to_string(),
                line: line_no,
                location: "body_tag".to_string(),
                before: line.to_string(),
                after: rewritten.clone(),
            });
        }
        out_lines.push(rewritten);
    }

    let mut new_content = out_lines.join("\n");
    if has_trailing_nl {
        new_content.push('\n');
    }
    let total = fm_updates + body_updates + dv_updates;
    FileRefactorResult {
        changed: total > 0,
        new_content,
        replacements: total,
        frontmatter_updates: fm_updates,
        inline_field_updates: 0,
        body_tag_updates: body_updates,
        dataview_updates: dv_updates,
        base_updates: 0,
        changes,
    }
}

fn rewrite_frontmatter_tag_line(
    line: &str,
    old_tag: &str,
    new_tag: &str,
    in_tags_seq: bool,
    tags_key_indent: usize,
) -> (String, usize, bool, usize) {
    let trimmed = line.trim();
    let indent = line.bytes().take_while(|&b| b == b' ').count();

    if trimmed.is_empty() || trimmed.starts_with('#') {
        return (line.to_string(), 0, in_tags_seq, tags_key_indent);
    }

    // Check if starting a `tags:` or `tag:` key at top level
    if indent == 0 {
        if let Some((k, rest)) = line.split_once(':') {
            let key_clean = k.trim().trim_matches('"').trim_matches('\'');
            if key_clean.eq_ignore_ascii_case("tags") || key_clean.eq_ignore_ascii_case("tag") {
                let rest_trimmed = rest.trim();
                if rest_trimmed.is_empty() {
                    return (line.to_string(), 0, true, indent);
                }
                // Flow list `tags: [a, b]` or single scalar `tag: old/nested`
                let (new_rest, count) = rewrite_yaml_tag_inline_value(rest, old_tag, new_tag);
                return (format!("{k}:{new_rest}"), count, false, 0);
            } else {
                return (line.to_string(), 0, false, 0);
            }
        }
    }

    if in_tags_seq && indent >= tags_key_indent {
        if let Some(dash_pos) = line.find('-') {
            let before_dash = line.get(..dash_pos).unwrap_or("");
            if before_dash.bytes().all(|b| b == b' ') {
                let after_dash = line.get(dash_pos + 1..).unwrap_or("");
                if after_dash.starts_with(' ') || after_dash.starts_with('\t') {
                    let (new_val, count) =
                        rewrite_yaml_tag_token_preserving_ws(after_dash, old_tag, new_tag);
                    return (
                        format!("{before_dash}-{new_val}"),
                        count,
                        true,
                        tags_key_indent,
                    );
                }
            }
        }
    }

    (line.to_string(), 0, false, 0)
}

fn rewrite_yaml_tag_inline_value(rest: &str, old_tag: &str, new_tag: &str) -> (String, usize) {
    let trimmed = rest.trim();
    if let (Some(lb), Some(rb)) = (rest.find('['), rest.rfind(']')) {
        if lb < rb {
            let prefix = rest.get(..=lb).unwrap_or("");
            let inner = rest.get(lb + 1..rb).unwrap_or("");
            let suffix = rest.get(rb..).unwrap_or("");
            let mut count = 0usize;
            let parts: Vec<String> = inner
                .split(',')
                .map(|part| {
                    let (new_p, c) = rewrite_yaml_tag_token_preserving_ws(part, old_tag, new_tag);
                    count += c;
                    new_p
                })
                .collect();
            return (format!("{prefix}{}{suffix}", parts.join(",")), count);
        }
    }
    if !trimmed.is_empty() {
        return rewrite_yaml_tag_token_preserving_ws(rest, old_tag, new_tag);
    }
    (rest.to_string(), 0)
}

fn rewrite_yaml_tag_token_preserving_ws(
    segment: &str,
    old_tag: &str,
    new_tag: &str,
) -> (String, usize) {
    let lead_len = segment.len() - segment.trim_start().len();
    let lead = segment.get(..lead_len).unwrap_or("");
    let rest = segment.get(lead_len..).unwrap_or("");

    // Split optional inline comment ` # ...`
    let (token_part, comment_part) = if let Some(cpos) = rest.find(" #") {
        (
            rest.get(..cpos).unwrap_or(rest),
            rest.get(cpos..).unwrap_or(""),
        )
    } else {
        (rest, "")
    };

    let trail_len = token_part.len() - token_part.trim_end().len();
    let core = token_part.get(..token_part.len() - trail_len).unwrap_or("");
    let trail = token_part.get(token_part.len() - trail_len..).unwrap_or("");

    let (quote_open, inner, quote_close) =
        if core.len() >= 2 && core.starts_with('"') && core.ends_with('"') {
            ("\"", core.get(1..core.len() - 1).unwrap_or(""), "\"")
        } else if core.len() >= 2 && core.starts_with('\'') && core.ends_with('\'') {
            ("'", core.get(1..core.len() - 1).unwrap_or(""), "'")
        } else {
            ("", core, "")
        };

    if let Some(updated) = rewrite_single_tag_value(inner, old_tag, new_tag) {
        (
            format!("{lead}{quote_open}{updated}{quote_close}{trail}{comment_part}"),
            1,
        )
    } else {
        (segment.to_string(), 0)
    }
}

/// Rewrite `#old/nested` (and `#old/nested/...`) body tags on a single line while strictly
/// skipping inline code spans (`` `...` ``) and URLs (`http://`, `https://`).
fn rewrite_body_tags_line(line: &str, old_tag: &str, new_tag: &str) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;
    let mut count = 0usize;

    while i < len {
        // Skip inline code spans (matching exact backtick run length)
        if bytes.get(i) == Some(&b'`') {
            let ticks = bytes
                .get(i..)
                .map(|s| s.iter().take_while(|&&b| b == b'`').count())
                .unwrap_or(1);
            let close_start = i + ticks;
            if let Some(end_idx) = find_closing_backticks(bytes, close_start, ticks) {
                if let Some(span) = line.get(i..end_idx) {
                    out.push_str(span);
                }
                i = end_idx;
                continue;
            }
            if let Some(slice) = line.get(i..i + ticks) {
                out.push_str(slice);
            }
            i += ticks;
            continue;
        }

        // Skip URLs (`http://...`, `https://...`) so `#anchor` fragments are never touched
        if let Some(rem) = line.get(i..) {
            if rem.starts_with("http://") || rem.starts_with("https://") {
                let url_len = rem
                    .bytes()
                    .take_while(|&b| {
                        !b.is_ascii_whitespace() && b != b')' && b != b']' && b != b'>'
                    })
                    .count();
                if let Some(url) = rem.get(..url_len) {
                    out.push_str(url);
                }
                i += url_len;
                continue;
            }
        }

        // Check candidate `#tag`
        if bytes.get(i) == Some(&b'#') {
            let prev_ok = i == 0
                || line
                    .get(..i)
                    .and_then(|p| p.chars().next_back())
                    .is_some_and(|c| {
                        c.is_whitespace() || matches!(c, '(' | '[' | '{' | ',' | ';' | ':' | '>')
                    });
            if prev_ok {
                let after_hash = line.get(i + 1..).unwrap_or("");
                let tag_len: usize = after_hash
                    .chars()
                    .take_while(|&c| is_valid_tag_char(c))
                    .map(char::len_utf8)
                    .sum();
                if tag_len > 0 {
                    let candidate = after_hash.get(..tag_len).unwrap_or("");
                    if let Some(replaced) = rewrite_single_tag_value(candidate, old_tag, new_tag) {
                        out.push('#');
                        out.push_str(&replaced);
                        count += 1;
                        i += 1 + tag_len;
                        continue;
                    }
                }
            }
        }

        if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, count)
}

/// Rewrite tags inside a ` ```dataview ` line: both unquoted `#old/nested` (e.g. `FROM #old/nested`)
/// and quoted `"#old/nested"` / `'#old/nested'` (e.g. `contains(file.tags, "#old/nested")`).
fn rewrite_dataview_tag_line(line: &str, old_tag: &str, new_tag: &str) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;
    let mut count = 0usize;

    while i < len {
        // Quoted string literal inside Dataview query
        if matches!(bytes.get(i), Some(b'"' | b'\'')) {
            let quote = bytes.get(i).copied().unwrap_or(b'"');
            let mut j = i + 1;
            let mut esc = false;
            while j < len {
                let b = bytes.get(j).copied().unwrap_or(0);
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == quote {
                    break;
                }
                j += 1;
            }
            if j < len {
                let inner = line.get(i + 1..j).unwrap_or("");
                if inner.starts_with('#') {
                    if let Some(replaced) = rewrite_single_tag_value(inner, old_tag, new_tag) {
                        out.push(quote as char);
                        out.push_str(&replaced);
                        out.push(quote as char);
                        count += 1;
                        i = j + 1;
                        continue;
                    }
                }
                if let Some(raw) = line.get(i..=j) {
                    out.push_str(raw);
                }
                i = j + 1;
                continue;
            }
        }

        if bytes.get(i) == Some(&b'#') {
            let prev_ok = i == 0
                || line
                    .get(..i)
                    .and_then(|p| p.chars().next_back())
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '-' | '!'));
            if prev_ok {
                let after = line.get(i + 1..).unwrap_or("");
                let tag_len: usize = after
                    .chars()
                    .take_while(|&c| is_valid_tag_char(c))
                    .map(char::len_utf8)
                    .sum();
                if tag_len > 0 {
                    let cand = after.get(..tag_len).unwrap_or("");
                    if let Some(replaced) = rewrite_single_tag_value(cand, old_tag, new_tag) {
                        out.push('#');
                        out.push_str(&replaced);
                        count += 1;
                        i += 1 + tag_len;
                        continue;
                    }
                }
            }
        }

        if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, count)
}

/// Rewrite `file.hasTag("old/nested")` / `file.hasTag("#old/nested")` references in `.base` files.
fn refactor_tag_in_base(
    path: &str,
    content: &str,
    old_tag: &str,
    new_tag: &str,
) -> FileRefactorResult {
    let has_trailing_nl = content.ends_with('\n');
    let raw_lines: Vec<&str> = content.split('\n').collect();
    let lines = if has_trailing_nl && raw_lines.last() == Some(&"") {
        raw_lines.get(..raw_lines.len() - 1).unwrap_or(&[])
    } else {
        raw_lines.as_slice()
    };

    let mut out_lines = Vec::with_capacity(lines.len());
    let mut changes = Vec::new();
    let mut base_updates = 0usize;

    for (idx, &line) in lines.iter().enumerate() {
        let (rewritten, count) = rewrite_base_has_tag_line(line, old_tag, new_tag);
        if count > 0 {
            base_updates += count;
            changes.push(RefactorChange {
                file: path.to_string(),
                line: idx + 1,
                location: "base_filter".to_string(),
                before: line.to_string(),
                after: rewritten.clone(),
            });
        }
        out_lines.push(rewritten);
    }

    let mut new_content = out_lines.join("\n");
    if has_trailing_nl {
        new_content.push('\n');
    }
    FileRefactorResult {
        changed: base_updates > 0,
        new_content,
        replacements: base_updates,
        frontmatter_updates: 0,
        inline_field_updates: 0,
        body_tag_updates: 0,
        dataview_updates: 0,
        base_updates,
        changes,
    }
}

fn rewrite_base_has_tag_line(line: &str, old_tag: &str, new_tag: &str) -> (String, usize) {
    let needle = "file.hasTag(";
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    let mut count = 0usize;

    while let Some(pos) = rest.find(needle) {
        out.push_str(rest.get(..pos + needle.len()).unwrap_or(""));
        rest = rest.get(pos + needle.len()..).unwrap_or("");
        let lead_ws = rest.len() - rest.trim_start().len();
        out.push_str(rest.get(..lead_ws).unwrap_or(""));
        rest = rest.get(lead_ws..).unwrap_or("");

        let first = rest.as_bytes().first().copied();
        if matches!(first, Some(b'"' | b'\'')) {
            let quote = first.unwrap_or(b'"') as char;
            if let Some(close_rel) = rest.get(1..).and_then(|s| s.find(quote)) {
                let inner = rest.get(1..1 + close_rel).unwrap_or("");
                if let Some(updated) = rewrite_single_tag_value(inner, old_tag, new_tag) {
                    out.push(quote);
                    out.push_str(&updated);
                    out.push(quote);
                    count += 1;
                } else {
                    out.push_str(rest.get(..2 + close_rel).unwrap_or(""));
                }
                rest = rest.get(2 + close_rel..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    (out, count)
}

fn refactor_prop_in_markdown(
    path: &str,
    content: &str,
    old_key: &str,
    new_key: &str,
) -> Result<FileRefactorResult, VaultError> {
    let has_trailing_nl = content.ends_with('\n');
    let raw_lines: Vec<&str> = content.split('\n').collect();
    let lines = if has_trailing_nl && raw_lines.last() == Some(&"") {
        raw_lines.get(..raw_lines.len() - 1).unwrap_or(&[])
    } else {
        raw_lines.as_slice()
    };

    let (props, body_start) = parse_frontmatter(lines);

    // Collision guard in frontmatter: if both `old_key` and `new_key` exist, refuse silent overwrite
    if props.contains_key(old_key) && props.contains_key(new_key) {
        return Err(VaultError::Refactor(format!(
            "property collision in '{path}': frontmatter already defines '{new_key}'"
        )));
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    let mut changes: Vec<RefactorChange> = Vec::new();
    let mut fm_updates = 0usize;
    let mut inline_updates = 0usize;
    let mut dv_updates = 0usize;

    // 1. Frontmatter lines
    for (idx, &line) in lines.iter().enumerate() {
        if body_start > 0 && idx < body_start {
            if idx == 0 || idx == body_start - 1 {
                out_lines.push(line.to_string());
                continue;
            }
            if !line.starts_with(' ') && !line.starts_with('\t') {
                if let Some((raw_k, rest)) = line.split_once(':') {
                    let k_trimmed = raw_k.trim();
                    let (q_open, bare_k, q_close) = if k_trimmed.len() >= 2
                        && k_trimmed.starts_with('"')
                        && k_trimmed.ends_with('"')
                    {
                        (
                            "\"",
                            k_trimmed.get(1..k_trimmed.len() - 1).unwrap_or(""),
                            "\"",
                        )
                    } else if k_trimmed.len() >= 2
                        && k_trimmed.starts_with('\'')
                        && k_trimmed.ends_with('\'')
                    {
                        (
                            "'",
                            k_trimmed.get(1..k_trimmed.len() - 1).unwrap_or(""),
                            "'",
                        )
                    } else {
                        ("", k_trimmed, "")
                    };
                    if bare_k == old_key {
                        let rewritten = format!("{q_open}{new_key}{q_close}:{rest}");
                        fm_updates += 1;
                        changes.push(RefactorChange {
                            file: path.to_string(),
                            line: idx + 1,
                            location: "frontmatter".to_string(),
                            before: line.to_string(),
                            after: rewritten.clone(),
                        });
                        out_lines.push(rewritten);
                        continue;
                    }
                }
            }
            out_lines.push(line.to_string());
            continue;
        }
        break;
    }

    // 2. Body lines
    let mut in_fence = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;
    let mut in_dataview_fence = false;

    for (idx, &line) in lines.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let trimmed = line.trim_start();
        if let Some((fc, fl, info)) = detect_fence_open_or_close(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = fc;
                fence_len = fl;
                let lang = info.split_whitespace().next().unwrap_or("");
                in_dataview_fence = lang.eq_ignore_ascii_case("dataview");
                out_lines.push(line.to_string());
                continue;
            } else if fc == fence_char && fl >= fence_len && info.is_empty() {
                in_fence = false;
                in_dataview_fence = false;
                out_lines.push(line.to_string());
                continue;
            }
        }

        if in_fence {
            if in_dataview_fence {
                let (rewritten, count) =
                    rewrite_expression_ident_line(line, old_key, new_key, true);
                if count > 0 {
                    dv_updates += count;
                    changes.push(RefactorChange {
                        file: path.to_string(),
                        line: line_no,
                        location: "dataview".to_string(),
                        before: line.to_string(),
                        after: rewritten.clone(),
                    });
                }
                out_lines.push(rewritten);
            } else {
                out_lines.push(line.to_string());
            }
            continue;
        }

        let (rewritten, count) = rewrite_inline_fields_line(line, old_key, new_key);
        if count > 0 {
            inline_updates += count;
            changes.push(RefactorChange {
                file: path.to_string(),
                line: line_no,
                location: "inline_field".to_string(),
                before: line.to_string(),
                after: rewritten.clone(),
            });
        }
        out_lines.push(rewritten);
    }

    let mut new_content = out_lines.join("\n");
    if has_trailing_nl {
        new_content.push('\n');
    }
    let total = fm_updates + inline_updates + dv_updates;
    Ok(FileRefactorResult {
        changed: total > 0,
        new_content,
        replacements: total,
        frontmatter_updates: fm_updates,
        inline_field_updates: inline_updates,
        body_tag_updates: 0,
        dataview_updates: dv_updates,
        base_updates: 0,
        changes,
    })
}

/// Rewrite inline Dataview fields (`old_key:: val`, `**old_key**:: val`, `[old_key:: val]`,
/// `(old_key:: val)`) while skipping inline code spans.
fn rewrite_inline_fields_line(line: &str, old_key: &str, new_key: &str) -> (String, usize) {
    let mut total = 0usize;
    let mut working = line.to_string();

    // Case A: Full-line `old_key:: val` or `**old_key**:: val` (outside code spans)
    if let Some(dc) = working.find("::") {
        let before = working.get(..dc).unwrap_or("");
        if !before.contains('`') && !before.contains('[') && !before.contains('(') {
            let lead_ws = before.len() - before.trim_start().len();
            let prefix = before.get(..lead_ws).unwrap_or("");
            let trimmed_k = before.trim();
            let after = working.get(dc..).unwrap_or("");
            if trimmed_k == old_key {
                working = format!("{prefix}{new_key}{after}");
                total += 1;
                return (working, total);
            }
            if let Some(inner) = trimmed_k
                .strip_prefix("**")
                .and_then(|s| s.strip_suffix("**"))
            {
                if inner.trim() == old_key {
                    working = format!("{prefix}**{new_key}**{after}");
                    total += 1;
                    return (working, total);
                }
            }
        }
    }

    // Case B: Inline bracketed `[old_key:: val]` and parenthesized `(old_key:: val)` skipping code spans
    let bytes = working.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;

    while i < len {
        if bytes.get(i) == Some(&b'`') {
            let ticks = bytes
                .get(i..)
                .map(|s| s.iter().take_while(|&&b| b == b'`').count())
                .unwrap_or(1);
            if let Some(end_idx) = find_closing_backticks(bytes, i + ticks, ticks) {
                if let Some(span) = working.get(i..end_idx) {
                    out.push_str(span);
                }
                i = end_idx;
                continue;
            }
        }

        if matches!(bytes.get(i), Some(b'[' | b'(')) {
            let open_ch = bytes.get(i).copied().unwrap_or(b'[') as char;
            let close_ch = if open_ch == '[' { ']' } else { ')' };
            if let Some(rem) = working.get(i + 1..) {
                if let Some(dc) = rem.find("::") {
                    let close_pos = rem.find(close_ch);
                    if close_pos.is_some_and(|cp| dc < cp) {
                        let key_slice = rem.get(..dc).unwrap_or("");
                        let k_lead = key_slice.len() - key_slice.trim_start().len();
                        let k_trail = key_slice.len() - key_slice.trim_end().len();
                        let k_core = key_slice.trim();
                        if k_core == old_key && !key_slice.contains(open_ch) {
                            out.push(open_ch);
                            out.push_str(key_slice.get(..k_lead).unwrap_or(""));
                            out.push_str(new_key);
                            out.push_str(key_slice.get(key_slice.len() - k_trail..).unwrap_or(""));
                            out.push_str("::");
                            total += 1;
                            i += 1 + dc + 2;
                            continue;
                        }
                    }
                }
            }
        }

        if let Some(ch) = working.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, total)
}

/// Rewrite property key references in `.base` YAML specifications:
/// `filters`, `formulas`, `properties`, `views[].order`, `views[].sort[].property`,
/// `views[].groupBy.property`, `views[].image`, and `file.hasProperty("old_key")`.
fn refactor_prop_in_base(
    path: &str,
    content: &str,
    old_key: &str,
    new_key: &str,
) -> FileRefactorResult {
    let has_trailing_nl = content.ends_with('\n');
    let raw_lines: Vec<&str> = content.split('\n').collect();
    let lines = if has_trailing_nl && raw_lines.last() == Some(&"") {
        raw_lines.get(..raw_lines.len() - 1).unwrap_or(&[])
    } else {
        raw_lines.as_slice()
    };

    let mut out_lines = Vec::with_capacity(lines.len());
    let mut changes = Vec::new();
    let mut base_updates = 0usize;

    let mut top_section = String::new();
    let mut in_order_list = false;
    let mut order_indent = 0usize;
    let mut in_filters_block = false;
    let mut filters_indent = 0usize;

    for (idx, &line) in lines.iter().enumerate() {
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = line.trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            out_lines.push(line.to_string());
            continue;
        }

        if indent == 0 {
            in_order_list = false;
            in_filters_block = false;
            if let Some((k, _)) = trimmed.split_once(':') {
                top_section = k.trim().to_string();
                if top_section == "filters" {
                    in_filters_block = true;
                    filters_indent = 0;
                }
            }
            out_lines.push(line.to_string());
            continue;
        }

        if in_order_list && indent <= order_indent && !trimmed.starts_with('-') {
            in_order_list = false;
        }
        if in_filters_block && top_section == "views" && indent <= filters_indent {
            in_filters_block = false;
        }

        let mut rewritten = line.to_string();
        let mut count = 0usize;

        if top_section == "filters" || in_filters_block {
            let (r1, c1) = rewrite_base_has_property_line(&rewritten, old_key, new_key);
            rewritten = r1;
            count += c1;

            // Rewrite expression inside list item `- expr` or scalar `filters: expr`
            if let Some(dash_idx) = rewritten.find("- ") {
                let prefix = rewritten.get(..dash_idx + 2).unwrap_or("");
                let expr = rewritten.get(dash_idx + 2..).unwrap_or("");
                if !matches!(expr.trim(), "and:" | "or:" | "not:") {
                    let (new_expr, c2) =
                        rewrite_expression_ident_line(expr, old_key, new_key, false);
                    if c2 > 0 {
                        rewritten = format!("{prefix}{new_expr}");
                        count += c2;
                    }
                }
            }
        } else if top_section == "formulas" {
            if let Some((k, rest)) = rewritten.split_once(':') {
                let (new_expr, c) = rewrite_expression_ident_line(rest, old_key, new_key, false);
                if c > 0 {
                    rewritten = format!("{k}:{new_expr}");
                    count += c;
                }
            }
        } else if top_section == "properties" && indent == 2 {
            if let Some((k, rest)) = rewritten.split_once(':') {
                let key_trimmed = k.trim();
                if key_trimmed == old_key {
                    let pad = " ".repeat(indent);
                    rewritten = format!("{pad}{new_key}:{rest}");
                    count += 1;
                }
            }
        } else if top_section == "views" {
            if trimmed == "order:" {
                in_order_list = true;
                order_indent = indent;
            } else if trimmed == "filters:" {
                in_filters_block = true;
                filters_indent = indent;
            } else if in_order_list && trimmed.starts_with("- ") {
                let dash_pos = rewritten.find("- ").unwrap_or(0);
                let after = rewritten.get(dash_pos + 2..).unwrap_or("");
                if after.trim() == old_key {
                    let prefix = rewritten.get(..dash_pos + 2).unwrap_or("");
                    rewritten = format!("{prefix}{new_key}");
                    count += 1;
                }
            } else if let Some((k, rest)) = rewritten.split_once(':') {
                let k_clean = k.trim().trim_start_matches('-').trim();
                if matches!(k_clean, "property" | "image") && rest.trim() == old_key {
                    let lead_ws = rest.len() - rest.trim_start().len();
                    let ws = rest.get(..lead_ws).unwrap_or(" ");
                    rewritten = format!("{k}:{ws}{new_key}");
                    count += 1;
                }
            }
        }

        if count > 0 {
            base_updates += count;
            changes.push(RefactorChange {
                file: path.to_string(),
                line: idx + 1,
                location: "base".to_string(),
                before: line.to_string(),
                after: rewritten.clone(),
            });
        }
        out_lines.push(rewritten);
    }

    let mut new_content = out_lines.join("\n");
    if has_trailing_nl {
        new_content.push('\n');
    }
    FileRefactorResult {
        changed: base_updates > 0,
        new_content,
        replacements: base_updates,
        frontmatter_updates: 0,
        inline_field_updates: 0,
        body_tag_updates: 0,
        dataview_updates: 0,
        base_updates,
        changes,
    }
}

fn rewrite_base_has_property_line(line: &str, old_key: &str, new_key: &str) -> (String, usize) {
    let needle = "file.hasProperty(";
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    let mut count = 0usize;

    while let Some(pos) = rest.find(needle) {
        out.push_str(rest.get(..pos + needle.len()).unwrap_or(""));
        rest = rest.get(pos + needle.len()..).unwrap_or("");
        let lead_ws = rest.len() - rest.trim_start().len();
        out.push_str(rest.get(..lead_ws).unwrap_or(""));
        rest = rest.get(lead_ws..).unwrap_or("");

        let first = rest.as_bytes().first().copied();
        if matches!(first, Some(b'"' | b'\'')) {
            let quote = first.unwrap_or(b'"') as char;
            if let Some(close_rel) = rest.get(1..).and_then(|s| s.find(quote)) {
                let inner = rest.get(1..1 + close_rel).unwrap_or("");
                if inner == old_key {
                    out.push(quote);
                    out.push_str(new_key);
                    out.push(quote);
                    count += 1;
                } else {
                    out.push_str(rest.get(..2 + close_rel).unwrap_or(""));
                }
                rest = rest.get(2 + close_rel..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    (out, count)
}

/// Rewrite identifier occurrences of `old_key` -> `new_key` in a Dataview or `.base` expression,
/// skipping quoted strings, `#tags`, `.member` accesses (like `file.old_key` / `formula.old_key`),
/// and function calls (`old_key(...)`).
fn rewrite_expression_ident_line(
    line: &str,
    old_key: &str,
    new_key: &str,
    skip_dql_keywords: bool,
) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;
    let mut count = 0usize;

    while i < len {
        // Skip quoted string literals
        if matches!(bytes.get(i), Some(b'"' | b'\'')) {
            let quote = bytes.get(i).copied().unwrap_or(b'"');
            let mut j = i + 1;
            let mut esc = false;
            while j < len {
                let b = bytes.get(j).copied().unwrap_or(0);
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == quote {
                    break;
                }
                j += 1;
            }
            let end = (j + 1).min(len);
            if let Some(raw) = line.get(i..end) {
                out.push_str(raw);
            }
            i = end;
            continue;
        }

        // Skip `#tag` tokens
        if bytes.get(i) == Some(&b'#') {
            let mut j = i + 1;
            while j < len {
                if let Some(ch) = line.get(j..).and_then(|s| s.chars().next()) {
                    if is_valid_tag_char(ch) {
                        j += ch.len_utf8();
                        continue;
                    }
                }
                break;
            }
            if let Some(raw) = line.get(i..j) {
                out.push_str(raw);
            }
            i = j;
            continue;
        }

        // Candidate identifier
        if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
            if ch.is_alphabetic() || ch == '_' {
                let start = i;
                let mut j = i + ch.len_utf8();
                while j < len {
                    if let Some(c2) = line.get(j..).and_then(|s| s.chars().next()) {
                        if c2.is_alphanumeric() || c2 == '_' || c2 == '-' {
                            j += c2.len_utf8();
                            continue;
                        }
                    }
                    break;
                }
                let ident = line.get(start..j).unwrap_or("");
                let prev_byte = start.checked_sub(1).and_then(|p| bytes.get(p).copied());
                let next_byte = bytes.get(j).copied();

                let preceded_by_dot = prev_byte == Some(b'.');
                let followed_by_paren = next_byte == Some(b'(');
                let is_keyword = skip_dql_keywords && is_dql_keyword(ident);

                if ident == old_key && !preceded_by_dot && !followed_by_paren && !is_keyword {
                    out.push_str(new_key);
                    count += 1;
                } else {
                    out.push_str(ident);
                }
                i = j;
                continue;
            }
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, count)
}

fn is_dql_keyword(ident: &str) -> bool {
    matches!(
        ident.to_ascii_uppercase().as_str(),
        "TABLE"
            | "LIST"
            | "TASK"
            | "WITHOUT"
            | "ID"
            | "FROM"
            | "WHERE"
            | "SORT"
            | "ASC"
            | "DESC"
            | "LIMIT"
            | "GROUP"
            | "BY"
            | "FLATTEN"
            | "AS"
            | "AND"
            | "OR"
            | "NOT"
    )
}

fn detect_fence_open_or_close(trimmed: &str) -> Option<(u8, usize, &str)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count >= 3 {
        let info = trimmed.get(count..).unwrap_or("").trim();
        Some((first, count, info))
    } else {
        None
    }
}

fn find_closing_backticks(bytes: &[u8], start: usize, ticks: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'`') {
            let run = bytes
                .get(i..)
                .map(|s| s.iter().take_while(|&&b| b == b'`').count())
                .unwrap_or(0);
            if run == ticks {
                return Some(i + run);
            }
            i += run.max(1);
        } else {
            i += 1;
        }
    }
    None
}

/// Produce a deterministic unified diff (`--- a/<path>\n+++ b/<path>\n@@ ... @@`) for two versions
/// of a file with 3 lines of surrounding context.
pub fn build_unified_diff(path: &str, old_text: &str, new_text: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let max_len = old_lines.len().max(new_lines.len());

    let mut diff_indices: Vec<usize> = Vec::new();
    for i in 0..max_len {
        if old_lines.get(i) != new_lines.get(i) {
            diff_indices.push(i);
        }
    }
    if diff_indices.is_empty() {
        return String::new();
    }

    // Group diff indices into hunks with 3 lines of context
    let context = 3usize;
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for &idx in &diff_indices {
        let h_start = idx.saturating_sub(context);
        let h_end = (idx + context + 1).min(max_len);
        if let Some(last) = hunks.last_mut() {
            if h_start <= last.1 {
                last.1 = last.1.max(h_end);
                continue;
            }
        }
        hunks.push((h_start, h_end));
    }

    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for (h_start, h_end) in hunks {
        let old_count = h_end.min(old_lines.len()).saturating_sub(h_start);
        let new_count = h_end.min(new_lines.len()).saturating_sub(h_start);
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            h_start + 1,
            old_count,
            h_start + 1,
            new_count
        ));
        for idx in h_start..h_end {
            match (old_lines.get(idx), new_lines.get(idx)) {
                (Some(o), Some(n)) if o == n => {
                    out.push(' ');
                    out.push_str(o);
                    out.push('\n');
                }
                (Some(o), Some(n)) => {
                    out.push('-');
                    out.push_str(o);
                    out.push('\n');
                    out.push('+');
                    out.push_str(n);
                    out.push('\n');
                }
                (Some(o), None) => {
                    out.push('-');
                    out.push_str(o);
                    out.push('\n');
                }
                (None, Some(n)) => {
                    out.push('+');
                    out.push_str(n);
                    out.push('\n');
                }
                (None, None) => {}
            }
        }
    }

    out
}

fn load_refactorable_vault_files(root: &Path) -> Result<BTreeMap<String, String>, VaultError> {
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }
    let mut files = BTreeMap::new();
    collect_refactorable_dir(root, root, &mut files)?;
    Ok(files)
}

fn collect_refactorable_dir(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut subdirs = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_symlink() {
            continue;
        }
        if ftype.is_dir() {
            subdirs.push(path);
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = normalize_vault_path(&rel);
            if norm.to_lowercase().ends_with(".md") || is_base_path(&norm) {
                let text = fs::read_to_string(&path).map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                out.insert(norm, text);
            }
        }
    }
    subdirs.sort();
    for sub in subdirs {
        collect_refactorable_dir(root, &sub, out)?;
    }
    Ok(())
}

fn commit_refactor_plan_to_disk(root: &Path, plan: &RefactorPlan) -> Result<(), VaultError> {
    let mut targets = Vec::with_capacity(plan.updated_contents.len());
    for (rel, content) in &plan.updated_contents {
        let (_, abs) = resolve_confined_vault_path(root, rel)?;
        targets.push((abs, content.as_bytes()));
    }
    for (abs, bytes) in targets {
        atomic_write_file(&abs, bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refactors_nested_tags_across_fm_body_dataview_base_skipping_code() {
        let mut vault = BTreeMap::new();
        vault.insert(
            "Note.md".to_string(),
            concat!(
                "---\n",
                "tags:\n",
                "  - work/alpha\n",
                "  - work/alpha/sub\n",
                "  - work/alphabet\n",
                "---\n",
                "Body #work/alpha and #work/alpha/deep and #work/alphabet\n",
                "Inline code `#work/alpha` and url https://example.com/#work/alpha\n",
                "```rust\n",
                "// #work/alpha must stay untouched\n",
                "```\n",
                "```dataview\n",
                "TABLE status FROM #work/alpha WHERE contains(file.tags, \"#work/alpha/sub\")\n",
                "```\n",
            )
            .to_string(),
        );
        vault.insert(
            "View.base".to_string(),
            "filters:\n  and:\n    - file.hasTag(\"work/alpha\")\nviews:\n  - type: table\n    name: Main\n".to_string(),
        );

        let dry = plan_refactor_tag_in_memory(&vault, "#work/alpha", "#projects/alpha", true);
        assert!(dry.is_ok());
        let Ok(plan) = dry else {
            return;
        };
        assert_eq!(plan.report.files_modified, vec!["Note.md", "View.base"]);
        assert!(plan.report.unified_diff.contains("--- a/Note.md"));
        assert!(plan.report.unified_diff.contains("+Body #projects/alpha"));

        let note_after = plan
            .updated_contents
            .get("Note.md")
            .map(String::as_str)
            .unwrap_or("");
        assert!(note_after.contains("  - projects/alpha\n"));
        assert!(note_after.contains("  - projects/alpha/sub\n"));
        assert!(note_after.contains("  - work/alphabet\n"));
        assert!(
            note_after.contains("Body #projects/alpha and #projects/alpha/deep and #work/alphabet")
        );
        assert!(note_after.contains("Inline code `#work/alpha`"));
        assert!(note_after.contains("https://example.com/#work/alpha"));
        assert!(note_after.contains("// #work/alpha must stay untouched"));
        assert!(note_after.contains(
            "TABLE status FROM #projects/alpha WHERE contains(file.tags, \"#projects/alpha/sub\")"
        ));

        let base_after = plan
            .updated_contents
            .get("View.base")
            .map(String::as_str)
            .unwrap_or("");
        assert!(base_after.contains("file.hasTag(\"projects/alpha\")"));
    }

    #[test]
    fn refactors_property_key_across_fm_inline_dataview_and_base() {
        let mut vault = BTreeMap::new();
        vault.insert(
            "Task.md".to_string(),
            concat!(
                "---\n",
                "owner_name: Alice\n",
                "status: active\n",
                "---\n",
                "owner_name:: Alice\n",
                "- [ ] Item [owner_name:: Bob] `(owner_name:: keep)`\n",
                "```rust\n",
                "let owner_name = 1;\n",
                "```\n",
                "```dataview\n",
                "TABLE owner_name FROM \"\" WHERE owner_name = \"Alice\" SORT owner_name ASC\n",
                "```\n",
            )
            .to_string(),
        );
        vault.insert(
            "Tasks.base".to_string(),
            concat!(
                "filters:\n",
                "  and:\n",
                "    - file.hasProperty(\"owner_name\")\n",
                "    - owner_name == \"Alice\"\n",
                "properties:\n",
                "  owner_name:\n",
                "    displayName: Assignee\n",
                "views:\n",
                "  - type: table\n",
                "    name: All\n",
                "    order:\n",
                "      - file.name\n",
                "      - owner_name\n",
                "    sort:\n",
                "      - property: owner_name\n",
                "        direction: ASC\n",
            )
            .to_string(),
        );

        let res = apply_refactor_prop_in_memory(&mut vault, "owner_name", "assignee", false);
        assert!(res.is_ok());
        let Ok(report) = res else {
            return;
        };
        assert_eq!(report.files_modified, vec!["Task.md", "Tasks.base"]);
        let task = vault.get("Task.md").map(String::as_str).unwrap_or("");
        assert!(task.contains("assignee: Alice"));
        assert!(task.contains("assignee:: Alice"));
        assert!(task.contains("[assignee:: Bob]"));
        assert!(task.contains("`(owner_name:: keep)`"));
        assert!(task.contains("let owner_name = 1;"));
        assert!(
            task.contains("TABLE assignee FROM \"\" WHERE assignee = \"Alice\" SORT assignee ASC")
        );

        let base = vault.get("Tasks.base").map(String::as_str).unwrap_or("");
        assert!(base.contains("file.hasProperty(\"assignee\")"));
        assert!(base.contains("assignee == \"Alice\""));
        assert!(base.contains("  assignee:\n"));
        assert!(base.contains("      - assignee\n"));
        assert!(base.contains("      - property: assignee\n"));
    }
}
