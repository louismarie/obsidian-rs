use crate::error::VaultError;
use crate::graph::LinkResolver;
use crate::index_vault;
use crate::parser::{normalize_vault_path, strip_md_extension};
use crate::refactor::build_unified_diff;
use crate::templates::{atomic_write_file, resolve_confined_vault_path};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Kind of ambiguity detected for a wikilink or embed target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkAmbiguityKind {
    /// Two or more notes share the same filename stem (e.g. `Projects/Alpha/Overview.md` & `Projects/Beta/Overview.md`).
    DuplicateStem,
    /// Two or more notes declare the same YAML frontmatter alias.
    DuplicateAlias,
    /// A partial folder-qualified suffix (e.g. `Alpha/Spec`) matches multiple notes in different parent trees.
    AmbiguousSuffix,
}

/// Strategy used to deterministically pick the canonical disambiguated target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisambiguationReason {
    /// Chosen candidate lives in the exact same folder as the linking note.
    SameFolder,
    /// Chosen candidate shares the deepest common directory prefix with the linking note.
    NearestAncestor,
    /// Tied on directory proximity; preserved Obsidian's shortest-path deterministic resolution.
    ShortestPathDefault,
}

/// A single ambiguous wikilink/embed rewrite record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousLinkFix {
    pub file: String,
    pub line: usize,
    pub is_embed: bool,
    pub kind: LinkAmbiguityKind,
    pub raw_target: String,
    pub candidates: Vec<String>,
    pub chosen_target: String,
    pub reason: DisambiguationReason,
    pub before: String,
    pub after: String,
}

/// Summary of a note filename stem collision across the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StemCollisionGroup {
    pub stem: String,
    pub paths: Vec<String>,
}

/// Summary of a duplicate YAML alias across the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasCollisionGroup {
    pub alias: String,
    pub paths: Vec<String>,
}

/// Complete deterministic report produced by `fix-links` (`--dry-run` or `--apply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixLinksReport {
    pub dry_run: bool,
    pub ambiguous_stems: Vec<StemCollisionGroup>,
    pub duplicate_aliases: Vec<AliasCollisionGroup>,
    pub total_ambiguous_links: usize,
    pub files_modified: Vec<String>,
    pub rewrites: Vec<AmbiguousLinkFix>,
    pub unified_diff: String,
}

/// Full in-memory plan including updated file contents for every modified note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixLinksPlan {
    pub report: FixLinksReport,
    pub updated_contents: BTreeMap<String, String>,
}

/// Count how many ambiguous wikilinks/embeds exist across an indexed vault without rewriting files.
pub fn count_ambiguous_links_in_index(index: &VaultIndex) -> usize {
    let tables = AmbiguityTables::from_index(index);
    if tables.stem_collisions.is_empty() && tables.alias_collisions.is_empty() {
        return 0;
    }
    let mut attachments: BTreeSet<String> = BTreeSet::new();
    for c in index.canvases.keys() {
        attachments.insert(c.clone());
    }
    for b in index.bases.keys() {
        attachments.insert(b.clone());
    }
    let resolver = LinkResolver::new(&index.notes, &attachments);

    let mut total = 0usize;
    for (path, note) in &index.notes {
        let (_, fixes) = rewrite_note_ambiguous_links(path, &note.content, &tables, &resolver);
        total += fixes.len();
    }
    total
}

/// Plan deterministic disambiguation of all ambiguous shortest-path and duplicate-alias wikilinks in memory.
pub fn plan_fix_links_in_memory(files: &BTreeMap<String, String>, dry_run: bool) -> FixLinksPlan {
    let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        norm_files.insert(normalize_vault_path(k), v.clone());
    }

    let idx = index_vault(&norm_files);
    let mut attachments: BTreeSet<String> = BTreeSet::new();
    for p in norm_files.keys() {
        if !p.to_lowercase().ends_with(".md") {
            attachments.insert(p.clone());
        }
    }
    let resolver = LinkResolver::new(&idx.notes, &attachments);
    let tables = AmbiguityTables::from_index(&idx);

    let mut updated_contents: BTreeMap<String, String> = BTreeMap::new();
    let mut files_modified: Vec<String> = Vec::new();
    let mut rewrites: Vec<AmbiguousLinkFix> = Vec::new();
    let mut diffs: Vec<String> = Vec::new();

    for (path, content) in &norm_files {
        if !path.to_lowercase().ends_with(".md") {
            continue;
        }
        let (new_content, file_fixes) =
            rewrite_note_ambiguous_links(path, content, &tables, &resolver);
        if !file_fixes.is_empty() && new_content != *content {
            diffs.push(build_unified_diff(path, content, &new_content));
            files_modified.push(path.clone());
            updated_contents.insert(path.clone(), new_content);
            rewrites.extend(file_fixes);
        }
    }

    let ambiguous_stems = tables
        .stem_collisions
        .into_iter()
        .map(|(stem, paths)| StemCollisionGroup { stem, paths })
        .collect();
    let duplicate_aliases = tables
        .alias_collisions
        .into_iter()
        .map(|(alias, paths)| AliasCollisionGroup { alias, paths })
        .collect();

    let report = FixLinksReport {
        dry_run,
        ambiguous_stems,
        duplicate_aliases,
        total_ambiguous_links: rewrites.len(),
        files_modified,
        rewrites,
        unified_diff: diffs.join("\n"),
    };

    FixLinksPlan {
        report,
        updated_contents,
    }
}

/// Apply ambiguous wikilink disambiguation to an in-memory vault map and return `(updated_vault, report)`.
pub fn apply_fix_links_in_memory(
    files: &BTreeMap<String, String>,
) -> (BTreeMap<String, String>, FixLinksReport) {
    let plan = plan_fix_links_in_memory(files, false);
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        let norm = normalize_vault_path(k);
        if let Some(updated) = plan.updated_contents.get(&norm) {
            out.insert(norm, updated.clone());
        } else {
            out.insert(norm, v.clone());
        }
    }
    (out, plan.report)
}

/// Detect and optionally atomically rewrite all ambiguous wikilinks/embeds in an on-disk Obsidian vault.
pub fn fix_links_in_vault(
    vault_root: impl AsRef<Path>,
    dry_run: bool,
) -> Result<FixLinksReport, VaultError> {
    let vault_root = vault_root.as_ref();
    if !vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
    }

    let idx = crate::fs::index_directory(vault_root)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (path, note) in &idx.notes {
        files.insert(path.clone(), note.content.clone());
    }
    for path in idx.canvases.keys() {
        let (_, abs) = resolve_confined_vault_path(vault_root, path)?;
        if let Ok(text) = fs::read_to_string(&abs) {
            files.insert(path.clone(), text);
        }
    }
    for path in idx.bases.keys() {
        let (_, abs) = resolve_confined_vault_path(vault_root, path)?;
        if let Ok(text) = fs::read_to_string(&abs) {
            files.insert(path.clone(), text);
        }
    }

    let plan = plan_fix_links_in_memory(&files, dry_run);
    if !dry_run {
        for (rel_path, new_content) in &plan.updated_contents {
            let (_, abs) = resolve_confined_vault_path(vault_root, rel_path)?;
            atomic_write_file(&abs, new_content.as_bytes())?;
        }
    }
    Ok(plan.report)
}

struct AmbiguityTables {
    all_note_paths_lower: BTreeMap<String, String>,
    all_note_paths_no_md_lower: BTreeMap<String, String>,
    all_note_paths: Vec<String>,
    stem_collisions: BTreeMap<String, Vec<String>>,
    alias_collisions: BTreeMap<String, Vec<String>>,
}

impl AmbiguityTables {
    fn from_index(index: &VaultIndex) -> Self {
        let mut all_note_paths_lower = BTreeMap::new();
        let mut all_note_paths_no_md_lower = BTreeMap::new();
        let mut all_note_paths = Vec::with_capacity(index.notes.len());
        let mut by_stem: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut by_alias: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for note in index.notes.values() {
            let lower_full = note.path.to_lowercase();
            let lower_no_md = strip_md_extension(&lower_full).to_string();
            all_note_paths_lower.insert(lower_full, note.path.clone());
            all_note_paths_no_md_lower.insert(lower_no_md, note.path.clone());
            all_note_paths.push(note.path.clone());

            let stem_lower = note.name.to_lowercase();
            by_stem
                .entry(stem_lower)
                .or_default()
                .insert(note.path.clone());

            for alias in &note.aliases {
                let alias_lower = alias.trim().to_lowercase();
                if !alias_lower.is_empty() {
                    by_alias
                        .entry(alias_lower)
                        .or_default()
                        .insert(note.path.clone());
                }
            }
        }

        let stem_collisions = by_stem
            .into_iter()
            .filter(|(_, paths)| paths.len() > 1)
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();
        let alias_collisions = by_alias
            .into_iter()
            .filter(|(_, paths)| paths.len() > 1)
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();

        Self {
            all_note_paths_lower,
            all_note_paths_no_md_lower,
            all_note_paths,
            stem_collisions,
            alias_collisions,
        }
    }

    fn detect_ambiguity(&self, raw_target: &str) -> Option<(LinkAmbiguityKind, Vec<String>)> {
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let norm = normalize_vault_path(trimmed);
        let lower_full = norm.to_lowercase();
        let lower_no_md = strip_md_extension(&lower_full).to_string();

        // Already an exact vault-relative path to a single note -> unambiguous
        if self.all_note_paths_lower.contains_key(&lower_full)
            || self.all_note_paths_no_md_lower.contains_key(&lower_no_md)
        {
            // Only unambiguous if the target includes a folder separator OR has no stem collision
            if norm.contains('/') || !self.stem_collisions.contains_key(&lower_no_md) {
                return None;
            }
        }

        if !norm.contains('/') {
            if let Some(cands) = self.stem_collisions.get(&lower_no_md) {
                return Some((LinkAmbiguityKind::DuplicateStem, cands.clone()));
            }
            if let Some(cands) = self.alias_collisions.get(&lower_full) {
                return Some((LinkAmbiguityKind::DuplicateAlias, cands.clone()));
            }
            return None;
        }

        // Partial path suffix check (e.g. `Alpha/Spec` matching `Work/Alpha/Spec.md` & `Personal/Alpha/Spec.md`)
        let suffix_with_slash = format!("/{lower_no_md}");
        let mut suffix_matches: Vec<String> = Vec::new();
        for p in &self.all_note_paths {
            let p_no_md = strip_md_extension(&p.to_lowercase()).to_string();
            if p_no_md == lower_no_md || p_no_md.ends_with(&suffix_with_slash) {
                suffix_matches.push(p.clone());
            }
        }
        if suffix_matches.len() > 1 {
            suffix_matches.sort();
            return Some((LinkAmbiguityKind::AmbiguousSuffix, suffix_matches));
        }

        None
    }
}

fn choose_target_deterministically(
    source_path: &str,
    raw_target: &str,
    candidates: &[String],
    resolver: &LinkResolver,
) -> (String, DisambiguationReason) {
    let source_dir = parent_dir(source_path);

    // 1. Exact same folder check
    let same_folder: Vec<&String> = candidates
        .iter()
        .filter(|c| parent_dir(c) == source_dir)
        .collect();
    if same_folder.len() == 1 {
        if let Some(only) = same_folder.first() {
            return ((*only).clone(), DisambiguationReason::SameFolder);
        }
    }

    // 2. Deepest shared directory prefix check (only when a unique winner has >= 1 shared folder segment)
    let src_segments: Vec<&str> = source_dir.split('/').filter(|s| !s.is_empty()).collect();
    let mut best_depth = 0usize;
    let mut best_cands: Vec<&String> = Vec::new();
    for cand in candidates {
        let cand_dir = parent_dir(cand);
        let cand_segments: Vec<&str> = cand_dir.split('/').filter(|s| !s.is_empty()).collect();
        let shared = src_segments
            .iter()
            .zip(cand_segments.iter())
            .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
            .count();
        if shared > best_depth {
            best_depth = shared;
            best_cands.clear();
            best_cands.push(cand);
        } else if shared == best_depth && shared > 0 {
            best_cands.push(cand);
        }
    }
    if best_depth > 0 && best_cands.len() == 1 {
        if let Some(only) = best_cands.first() {
            return ((*only).clone(), DisambiguationReason::NearestAncestor);
        }
    }

    // 3. Fallback to Obsidian's exact shortest-path resolution so semantics do not drift
    if let Some(resolved) = resolver.resolve(source_path, raw_target) {
        if candidates.iter().any(|c| c == &resolved) {
            return (resolved, DisambiguationReason::ShortestPathDefault);
        }
    }

    let fallback = candidates.first().cloned().unwrap_or_default();
    (fallback, DisambiguationReason::ShortestPathDefault)
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

fn rewrite_note_ambiguous_links(
    source_path: &str,
    content: &str,
    tables: &AmbiguityTables,
    resolver: &LinkResolver,
) -> (String, Vec<AmbiguousLinkFix>) {
    let mut out = String::with_capacity(content.len() + 64);
    let mut fixes: Vec<AmbiguousLinkFix> = Vec::new();

    let mut in_fence: Option<(u8, usize)> = None;
    let mut in_frontmatter = false;
    let mut line_no = 0usize;

    let mut start = 0usize;
    let bytes = content.as_bytes();
    while start <= bytes.len() {
        let end = bytes
            .get(start..)
            .and_then(|s| s.iter().position(|&b| b == b'\n'))
            .map(|p| start + p)
            .unwrap_or(bytes.len());
        let has_nl = end < bytes.len();
        let raw_line = content.get(start..end).unwrap_or("");
        let line_no_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let cr_suffix = if raw_line.ends_with('\r') { "\r" } else { "" };

        line_no += 1;
        let trimmed = line_no_cr.trim();

        if line_no == 1 && trimmed == "---" {
            in_frontmatter = true;
            out.push_str(raw_line);
            if has_nl {
                out.push('\n');
            }
            if !has_nl {
                break;
            }
            start = end + 1;
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" || trimmed == "..." {
                in_frontmatter = false;
            }
            out.push_str(raw_line);
            if has_nl {
                out.push('\n');
            }
            if !has_nl {
                break;
            }
            start = end + 1;
            continue;
        }

        if let Some((fch, flen)) = in_fence {
            if is_closing_fence(trimmed, fch, flen) {
                in_fence = None;
            }
            out.push_str(raw_line);
            if has_nl {
                out.push('\n');
            }
            if !has_nl {
                break;
            }
            start = end + 1;
            continue;
        } else if let Some(fence) = parse_opening_fence(trimmed) {
            in_fence = Some(fence);
            out.push_str(raw_line);
            if has_nl {
                out.push('\n');
            }
            if !has_nl {
                break;
            }
            start = end + 1;
            continue;
        }

        let rewritten = rewrite_line_wikilinks(
            source_path,
            line_no,
            line_no_cr,
            tables,
            resolver,
            &mut fixes,
        );
        out.push_str(&rewritten);
        out.push_str(cr_suffix);
        if has_nl {
            out.push('\n');
        }
        if !has_nl {
            break;
        }
        start = end + 1;
    }

    (out, fixes)
}

fn rewrite_line_wikilinks(
    source_path: &str,
    line_no: usize,
    line: &str,
    tables: &AmbiguityTables,
    resolver: &LinkResolver,
    fixes: &mut Vec<AmbiguousLinkFix>,
) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0usize;

    while i < len {
        // Skip inline code spans `` `...` ``
        if bytes.get(i) == Some(&b'`') {
            let mut ticks = 0usize;
            while bytes.get(i + ticks) == Some(&b'`') {
                ticks += 1;
            }
            let delim = "`".repeat(ticks);
            if let Some(rel) = line.get(i + ticks..).and_then(|s| s.find(&delim)) {
                let end = i + ticks + rel + ticks;
                out.push_str(line.get(i..end).unwrap_or(""));
                i = end;
                continue;
            }
            out.push_str(&delim);
            i += ticks;
            continue;
        }

        // Check embed `![[...]]` or wikilink `[[...]]`
        let is_embed = bytes.get(i) == Some(&b'!')
            && bytes.get(i + 1) == Some(&b'[')
            && bytes.get(i + 2) == Some(&b'[');
        let is_wiki = bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'[');

        if is_embed || is_wiki {
            let inner_start = if is_embed { i + 3 } else { i + 2 };
            if let Some(rel_end) = line.get(inner_start..).and_then(|s| s.find("]]")) {
                let token_end = inner_start + rel_end + 2;
                let before_token = line.get(i..token_end).unwrap_or("");
                let inner = line.get(inner_start..inner_start + rel_end).unwrap_or("");

                if let Some((after_token, fix)) = try_disambiguate_token(
                    source_path,
                    line_no,
                    is_embed,
                    before_token,
                    inner,
                    tables,
                    resolver,
                ) {
                    out.push_str(&after_token);
                    fixes.push(fix);
                } else {
                    out.push_str(before_token);
                }
                i = token_end;
                continue;
            }
        }

        if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn try_disambiguate_token(
    source_path: &str,
    line_no: usize,
    is_embed: bool,
    before_token: &str,
    inner: &str,
    tables: &AmbiguityTables,
    resolver: &LinkResolver,
) -> Option<(String, AmbiguousLinkFix)> {
    // Split alias on unescaped `|` (or escaped `\|` in GFM tables)
    let (left, sep_and_alias) = split_wikilink_alias(inner);
    let (target_raw, anchor_raw) = match left.find('#') {
        Some(pos) => (left.get(..pos).unwrap_or(""), left.get(pos..)),
        None => (left, None),
    };
    let target_trimmed = target_raw.trim();
    if target_trimmed.is_empty() {
        return None;
    }

    let (kind, candidates) = tables.detect_ambiguity(target_trimmed)?;
    let (chosen_path, reason) =
        choose_target_deterministically(source_path, target_trimmed, &candidates, resolver);
    if chosen_path.is_empty() {
        return None;
    }

    let canonical_no_md = strip_md_extension(&chosen_path);
    let anchor = anchor_raw.unwrap_or("");
    let prefix = if is_embed { "![[" } else { "[[" };

    let after_token = match sep_and_alias {
        Some((sep, alias_text)) => {
            format!("{prefix}{canonical_no_md}{anchor}{sep}{alias_text}]]")
        }
        None if is_embed => {
            format!("{prefix}{canonical_no_md}{anchor}]]")
        }
        None if !anchor.is_empty() => {
            format!("{prefix}{canonical_no_md}{anchor}]]")
        }
        None => {
            format!("{prefix}{canonical_no_md}|{target_trimmed}]]")
        }
    };

    if after_token == before_token {
        return None;
    }

    let fix = AmbiguousLinkFix {
        file: source_path.to_string(),
        line: line_no,
        is_embed,
        kind,
        raw_target: target_trimmed.to_string(),
        candidates,
        chosen_target: chosen_path,
        reason,
        before: before_token.to_string(),
        after: after_token.clone(),
    };
    Some((after_token, fix))
}

fn split_wikilink_alias(inner: &str) -> (&str, Option<(&str, &str)>) {
    let bytes = inner.as_bytes();
    for i in 0..bytes.len() {
        if bytes.get(i) == Some(&b'|') {
            if i > 0 && bytes.get(i - 1) == Some(&b'\\') {
                return (
                    inner.get(..i - 1).unwrap_or(""),
                    Some(("\\|", inner.get(i + 1..).unwrap_or(""))),
                );
            }
            return (
                inner.get(..i).unwrap_or(""),
                Some(("|", inner.get(i + 1..).unwrap_or(""))),
            );
        }
    }
    (inner, None)
}

fn parse_opening_fence(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= min_len
        && trimmed
            .get(count..)
            .is_some_and(|rest| rest.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn disambiguates_duplicate_stems_and_is_idempotent() {
        let mut files = BTreeMap::new();
        files.insert(
            "Projects/Alpha/Overview.md".to_string(),
            "# Alpha Overview\n".to_string(),
        );
        files.insert(
            "Projects/Beta/Overview.md".to_string(),
            "# Beta Overview\n".to_string(),
        );
        files.insert(
            "Projects/Alpha/Tasks.md".to_string(),
            "See [[Overview]] and [[Overview#Goals|Goals]] and `[[Overview]]`.\n".to_string(),
        );
        files.insert(
            "Projects/Beta/Notes.md".to_string(),
            "Check [[Overview]] and ![[Overview]].\n".to_string(),
        );

        let (fixed, rep) = apply_fix_links_in_memory(&files);
        assert_eq!(rep.ambiguous_stems.len(), 1);
        assert_eq!(rep.total_ambiguous_links, 4);
        assert!(fixed
            .get("Projects/Alpha/Tasks.md")
            .is_some_and(|s| s.contains("[[Projects/Alpha/Overview|Overview]]")
                && s.contains("[[Projects/Alpha/Overview#Goals|Goals]]")
                && s.contains("`[[Overview]]`")));
        assert!(fixed
            .get("Projects/Beta/Notes.md")
            .is_some_and(|s| s.contains("[[Projects/Beta/Overview|Overview]]")
                && s.contains("![[Projects/Beta/Overview]]")));

        // Second pass must be strictly idempotent (0 remaining ambiguous links)
        let plan2 = plan_fix_links_in_memory(&fixed, true);
        assert_eq!(plan2.report.total_ambiguous_links, 0);
    }

    proptest! {
        #[test]
        fn proptest_fix_links_idempotent_and_panic_free(
            snippet in "[^\\x00]{0,120}",
            folder_a in "[A-Za-z0-9]{1,8}",
            folder_b in "[A-Za-z0-9]{1,8}",
        ) {
            let mut files = BTreeMap::new();
            let fa = format!("A_{folder_a}/Shared.md");
            let fb = format!("B_{folder_b}/Shared.md");
            files.insert(fa.clone(), "# Shared A\n".to_string());
            files.insert(fb.clone(), "# Shared B\n".to_string());
            files.insert(
                format!("A_{folder_a}/Index.md"),
                format!("Link [[Shared]] and {snippet}\n"),
            );
            let (after_first, rep1) = apply_fix_links_in_memory(&files);
            let plan2 = plan_fix_links_in_memory(&after_first, true);
            prop_assert!(rep1.total_ambiguous_links >= 1);
            prop_assert_eq!(plan2.report.total_ambiguous_links, 0);
        }
    }
}
