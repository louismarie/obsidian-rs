use crate::analytics::{compute_graph_analytics, GraphAnalyticsConfig};
use crate::bases::is_base_path;
use crate::canvas::is_canvas_path;
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::graph::LinkResolver;
use crate::index_vault;
use crate::parser::{heading_slug, normalize_vault_path, strip_md_extension, Note};
use crate::publish::should_publish_note;
use crate::templates::{
    atomic_write_file, parse_iso_date, resolve_confined_vault_path, validate_safe_vault_rel_path,
};
use crate::yaml::{serialize_yaml_document, split_frontmatter_and_body, YamlValue};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// ============================================================================
// 1. Roam Research JSON Import
// ============================================================================

/// Options and security limits for Roam Research JSON export import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoamImportOptions {
    /// Vault-relative folder for converted Roam daily notes (e.g. `"Daily"`).
    pub daily_folder: String,
    /// Maximum input JSON payload size in bytes (default: 64 MiB).
    pub max_input_bytes: usize,
    /// Maximum number of Roam pages allowed (default: 50,000).
    pub max_pages: usize,
    /// Maximum nested block depth allowed (default: 64).
    pub max_depth: usize,
    /// Maximum total blocks per page (default: 50,000).
    pub max_blocks_per_page: usize,
    /// Preview import without writing any files to disk.
    pub dry_run: bool,
}

impl Default for RoamImportOptions {
    fn default() -> Self {
        Self {
            daily_folder: "Daily".to_string(),
            max_input_bytes: 64 * 1024 * 1024,
            max_pages: 50_000,
            max_depth: 64,
            max_blocks_per_page: 50_000,
            dry_run: false,
        }
    }
}

/// Summary report returned after importing a Roam Research JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoamImportReport {
    pub pages_imported: usize,
    pub daily_pages_converted: usize,
    pub blocks_converted: usize,
    pub block_refs_resolved: usize,
    pub unresolved_block_refs: Vec<String>,
    pub dry_run: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RoamPage {
    title: String,
    #[serde(rename = "create-time", default)]
    create_time: Option<i64>,
    #[serde(rename = "edit-time", default)]
    edit_time: Option<i64>,
    #[serde(default)]
    children: Vec<RoamBlock>,
}

#[derive(Debug, Deserialize)]
struct RoamBlock {
    #[serde(default)]
    uid: Option<String>,
    #[serde(default)]
    string: String,
    #[serde(default)]
    heading: Option<u8>,
    #[serde(default)]
    children: Vec<RoamBlock>,
}

/// Convert a Roam Research JSON export string into deterministic Obsidian Markdown vault files
/// in memory with strict path/size/depth limits.
pub fn import_roam_json_in_memory(
    json: &str,
    opts: &RoamImportOptions,
) -> Result<(BTreeMap<String, String>, RoamImportReport), VaultError> {
    if json.len() > opts.max_input_bytes {
        return Err(VaultError::Interop(format!(
            "Roam JSON size {} exceeds max_input_bytes {}",
            json.len(),
            opts.max_input_bytes
        )));
    }

    let daily_folder = if opts.daily_folder.trim().is_empty() {
        String::new()
    } else {
        validate_safe_vault_rel_path(&opts.daily_folder)?
    };

    let pages: Vec<RoamPage> = serde_json::from_str(json)
        .map_err(|e| VaultError::Interop(format!("invalid Roam JSON export: {e}")))?;

    if pages.len() > opts.max_pages {
        return Err(VaultError::Interop(format!(
            "Roam page count {} exceeds max_pages {}",
            pages.len(),
            opts.max_pages
        )));
    }

    // Pass 1: assign deterministic confined vault paths for every page & map daily title rewrites
    let mut page_paths: Vec<(String, String, Option<String>)> = Vec::with_capacity(pages.len());
    let mut used_paths: BTreeSet<String> = BTreeSet::new();
    let mut daily_title_map: BTreeMap<String, String> = BTreeMap::new();
    let mut daily_pages_converted = 0usize;

    for page in &pages {
        let (rel_path, note_stem, daily_iso) = if let Some(iso) =
            parse_roam_daily_title(&page.title)
        {
            daily_pages_converted += 1;
            daily_title_map.insert(page.title.trim().to_string(), iso.clone());
            let base_rel = if daily_folder.is_empty() {
                format!("{iso}.md")
            } else {
                format!("{daily_folder}/{iso}.md")
            };
            let unique = deduplicate_vault_path(&base_rel, &mut used_paths)?;
            let stem = strip_md_extension(unique.rsplit('/').next().unwrap_or(&unique)).to_string();
            (unique, stem, Some(iso))
        } else {
            let safe_stem = sanitize_roam_title_to_filename(&page.title);
            let base_rel = format!("{safe_stem}.md");
            let unique = deduplicate_vault_path(&base_rel, &mut used_paths)?;
            let stem = strip_md_extension(unique.rsplit('/').next().unwrap_or(&unique)).to_string();
            (unique, stem, None)
        };
        page_paths.push((rel_path, note_stem, daily_iso));
    }

    // Pass 2: index every block UID -> (owning note stem, sanitized obsidian block id)
    // and collect all referenced `((uid))` tokens + enforce depth & block count limits.
    let mut uid_index: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut referenced_uids: BTreeSet<String> = BTreeSet::new();

    for (idx, page) in pages.iter().enumerate() {
        let note_stem = page_paths
            .get(idx)
            .map(|(_, stem, _)| stem.as_str())
            .unwrap_or("Untitled");
        let mut page_blocks = 0usize;
        scan_roam_blocks(
            &page.children,
            note_stem,
            1,
            opts,
            &mut page_blocks,
            &mut uid_index,
            &mut referenced_uids,
        )?;
    }

    // Pass 3: render each Roam page into clean Obsidian Markdown
    let mut output_files: BTreeMap<String, String> = BTreeMap::new();
    let mut blocks_converted = 0usize;
    let mut block_refs_resolved = 0usize;
    let mut unresolved_refs: BTreeSet<String> = BTreeSet::new();

    for (idx, page) in pages.iter().enumerate() {
        let Some((rel_path, note_stem, daily_iso)) = page_paths.get(idx) else {
            continue;
        };

        let mut fm: BTreeMap<String, YamlValue> = BTreeMap::new();
        if let Some(iso) = daily_iso {
            fm.insert("date".to_string(), YamlValue::String(iso.clone()));
            fm.insert(
                "tags".to_string(),
                YamlValue::List(vec![YamlValue::String("daily".to_string())]),
            );
            fm.insert("title".to_string(), YamlValue::String(iso.clone()));
        } else {
            fm.insert(
                "title".to_string(),
                YamlValue::String(page.title.trim().to_string()),
            );
        }
        if let Some(ct) = page.create_time {
            if let Some(iso) = millis_to_iso_date(ct) {
                fm.insert("created".to_string(), YamlValue::String(iso));
            }
        }
        if let Some(et) = page.edit_time {
            if let Some(iso) = millis_to_iso_date(et) {
                fm.insert("updated".to_string(), YamlValue::String(iso));
            }
        }
        fm.insert(
            "source".to_string(),
            YamlValue::String("roam-research".to_string()),
        );

        let mut md = String::new();
        md.push_str("---\n");
        md.push_str(&serialize_yaml_document(&fm));
        md.push_str("---\n");
        let h1_title = daily_iso.as_deref().unwrap_or(page.title.trim());
        md.push_str(&format!("# {h1_title}\n\n"));

        render_roam_blocks(
            &page.children,
            0,
            note_stem,
            &uid_index,
            &referenced_uids,
            &daily_title_map,
            &mut md,
            &mut blocks_converted,
            &mut block_refs_resolved,
            &mut unresolved_refs,
        );

        output_files.insert(rel_path.clone(), md);
    }

    let report = RoamImportReport {
        pages_imported: output_files.len(),
        daily_pages_converted,
        blocks_converted,
        block_refs_resolved,
        unresolved_block_refs: unresolved_refs.into_iter().collect(),
        dry_run: opts.dry_run,
        files: output_files.keys().cloned().collect(),
    };

    Ok((output_files, report))
}

/// Read a Roam Research JSON file from disk and import it atomically into `target_vault_dir`
/// with strict path confinement.
pub fn import_roam_json_to_vault(
    roam_json_path: impl AsRef<Path>,
    target_vault_dir: impl AsRef<Path>,
    opts: &RoamImportOptions,
) -> Result<RoamImportReport, VaultError> {
    let jp = roam_json_path.as_ref();
    let meta = fs::metadata(jp).map_err(|source| VaultError::Io {
        path: jp.to_path_buf(),
        source,
    })?;
    if meta.len() > opts.max_input_bytes as u64 {
        return Err(VaultError::Interop(format!(
            "Roam JSON file size {} exceeds max_input_bytes {}",
            meta.len(),
            opts.max_input_bytes
        )));
    }
    let json = fs::read_to_string(jp).map_err(|source| VaultError::Io {
        path: jp.to_path_buf(),
        source,
    })?;

    let (files, report) = import_roam_json_in_memory(&json, opts)?;
    if !opts.dry_run {
        let target = target_vault_dir.as_ref();
        fs::create_dir_all(target).map_err(|source| VaultError::Io {
            path: target.to_path_buf(),
            source,
        })?;
        for (rel, content) in &files {
            let (_, abs) = resolve_confined_vault_path(target, rel)?;
            atomic_write_file(&abs, content.as_bytes())?;
        }
    }
    Ok(report)
}

fn scan_roam_blocks(
    blocks: &[RoamBlock],
    note_stem: &str,
    depth: usize,
    opts: &RoamImportOptions,
    page_blocks: &mut usize,
    uid_index: &mut BTreeMap<String, (String, String)>,
    referenced_uids: &mut BTreeSet<String>,
) -> Result<(), VaultError> {
    if depth > opts.max_depth {
        return Err(VaultError::Interop(format!(
            "Roam block nesting depth {} exceeds max_depth {}",
            depth, opts.max_depth
        )));
    }
    for blk in blocks {
        *page_blocks += 1;
        if *page_blocks > opts.max_blocks_per_page {
            return Err(VaultError::Interop(format!(
                "Roam page block count exceeds max_blocks_per_page {}",
                opts.max_blocks_per_page
            )));
        }
        if let Some(uid) = &blk.uid {
            let trimmed = uid.trim();
            if !trimmed.is_empty() {
                let sanitized = sanitize_obsidian_block_id(trimmed);
                uid_index.insert(trimmed.to_string(), (note_stem.to_string(), sanitized));
            }
        }
        extract_roam_block_refs(&blk.string, referenced_uids);
        if !blk.children.is_empty() {
            scan_roam_blocks(
                &blk.children,
                note_stem,
                depth + 1,
                opts,
                page_blocks,
                uid_index,
                referenced_uids,
            )?;
        }
    }
    Ok(())
}

fn extract_roam_block_refs(text: &str, refs: &mut BTreeSet<String>) {
    let mut rest = text;
    while let Some(pos) = rest.find("((") {
        let after = rest.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("))") {
            let candidate = after.get(..close).unwrap_or("").trim();
            if !candidate.is_empty()
                && !candidate.contains('(')
                && !candidate.contains(')')
                && !candidate.contains('\n')
                && candidate.len() <= 64
            {
                refs.insert(candidate.to_string());
            }
            rest = after.get(close + 2..).unwrap_or("");
        } else {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_roam_blocks(
    blocks: &[RoamBlock],
    depth: usize,
    current_note_stem: &str,
    uid_index: &BTreeMap<String, (String, String)>,
    referenced_uids: &BTreeSet<String>,
    daily_title_map: &BTreeMap<String, String>,
    out: &mut String,
    blocks_converted: &mut usize,
    block_refs_resolved: &mut usize,
    unresolved_refs: &mut BTreeSet<String>,
) {
    let indent = "  ".repeat(depth);
    for blk in blocks {
        *blocks_converted += 1;
        let transformed = convert_roam_inline_syntax(
            &blk.string,
            current_note_stem,
            uid_index,
            daily_title_map,
            block_refs_resolved,
            unresolved_refs,
        );

        let block_id_suffix = blk
            .uid
            .as_deref()
            .map(str::trim)
            .filter(|u| referenced_uids.contains(*u))
            .map(|u| {
                let sid = uid_index.get(u).map(|(_, s)| s.as_str()).unwrap_or(u);
                format!(" ^{sid}")
            })
            .unwrap_or_default();

        if depth == 0 {
            if let Some(lvl) = blk.heading.filter(|&h| (1..=6).contains(&h)) {
                let hashes = "#".repeat((lvl as usize + 1).min(6));
                out.push_str(&format!("{hashes} {transformed}{block_id_suffix}\n"));
                if !blk.children.is_empty() {
                    render_roam_blocks(
                        &blk.children,
                        0,
                        current_note_stem,
                        uid_index,
                        referenced_uids,
                        daily_title_map,
                        out,
                        blocks_converted,
                        block_refs_resolved,
                        unresolved_refs,
                    );
                }
                continue;
            }
        }

        // Convert Roam TODO / DONE markers to Obsidian tasks
        if let Some(task_body) = strip_roam_todo(&transformed) {
            out.push_str(&format!("{indent}- [ ] {task_body}{block_id_suffix}\n"));
        } else if let Some(task_body) = strip_roam_done(&transformed) {
            out.push_str(&format!("{indent}- [x] {task_body}{block_id_suffix}\n"));
        } else {
            out.push_str(&format!("{indent}- {transformed}{block_id_suffix}\n"));
        }

        if !blk.children.is_empty() {
            render_roam_blocks(
                &blk.children,
                depth + 1,
                current_note_stem,
                uid_index,
                referenced_uids,
                daily_title_map,
                out,
                blocks_converted,
                block_refs_resolved,
                unresolved_refs,
            );
        }
    }
}

fn strip_roam_todo(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    for prefix in ["{{[[TODO]]}}", "{{TODO}}"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest.trim_start());
        }
    }
    None
}

fn strip_roam_done(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    for prefix in ["{{[[DONE]]}}", "{{DONE}}"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest.trim_start());
        }
    }
    None
}

fn convert_roam_inline_syntax(
    input: &str,
    _current_note_stem: &str,
    uid_index: &BTreeMap<String, (String, String)>,
    daily_title_map: &BTreeMap<String, String>,
    block_refs_resolved: &mut usize,
    unresolved_refs: &mut BTreeSet<String>,
) -> String {
    // 1. Replace `((uid))` block references -> `[[TargetNote#^uid]]`
    let mut pass1 = String::with_capacity(input.len() + 16);
    let mut rest = input;
    while let Some(pos) = rest.find("((") {
        pass1.push_str(rest.get(..pos).unwrap_or(""));
        let after = rest.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("))") {
            let uid = after.get(..close).unwrap_or("").trim();
            if let Some((target_stem, sanitized_uid)) = uid_index.get(uid) {
                pass1.push_str(&format!("[[{target_stem}#^{sanitized_uid}]]"));
                *block_refs_resolved += 1;
            } else if !uid.is_empty() && !uid.contains('(') && !uid.contains('\n') {
                unresolved_refs.insert(uid.to_string());
                pass1.push_str(&format!("(({uid}))"));
            } else {
                pass1.push_str("((");
                pass1.push_str(after.get(..close + 2).unwrap_or(""));
            }
            rest = after.get(close + 2..).unwrap_or("");
        } else {
            pass1.push_str("((");
            rest = after;
        }
    }
    pass1.push_str(rest);

    // 2. Convert `#[[Page Tag]]` -> `[[Page Tag]]` and rewrite Roam daily page links `[[December 9th, 2026]]` -> `[[2026-12-09]]`
    let pass2 = pass1.replace("#[[", "[[");
    let mut pass3 = String::with_capacity(pass2.len());
    let mut r = pass2.as_str();
    while let Some(pos) = r.find("[[") {
        pass3.push_str(r.get(..pos).unwrap_or(""));
        let after = r.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("]]") {
            let inner = after.get(..close).unwrap_or("");
            if let Some(iso) = daily_title_map
                .get(inner.trim())
                .cloned()
                .or_else(|| parse_roam_daily_title(inner.trim()))
            {
                pass3.push_str(&format!("[[{iso}]]"));
            } else {
                pass3.push_str("[[");
                pass3.push_str(inner);
                pass3.push_str("]]");
            }
            r = after.get(close + 2..).unwrap_or("");
        } else {
            pass3.push_str("[[");
            r = after;
        }
    }
    pass3.push_str(r);

    // 3. Convert Roam highlight `^^text^^` -> Obsidian `==text==` and `__italic__` -> `*italic*`
    let pass4 = replace_paired_delim(&pass3, "^^", "==");
    replace_paired_delim(&pass4, "__", "*")
}

fn replace_paired_delim(s: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(from) {
        let after_open = rest.get(start + from.len()..).unwrap_or("");
        if let Some(end) = after_open.find(from) {
            out.push_str(rest.get(..start).unwrap_or(""));
            out.push_str(to);
            out.push_str(after_open.get(..end).unwrap_or(""));
            out.push_str(to);
            rest = after_open.get(end + from.len()..).unwrap_or("");
        } else {
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Parse a Roam Research daily page title like `"December 9th, 2026"` or `"January 1st, 2025"`
/// into an ISO date string `"2026-12-09"`.
pub fn parse_roam_daily_title(title: &str) -> Option<String> {
    let trimmed = title.trim();
    let (month_day, year_raw) = trimmed.split_once(',')?;
    let year: i32 = year_raw.trim().parse().ok()?;
    let mut md_parts = month_day.split_whitespace();
    let month_str = md_parts.next()?;
    let day_raw = md_parts.next()?;
    if md_parts.next().is_some() {
        return None;
    }

    let month: u32 = match month_str.to_ascii_lowercase().as_str() {
        "january" => 1,
        "february" => 2,
        "march" => 3,
        "april" => 4,
        "may" => 5,
        "june" => 6,
        "july" => 7,
        "august" => 8,
        "september" => 9,
        "october" => 10,
        "november" => 11,
        "december" => 12,
        _ => return None,
    };

    let day_digits = day_raw
        .strip_suffix("st")
        .or_else(|| day_raw.strip_suffix("nd"))
        .or_else(|| day_raw.strip_suffix("rd"))
        .or_else(|| day_raw.strip_suffix("th"))
        .unwrap_or(day_raw);
    let day: u32 = day_digits.parse().ok()?;
    let iso = format!("{year:04}-{month:02}-{day:02}");
    parse_iso_date(&iso).ok()?;
    Some(iso)
}

fn sanitize_roam_title_to_filename(title: &str) -> String {
    let mut clean = String::with_capacity(title.len().min(128));
    for ch in title.trim().chars() {
        if ch == '\0'
            || ch.is_control()
            || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
        {
            clean.push('-');
        } else {
            clean.push(ch);
        }
    }
    let collapsed = clean
        .trim_matches(|c: char| c == '.' || c == '-' || c.is_whitespace())
        .to_string();
    let truncated: String = collapsed.chars().take(120).collect();
    let final_stem = truncated.trim_end_matches(['.', ' ']).to_string();
    if final_stem.is_empty() || final_stem == "." || final_stem == ".." {
        "Untitled".to_string()
    } else {
        final_stem
    }
}

fn sanitize_obsidian_block_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "blk".to_string()
    } else {
        trimmed
    }
}

fn deduplicate_vault_path(
    base_rel: &str,
    used: &mut BTreeSet<String>,
) -> Result<String, VaultError> {
    let safe_base = validate_safe_vault_rel_path(base_rel)?;
    let lower = safe_base.to_lowercase();
    if !used.contains(&lower) {
        used.insert(lower);
        return Ok(safe_base);
    }
    let stem = strip_md_extension(&safe_base);
    for n in 2..=100_000usize {
        let cand = format!("{stem}-{n}.md");
        let cand_lower = cand.to_lowercase();
        if !used.contains(&cand_lower) {
            used.insert(cand_lower);
            return Ok(cand);
        }
    }
    Err(VaultError::Interop(format!(
        "could not allocate unique filename for '{base_rel}'"
    )))
}

fn millis_to_iso_date(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    let secs = ms / 1000;
    let days = secs / 86_400;
    // Howard Hinnant civil-from-days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    Some(format!("{year:04}-{m:02}-{d:02}"))
}

// ============================================================================
// 2. Hugo / Astro Static Markdown Bundle Export
// ============================================================================

/// Configuration for `export_hugo_in_memory` and `export_hugo_vault`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HugoExportConfig {
    /// Content subdirectory under `content/` (e.g. `"notes"` or `""` for root of `content/`).
    pub section: String,
    /// Public base URL written into optional metadata/config.
    pub base_url: String,
    /// When `true`, export ONLY notes with frontmatter `publish: true`.
    pub only_publish_true: bool,
    /// When `true`, keep `draft: true` notes (setting `draft: true` in Hugo frontmatter).
    pub include_drafts: bool,
    /// URL prefix for exported static assets (default `"/assets"`).
    pub asset_prefix: String,
}

impl Default for HugoExportConfig {
    fn default() -> Self {
        Self {
            section: "notes".to_string(),
            base_url: "https://example.com".to_string(),
            only_publish_true: false,
            include_drafts: false,
            asset_prefix: "/assets".to_string(),
        }
    }
}

/// Report returned after exporting a vault into a Hugo / Astro Markdown bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HugoExportReport {
    pub exported_notes: usize,
    pub skipped_drafts: usize,
    pub skipped_unpublished: usize,
    pub copied_assets: usize,
    pub links_converted: usize,
    pub output_files: Vec<String>,
}

/// Export an in-memory Obsidian vault into a deterministic Hugo/Astro Markdown bundle:
/// - `content/<section>/<rel_path>` for exported Markdown notes (wikilinks -> relative Markdown links,
///   normalized Hugo/Astro YAML frontmatter with `title`, `date`, `tags`, `draft`).
/// - `static/assets/<rel_path>` for non-Markdown attachments.
pub fn export_hugo_in_memory(
    files: &BTreeMap<String, String>,
    cfg: &HugoExportConfig,
) -> Result<(BTreeMap<String, String>, HugoExportReport), VaultError> {
    let section_clean = if cfg.section.trim().is_empty() {
        String::new()
    } else {
        validate_safe_vault_rel_path(&cfg.section)?
    };

    let idx = index_vault(files);
    let mut attachments: BTreeSet<String> = BTreeSet::new();
    for path in files.keys() {
        let norm = normalize_vault_path(path);
        if !norm.to_lowercase().ends_with(".md") && !is_canvas_path(&norm) && !is_base_path(&norm) {
            attachments.insert(norm);
        }
    }

    let mut exported_notes_map: BTreeMap<String, &Note> = BTreeMap::new();
    let mut skipped_drafts = 0usize;
    let mut skipped_unpublished = 0usize;

    for (path, note) in &idx.notes {
        let (ok, skipped_draft, skipped_unpub) = should_publish_note(note, cfg.only_publish_true);
        if skipped_draft && !cfg.include_drafts {
            skipped_drafts += 1;
            continue;
        }
        if skipped_unpub || (!ok && !skipped_draft) {
            skipped_unpublished += 1;
            continue;
        }
        exported_notes_map.insert(path.clone(), note);
    }

    // Build resolver over exported notes + attachments
    let exported_owned: BTreeMap<String, Note> = exported_notes_map
        .iter()
        .map(|(k, v)| (k.clone(), (*v).clone()))
        .collect();
    let resolver = LinkResolver::new(&exported_owned, &attachments);

    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut links_converted = 0usize;

    for (rel_path, note) in &exported_owned {
        let content_path = if section_clean.is_empty() {
            format!("content/{rel_path}")
        } else {
            format!("content/{section_clean}/{rel_path}")
        };

        let (_, body) = split_frontmatter_and_body(&note.content);
        let (converted_body, conv_count) = convert_body_links_for_hugo(
            &body,
            rel_path,
            &resolver,
            &exported_owned,
            &attachments,
            &cfg.asset_prefix,
        );
        links_converted += conv_count;

        let hugo_fm = build_normalized_hugo_frontmatter(note, rel_path);
        let mut rendered = String::with_capacity(hugo_fm.len() + converted_body.len() + 16);
        rendered.push_str("---\n");
        rendered.push_str(&hugo_fm);
        rendered.push_str("---\n");
        rendered.push_str(&converted_body);

        out.insert(content_path, rendered);
    }

    // Copy non-Markdown text/mock attachments in memory if present
    let mut copied_assets = 0usize;
    for att in &attachments {
        if let Some(raw) = files.get(att) {
            out.insert(format!("static/assets/{att}"), raw.clone());
            copied_assets += 1;
        }
    }

    let report = HugoExportReport {
        exported_notes: exported_owned.len(),
        skipped_drafts,
        skipped_unpublished,
        copied_assets,
        links_converted,
        output_files: out.keys().cloned().collect(),
    };
    Ok((out, report))
}

/// Export a vault directory on disk into a Hugo/Astro Markdown bundle at `output_dir`.
pub fn export_hugo_vault(
    vault_root: impl AsRef<Path>,
    output_dir: impl AsRef<Path>,
    cfg: &HugoExportConfig,
) -> Result<HugoExportReport, VaultError> {
    let root = vault_root.as_ref();
    let out_dir = output_dir.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let idx = index_directory(root)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (p, note) in &idx.notes {
        files.insert(p.clone(), note.content.clone());
    }
    let (bundle, mut report) = export_hugo_in_memory(&files, cfg)?;

    fs::create_dir_all(out_dir).map_err(|source| VaultError::Io {
        path: out_dir.to_path_buf(),
        source,
    })?;

    for (rel, content) in &bundle {
        let (_, abs) = resolve_confined_vault_path(out_dir, rel)?;
        atomic_write_file(&abs, content.as_bytes())?;
    }

    // Also copy binary attachments from disk to `static/assets/`
    let mut asset_files: Vec<(std::path::PathBuf, String)> = Vec::new();
    collect_non_md_assets(root, root, &mut asset_files)?;
    for (abs_src, rel) in asset_files {
        let out_rel = format!("static/assets/{rel}");
        let (_, abs_dst) = resolve_confined_vault_path(out_dir, &out_rel)?;
        let bytes = fs::read(&abs_src).map_err(|source| VaultError::Io {
            path: abs_src,
            source,
        })?;
        atomic_write_file(&abs_dst, &bytes)?;
        report.copied_assets += 1;
        if !report.output_files.contains(&out_rel) {
            report.output_files.push(out_rel);
        }
    }
    report.output_files.sort();
    Ok(report)
}

fn collect_non_md_assets(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(std::path::PathBuf, String)>,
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
        if name.to_string_lossy().starts_with('.') {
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
            if !norm.to_lowercase().ends_with(".md")
                && !is_canvas_path(&norm)
                && !is_base_path(&norm)
            {
                out.push((path, norm));
            }
        }
    }
    subdirs.sort();
    for sub in subdirs {
        collect_non_md_assets(root, &sub, out)?;
    }
    Ok(())
}

fn build_normalized_hugo_frontmatter(note: &Note, rel_path: &str) -> String {
    let mut fm: BTreeMap<String, YamlValue> = note.frontmatter.clone();

    // 1. Ensure `title`
    let has_title = fm
        .get("title")
        .and_then(YamlValue::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_title {
        let title = note
            .headings
            .iter()
            .find(|h| h.level == 1)
            .map(|h| h.text.clone())
            .unwrap_or_else(|| {
                strip_md_extension(rel_path.rsplit('/').next().unwrap_or(rel_path)).to_string()
            });
        fm.insert("title".to_string(), YamlValue::String(title));
    }

    // 2. Normalize `date` to ISO `YYYY-MM-DD` (checking `date`, `created`, `created_at`)
    let raw_date = fm
        .get("date")
        .or_else(|| fm.get("created"))
        .or_else(|| fm.get("created_at"))
        .and_then(YamlValue::as_str)
        .map(str::to_string);
    if let Some(d_str) = raw_date {
        let norm_date = normalize_hugo_date(&d_str);
        fm.insert("date".to_string(), YamlValue::String(norm_date));
    }

    // 3. Normalize `tags` (union frontmatter + inline `#tags`, sorted, stripped of `#`)
    let mut tag_set: BTreeSet<String> = BTreeSet::new();
    for t in &note.tags {
        let clean = t.trim().trim_start_matches('#');
        if !clean.is_empty() {
            tag_set.insert(clean.to_string());
        }
    }
    if !tag_set.is_empty() {
        fm.insert(
            "tags".to_string(),
            YamlValue::List(tag_set.into_iter().map(YamlValue::String).collect()),
        );
    }

    // 4. Normalize `draft` boolean explicitly
    let is_draft = fm
        .get("draft")
        .and_then(YamlValue::as_bool)
        .unwrap_or(false);
    fm.insert("draft".to_string(), YamlValue::Bool(is_draft));

    serialize_yaml_document(&fm)
}

fn normalize_hugo_date(raw: &str) -> String {
    let trimmed = raw.trim();
    // If starts with YYYY-MM-DD (e.g. `2026-12-09 09:30` or `2026-12-09T09:30:00Z`), keep ISO date prefix
    if trimmed.len() >= 10 {
        if let Some(prefix) = trimmed.get(..10) {
            if parse_iso_date(prefix).is_ok() {
                return prefix.to_string();
            }
        }
    }
    if let Some(roam) = parse_roam_daily_title(trimmed) {
        return roam;
    }
    trimmed.to_string()
}

fn convert_body_links_for_hugo(
    body: &str,
    from_path: &str,
    resolver: &LinkResolver,
    exported_notes: &BTreeMap<String, Note>,
    attachments: &BTreeSet<String>,
    asset_prefix: &str,
) -> (String, usize) {
    let has_trailing_nl = body.ends_with('\n');
    let raw_lines: Vec<&str> = body.split('\n').collect();
    let lines = if has_trailing_nl && raw_lines.last() == Some(&"") {
        raw_lines.get(..raw_lines.len() - 1).unwrap_or(&[])
    } else {
        raw_lines.as_slice()
    };

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    let mut in_fence = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;
    let mut converted = 0usize;

    for &line in lines {
        let trimmed = line.trim_start();
        if let Some((fc, fl)) = detect_fence(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = fc;
                fence_len = fl;
                out_lines.push(line.to_string());
                continue;
            } else if fc == fence_char && fl >= fence_len {
                in_fence = false;
                out_lines.push(line.to_string());
                continue;
            }
        }
        if in_fence {
            out_lines.push(line.to_string());
            continue;
        }
        let (new_line, count) = convert_hugo_links_in_line(
            line,
            from_path,
            resolver,
            exported_notes,
            attachments,
            asset_prefix,
        );
        converted += count;
        out_lines.push(new_line);
    }

    let mut res = out_lines.join("\n");
    if has_trailing_nl {
        res.push('\n');
    }
    (res, converted)
}

fn convert_hugo_links_in_line(
    line: &str,
    from_path: &str,
    resolver: &LinkResolver,
    exported_notes: &BTreeMap<String, Note>,
    attachments: &BTreeSet<String>,
    asset_prefix: &str,
) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0usize;
    let mut count = 0usize;

    while i < len {
        // Preserve inline code spans verbatim
        if bytes.get(i) == Some(&b'`') {
            let ticks = bytes
                .get(i..)
                .map(|s| s.iter().take_while(|&&b| b == b'`').count())
                .unwrap_or(1);
            if let Some(end) = find_closing_ticks(bytes, i + ticks, ticks) {
                if let Some(span) = line.get(i..end) {
                    out.push_str(span);
                }
                i = end;
                continue;
            }
        }

        // Embed `![[...]]` or Wikilink `[[...]]`
        let is_embed = bytes.get(i) == Some(&b'!')
            && bytes.get(i + 1) == Some(&b'[')
            && bytes.get(i + 2) == Some(&b'[');
        let is_wiki = !is_embed && bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'[');

        if is_embed || is_wiki {
            let open_len = if is_embed { 3 } else { 2 };
            if let Some(rel_close) = line.get(i + open_len..).and_then(|s| s.find("]]")) {
                let raw_inner = line
                    .get(i + open_len..i + open_len + rel_close)
                    .unwrap_or("");
                let (target_part, alias_part) = split_wikilink_alias(raw_inner);
                let (file_part, anchor_part) = match target_part.split_once('#') {
                    Some((f, a)) => (f.trim(), Some(a.trim())),
                    None => (target_part.trim(), None),
                };

                let resolved = if file_part.is_empty() {
                    Some(from_path.to_string())
                } else {
                    resolver.resolve(from_path, file_part)
                };

                if let Some(res_path) = resolved {
                    let is_attachment =
                        attachments.contains(&res_path) && !exported_notes.contains_key(&res_path);
                    let default_label = if file_part.is_empty() {
                        anchor_part.unwrap_or("").trim_start_matches('^')
                    } else if is_attachment {
                        let fname = res_path.rsplit('/').next().unwrap_or(&res_path);
                        fname.rsplit_once('.').map(|(s, _)| s).unwrap_or(fname)
                    } else {
                        strip_md_extension(res_path.rsplit('/').next().unwrap_or(&res_path))
                    };
                    let label = alias_part
                        .filter(|a| {
                            !a.is_empty()
                                && !(is_embed && a.chars().all(|c| c.is_ascii_digit() || c == 'x'))
                        })
                        .unwrap_or(default_label);

                    if is_attachment {
                        let prefix = asset_prefix.trim_end_matches('/');
                        let encoded = encode_url_spaces(&res_path);
                        if is_embed {
                            out.push_str(&format!("![{label}]({prefix}/{encoded})"));
                        } else {
                            out.push_str(&format!("[{label}]({prefix}/{encoded})"));
                        }
                    } else {
                        let rel_href = if file_part.is_empty() {
                            String::new()
                        } else {
                            encode_url_spaces(&relative_markdown_path(from_path, &res_path))
                        };
                        let frag = match anchor_part {
                            Some(a) if !a.is_empty() => {
                                if let Some(bid) = a.strip_prefix('^') {
                                    format!("#{bid}")
                                } else {
                                    format!("#{}", heading_slug(a))
                                }
                            }
                            _ => String::new(),
                        };
                        out.push_str(&format!("[{label}]({rel_href}{frag})"));
                    }
                    count += 1;
                } else {
                    // Unresolved target: degrade gracefully to clean text / alias
                    let fallback = alias_part.unwrap_or(target_part);
                    out.push_str(fallback);
                    count += 1;
                }

                i = i + open_len + rel_close + 2;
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

    (out, count)
}

fn split_wikilink_alias(inner: &str) -> (&str, Option<&str>) {
    if let Some(pos) = inner.find("\\|") {
        let target = inner.get(..pos).unwrap_or(inner).trim();
        let alias = inner.get(pos + 2..).unwrap_or("").trim();
        return (target, Some(alias));
    }
    if let Some(pos) = inner.find('|') {
        let target = inner.get(..pos).unwrap_or(inner).trim();
        let alias = inner.get(pos + 1..).unwrap_or("").trim();
        return (target, Some(alias));
    }
    (inner.trim(), None)
}

fn relative_markdown_path(from_file: &str, to_file: &str) -> String {
    let from_dir: Vec<&str> = from_file
        .rsplit_once('/')
        .map(|(d, _)| d.split('/').filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let to_parts: Vec<&str> = to_file.split('/').filter(|s| !s.is_empty()).collect();

    let mut common = 0usize;
    while common < from_dir.len()
        && common < to_parts.len().saturating_sub(1)
        && from_dir.get(common) == to_parts.get(common)
    {
        common += 1;
    }

    let mut rel_parts: Vec<&str> = vec![".."; from_dir.len().saturating_sub(common)];
    if let Some(rem) = to_parts.get(common..) {
        rel_parts.extend_from_slice(rem);
    }
    rel_parts.join("/")
}

fn encode_url_spaces(path: &str) -> String {
    path.replace(' ', "%20")
}

fn detect_fence(trimmed: &str) -> Option<(u8, usize)> {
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

fn find_closing_ticks(bytes: &[u8], start: usize, ticks: usize) -> Option<usize> {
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

// ============================================================================
// 3. Deterministic JSON Graph Export (`export-json-graph`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonGraphNode {
    pub id: String,
    pub label: String,
    pub folder: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub in_degree: usize,
    pub out_degree: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pagerank: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonGraphEdge {
    pub source: String,
    pub target: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_bridge: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonGraphStats {
    pub node_count: usize,
    pub edge_count: usize,
    pub note_count: usize,
    pub canvas_count: usize,
    pub orphan_count: usize,
    pub cycle_count: usize,
    pub unresolved_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonGraphExport {
    pub stats: JsonGraphStats,
    pub nodes: Vec<JsonGraphNode>,
    pub edges: Vec<JsonGraphEdge>,
}

/// Export the vault knowledge graph as deterministic JSON (suitable for D3, Sigma, Cytoscape,
/// or static web graph widgets), optionally enriched with PageRank, clusters, and Tarjan bridges.
pub fn export_json_graph(index: &VaultIndex, include_analytics: bool) -> JsonGraphExport {
    let analytics = if include_analytics {
        let cfg = GraphAnalyticsConfig {
            top_n: index.note_count.max(100),
            ..GraphAnalyticsConfig::default()
        };
        Some(compute_graph_analytics(index, &cfg))
    } else {
        None
    };

    let mut pr_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut cluster_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut bridge_pairs: BTreeSet<(String, String)> = BTreeSet::new();

    if let Some(ref rep) = analytics {
        for entry in &rep.top_pagerank {
            pr_map.insert(entry.path.clone(), entry.score);
        }
        for cluster in &rep.clusters {
            for node_path in &cluster.nodes {
                cluster_map.insert(node_path.clone(), cluster.id);
            }
        }
        for br in &rep.bridges {
            bridge_pairs.insert((br.from.clone(), br.to.clone()));
            bridge_pairs.insert((br.to.clone(), br.from.clone()));
        }
    }

    // Collect deterministic edges with edge kind (`link`, `embed`, `canvas`)
    let mut edge_set: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (src, note) in &index.notes {
        for link in &note.links {
            if let Some(tgt) = &link.resolved_path {
                edge_set.insert((src.clone(), tgt.clone(), "link".to_string()));
            }
        }
        for emb in &note.embeds {
            if let Some(tgt) = &emb.resolved_path {
                if index.notes.contains_key(tgt) || index.canvases.contains_key(tgt) {
                    edge_set.insert((src.clone(), tgt.clone(), "embed".to_string()));
                }
            }
        }
    }
    for (cpath, canvas) in &index.canvases {
        for r in &canvas.file_refs {
            if let Some(tgt) = &r.resolved_path {
                if index.notes.contains_key(tgt) || index.canvases.contains_key(tgt) {
                    edge_set.insert((cpath.clone(), tgt.clone(), "canvas".to_string()));
                }
            }
        }
    }

    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<String, usize> = BTreeMap::new();
    for (s, t, _) in &edge_set {
        *out_deg.entry(s.clone()).or_insert(0) += 1;
        *in_deg.entry(t.clone()).or_insert(0) += 1;
    }

    let mut nodes: Vec<JsonGraphNode> =
        Vec::with_capacity(index.notes.len() + index.canvases.len());
    for (path, note) in &index.notes {
        let folder = path
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        let label = strip_md_extension(path.rsplit('/').next().unwrap_or(path)).to_string();
        nodes.push(JsonGraphNode {
            id: path.clone(),
            label,
            folder,
            kind: "note".to_string(),
            tags: note.tags.iter().cloned().collect(),
            in_degree: in_deg.get(path).copied().unwrap_or(0),
            out_degree: out_deg.get(path).copied().unwrap_or(0),
            pagerank: pr_map.get(path).copied(),
            cluster_id: cluster_map.get(path).copied(),
        });
    }
    for cpath in index.canvases.keys() {
        let folder = cpath
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        let label = cpath.rsplit('/').next().unwrap_or(cpath).to_string();
        nodes.push(JsonGraphNode {
            id: cpath.clone(),
            label,
            folder,
            kind: "canvas".to_string(),
            tags: Vec::new(),
            in_degree: in_deg.get(cpath).copied().unwrap_or(0),
            out_degree: out_deg.get(cpath).copied().unwrap_or(0),
            pagerank: pr_map.get(cpath).copied(),
            cluster_id: cluster_map.get(cpath).copied(),
        });
    }
    nodes.sort_by(|a, b| a.id.cmp(&b.id));

    let edges: Vec<JsonGraphEdge> = edge_set
        .into_iter()
        .map(|(source, target, kind)| {
            let is_bridge = if include_analytics {
                Some(bridge_pairs.contains(&(source.clone(), target.clone())))
            } else {
                None
            };
            JsonGraphEdge {
                source,
                target,
                kind,
                is_bridge,
            }
        })
        .collect();

    let stats = JsonGraphStats {
        node_count: nodes.len(),
        edge_count: edges.len(),
        note_count: index.note_count,
        canvas_count: index.canvases.len(),
        orphan_count: index.graph.orphans.len(),
        cycle_count: index.graph.cycles.len(),
        unresolved_count: index.unresolved_links.len(),
    };

    JsonGraphExport {
        stats,
        nodes,
        edges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_roam_daily_pages_nested_blocks_and_block_refs() {
        let roam_json = r#"[
            {
                "title": "December 9th, 2026",
                "create-time": 1796774400000,
                "children": [
                    {
                        "uid": "blkRoot1",
                        "string": "{{[[TODO]]}} Review ((blkRefTarget)) with #[[Engineering]]",
                        "children": [
                            { "uid": "blkSub1", "string": "Nested ^^important^^ note" }
                        ]
                    }
                ]
            },
            {
                "title": "Architecture/Spec",
                "children": [
                    {
                        "uid": "blkRefTarget",
                        "string": "Core invariant from [[December 9th, 2026]]"
                    }
                ]
            }
        ]"#;

        let res = import_roam_json_in_memory(roam_json, &RoamImportOptions::default());
        assert!(res.is_ok());
        let Ok((files, report)) = res else {
            return;
        };
        assert_eq!(report.pages_imported, 2);
        assert_eq!(report.daily_pages_converted, 1);
        assert_eq!(report.block_refs_resolved, 1);

        let daily = files
            .get("Daily/2026-12-09.md")
            .map(String::as_str)
            .unwrap_or("");
        assert!(
            daily.contains("- [ ] Review [[Architecture-Spec#^blkRefTarget]] with [[Engineering]]")
        );
        assert!(daily.contains("  - Nested ==important== note"));

        let arch = files
            .get("Architecture-Spec.md")
            .map(String::as_str)
            .unwrap_or("");
        assert!(arch.contains("Core invariant from [[2026-12-09]] ^blkRefTarget"));
    }

    #[test]
    fn exports_hugo_bundle_with_relative_links_and_normalized_frontmatter() {
        let mut vault = BTreeMap::new();
        vault.insert(
            "Projects/Rust Engine.md".to_string(),
            concat!(
                "---\n",
                "created: 2026-12-09 10:00\n",
                "tags: [rust]\n",
                "---\n",
                "# Rust Engine\n",
                "See [[Areas/Guide#Quick Start|Start Here]] and ![[Assets/arch.png|400]] and #cli.\n",
                "```md\n[[IgnoredLink]]\n```\n",
            )
            .to_string(),
        );
        vault.insert(
            "Areas/Guide.md".to_string(),
            "---\ntitle: User Guide\ndate: 2026-12-01\n---\n## Quick Start\nHello.\n".to_string(),
        );
        vault.insert(
            "Drafts/Secret.md".to_string(),
            "---\ndraft: true\n---\nDo not publish.\n".to_string(),
        );
        vault.insert("Assets/arch.png".to_string(), "PNGDATA".to_string());

        let res = export_hugo_in_memory(&vault, &HugoExportConfig::default());
        assert!(res.is_ok());
        let Ok((out, rep)) = res else {
            return;
        };
        assert_eq!(rep.exported_notes, 2);
        assert_eq!(rep.skipped_drafts, 1);
        assert_eq!(rep.copied_assets, 1);
        assert!(!out.contains_key("content/notes/Drafts/Secret.md"));

        let engine = out
            .get("content/notes/Projects/Rust Engine.md")
            .map(String::as_str)
            .unwrap_or("");
        assert!(engine.contains("title: Rust Engine"));
        assert!(engine.contains("date: 2026-12-09"));
        assert!(engine.contains("tags: [cli, rust]"));
        assert!(engine.contains("draft: false"));
        assert!(engine.contains("[Start Here](../Areas/Guide.md#quick-start)"));
        assert!(engine.contains("![arch](/assets/Assets/arch.png)"));
        assert!(engine.contains("[[IgnoredLink]]"));
    }
}
