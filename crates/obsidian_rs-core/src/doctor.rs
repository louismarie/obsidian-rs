use crate::canvas::is_canvas_path;
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::parser::normalize_vault_path;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// A broken wikilink, Markdown internal link, or embed reported by `obsidian-rs doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenLinkIssue {
    pub source: String,
    pub line: usize,
    pub target: String,
    pub kind: String,
}

/// An alias claimed by two or more distinct notes in the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateAliasIssue {
    pub alias: String,
    pub notes: Vec<String>,
}

/// A malformed YAML frontmatter issue detected in a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidYamlIssue {
    pub path: String,
    pub line: usize,
    pub message: String,
}

/// An unclosed fenced code block, unclosed math block, or malformed callout header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnclosedBlockIssue {
    pub path: String,
    pub line: usize,
    pub kind: String,
    pub message: String,
}

/// Complete deterministic vault health audit produced by `obsidian-rs doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub healthy: bool,
    pub note_count: usize,
    pub canvas_count: usize,
    pub attachment_count: usize,
    pub total_issues: usize,
    pub broken_wikilinks: Vec<BrokenLinkIssue>,
    pub duplicate_aliases: Vec<DuplicateAliasIssue>,
    pub invalid_yaml: Vec<InvalidYamlIssue>,
    pub orphaned_attachments: Vec<String>,
    pub circular_embeds: Vec<Vec<String>>,
    pub unclosed_blocks: Vec<UnclosedBlockIssue>,
}

impl DoctorReport {
    /// Render the vault health audit as a clean, human-readable Markdown report.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        let status = if self.healthy {
            "HEALTHY (0 issues)"
        } else {
            "ISSUES FOUND"
        };
        out.push_str(&format!("# Vault Health Report — {status}\n\n"));
        out.push_str(&format!(
            "- **Notes scanned:** {}\n- **Canvases scanned:** {}\n- **Attachments scanned:** {}\n- **Total issues:** {}\n\n",
            self.note_count, self.canvas_count, self.attachment_count, self.total_issues
        ));

        out.push_str("| Category | Count |\n|---|---:|\n");
        out.push_str(&format!(
            "| Broken wikilinks & embeds | {} |\n",
            self.broken_wikilinks.len()
        ));
        out.push_str(&format!(
            "| Duplicate aliases | {} |\n",
            self.duplicate_aliases.len()
        ));
        out.push_str(&format!(
            "| Invalid YAML frontmatter | {} |\n",
            self.invalid_yaml.len()
        ));
        out.push_str(&format!(
            "| Orphaned attachments | {} |\n",
            self.orphaned_attachments.len()
        ));
        out.push_str(&format!(
            "| Circular embeds | {} |\n",
            self.circular_embeds.len()
        ));
        out.push_str(&format!(
            "| Unclosed code fences / callouts | {} |\n",
            self.unclosed_blocks.len()
        ));

        if !self.broken_wikilinks.is_empty() {
            out.push_str("\n## Broken Wikilinks & Embeds\n\n");
            for item in &self.broken_wikilinks {
                out.push_str(&format!(
                    "- `{}:{}` ({}) -> `{}`\n",
                    item.source, item.line, item.kind, item.target
                ));
            }
        }

        if !self.duplicate_aliases.is_empty() {
            out.push_str("\n## Duplicate Aliases\n\n");
            for dup in &self.duplicate_aliases {
                out.push_str(&format!(
                    "- `{}` claimed by: {}\n",
                    dup.alias,
                    dup.notes.join(", ")
                ));
            }
        }

        if !self.invalid_yaml.is_empty() {
            out.push_str("\n## Invalid YAML Frontmatter\n\n");
            for item in &self.invalid_yaml {
                out.push_str(&format!(
                    "- `{}:{}` — {}\n",
                    item.path, item.line, item.message
                ));
            }
        }

        if !self.orphaned_attachments.is_empty() {
            out.push_str("\n## Orphaned Attachments\n\n");
            for att in &self.orphaned_attachments {
                out.push_str(&format!("- `{att}`\n"));
            }
        }

        if !self.circular_embeds.is_empty() {
            out.push_str("\n## Circular Embeds\n\n");
            for cycle in &self.circular_embeds {
                out.push_str(&format!("- {}\n", cycle.join(" -> ")));
            }
        }

        if !self.unclosed_blocks.is_empty() {
            out.push_str("\n## Unclosed Code Fences & Callouts\n\n");
            for item in &self.unclosed_blocks {
                out.push_str(&format!(
                    "- `{}:{}` [{}] — {}\n",
                    item.path, item.line, item.kind, item.message
                ));
            }
        }

        out
    }
}

/// Audit a vault directory on disk for broken links, duplicate aliases, invalid YAML,
/// orphaned attachments, circular embeds, and unclosed callouts/code fences.
pub fn doctor_directory(root: impl AsRef<Path>) -> Result<DoctorReport, VaultError> {
    let root = root.as_ref();
    let idx = index_directory(root)?;
    let mut attachments = BTreeSet::new();
    collect_non_note_attachments(root, root, &mut attachments)?;
    Ok(doctor_index(&idx, &attachments))
}

/// Audit an in-memory vault map (`path -> content`) deterministically.
pub fn doctor_vault(files: &BTreeMap<String, String>) -> DoctorReport {
    let idx = index_vault(files);
    let mut attachments = BTreeSet::new();
    for raw_path in files.keys() {
        let norm = normalize_vault_path(raw_path);
        if !is_md_path(&norm) && !is_canvas_path(&norm) {
            attachments.insert(norm);
        }
    }
    doctor_index(&idx, &attachments)
}

/// Audit an already-built `VaultIndex` together with the vault's set of non-Markdown attachment paths.
pub fn doctor_index(idx: &VaultIndex, attachments: &BTreeSet<String>) -> DoctorReport {
    // 1. Broken wikilinks & embeds
    let mut broken_wikilinks: Vec<BrokenLinkIssue> = Vec::new();
    for note in idx.notes.values() {
        for link in &note.links {
            if link.resolved_path.is_none() && !link.target.is_empty() {
                broken_wikilinks.push(BrokenLinkIssue {
                    source: note.path.clone(),
                    line: link.line,
                    target: link.target.clone(),
                    kind: match link.kind {
                        crate::parser::LinkKind::Wikilink => "wikilink".to_string(),
                        crate::parser::LinkKind::Markdown => "markdown_link".to_string(),
                    },
                });
            }
        }
        for embed in &note.embeds {
            if embed.resolved_path.is_none() && !embed.target.is_empty() {
                broken_wikilinks.push(BrokenLinkIssue {
                    source: note.path.clone(),
                    line: embed.line,
                    target: embed.target.clone(),
                    kind: "embed".to_string(),
                });
            }
        }
    }
    broken_wikilinks.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then(a.line.cmp(&b.line))
            .then(a.target.cmp(&b.target))
            .then(a.kind.cmp(&b.kind))
    });

    // 2. Duplicate aliases (case-insensitive across distinct notes)
    let mut alias_owners: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for note in idx.notes.values() {
        for alias in &note.aliases {
            let trimmed = alias.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            let entry = alias_owners
                .entry(key)
                .or_insert_with(|| (trimmed.to_string(), BTreeSet::new()));
            entry.1.insert(note.path.clone());
        }
    }
    let mut duplicate_aliases: Vec<DuplicateAliasIssue> = Vec::new();
    for (_, (display_alias, owners)) in alias_owners {
        if owners.len() > 1 {
            duplicate_aliases.push(DuplicateAliasIssue {
                alias: display_alias,
                notes: owners.into_iter().collect(),
            });
        }
    }

    // 3. Invalid YAML frontmatter
    let mut invalid_yaml: Vec<InvalidYamlIssue> = Vec::new();
    for note in idx.notes.values() {
        audit_yaml_frontmatter(&note.path, &note.content, &mut invalid_yaml);
    }

    // 4. Orphaned attachments (attachments never referenced by any note link/embed or canvas node)
    let mut referenced_attachments: BTreeSet<String> = BTreeSet::new();
    for note in idx.notes.values() {
        for link in &note.links {
            if let Some(res) = &link.resolved_path {
                referenced_attachments.insert(res.clone());
            }
        }
        for embed in &note.embeds {
            if let Some(res) = &embed.resolved_path {
                referenced_attachments.insert(res.clone());
            }
        }
    }
    for canvas in idx.canvases.values() {
        for fref in &canvas.file_refs {
            if let Some(res) = &fref.resolved_path {
                referenced_attachments.insert(res.clone());
            }
        }
    }
    let orphaned_attachments: Vec<String> = attachments
        .iter()
        .filter(|att| !referenced_attachments.contains(*att))
        .cloned()
        .collect();

    // 5. Circular embeds (directed cycles in note-to-note `![[embed]]` graph)
    let mut embed_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for note in idx.notes.values() {
        for embed in &note.embeds {
            if let Some(target_path) = &embed.resolved_path {
                if idx.notes.contains_key(target_path) {
                    embed_adj
                        .entry(note.path.clone())
                        .or_default()
                        .insert(target_path.clone());
                }
            }
        }
    }
    let circular_embeds = find_directed_cycles(&embed_adj);

    // 6. Unclosed code fences, block math, and malformed/unclosed callouts
    let mut unclosed_blocks: Vec<UnclosedBlockIssue> = Vec::new();
    for note in idx.notes.values() {
        audit_unclosed_blocks(&note.path, &note.content, &mut unclosed_blocks);
    }

    let total_issues = broken_wikilinks.len()
        + duplicate_aliases.len()
        + invalid_yaml.len()
        + orphaned_attachments.len()
        + circular_embeds.len()
        + unclosed_blocks.len();

    DoctorReport {
        healthy: total_issues == 0,
        note_count: idx.note_count,
        canvas_count: idx.canvases.len(),
        attachment_count: attachments.len(),
        total_issues,
        broken_wikilinks,
        duplicate_aliases,
        invalid_yaml,
        orphaned_attachments,
        circular_embeds,
        unclosed_blocks,
    }
}

fn audit_yaml_frontmatter(path: &str, content: &str, out: &mut Vec<InvalidYamlIssue>) {
    let lines: Vec<&str> = content.lines().collect();
    let Some(first_raw) = lines.first().copied() else {
        return;
    };
    let first = first_raw
        .strip_prefix('\u{feff}')
        .unwrap_or(first_raw)
        .trim_end();
    if first != "---" {
        return;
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
        out.push(InvalidYamlIssue {
            path: path.to_string(),
            line: 1,
            message: "unclosed YAML frontmatter fence (missing closing '---')".to_string(),
        });
        return;
    };

    let mut seen_top_keys: BTreeSet<String> = BTreeSet::new();
    let mut in_multiline_block_indent: Option<usize> = None;

    for idx in 1..end {
        let line = lines.get(idx).copied().unwrap_or("");
        let line_no = idx + 1;
        let trimmed = line.trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if line.starts_with('\t') {
            out.push(InvalidYamlIssue {
                path: path.to_string(),
                line: line_no,
                message: "tab character used for YAML indentation (use spaces)".to_string(),
            });
            continue;
        }

        let indent = line.bytes().take_while(|&b| b == b' ').count();

        if let Some(block_indent) = in_multiline_block_indent {
            if indent > block_indent {
                continue;
            }
            in_multiline_block_indent = None;
        }

        if trimmed.starts_with("- ") || trimmed == "-" {
            let item_val = trimmed.strip_prefix('-').unwrap_or("").trim();
            if let Some(err) = check_yaml_value_balance(item_val) {
                out.push(InvalidYamlIssue {
                    path: path.to_string(),
                    line: line_no,
                    message: err,
                });
            }
            continue;
        }

        // Must be a `key: value` mapping line
        let Some((key_raw, val_raw)) = split_yaml_kv(trimmed) else {
            out.push(InvalidYamlIssue {
                path: path.to_string(),
                line: line_no,
                message: format!("malformed YAML mapping line (missing ':'): '{trimmed}'"),
            });
            continue;
        };

        let key = key_raw.trim().trim_matches(|c| c == '"' || c == '\'');
        if key.is_empty() {
            out.push(InvalidYamlIssue {
                path: path.to_string(),
                line: line_no,
                message: "empty YAML property key".to_string(),
            });
            continue;
        }

        if indent == 0 && !seen_top_keys.insert(key.to_string()) {
            out.push(InvalidYamlIssue {
                path: path.to_string(),
                line: line_no,
                message: format!("duplicate top-level YAML key '{key}'"),
            });
        }

        let val_trimmed = val_raw.trim();
        if matches!(val_trimmed, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            in_multiline_block_indent = Some(indent);
            continue;
        }

        if let Some(err) = check_yaml_value_balance(val_trimmed) {
            out.push(InvalidYamlIssue {
                path: path.to_string(),
                line: line_no,
                message: err,
            });
        }
    }
}

fn split_yaml_kv(trimmed: &str) -> Option<(&str, &str)> {
    let bytes = trimmed.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b':' if !in_single && !in_double => {
                let next = bytes.get(i + 1).copied();
                if next.is_none() || next == Some(b' ') || next == Some(b'\t') {
                    return Some((
                        trimmed.get(..i).unwrap_or(""),
                        trimmed.get(i + 1..).unwrap_or(""),
                    ));
                }
            }
            _ => {}
        }
    }
    None
}

fn check_yaml_value_balance(val: &str) -> Option<String> {
    if val.is_empty() {
        return None;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    for ch in val.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '[' => bracket_depth += 1,
            ']' => {
                bracket_depth -= 1;
                if bracket_depth < 0 {
                    return Some("unmatched closing ']' in YAML flow sequence".to_string());
                }
            }
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Some("unmatched closing '}' in YAML flow mapping".to_string());
                }
            }
            '#' => break,
            _ => {}
        }
    }

    if in_double {
        return Some("unclosed double-quoted string in YAML".to_string());
    }
    if in_single {
        return Some("unclosed single-quoted string in YAML".to_string());
    }
    if bracket_depth != 0 {
        return Some("unclosed '[' flow sequence in YAML".to_string());
    }
    if brace_depth != 0 {
        return Some("unclosed '{' flow mapping in YAML".to_string());
    }
    None
}

fn audit_unclosed_blocks(path: &str, content: &str, out: &mut Vec<UnclosedBlockIssue>) {
    let lines: Vec<&str> = content.lines().collect();
    let (_, body_start) = crate::yaml::parse_frontmatter(&lines);

    let mut open_fence: Option<(char, usize, usize)> = None; // (char, count, start_line)
    let mut open_math_line: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let trimmed = line.trim();

        if let Some((fchar, flen, _)) = open_fence {
            let count = trimmed.chars().take_while(|&c| c == fchar).count();
            if count >= flen && trimmed.get(count..).is_some_and(|r| r.trim().is_empty()) {
                open_fence = None;
            }
            continue;
        }

        // Check code fence opening (allowing blockquote prefix `>` for fenced code inside callouts)
        let unquoted = strip_leading_blockquotes(trimmed);
        if let Some((fchar, flen)) = detect_opening_fence(unquoted) {
            open_fence = Some((fchar, flen, line_no));
            continue;
        }

        // Block math `$$`
        if unquoted.starts_with("$$") {
            let is_single_line = unquoted.len() > 4 && unquoted.ends_with("$$");
            if !is_single_line {
                if open_math_line.is_some() {
                    open_math_line = None;
                } else {
                    open_math_line = Some(line_no);
                }
            }
            continue;
        }

        // Malformed / unclosed callout syntax: `> [!note` without closing `]` or `> [!]`
        if let Some(after_gt) = trimmed.strip_prefix('>') {
            let inner = after_gt.trim_start();
            if let Some(after_bang) = inner.strip_prefix("[!") {
                match after_bang.find(']') {
                    None => {
                        out.push(UnclosedBlockIssue {
                            path: path.to_string(),
                            line: line_no,
                            kind: "unclosed_callout".to_string(),
                            message: format!("unclosed callout header (missing ']'): '{inner}'"),
                        });
                    }
                    Some(0) => {
                        out.push(UnclosedBlockIssue {
                            path: path.to_string(),
                            line: line_no,
                            kind: "malformed_callout".to_string(),
                            message: "empty callout type '[!]'".to_string(),
                        });
                    }
                    Some(_) => {}
                }
            }
        }
    }

    if let Some((fchar, flen, start_line)) = open_fence {
        let fence: String = std::iter::repeat_n(fchar, flen).collect();
        out.push(UnclosedBlockIssue {
            path: path.to_string(),
            line: start_line,
            kind: "unclosed_code_fence".to_string(),
            message: format!("unclosed fenced code block '{fence}' opened at line {start_line}"),
        });
    }

    if let Some(start_line) = open_math_line {
        out.push(UnclosedBlockIssue {
            path: path.to_string(),
            line: start_line,
            kind: "unclosed_math_block".to_string(),
            message: format!("unclosed math block '$$' opened at line {start_line}"),
        });
    }
}

fn strip_leading_blockquotes(s: &str) -> &str {
    let mut cur = s.trim_start();
    while let Some(rest) = cur.strip_prefix('>') {
        cur = rest.trim_start();
    }
    cur
}

fn detect_opening_fence(trimmed: &str) -> Option<(char, usize)> {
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
    Some((first, count))
}

fn find_directed_cycles(adj: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    let mut canonical_cycles: BTreeSet<Vec<String>> = BTreeSet::new();

    for start in adj.keys() {
        let mut path: Vec<String> = vec![start.clone()];
        let mut on_path: BTreeSet<String> = BTreeSet::new();
        on_path.insert(start.clone());
        dfs_cycles(
            start,
            start,
            adj,
            &mut path,
            &mut on_path,
            &mut canonical_cycles,
        );
    }

    canonical_cycles.into_iter().collect()
}

fn dfs_cycles(
    start: &str,
    current: &str,
    adj: &BTreeMap<String, BTreeSet<String>>,
    path: &mut Vec<String>,
    on_path: &mut BTreeSet<String>,
    out: &mut BTreeSet<Vec<String>>,
) {
    if path.len() > 32 {
        return;
    }
    let Some(neighbors) = adj.get(current) else {
        return;
    };
    for next in neighbors {
        if next == start {
            let mut cycle = path.clone();
            cycle.push(start.to_string());
            out.insert(cycle);
        } else if next.as_str() > start && !on_path.contains(next) {
            on_path.insert(next.clone());
            path.push(next.clone());
            dfs_cycles(start, next, adj, path, on_path, out);
            path.pop();
            on_path.remove(next);
        }
    }
}

fn collect_non_note_attachments(
    root: &Path,
    dir: &Path,
    attachments: &mut BTreeSet<String>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_dir() {
            collect_non_note_attachments(root, &path, attachments)?;
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = normalize_vault_path(&rel);
            if !is_md_path(&norm) && !is_canvas_path(&norm) {
                attachments.insert(norm);
            }
        }
    }
    Ok(())
}

fn is_md_path(path: &str) -> bool {
    path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_detects_all_six_issue_categories() {
        let mut files = BTreeMap::new();
        files.insert(
            "A.md".into(),
            "---\naliases: [Shared]\n---\nSee [[MissingNote]] and ![[B]] and ![[Assets/Used.png]]\n"
                .into(),
        );
        files.insert(
            "B.md".into(),
            "---\naliases: [shared]\n---\nBack embed ![[A]]\n> [!note unclosed\n> body\n```rust\nlet x = 1;\n"
                .into(),
        );
        files.insert(
            "BadYaml.md".into(),
            "---\ntitle: \"unclosed quote\ntags: [a, b\nnot_a_kv_line\n---\nBody\n".into(),
        );
        files.insert("Assets/Used.png".into(), String::new());
        files.insert("Assets/Orphan.pdf".into(), String::new());

        let report = doctor_vault(&files);
        assert!(!report.healthy);
        assert_eq!(report.broken_wikilinks.len(), 1);
        assert_eq!(report.broken_wikilinks[0].target, "MissingNote");
        assert_eq!(report.duplicate_aliases.len(), 1);
        assert_eq!(report.duplicate_aliases[0].notes, vec!["A.md", "B.md"]);
        assert_eq!(report.invalid_yaml.len(), 3);
        assert_eq!(report.orphaned_attachments, vec!["Assets/Orphan.pdf"]);
        assert_eq!(report.circular_embeds, vec![vec!["A.md", "B.md", "A.md"]]);
        assert_eq!(report.unclosed_blocks.len(), 2);

        let md = report.render_markdown();
        assert!(md.contains("ISSUES FOUND"));
        assert!(md.contains("MissingNote"));
        assert!(md.contains("Assets/Orphan.pdf"));
    }

    #[test]
    fn doctor_reports_healthy_for_clean_vault() {
        let mut files = BTreeMap::new();
        files.insert(
            "Index.md".into(),
            "---\ntitle: Home\naliases: [Start]\n---\n# Home\nSee [[Child]] and ![[pic.png]].\n```rust\nfn main() {}\n```\n> [!tip] Nice\n> Works.\n".into(),
        );
        files.insert("Child.md".into(), "# Child\nBack to [[Start]].\n".into());
        files.insert("pic.png".into(), String::new());

        let report = doctor_vault(&files);
        assert!(report.healthy, "expected healthy report, got: {report:?}");
        assert_eq!(report.total_issues, 0);
    }
}
