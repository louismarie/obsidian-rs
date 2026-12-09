use crate::error::VaultError;
use crate::templates::atomic_write_file;
use crate::yaml::{serialize_yaml_entry, split_frontmatter_and_body, YamlValue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Options controlling 3-way semantic Markdown/frontmatter merge formatting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeOptions {
    pub ours_label: String,
    pub theirs_label: String,
    pub base_label: String,
    /// When `true`, emit diff3-style `||||||| base` sections inside conflict markers.
    pub show_base: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            ours_label: "ours".to_string(),
            theirs_label: "theirs".to_string(),
            base_label: "base".to_string(),
            show_base: false,
        }
    }
}

/// Kind of semantic conflict emitted during a 3-way Markdown merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeConflictKind {
    FrontmatterProperty,
    BodySection,
}

/// Structured record of a single true overlapping conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    pub kind: MergeConflictKind,
    pub location: String,
    pub base: String,
    pub ours: String,
    pub theirs: String,
}

/// Complete deterministic outcome of a 3-way semantic Markdown + YAML frontmatter merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeResult {
    pub merged: String,
    pub has_conflicts: bool,
    pub frontmatter_conflicts: usize,
    pub body_conflicts: usize,
    pub frontmatter_merged_keys: Vec<String>,
    pub conflicts: Vec<MergeConflict>,
}

/// Perform a deterministic 3-way semantic merge of two Markdown documents (`ours`, `theirs`)
/// against their common ancestor (`base`).
///
/// - **YAML frontmatter**: merged key-by-key (including recursive nested map merging and
///   disjoint set-style merging for `tags`/`aliases`/`cssclasses`). Disjoint property additions
///   and edits merge cleanly with zero conflict markers.
/// - **Markdown body**: merged section-by-section (split by ATX headings outside fenced code
///   blocks) using LCS diff3 within each section. Disjoint section edits and disjoint new
///   sections merge cleanly; only true overlapping conflicting edits emit standard
///   `<<<<<<< / ======= / >>>>>>>` markers.
pub fn merge_markdown_three_way(
    base: &str,
    ours: &str,
    theirs: &str,
    opts: &MergeOptions,
) -> MergeResult {
    let (base_fm, base_body) = split_frontmatter_and_body(base);
    let (ours_fm, ours_body) = split_frontmatter_and_body(ours);
    let (theirs_fm, theirs_body) = split_frontmatter_and_body(theirs);

    let had_any_fm = base_fm.is_some() || ours_fm.is_some() || theirs_fm.is_some();
    let base_map = base_fm.map(|(_, m)| m).unwrap_or_default();
    let ours_map = ours_fm.map(|(_, m)| m).unwrap_or_default();
    let theirs_map = theirs_fm.map(|(_, m)| m).unwrap_or_default();

    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let mut merged_keys: Vec<String> = Vec::new();
    let mut fm_text = String::new();
    let mut fm_conflicts = 0usize;

    let all_keys: BTreeSet<String> = base_map
        .keys()
        .chain(ours_map.keys())
        .chain(theirs_map.keys())
        .cloned()
        .collect();

    for key in &all_keys {
        let b = base_map.get(key);
        let o = ours_map.get(key);
        let t = theirs_map.get(key);

        match merge_yaml_entry(key, b, o, t, 0, opts) {
            YamlMergeOutcome::Removed => {}
            YamlMergeOutcome::Clean(val) => {
                merged_keys.push(key.clone());
                fm_text.push_str(&serialize_yaml_entry(key, &val, 0));
            }
            YamlMergeOutcome::Rendered {
                rendered,
                sub_conflicts,
            } => {
                merged_keys.push(key.clone());
                fm_text.push_str(&rendered);
                fm_conflicts += sub_conflicts.len();
                conflicts.extend(sub_conflicts);
            }
        }
    }

    // Merge body sections
    let mut body_conflicts = 0usize;
    let merged_body = merge_markdown_body(
        &base_body,
        &ours_body,
        &theirs_body,
        opts,
        &mut conflicts,
        &mut body_conflicts,
    );

    let mut merged = String::with_capacity(fm_text.len() + merged_body.len() + 16);
    if had_any_fm && (!fm_text.is_empty() || !merged_keys.is_empty()) {
        merged.push_str("---\n");
        merged.push_str(&fm_text);
        merged.push_str("---\n");
    }
    merged.push_str(&merged_body);

    MergeResult {
        merged,
        has_conflicts: !conflicts.is_empty(),
        frontmatter_conflicts: fm_conflicts,
        body_conflicts,
        frontmatter_merged_keys: merged_keys,
        conflicts,
    }
}

/// Read `<base>`, `<ours>`, and `<theirs>` from disk, perform a 3-way semantic merge,
/// and optionally write the merged result atomically to `output_path`.
pub fn merge_markdown_files(
    base_path: impl AsRef<Path>,
    ours_path: impl AsRef<Path>,
    theirs_path: impl AsRef<Path>,
    output_path: Option<&Path>,
    opts: &MergeOptions,
) -> Result<MergeResult, VaultError> {
    let bp = base_path.as_ref();
    let op = ours_path.as_ref();
    let tp = theirs_path.as_ref();

    let base_str = fs::read_to_string(bp).map_err(|source| VaultError::Io {
        path: bp.to_path_buf(),
        source,
    })?;
    let ours_str = fs::read_to_string(op).map_err(|source| VaultError::Io {
        path: op.to_path_buf(),
        source,
    })?;
    let theirs_str = fs::read_to_string(tp).map_err(|source| VaultError::Io {
        path: tp.to_path_buf(),
        source,
    })?;

    let result = merge_markdown_three_way(&base_str, &ours_str, &theirs_str, opts);
    if let Some(out) = output_path {
        atomic_write_file(out, result.merged.as_bytes())?;
    }
    Ok(result)
}

enum YamlMergeOutcome {
    Removed,
    Clean(YamlValue),
    Rendered {
        rendered: String,
        sub_conflicts: Vec<MergeConflict>,
    },
}

fn merge_yaml_entry(
    key: &str,
    base: Option<&YamlValue>,
    ours: Option<&YamlValue>,
    theirs: Option<&YamlValue>,
    indent: usize,
    opts: &MergeOptions,
) -> YamlMergeOutcome {
    // Both identical (including both None)
    if ours == theirs {
        return match ours {
            Some(v) => YamlMergeOutcome::Clean(v.clone()),
            None => YamlMergeOutcome::Removed,
        };
    }
    // Ours unchanged from base -> take theirs
    if ours == base {
        return match theirs {
            Some(v) => YamlMergeOutcome::Clean(v.clone()),
            None => YamlMergeOutcome::Removed,
        };
    }
    // Theirs unchanged from base -> take ours
    if theirs == base {
        return match ours {
            Some(v) => YamlMergeOutcome::Clean(v.clone()),
            None => YamlMergeOutcome::Removed,
        };
    }

    // Both changed differently — try semantic nested map merge
    if let (Some(YamlValue::Map(om)), Some(YamlValue::Map(tm))) = (ours, theirs) {
        let empty_map = BTreeMap::new();
        let bm = match base {
            Some(YamlValue::Map(m)) => m,
            _ => &empty_map,
        };
        let sub_keys: BTreeSet<String> = bm
            .keys()
            .chain(om.keys())
            .chain(tm.keys())
            .cloned()
            .collect();
        let mut clean_map = BTreeMap::new();
        let mut rendered_children = String::new();
        let mut sub_conflicts = Vec::new();
        let mut any_conflict = false;

        for sk in &sub_keys {
            let full_loc = format!("{key}.{sk}");
            match merge_yaml_entry(
                &full_loc,
                bm.get(sk),
                om.get(sk),
                tm.get(sk),
                indent + 2,
                opts,
            ) {
                YamlMergeOutcome::Removed => {}
                YamlMergeOutcome::Clean(v) => {
                    rendered_children.push_str(&serialize_yaml_entry(sk, &v, indent + 2));
                    clean_map.insert(sk.clone(), v);
                }
                YamlMergeOutcome::Rendered {
                    rendered,
                    sub_conflicts: sc,
                } => {
                    any_conflict = true;
                    rendered_children.push_str(&rendered);
                    sub_conflicts.extend(sc);
                }
            }
        }
        if !any_conflict {
            return YamlMergeOutcome::Clean(YamlValue::Map(clean_map));
        }
        let pad = " ".repeat(indent);
        let short_key = key.rsplit('.').next().unwrap_or(key);
        let rendered = format!("{pad}{short_key}:\n{rendered_children}");
        return YamlMergeOutcome::Rendered {
            rendered,
            sub_conflicts,
        };
    }

    // Semantic 3-way set-like list merge for Obsidian collection properties (tags, aliases, cssclasses)
    let short_key = key.rsplit('.').next().unwrap_or(key);
    if matches!(
        short_key.to_ascii_lowercase().as_str(),
        "tags" | "tag" | "aliases" | "alias" | "cssclasses" | "cssclass"
    ) {
        if let (Some(YamlValue::List(ol)), Some(YamlValue::List(tl))) = (ours, theirs) {
            let empty_list = Vec::new();
            let bl = match base {
                Some(YamlValue::List(l)) => l,
                _ => &empty_list,
            };
            if let Some(merged_list) = try_merge_set_lists(bl, ol, tl) {
                return YamlMergeOutcome::Clean(YamlValue::List(merged_list));
            }
        }
    }

    // True frontmatter conflict
    let base_rendered = base
        .map(|v| serialize_yaml_entry(short_key, v, indent))
        .unwrap_or_default();
    let ours_rendered = ours
        .map(|v| serialize_yaml_entry(short_key, v, indent))
        .unwrap_or_default();
    let theirs_rendered = theirs
        .map(|v| serialize_yaml_entry(short_key, v, indent))
        .unwrap_or_default();

    let block = format_conflict_block(&base_rendered, &ours_rendered, &theirs_rendered, opts);
    let conflict = MergeConflict {
        kind: MergeConflictKind::FrontmatterProperty,
        location: key.to_string(),
        base: base_rendered.trim_end_matches('\n').to_string(),
        ours: ours_rendered.trim_end_matches('\n').to_string(),
        theirs: theirs_rendered.trim_end_matches('\n').to_string(),
    };
    YamlMergeOutcome::Rendered {
        rendered: block,
        sub_conflicts: vec![conflict],
    }
}

fn try_merge_set_lists(
    base: &[YamlValue],
    ours: &[YamlValue],
    theirs: &[YamlValue],
) -> Option<Vec<YamlValue>> {
    // Only merge lists of scalar strings/numbers/bools safely
    let is_scalar = |v: &YamlValue| {
        matches!(
            v,
            YamlValue::String(_) | YamlValue::Int(_) | YamlValue::Bool(_)
        )
    };
    if !base.iter().all(is_scalar) || !ours.iter().all(is_scalar) || !theirs.iter().all(is_scalar) {
        return None;
    }

    // Items removed by theirs (present in base, absent in theirs)
    let removed_by_theirs: Vec<&YamlValue> = base
        .iter()
        .filter(|b| !theirs.iter().any(|t| t == *b))
        .collect();
    // Items added by theirs (present in theirs, absent in base)
    let added_by_theirs: Vec<&YamlValue> = theirs
        .iter()
        .filter(|t| !base.iter().any(|b| b == *t))
        .collect();

    let mut result: Vec<YamlValue> = Vec::new();
    for item in ours {
        if !removed_by_theirs.contains(&item) && !result.contains(item) {
            result.push(item.clone());
        }
    }
    for item in added_by_theirs {
        if !result.contains(item) {
            result.push(item.clone());
        }
    }
    Some(result)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SectionKey {
    Preamble,
    Heading {
        level: u8,
        title: String,
        occurrence: usize,
    },
}

impl SectionKey {
    fn label(&self) -> String {
        match self {
            SectionKey::Preamble => "(preamble)".to_string(),
            SectionKey::Heading {
                level,
                title,
                occurrence,
            } => {
                let hashes = "#".repeat(*level as usize);
                if *occurrence == 0 {
                    format!("{hashes} {title}")
                } else {
                    format!("{hashes} {title} (#{})", occurrence + 1)
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct MarkdownSection {
    key: SectionKey,
    lines: Vec<String>,
}

fn split_into_sections(body: &str) -> Vec<MarkdownSection> {
    if body.is_empty() {
        return Vec::new();
    }
    let raw_lines: Vec<String> = split_lines_preserving(body);
    let mut sections: Vec<MarkdownSection> = Vec::new();
    let mut cur_key = SectionKey::Preamble;
    let mut cur_lines: Vec<String> = Vec::new();
    let mut heading_counts: BTreeMap<(u8, String), usize> = BTreeMap::new();

    let mut in_fence = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;

    for line in raw_lines {
        let trimmed = line.trim_start();
        if let Some((fc, fl)) = detect_fence_line(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = fc;
                fence_len = fl;
            } else if fc == fence_char && fl >= fence_len {
                in_fence = false;
            }
            cur_lines.push(line);
            continue;
        }

        if !in_fence {
            if let Some((level, title)) = parse_atx_heading_line(&line) {
                if !cur_lines.is_empty() || cur_key != SectionKey::Preamble {
                    sections.push(MarkdownSection {
                        key: cur_key,
                        lines: cur_lines,
                    });
                    cur_lines = Vec::new();
                }
                let norm_title = title.trim().to_string();
                let count = heading_counts
                    .entry((level, norm_title.to_lowercase()))
                    .or_insert(0);
                let occ = *count;
                *count += 1;
                cur_key = SectionKey::Heading {
                    level,
                    title: norm_title,
                    occurrence: occ,
                };
                cur_lines.push(line);
                continue;
            }
        }

        cur_lines.push(line);
    }

    if !cur_lines.is_empty() || cur_key != SectionKey::Preamble {
        sections.push(MarkdownSection {
            key: cur_key,
            lines: cur_lines,
        });
    }

    sections
}

fn split_lines_preserving(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, b) in text.as_bytes().iter().enumerate() {
        if *b == b'\n' {
            if let Some(s) = text.get(start..=idx) {
                out.push(s.to_string());
            }
            start = idx + 1;
        }
    }
    if start < text.len() {
        if let Some(s) = text.get(start..) {
            out.push(s.to_string());
        }
    }
    out
}

fn detect_fence_line(trimmed: &str) -> Option<(u8, usize)> {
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

fn parse_atx_heading_line(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
    let leading = trimmed.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return None;
    }
    let rest = trimmed.get(leading..)?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = rest.get(hashes..)?;
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let title = after.trim().trim_end_matches('#').trim().to_string();
    Some((hashes as u8, title))
}

fn merge_markdown_body(
    base_body: &str,
    ours_body: &str,
    theirs_body: &str,
    opts: &MergeOptions,
    conflicts: &mut Vec<MergeConflict>,
    body_conflicts: &mut usize,
) -> String {
    if ours_body == theirs_body {
        return ours_body.to_string();
    }
    if ours_body == base_body {
        return theirs_body.to_string();
    }
    if theirs_body == base_body {
        return ours_body.to_string();
    }

    let base_secs = split_into_sections(base_body);
    let ours_secs = split_into_sections(ours_body);
    let theirs_secs = split_into_sections(theirs_body);

    // Build maps for fast lookup by SectionKey
    let base_keys: Vec<SectionKey> = base_secs.iter().map(|s| s.key.clone()).collect();
    let ours_map: BTreeMap<SectionKey, &MarkdownSection> =
        ours_secs.iter().map(|s| (s.key.clone(), s)).collect();
    let theirs_map: BTreeMap<SectionKey, &MarkdownSection> =
        theirs_secs.iter().map(|s| (s.key.clone(), s)).collect();

    // Check if sections kept monotonic base order (typical case for section-aware merge)
    let ours_base_order: Vec<usize> = ours_secs
        .iter()
        .filter_map(|s| base_keys.iter().position(|bk| bk == &s.key))
        .collect();
    let theirs_base_order: Vec<usize> = theirs_secs
        .iter()
        .filter_map(|s| base_keys.iter().position(|bk| bk == &s.key))
        .collect();

    let is_monotonic = |v: &[usize]| v.windows(2).all(|w| w.first() < w.get(1));

    if base_secs.is_empty() || !is_monotonic(&ours_base_order) || !is_monotonic(&theirs_base_order)
    {
        // Fall back to direct line-level 3-way merge when sections were reordered or base is empty
        if base_secs.is_empty() && !ours_secs.is_empty() && !theirs_secs.is_empty() {
            // Check if ours and theirs added completely disjoint heading sections
            let ours_key_set: BTreeSet<&SectionKey> = ours_secs.iter().map(|s| &s.key).collect();
            let theirs_key_set: BTreeSet<&SectionKey> =
                theirs_secs.iter().map(|s| &s.key).collect();
            let overlap = ours_key_set.intersection(&theirs_key_set).count();
            if overlap == 0 {
                let mut out = String::new();
                for s in &ours_secs {
                    for l in &s.lines {
                        out.push_str(l);
                    }
                }
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                for s in &theirs_secs {
                    for l in &s.lines {
                        out.push_str(l);
                    }
                }
                return out;
            }
        }

        let b_lines = split_lines_preserving(base_body);
        let o_lines = split_lines_preserving(ours_body);
        let t_lines = split_lines_preserving(theirs_body);
        let (merged_lines, line_conflicts) =
            merge_lines_three_way(&b_lines, &o_lines, &t_lines, "(body)", opts);
        *body_conflicts += line_conflicts.len();
        conflicts.extend(line_conflicts);
        return merged_lines.concat();
    }

    // Collect newly inserted sections positioned before each base slot `0..=base_secs.len()`
    let ours_inserts = collect_section_insertions(&base_keys, &ours_secs);
    let theirs_inserts = collect_section_insertions(&base_keys, &theirs_secs);

    let mut out_lines: Vec<String> = Vec::new();
    let mut emitted_new_keys: BTreeSet<SectionKey> = BTreeSet::new();

    for slot in 0..=base_secs.len() {
        // Emit newly inserted sections at this slot
        let o_ins = ours_inserts.get(slot).map(Vec::as_slice).unwrap_or(&[]);
        let t_ins = theirs_inserts.get(slot).map(Vec::as_slice).unwrap_or(&[]);

        // First emit all ours insertions at this slot
        for os in o_ins {
            if emitted_new_keys.contains(&os.key) {
                continue;
            }
            emitted_new_keys.insert(os.key.clone());
            if let Some(ts) = theirs_map.get(&os.key) {
                // Both sides inserted a section with the exact same heading key
                if os.lines == ts.lines {
                    ensure_trailing_newline(&mut out_lines);
                    out_lines.extend(os.lines.iter().cloned());
                } else {
                    ensure_trailing_newline(&mut out_lines);
                    let (merged_sec, sec_conflicts) =
                        merge_lines_three_way(&[], &os.lines, &ts.lines, &os.key.label(), opts);
                    *body_conflicts += sec_conflicts.len();
                    conflicts.extend(sec_conflicts);
                    out_lines.extend(merged_sec);
                }
            } else {
                ensure_trailing_newline(&mut out_lines);
                out_lines.extend(os.lines.iter().cloned());
            }
        }

        // Then emit disjoint theirs insertions at this slot
        for ts in t_ins {
            if emitted_new_keys.contains(&ts.key) {
                continue;
            }
            emitted_new_keys.insert(ts.key.clone());
            ensure_trailing_newline(&mut out_lines);
            out_lines.extend(ts.lines.iter().cloned());
        }

        // Now handle the base section at `slot` (if slot < base_secs.len())
        let Some(b_sec) = base_secs.get(slot) else {
            continue;
        };
        let o_sec = ours_map.get(&b_sec.key).copied();
        let t_sec = theirs_map.get(&b_sec.key).copied();

        match (o_sec, t_sec) {
            (None, None) => {
                // Both deleted this section
            }
            (Some(os), None) => {
                if os.lines == b_sec.lines {
                    // Ours unchanged, theirs deleted -> cleanly delete
                } else {
                    // Ours modified, theirs deleted -> conflict
                    let base_s = b_sec.lines.concat();
                    let ours_s = os.lines.concat();
                    let block = format_conflict_block(&base_s, &ours_s, "", opts);
                    *body_conflicts += 1;
                    conflicts.push(MergeConflict {
                        kind: MergeConflictKind::BodySection,
                        location: b_sec.key.label(),
                        base: base_s.trim_end_matches('\n').to_string(),
                        ours: ours_s.trim_end_matches('\n').to_string(),
                        theirs: String::new(),
                    });
                    out_lines.push(block);
                }
            }
            (None, Some(ts)) => {
                if ts.lines == b_sec.lines {
                    // Theirs unchanged, ours deleted -> cleanly delete
                } else {
                    // Theirs modified, ours deleted -> conflict
                    let base_s = b_sec.lines.concat();
                    let theirs_s = ts.lines.concat();
                    let block = format_conflict_block(&base_s, "", &theirs_s, opts);
                    *body_conflicts += 1;
                    conflicts.push(MergeConflict {
                        kind: MergeConflictKind::BodySection,
                        location: b_sec.key.label(),
                        base: base_s.trim_end_matches('\n').to_string(),
                        ours: String::new(),
                        theirs: theirs_s.trim_end_matches('\n').to_string(),
                    });
                    out_lines.push(block);
                }
            }
            (Some(os), Some(ts)) => {
                if os.lines == ts.lines {
                    out_lines.extend(os.lines.iter().cloned());
                } else if os.lines == b_sec.lines {
                    out_lines.extend(ts.lines.iter().cloned());
                } else if ts.lines == b_sec.lines {
                    out_lines.extend(os.lines.iter().cloned());
                } else {
                    let (merged_sec, sec_conflicts) = merge_lines_three_way(
                        &b_sec.lines,
                        &os.lines,
                        &ts.lines,
                        &b_sec.key.label(),
                        opts,
                    );
                    *body_conflicts += sec_conflicts.len();
                    conflicts.extend(sec_conflicts);
                    out_lines.extend(merged_sec);
                }
            }
        }
    }

    out_lines.concat()
}

fn ensure_trailing_newline(out_lines: &mut [String]) {
    if let Some(last) = out_lines.last_mut() {
        if !last.is_empty() && !last.ends_with('\n') {
            last.push('\n');
        }
    }
}

fn collect_section_insertions<'a>(
    base_keys: &[SectionKey],
    side_secs: &'a [MarkdownSection],
) -> Vec<Vec<&'a MarkdownSection>> {
    let mut slots: Vec<Vec<&'a MarkdownSection>> = vec![Vec::new(); base_keys.len() + 1];
    let mut next_base_slot = 0usize;
    for sec in side_secs {
        if let Some(pos) = base_keys.iter().position(|bk| bk == &sec.key) {
            next_base_slot = pos + 1;
        } else if let Some(bucket) = slots.get_mut(next_base_slot) {
            bucket.push(sec);
        }
    }
    slots
}

/// Represent a diff hunk replacing `base[b_start..b_end]` with `side[s_start..s_end]`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffHunk {
    b_start: usize,
    b_end: usize,
    s_start: usize,
    s_end: usize,
}

/// Deterministic LCS-based 3-way line merge (diff3).
fn merge_lines_three_way(
    base: &[String],
    ours: &[String],
    theirs: &[String],
    location: &str,
    opts: &MergeOptions,
) -> (Vec<String>, Vec<MergeConflict>) {
    if ours == theirs {
        return (ours.to_vec(), Vec::new());
    }
    if ours == base {
        return (theirs.to_vec(), Vec::new());
    }
    if theirs == base {
        return (ours.to_vec(), Vec::new());
    }

    // Fast path: strip identical common prefix and common suffix across all 3 inputs
    let mut prefix = 0usize;
    let min_len = base.len().min(ours.len()).min(theirs.len());
    while prefix < min_len
        && base.get(prefix) == ours.get(prefix)
        && base.get(prefix) == theirs.get(prefix)
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let max_suffix = (base.len() - prefix)
        .min(ours.len() - prefix)
        .min(theirs.len() - prefix);
    while suffix < max_suffix
        && base.get(base.len() - 1 - suffix) == ours.get(ours.len() - 1 - suffix)
        && base.get(base.len() - 1 - suffix) == theirs.get(theirs.len() - 1 - suffix)
    {
        suffix += 1;
    }

    let b_mid = base.get(prefix..base.len() - suffix).unwrap_or(&[]);
    let mut o_mid = ours.get(prefix..ours.len() - suffix).unwrap_or(&[]);
    let mut t_mid = theirs.get(prefix..theirs.len() - suffix).unwrap_or(&[]);

    // If both ours and theirs identically appended trailing blank separator line(s)
    // (e.g. before appending disjoint new sections after the last base section), factor them out
    // cleanly so they don't falsely conflict with edits to the preceding line.
    let mut shared_added_suffix: Vec<String> = Vec::new();
    while o_mid
        .last()
        .is_some_and(|l| l.trim().is_empty() && t_mid.last() == Some(l))
        && b_mid.last() != o_mid.last()
    {
        if let Some(last) = o_mid.last() {
            shared_added_suffix.push(last.clone());
        }
        o_mid = o_mid.get(..o_mid.len() - 1).unwrap_or(&[]);
        t_mid = t_mid.get(..t_mid.len() - 1).unwrap_or(&[]);
    }
    shared_added_suffix.reverse();

    let mut out: Vec<String> = Vec::with_capacity(ours.len().max(theirs.len()) + 8);
    if let Some(pre) = base.get(..prefix) {
        out.extend(pre.iter().cloned());
    }

    if o_mid == t_mid {
        out.extend(o_mid.iter().cloned());
        out.extend(shared_added_suffix);
        if suffix > 0 {
            if let Some(suf) = base.get(base.len() - suffix..) {
                out.extend(suf.iter().cloned());
            }
        }
        return (out, Vec::new());
    }
    if o_mid == b_mid {
        out.extend(t_mid.iter().cloned());
        out.extend(shared_added_suffix);
        if suffix > 0 {
            if let Some(suf) = base.get(base.len() - suffix..) {
                out.extend(suf.iter().cloned());
            }
        }
        return (out, Vec::new());
    }
    if t_mid == b_mid {
        out.extend(o_mid.iter().cloned());
        out.extend(shared_added_suffix);
        if suffix > 0 {
            if let Some(suf) = base.get(base.len() - suffix..) {
                out.extend(suf.iter().cloned());
            }
        }
        return (out, Vec::new());
    }

    let ours_hunks = compute_diff_hunks(b_mid, o_mid);
    let theirs_hunks = compute_diff_hunks(b_mid, t_mid);

    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let mut oi = 0usize;
    let mut ti = 0usize;
    let mut b_pos = 0usize;

    while oi < ours_hunks.len() || ti < theirs_hunks.len() {
        let next_o = ours_hunks.get(oi);
        let next_t = theirs_hunks.get(ti);

        match (next_o, next_t) {
            (Some(oh), None) => {
                if let Some(unchanged) = b_mid.get(b_pos..oh.b_start) {
                    out.extend(unchanged.iter().cloned());
                }
                if let Some(repl) = o_mid.get(oh.s_start..oh.s_end) {
                    out.extend(repl.iter().cloned());
                }
                b_pos = oh.b_end;
                oi += 1;
            }
            (None, Some(th)) => {
                if let Some(unchanged) = b_mid.get(b_pos..th.b_start) {
                    out.extend(unchanged.iter().cloned());
                }
                if let Some(repl) = t_mid.get(th.s_start..th.s_end) {
                    out.extend(repl.iter().cloned());
                }
                b_pos = th.b_end;
                ti += 1;
            }
            (Some(oh), Some(th)) => {
                // Non-overlapping: ours strictly before theirs
                if oh.b_end < th.b_start
                    || (oh.b_end == th.b_start && oh.b_start < oh.b_end && th.b_start < th.b_end)
                {
                    if let Some(unchanged) = b_mid.get(b_pos..oh.b_start) {
                        out.extend(unchanged.iter().cloned());
                    }
                    if let Some(repl) = o_mid.get(oh.s_start..oh.s_end) {
                        out.extend(repl.iter().cloned());
                    }
                    b_pos = oh.b_end;
                    oi += 1;
                } else if th.b_end < oh.b_start
                    || (th.b_end == oh.b_start && th.b_start < th.b_end && oh.b_start < oh.b_end)
                {
                    // Non-overlapping: theirs strictly before ours
                    if let Some(unchanged) = b_mid.get(b_pos..th.b_start) {
                        out.extend(unchanged.iter().cloned());
                    }
                    if let Some(repl) = t_mid.get(th.s_start..th.s_end) {
                        out.extend(repl.iter().cloned());
                    }
                    b_pos = th.b_end;
                    ti += 1;
                } else {
                    // Overlapping region: coalesce any chained overlaps
                    let region_b_start = oh.b_start.min(th.b_start);
                    let mut region_b_end = oh.b_end.max(th.b_end);
                    let o_first = oi;
                    let t_first = ti;
                    oi += 1;
                    ti += 1;

                    loop {
                        let mut extended = false;
                        while let Some(next_o2) = ours_hunks.get(oi) {
                            if next_o2.b_start < region_b_end
                                || (next_o2.b_start == region_b_end
                                    && next_o2.b_start == next_o2.b_end)
                            {
                                region_b_end = region_b_end.max(next_o2.b_end);
                                oi += 1;
                                extended = true;
                            } else {
                                break;
                            }
                        }
                        while let Some(next_t2) = theirs_hunks.get(ti) {
                            if next_t2.b_start < region_b_end
                                || (next_t2.b_start == region_b_end
                                    && next_t2.b_start == next_t2.b_end)
                            {
                                region_b_end = region_b_end.max(next_t2.b_end);
                                ti += 1;
                                extended = true;
                            } else {
                                break;
                            }
                        }
                        if !extended {
                            break;
                        }
                    }

                    if let Some(unchanged) = b_mid.get(b_pos..region_b_start) {
                        out.extend(unchanged.iter().cloned());
                    }

                    let base_slice: Vec<String> = b_mid
                        .get(region_b_start..region_b_end)
                        .unwrap_or(&[])
                        .to_vec();
                    let ours_slice = materialize_region(
                        b_mid,
                        o_mid,
                        ours_hunks.get(o_first..oi).unwrap_or(&[]),
                        region_b_start,
                        region_b_end,
                    );
                    let theirs_slice = materialize_region(
                        b_mid,
                        t_mid,
                        theirs_hunks.get(t_first..ti).unwrap_or(&[]),
                        region_b_start,
                        region_b_end,
                    );

                    if ours_slice == theirs_slice {
                        // False conflict: both sides produced the exact same result
                        out.extend(ours_slice);
                    } else {
                        let base_s = base_slice.concat();
                        let ours_s = ours_slice.concat();
                        let theirs_s = theirs_slice.concat();
                        let block = format_conflict_block(&base_s, &ours_s, &theirs_s, opts);
                        out.push(block);
                        conflicts.push(MergeConflict {
                            kind: MergeConflictKind::BodySection,
                            location: location.to_string(),
                            base: base_s.trim_end_matches('\n').to_string(),
                            ours: ours_s.trim_end_matches('\n').to_string(),
                            theirs: theirs_s.trim_end_matches('\n').to_string(),
                        });
                    }
                    b_pos = region_b_end;
                }
            }
            (None, None) => break,
        }
    }

    if let Some(tail) = b_mid.get(b_pos..) {
        out.extend(tail.iter().cloned());
    }
    out.extend(shared_added_suffix);
    if suffix > 0 {
        if let Some(suf) = base.get(base.len() - suffix..) {
            out.extend(suf.iter().cloned());
        }
    }

    (out, conflicts)
}

fn materialize_region(
    base: &[String],
    side: &[String],
    hunks: &[DiffHunk],
    region_start: usize,
    region_end: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = region_start;
    for h in hunks {
        if h.b_start > pos {
            if let Some(unch) = base.get(pos..h.b_start) {
                out.extend(unch.iter().cloned());
            }
        }
        if let Some(repl) = side.get(h.s_start..h.s_end) {
            out.extend(repl.iter().cloned());
        }
        pos = h.b_end;
    }
    if pos < region_end {
        if let Some(unch) = base.get(pos..region_end) {
            out.extend(unch.iter().cloned());
        }
    }
    out
}

/// Compute minimal diff hunks from `base` to `side` via LCS DP (with bounded memory fallback).
fn compute_diff_hunks(base: &[String], side: &[String]) -> Vec<DiffHunk> {
    if base == side {
        return Vec::new();
    }
    if base.is_empty() {
        return vec![DiffHunk {
            b_start: 0,
            b_end: 0,
            s_start: 0,
            s_end: side.len(),
        }];
    }
    if side.is_empty() {
        return vec![DiffHunk {
            b_start: 0,
            b_end: base.len(),
            s_start: 0,
            s_end: 0,
        }];
    }

    let n = base.len();
    let m = side.len();
    // Cap DP table at 2M cells (~8 MB) so adversarial multi-thousand-line inputs never OOM
    if n.saturating_mul(m) > 2_000_000 {
        return vec![DiffHunk {
            b_start: 0,
            b_end: n,
            s_start: 0,
            s_end: m,
        }];
    }

    let cols = m + 1;
    let mut dp: Vec<u32> = vec![0; (n + 1) * cols];

    for i in (0..n).rev() {
        let b_line = base.get(i);
        for j in (0..m).rev() {
            let val = if b_line == side.get(j) {
                dp.get((i + 1) * cols + (j + 1))
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(1)
            } else {
                let down = dp.get((i + 1) * cols + j).copied().unwrap_or(0);
                let right = dp.get(i * cols + (j + 1)).copied().unwrap_or(0);
                down.max(right)
            };
            if let Some(cell) = dp.get_mut(i * cols + j) {
                *cell = val;
            }
        }
    }

    // Recover matched pairs `(b_idx, s_idx)`
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n && j < m {
        if base.get(i) == side.get(j) {
            matches.push((i, j));
            i += 1;
            j += 1;
        } else {
            let down = dp.get((i + 1) * cols + j).copied().unwrap_or(0);
            let right = dp.get(i * cols + (j + 1)).copied().unwrap_or(0);
            if down >= right {
                i += 1;
            } else {
                j += 1;
            }
        }
    }

    let mut hunks = Vec::new();
    let mut prev_b = 0usize;
    let mut prev_s = 0usize;
    for (mb, ms) in matches {
        if mb > prev_b || ms > prev_s {
            hunks.push(DiffHunk {
                b_start: prev_b,
                b_end: mb,
                s_start: prev_s,
                s_end: ms,
            });
        }
        prev_b = mb + 1;
        prev_s = ms + 1;
    }
    if n > prev_b || m > prev_s {
        hunks.push(DiffHunk {
            b_start: prev_b,
            b_end: n,
            s_start: prev_s,
            s_end: m,
        });
    }

    hunks
}

fn format_conflict_block(base: &str, ours: &str, theirs: &str, opts: &MergeOptions) -> String {
    let mut out = String::new();
    out.push_str(&format!("<<<<<<< {}\n", opts.ours_label));
    out.push_str(ours);
    if !ours.is_empty() && !ours.ends_with('\n') {
        out.push('\n');
    }
    if opts.show_base {
        out.push_str(&format!("||||||| {}\n", opts.base_label));
        out.push_str(base);
        if !base.is_empty() && !base.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str("=======\n");
    out.push_str(theirs);
    if !theirs.is_empty() && !theirs.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(">>>>>>> {}\n", opts.theirs_label));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_disjoint_frontmatter_properties_and_tags_cleanly() {
        let base = "---\ntitle: Spec\ntags: [rust]\nstatus: draft\n---\n# Spec\n\n## Intro\nHello\n\n## Details\nBody\n";
        let ours = "---\ntitle: Spec\ntags: [rust, cli]\nstatus: active\nowner: Alice\n---\n# Spec\n\n## Intro\nHello updated by ours\n\n## Details\nBody\n";
        let theirs = "---\ntitle: Spec\ntags: [rust, perf]\nstatus: draft\npriority: 1\n---\n# Spec\n\n## Intro\nHello\n\n## Details\nBody updated by theirs\n";

        let res = merge_markdown_three_way(base, ours, theirs, &MergeOptions::default());
        assert!(!res.has_conflicts, "conflicts: {:?}", res.conflicts);
        assert_eq!(res.frontmatter_conflicts, 0);
        assert_eq!(res.body_conflicts, 0);
        assert!(res.merged.contains("owner: Alice"));
        assert!(res.merged.contains("priority: 1"));
        assert!(res.merged.contains("status: active"));
        assert!(res.merged.contains("cli"));
        assert!(res.merged.contains("perf"));
        assert!(res.merged.contains("Hello updated by ours"));
        assert!(res.merged.contains("Body updated by theirs"));
    }

    #[test]
    fn emits_conflict_markers_only_on_true_overlapping_edits() {
        let base = "---\nstatus: draft\nowner: Alice\n---\n# Note\n\n## Summary\nLine A\nLine B\n\n## Footer\nEnd\n";
        let ours = "---\nstatus: active\nowner: Alice\n---\n# Note\n\n## Summary\nLine A ours\nLine B\n\n## Footer\nEnd\n";
        let theirs = "---\nstatus: archived\nowner: Alice\n---\n# Note\n\n## Summary\nLine A theirs\nLine B\n\n## Footer\nEnd updated\n";

        let res = merge_markdown_three_way(base, ours, theirs, &MergeOptions::default());
        assert!(res.has_conflicts);
        assert_eq!(res.frontmatter_conflicts, 1);
        assert_eq!(res.body_conflicts, 1);
        assert!(res
            .merged
            .contains("<<<<<<< ours\nstatus: active\n=======\nstatus: archived\n>>>>>>> theirs\n"));
        assert!(res
            .merged
            .contains("<<<<<<< ours\nLine A ours\n=======\nLine A theirs\n>>>>>>> theirs\n"));
        assert!(res.merged.contains("End updated"));
    }
}
