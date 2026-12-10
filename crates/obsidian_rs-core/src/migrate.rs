use crate::error::VaultError;
use crate::interop::parse_roam_daily_title;
use crate::parser::{normalize_vault_path, strip_md_extension};
use crate::templates::{
    atomic_write_file, parse_iso_date, resolve_confined_vault_path, validate_safe_vault_rel_path,
};
use crate::yaml::{
    parse_flow_or_scalar, serialize_yaml_document, split_frontmatter_and_body, YamlValue,
};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

// ============================================================================
// 1. Logseq Graph Importer (`import-logseq`)
// ============================================================================

/// Options and security limits for importing a Logseq graph into Obsidian Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogseqImportOptions {
    /// Vault-relative folder for converted Logseq journals (default: `"Daily"`).
    pub daily_folder: String,
    /// Maximum number of files permitted in the Logseq graph (default: 50,000).
    pub max_files: usize,
    /// Maximum single file size in bytes (default: 16 MiB).
    pub max_file_bytes: usize,
    /// Maximum total input size across all files in bytes (default: 128 MiB).
    pub max_total_bytes: usize,
    /// Preview import without writing any files to disk.
    pub dry_run: bool,
}

impl Default for LogseqImportOptions {
    fn default() -> Self {
        Self {
            daily_folder: "Daily".to_string(),
            max_files: 50_000,
            max_file_bytes: 16 * 1024 * 1024,
            max_total_bytes: 128 * 1024 * 1024,
            dry_run: false,
        }
    }
}

/// Summary report returned after importing a Logseq graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogseqImportReport {
    pub pages_imported: usize,
    pub journals_converted: usize,
    pub properties_lifted: usize,
    pub tasks_converted: usize,
    pub block_refs_resolved: usize,
    pub embeds_converted: usize,
    pub unresolved_block_refs: Vec<String>,
    pub dry_run: bool,
    pub files: Vec<String>,
}

/// Convert an in-memory Logseq graph (`rel_path -> content`, typically `pages/...`, `journals/...`,
/// `assets/...`) into deterministic Obsidian vault Markdown files.
pub fn import_logseq_in_memory(
    input_files: &BTreeMap<String, String>,
    opts: &LogseqImportOptions,
) -> Result<(BTreeMap<String, String>, LogseqImportReport), VaultError> {
    if input_files.len() > opts.max_files {
        return Err(VaultError::Interop(format!(
            "Logseq graph file count {} exceeds max_files {}",
            input_files.len(),
            opts.max_files
        )));
    }

    let daily_folder = if opts.daily_folder.trim().is_empty() {
        String::new()
    } else {
        validate_safe_vault_rel_path(&opts.daily_folder)?
    };

    let mut total_bytes = 0usize;
    let mut classified: Vec<(String, String, LogseqFileKind)> = Vec::new();
    let mut used_paths: BTreeSet<String> = BTreeSet::new();
    let mut journal_link_map: BTreeMap<String, String> = BTreeMap::new();

    for (raw_path, content) in input_files {
        let safe_in = validate_safe_vault_rel_path(raw_path)?;
        if content.len() > opts.max_file_bytes {
            return Err(VaultError::Interop(format!(
                "Logseq file '{safe_in}' size {} exceeds max_file_bytes {}",
                content.len(),
                opts.max_file_bytes
            )));
        }
        total_bytes = total_bytes.saturating_add(content.len());
        if total_bytes > opts.max_total_bytes {
            return Err(VaultError::Interop(format!(
                "Logseq graph total size exceeds max_total_bytes {}",
                opts.max_total_bytes
            )));
        }

        // Skip internal Logseq config/cache files
        let lower = safe_in.to_lowercase();
        if lower.starts_with("logseq/") || lower.starts_with(".git/") {
            continue;
        }

        if let Some(rest) = strip_prefix_ci(&safe_in, "journals/") {
            if lower.ends_with(".md") {
                let raw_stem = strip_md_extension(rest);
                let iso = parse_logseq_journal_date(raw_stem)
                    .unwrap_or_else(|| sanitize_filename_segment(raw_stem));
                journal_link_map.insert(raw_stem.to_string(), iso.clone());
                let base_rel = if daily_folder.is_empty() {
                    format!("{iso}.md")
                } else {
                    format!("{daily_folder}/{iso}.md")
                };
                let dest = deduplicate_rel_path(&base_rel, &mut used_paths)?;
                classified.push((raw_path.clone(), dest, LogseqFileKind::Journal { iso }));
            }
        } else if let Some(rest) = strip_prefix_ci(&safe_in, "pages/") {
            if lower.ends_with(".md") {
                let raw_stem = strip_md_extension(rest);
                let decoded = percent_decode_utf8(raw_stem);
                // Logseq encodes nested namespaces with `___`
                let segments: Vec<String> = decoded
                    .split("___")
                    .map(sanitize_filename_segment)
                    .filter(|s| !s.is_empty())
                    .collect();
                let joined = if segments.is_empty() {
                    "Untitled".to_string()
                } else {
                    segments.join("/")
                };
                let base_rel = format!("{joined}.md");
                let dest = deduplicate_rel_path(&base_rel, &mut used_paths)?;
                classified.push((
                    raw_path.clone(),
                    dest,
                    LogseqFileKind::Page {
                        title: decoded.replace("___", "/"),
                    },
                ));
            }
        } else if lower.starts_with("assets/") {
            let dest = deduplicate_rel_path(&safe_in, &mut used_paths)?;
            classified.push((raw_path.clone(), dest, LogseqFileKind::Asset));
        } else if lower.ends_with(".md") {
            let dest = deduplicate_rel_path(&safe_in, &mut used_paths)?;
            let stem = strip_md_extension(dest.rsplit('/').next().unwrap_or(&dest)).to_string();
            classified.push((raw_path.clone(), dest, LogseqFileKind::Page { title: stem }));
        }
    }

    // Pass 1: build global Logseq block ID (`id:: <uuid>`) index and referenced `((uuid))` set
    let mut id_index: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut referenced_ids: BTreeSet<String> = BTreeSet::new();

    for (raw_path, dest, kind) in &classified {
        if matches!(kind, LogseqFileKind::Asset) {
            continue;
        }
        let Some(content) = input_files.get(raw_path) else {
            continue;
        };
        let note_stem = strip_md_extension(dest.rsplit('/').next().unwrap_or(dest)).to_string();
        for raw_line in content.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some((k, v)) = parse_logseq_property_line(line) {
                if k.eq_ignore_ascii_case("id") {
                    let uid = v.trim();
                    if !uid.is_empty() {
                        let sanitized = sanitize_obsidian_block_id(uid);
                        id_index.insert(uid.to_string(), (note_stem.clone(), sanitized));
                    }
                }
            }
            extract_double_paren_refs(line, &mut referenced_ids);
        }
    }

    // Pass 2: convert every page & journal into clean Obsidian Markdown
    let mut output_files: BTreeMap<String, String> = BTreeMap::new();
    let mut journals_converted = 0usize;
    let mut pages_imported = 0usize;
    let mut properties_lifted = 0usize;
    let mut tasks_converted = 0usize;
    let mut block_refs_resolved = 0usize;
    let mut embeds_converted = 0usize;
    let mut unresolved_refs: BTreeSet<String> = BTreeSet::new();

    for (raw_path, dest, kind) in &classified {
        let Some(content) = input_files.get(raw_path) else {
            continue;
        };
        match kind {
            LogseqFileKind::Asset => {
                output_files.insert(dest.clone(), content.clone());
            }
            LogseqFileKind::Journal { iso } => {
                journals_converted += 1;
                pages_imported += 1;
                let converted = convert_logseq_markdown(
                    content,
                    iso,
                    Some(iso.as_str()),
                    &id_index,
                    &referenced_ids,
                    &journal_link_map,
                    &mut properties_lifted,
                    &mut tasks_converted,
                    &mut block_refs_resolved,
                    &mut embeds_converted,
                    &mut unresolved_refs,
                );
                output_files.insert(dest.clone(), converted);
            }
            LogseqFileKind::Page { title } => {
                pages_imported += 1;
                let converted = convert_logseq_markdown(
                    content,
                    title,
                    None,
                    &id_index,
                    &referenced_ids,
                    &journal_link_map,
                    &mut properties_lifted,
                    &mut tasks_converted,
                    &mut block_refs_resolved,
                    &mut embeds_converted,
                    &mut unresolved_refs,
                );
                output_files.insert(dest.clone(), converted);
            }
        }
    }

    let report = LogseqImportReport {
        pages_imported,
        journals_converted,
        properties_lifted,
        tasks_converted,
        block_refs_resolved,
        embeds_converted,
        unresolved_block_refs: unresolved_refs.into_iter().collect(),
        dry_run: opts.dry_run,
        files: output_files.keys().cloned().collect(),
    };

    Ok((output_files, report))
}

/// Read a Logseq graph directory from disk and import it atomically into `target_vault_dir`.
pub fn import_logseq_dir_to_vault(
    logseq_dir: impl AsRef<Path>,
    target_vault_dir: impl AsRef<Path>,
    opts: &LogseqImportOptions,
) -> Result<LogseqImportReport, VaultError> {
    let src = logseq_dir.as_ref();
    if !src.is_dir() {
        return Err(VaultError::InvalidVaultDir(src.to_path_buf()));
    }

    let mut files: BTreeMap<String, String> = BTreeMap::new();
    collect_logseq_dir_files(src, src, opts, &mut files)?;

    let (output, report) = import_logseq_in_memory(&files, opts)?;
    if !opts.dry_run {
        let target = target_vault_dir.as_ref();
        fs::create_dir_all(target).map_err(|source| VaultError::Io {
            path: target.to_path_buf(),
            source,
        })?;
        for (rel, content) in &output {
            let (_, abs) = resolve_confined_vault_path(target, rel)?;
            atomic_write_file(&abs, content.as_bytes())?;
        }
    }
    Ok(report)
}

fn collect_logseq_dir_files(
    root: &Path,
    dir: &Path,
    opts: &LogseqImportOptions,
    out: &mut BTreeMap<String, String>,
) -> Result<(), VaultError> {
    let entries = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut subdirs = Vec::new();
    let mut file_paths = Vec::new();

    for entry_res in entries {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_symlink() {
            return Err(VaultError::Interop(format!(
                "refusing symlink inside Logseq graph: {}",
                path.display()
            )));
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || name == "logseq" || name == ".obsidian" {
            continue;
        }
        if ftype.is_dir() {
            subdirs.push(path);
        } else if ftype.is_file() {
            file_paths.push(path);
        }
    }
    subdirs.sort();
    file_paths.sort();

    for fp in file_paths {
        if out.len() >= opts.max_files {
            return Err(VaultError::Interop(format!(
                "Logseq graph file count exceeds max_files {}",
                opts.max_files
            )));
        }
        let meta = fs::metadata(&fp).map_err(|source| VaultError::Io {
            path: fp.clone(),
            source,
        })?;
        if meta.len() > opts.max_file_bytes as u64 {
            return Err(VaultError::Interop(format!(
                "Logseq file '{}' size {} exceeds max_file_bytes {}",
                fp.display(),
                meta.len(),
                opts.max_file_bytes
            )));
        }
        let rel = fp
            .strip_prefix(root)
            .map_err(|_| VaultError::InvalidPath(fp.display().to_string()))?;
        let rel_str = normalize_vault_path(&rel.to_string_lossy());
        let content =
            fs::read_to_string(&fp).map_err(|source| VaultError::Io { path: fp, source })?;
        out.insert(rel_str, content);
    }

    for sub in subdirs {
        collect_logseq_dir_files(root, &sub, opts, out)?;
    }
    Ok(())
}

enum LogseqFileKind {
    Journal { iso: String },
    Page { title: String },
    Asset,
}

#[allow(clippy::too_many_arguments)]
fn convert_logseq_markdown(
    content: &str,
    default_title: &str,
    journal_iso: Option<&str>,
    id_index: &BTreeMap<String, (String, String)>,
    referenced_ids: &BTreeSet<String>,
    journal_link_map: &BTreeMap<String, String>,
    properties_lifted: &mut usize,
    tasks_converted: &mut usize,
    block_refs_resolved: &mut usize,
    embeds_converted: &mut usize,
    unresolved_refs: &mut BTreeSet<String>,
) -> String {
    let raw_lines: Vec<&str> = content.lines().collect();
    let mut fm: BTreeMap<String, YamlValue> = BTreeMap::new();
    let mut tags: BTreeSet<String> = BTreeSet::new();
    let mut aliases: Vec<String> = Vec::new();

    if let Some(iso) = journal_iso {
        fm.insert("date".to_string(), YamlValue::String(iso.to_string()));
        tags.insert("daily".to_string());
    }

    // Lift top-of-file Logseq page properties (`key:: value`) into YAML frontmatter
    let mut body_start = 0usize;
    while let Some(&raw) = raw_lines.get(body_start) {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            body_start += 1;
            continue;
        }
        // Page properties appear at column 0 before the first bullet/heading
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && !trimmed.starts_with('-')
            && !trimmed.starts_with('#')
        {
            if let Some((k, v)) = parse_logseq_property_line(trimmed) {
                *properties_lifted += 1;
                let key_lower = k.to_ascii_lowercase();
                if key_lower == "tags" || key_lower == "tag" {
                    for item in split_logseq_list_values(v) {
                        let cleaned = item
                            .trim()
                            .trim_start_matches('#')
                            .trim_start_matches("[[")
                            .trim_end_matches("]]")
                            .trim();
                        if !cleaned.is_empty() {
                            tags.insert(cleaned.to_string());
                        }
                    }
                } else if key_lower == "alias" || key_lower == "aliases" {
                    for item in split_logseq_list_values(v) {
                        let cleaned = item.trim();
                        if !cleaned.is_empty() && !aliases.contains(&cleaned.to_string()) {
                            aliases.push(cleaned.to_string());
                        }
                    }
                } else {
                    let yval = parse_flow_or_scalar(v.trim());
                    fm.insert(k.to_string(), yval);
                }
                body_start += 1;
                continue;
            }
        }
        break;
    }

    if !fm.contains_key("title") {
        fm.insert(
            "title".to_string(),
            YamlValue::String(default_title.to_string()),
        );
    }
    if !tags.is_empty() {
        fm.insert(
            "tags".to_string(),
            YamlValue::List(tags.into_iter().map(YamlValue::String).collect()),
        );
    }
    if !aliases.is_empty() {
        fm.insert(
            "aliases".to_string(),
            YamlValue::List(aliases.into_iter().map(YamlValue::String).collect()),
        );
    }
    fm.insert(
        "source".to_string(),
        YamlValue::String("logseq".to_string()),
    );

    // Convert outline body lines
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_logbook = false;
    let mut in_fence = false;

    for &raw in raw_lines.iter().skip(body_start) {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();

        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out_lines.push(line.replace('\t', "  "));
            continue;
        }
        if in_fence {
            out_lines.push(line.to_string());
            continue;
        }

        // Skip Logseq :LOGBOOK: ... :END: time-tracking drawers
        if trimmed.eq_ignore_ascii_case(":LOGBOOK:") {
            in_logbook = true;
            continue;
        }
        if in_logbook {
            if trimmed.eq_ignore_ascii_case(":END:") {
                in_logbook = false;
            }
            continue;
        }

        // Handle indented block properties (`id::`, `collapsed::`, `heading::`)
        if (line.starts_with(' ') || line.starts_with('\t')) && !trimmed.starts_with('-') {
            if let Some((k, v)) = parse_logseq_property_line(trimmed) {
                let kl = k.to_ascii_lowercase();
                if kl == "id" {
                    let uid = v.trim();
                    if referenced_ids.contains(uid) {
                        let sid = id_index.get(uid).map(|(_, s)| s.as_str()).unwrap_or(uid);
                        if let Some(prev) = out_lines.last_mut() {
                            if !prev.ends_with(&format!("^{sid}")) {
                                prev.push_str(&format!(" ^{sid}"));
                            }
                        }
                    }
                    continue;
                }
                if matches!(
                    kl.as_str(),
                    "collapsed" | "heading" | "logseq.order-list-type"
                ) {
                    continue;
                }
            }
            // Attach SCHEDULED / DEADLINE dates onto the preceding task line
            if let Some(iso_sched) = parse_logseq_schedule_date(trimmed, "SCHEDULED:") {
                if let Some(prev) = out_lines.last_mut() {
                    prev.push_str(&format!(" ⏳ {iso_sched}"));
                }
                continue;
            }
            if let Some(iso_dead) = parse_logseq_schedule_date(trimmed, "DEADLINE:") {
                if let Some(prev) = out_lines.last_mut() {
                    prev.push_str(&format!(" 📅 {iso_dead}"));
                }
                continue;
            }
        }

        // Normalize indentation tabs -> 2 spaces
        let expanded = expand_leading_tabs(line);
        let leading_spaces = expanded.bytes().take_while(|&b| b == b' ').count();
        let indent = &expanded[..leading_spaces];
        let rest = expanded.get(leading_spaces..).unwrap_or("");

        // Convert bullet items with Logseq task keywords (`TODO`, `DOING`, `DONE`, `LATER`, `NOW`, `CANCELLED`)
        let converted_line = if let Some(after_dash) = rest.strip_prefix("- ") {
            if let Some((obs_box, task_body)) = convert_logseq_task_prefix(after_dash) {
                *tasks_converted += 1;
                let inline = convert_logseq_inline_syntax(
                    task_body,
                    id_index,
                    journal_link_map,
                    block_refs_resolved,
                    embeds_converted,
                    unresolved_refs,
                );
                format!("{indent}- [{obs_box}] {inline}")
            } else {
                let inline = convert_logseq_inline_syntax(
                    after_dash,
                    id_index,
                    journal_link_map,
                    block_refs_resolved,
                    embeds_converted,
                    unresolved_refs,
                );
                // Promote top-level bullet headings (`- # Heading`) to clean Markdown headings
                if leading_spaces == 0 && is_markdown_heading(&inline) {
                    inline
                } else {
                    format!("{indent}- {inline}")
                }
            }
        } else {
            let inline = convert_logseq_inline_syntax(
                rest,
                id_index,
                journal_link_map,
                block_refs_resolved,
                embeds_converted,
                unresolved_refs,
            );
            format!("{indent}{inline}")
        };

        out_lines.push(converted_line);
    }

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&serialize_yaml_document(&fm));
    md.push_str("---\n");
    if !out_lines
        .first()
        .is_some_and(|l| l.trim_start().starts_with("# "))
    {
        let h1 = fm
            .get("title")
            .map(YamlValue::display_string)
            .unwrap_or_else(|| default_title.to_string());
        md.push_str(&format!("# {h1}\n\n"));
    }
    for l in out_lines {
        md.push_str(&l);
        md.push('\n');
    }
    md
}

fn parse_logseq_property_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let (k, v) = trimmed.split_once("::")?;
    let key = k.trim();
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    Some((key, v.trim()))
}

fn split_logseq_list_values(v: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_brackets = false;
    for ch in v.chars() {
        match ch {
            '[' => {
                in_brackets = true;
                cur.push(ch);
            }
            ']' => {
                in_brackets = false;
                cur.push(ch);
            }
            ',' if !in_brackets => {
                let t = cur.trim().to_string();
                if !t.is_empty() {
                    items.push(t);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let tail = cur.trim().to_string();
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn parse_logseq_journal_date(stem: &str) -> Option<String> {
    let candidate = stem.trim().replace('_', "-");
    if candidate.len() == 10 && parse_iso_date(&candidate).is_ok() {
        return Some(candidate);
    }
    parse_roam_daily_title(stem)
}

fn parse_logseq_schedule_date(trimmed: &str, prefix: &str) -> Option<String> {
    let rest = trimmed.strip_prefix(prefix)?.trim();
    let inner = rest.strip_prefix('<')?.split('>').next()?;
    let date_token = inner.split_whitespace().next()?;
    if date_token.len() == 10 && parse_iso_date(date_token).is_ok() {
        Some(date_token.to_string())
    } else {
        None
    }
}

fn convert_logseq_task_prefix(after_dash: &str) -> Option<(char, &str)> {
    let trimmed = after_dash.trim_start();
    let pairs: &[(&str, char)] = &[
        ("TODO ", ' '),
        ("LATER ", ' '),
        ("WAITING ", ' '),
        ("DOING ", '/'),
        ("NOW ", '/'),
        ("DONE ", 'x'),
        ("CANCELLED ", '-'),
        ("CANCELED ", '-'),
    ];
    for &(kw, box_char) in pairs {
        if let Some(rest) = trimmed.strip_prefix(kw) {
            return Some((box_char, rest.trim_start()));
        }
    }
    None
}

fn convert_logseq_inline_syntax(
    input: &str,
    id_index: &BTreeMap<String, (String, String)>,
    journal_link_map: &BTreeMap<String, String>,
    block_refs_resolved: &mut usize,
    embeds_converted: &mut usize,
    unresolved_refs: &mut BTreeSet<String>,
) -> String {
    // 1. Convert `{{embed ((uuid))}}` and `{{embed [[Page]]}}`
    let mut pass1 = String::with_capacity(input.len() + 16);
    let mut rest = input;
    while let Some(pos) = rest.find("{{embed ") {
        pass1.push_str(rest.get(..pos).unwrap_or(""));
        let after = rest.get(pos + 8..).unwrap_or("");
        if let Some(close) = after.find("}}") {
            let inner = after.get(..close).unwrap_or("").trim();
            if let Some(uid) = inner.strip_prefix("((").and_then(|s| s.strip_suffix("))")) {
                let uid = uid.trim();
                if let Some((target_stem, sid)) = id_index.get(uid) {
                    pass1.push_str(&format!("![[{target_stem}#^{sid}]]"));
                    *embeds_converted += 1;
                    *block_refs_resolved += 1;
                } else {
                    unresolved_refs.insert(uid.to_string());
                    pass1.push_str(&format!("{{{{embed (({uid}))}}}}"));
                }
            } else if let Some(page) = inner.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
                let page_clean = rewrite_logseq_link_target(page.trim(), journal_link_map);
                pass1.push_str(&format!("![[{page_clean}]]"));
                *embeds_converted += 1;
            } else {
                pass1.push_str(&format!("![[{inner}]]"));
                *embeds_converted += 1;
            }
            rest = after.get(close + 2..).unwrap_or("");
        } else {
            pass1.push_str("{{embed ");
            rest = after;
        }
    }
    pass1.push_str(rest);

    // 2. Convert standalone `((uuid))` block references -> `[[TargetNote#^sanitized]]`
    let mut pass2 = String::with_capacity(pass1.len() + 16);
    let mut r = pass1.as_str();
    while let Some(pos) = r.find("((") {
        pass2.push_str(r.get(..pos).unwrap_or(""));
        let after = r.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("))") {
            let uid = after.get(..close).unwrap_or("").trim();
            if let Some((target_stem, sid)) = id_index.get(uid) {
                pass2.push_str(&format!("[[{target_stem}#^{sid}]]"));
                *block_refs_resolved += 1;
            } else if !uid.is_empty() && !uid.contains('(') && !uid.contains('\n') {
                unresolved_refs.insert(uid.to_string());
                pass2.push_str(&format!("(({uid}))"));
            } else {
                pass2.push_str("((");
                pass2.push_str(after.get(..close + 2).unwrap_or(""));
            }
            r = after.get(close + 2..).unwrap_or("");
        } else {
            pass2.push_str("((");
            r = after;
        }
    }
    pass2.push_str(r);

    // 3. Convert `#[[Page Tag]]` -> `[[Page Tag]]` & rewrite journal links `[[2026_12_09]]` -> `[[2026-12-09]]`
    let pass3 = pass2.replace("#[[", "[[");
    let mut pass4 = String::with_capacity(pass3.len());
    let mut w = pass3.as_str();
    while let Some(pos) = w.find("[[") {
        pass4.push_str(w.get(..pos).unwrap_or(""));
        let after = w.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("]]") {
            let inner = after.get(..close).unwrap_or("");
            let rewritten = rewrite_logseq_link_target(inner.trim(), journal_link_map);
            pass4.push_str(&format!("[[{rewritten}]]"));
            w = after.get(close + 2..).unwrap_or("");
        } else {
            pass4.push_str("[[");
            w = after;
        }
    }
    pass4.push_str(w);

    // 4. Convert Logseq priority cookies `[#A]`/`[#B]`/`[#C]` and highlight `^^...^^` -> `==...==`
    let pass5 = pass4
        .replace("[#A] ", "⏫ ")
        .replace("[#B] ", "🔼 ")
        .replace("[#C] ", "🔽 ");
    replace_paired_delimiter(&pass5, "^^", "==")
}

fn rewrite_logseq_link_target(target: &str, journal_link_map: &BTreeMap<String, String>) -> String {
    if let Some(iso) = journal_link_map.get(target) {
        return iso.clone();
    }
    if let Some(iso) = parse_logseq_journal_date(target) {
        return iso;
    }
    target.replace("___", "/")
}

fn extract_double_paren_refs(line: &str, refs: &mut BTreeSet<String>) {
    let mut rest = line;
    while let Some(pos) = rest.find("((") {
        let after = rest.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find("))") {
            let cand = after.get(..close).unwrap_or("").trim();
            if !cand.is_empty()
                && !cand.contains('(')
                && !cand.contains(')')
                && !cand.contains('\n')
                && cand.len() <= 64
            {
                refs.insert(cand.to_string());
            }
            rest = after.get(close + 2..).unwrap_or("");
        } else {
            break;
        }
    }
}

fn expand_leading_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 8);
    let mut in_indent = true;
    for ch in line.chars() {
        if in_indent && ch == '\t' {
            out.push_str("  ");
        } else {
            if ch != ' ' {
                in_indent = false;
            }
            out.push(ch);
        }
    }
    out
}

fn is_markdown_heading(s: &str) -> bool {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && s.as_bytes().get(hashes) == Some(&b' ')
}

// ============================================================================
// 2. Notion Markdown + CSV Export ZIP Importer (`import-notion-zip`)
// ============================================================================

/// Options and strict security limits for Notion ZIP ingestion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotionImportOptions {
    /// Maximum compressed ZIP size in bytes (default: 64 MiB).
    pub max_zip_bytes: usize,
    /// Maximum number of archive entries permitted (default: 20,000).
    pub max_files: usize,
    /// Maximum single decompressed entry size in bytes (default: 16 MiB).
    pub max_file_bytes: usize,
    /// Maximum cumulative decompressed bytes across all entries (default: 128 MiB).
    pub max_total_bytes: usize,
    /// Maximum decompressed/compressed ratio before rejecting as zip bomb (default: 100.0).
    pub max_compression_ratio: f64,
    /// Maximum nested `.zip` unpacking depth (Notion often wraps exports in an inner ZIP; default: 2).
    pub max_nested_zip_depth: usize,
    /// Preview import without writing files to disk.
    pub dry_run: bool,
}

impl Default for NotionImportOptions {
    fn default() -> Self {
        Self {
            max_zip_bytes: 64 * 1024 * 1024,
            max_files: 20_000,
            max_file_bytes: 16 * 1024 * 1024,
            max_total_bytes: 128 * 1024 * 1024,
            max_compression_ratio: 100.0,
            max_nested_zip_depth: 2,
            dry_run: false,
        }
    }
}

/// Summary report returned after importing a Notion Markdown + CSV export ZIP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotionImportReport {
    pub notes_imported: usize,
    pub csv_databases_converted: usize,
    pub csv_rows_imported: usize,
    pub base_views_generated: usize,
    pub assets_imported: usize,
    pub links_rewritten: usize,
    pub nested_zips_unpacked: usize,
    pub dry_run: bool,
    pub files: Vec<String>,
}

/// Safely ingest a Notion Markdown + CSV export `.zip` payload in memory, enforcing zip-bomb &
/// path-traversal caps, stripping Notion's 32-hex UUID suffixes from folders/filenames/links,
/// and converting CSV databases into Obsidian `.base` views + typed Markdown notes.
pub fn import_notion_zip_bytes(
    zip_bytes: &[u8],
    opts: &NotionImportOptions,
) -> Result<(BTreeMap<String, Vec<u8>>, NotionImportReport), VaultError> {
    if zip_bytes.len() > opts.max_zip_bytes {
        return Err(VaultError::Interop(format!(
            "Notion ZIP size {} exceeds max_zip_bytes {}",
            zip_bytes.len(),
            opts.max_zip_bytes
        )));
    }

    let mut raw_entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_bytes = 0usize;
    let mut nested_zips_unpacked = 0usize;

    unpack_zip_recursive(
        zip_bytes,
        "",
        0,
        opts,
        &mut total_bytes,
        &mut nested_zips_unpacked,
        &mut raw_entries,
    )?;

    // Strip a single synthetic Notion top-level `Export-<uuid>/` wrapper directory if every file shares it
    let unwrapped = strip_single_export_wrapper(raw_entries);

    // Build deterministic mapping from original Notion paths -> UUID-stripped clean vault paths
    let mut used_paths: BTreeSet<String> = BTreeSet::new();
    let mut path_map: BTreeMap<String, String> = BTreeMap::new();
    let mut clean_entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for (orig_path, data) in unwrapped {
        let stripped = strip_notion_uuids_from_path(&orig_path);
        let safe_clean = validate_safe_vault_rel_path(&stripped)?;
        let unique = deduplicate_rel_path(&safe_clean, &mut used_paths)?;
        path_map.insert(orig_path, unique.clone());
        clean_entries.insert(unique, data);
    }

    // Separate Markdown notes, CSV databases, and binary/text assets
    let mut md_notes: BTreeMap<String, String> = BTreeMap::new();
    let mut csv_files: BTreeMap<String, String> = BTreeMap::new();
    let mut assets: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for (clean_path, bytes) in clean_entries {
        let lower = clean_path.to_lowercase();
        if lower.ends_with(".md") {
            let text = String::from_utf8(bytes).map_err(|_| {
                VaultError::Interop(format!(
                    "Notion markdown file '{clean_path}' is not valid UTF-8"
                ))
            })?;
            md_notes.insert(clean_path, text);
        } else if lower.ends_with(".csv") {
            let text = String::from_utf8(bytes).map_err(|_| {
                VaultError::Interop(format!("Notion CSV file '{clean_path}' is not valid UTF-8"))
            })?;
            csv_files.insert(clean_path, text);
        } else {
            assets.insert(clean_path, bytes);
        }
    }

    // Build reverse lookup for relative link rewriting (percent-decoded raw path -> clean path)
    let mut raw_to_clean_lower: BTreeMap<String, String> = BTreeMap::new();
    for (orig, clean) in &path_map {
        raw_to_clean_lower.insert(orig.to_lowercase(), clean.clone());
        let stripped_same = strip_notion_uuids_from_path(orig);
        raw_to_clean_lower
            .entry(stripped_same.to_lowercase())
            .or_insert_with(|| clean.clone());
    }

    // Rewrite internal Notion relative links inside Markdown notes
    let mut links_rewritten = 0usize;
    let mut rewritten_notes: BTreeMap<String, String> = BTreeMap::new();
    for (clean_path, body) in md_notes {
        let (rewritten, count) =
            rewrite_notion_markdown_links(&body, &clean_path, &raw_to_clean_lower);
        links_rewritten += count;
        rewritten_notes.insert(clean_path, rewritten);
    }

    // Convert CSV databases into `.base` views + individual typed Markdown notes
    let mut base_files: BTreeMap<String, String> = BTreeMap::new();
    let mut csv_databases_converted = 0usize;
    let mut csv_rows_imported = 0usize;

    for (csv_path, csv_content) in &csv_files {
        let rows = parse_rfc4180_csv(csv_content);
        if rows.is_empty() {
            continue;
        }
        let headers = match rows.first() {
            Some(h) if !h.is_empty() => h,
            _ => continue,
        };
        csv_databases_converted += 1;

        let db_folder = strip_csv_extension(csv_path);
        let db_title = db_folder
            .rsplit('/')
            .next()
            .unwrap_or(db_folder)
            .to_string();
        let base_rel = format!("{db_folder}.base");

        // Map CSV columns to clean YAML property names
        let col_keys: Vec<String> = headers
            .iter()
            .enumerate()
            .map(|(idx, h)| {
                let k = sanitize_csv_prop_key(h);
                if k.is_empty() {
                    format!("col_{}", idx + 1)
                } else {
                    k
                }
            })
            .collect();

        // Build `.base` YAML view definition
        let mut base_yaml = String::new();
        base_yaml.push_str("filters:\n");
        base_yaml.push_str("  and:\n");
        base_yaml.push_str(&format!(
            "    - file.inFolder(\"{}\")\n",
            db_folder.replace('"', "\\\"")
        ));
        base_yaml.push_str("views:\n");
        base_yaml.push_str("  - type: table\n");
        base_yaml.push_str(&format!(
            "    name: \"{} Table\"\n",
            db_title.replace('"', "\\\"")
        ));
        base_yaml.push_str("    order:\n");
        base_yaml.push_str("      - file.name\n");
        for key in col_keys.iter().skip(1) {
            base_yaml.push_str(&format!("      - {key}\n"));
        }
        base_files.insert(base_rel, base_yaml);

        // Emit or enrich one Markdown note per CSV row
        for (row_idx, row) in rows.iter().skip(1).enumerate() {
            if row.iter().all(|c| c.trim().is_empty()) {
                continue;
            }
            csv_rows_imported += 1;
            let raw_name = row
                .first()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("Row {}", row_idx + 1));
            let safe_stem = sanitize_filename_segment(&raw_name);
            let note_rel = format!("{db_folder}/{safe_stem}.md");

            let mut row_fm: BTreeMap<String, YamlValue> = BTreeMap::new();
            row_fm.insert("title".to_string(), YamlValue::String(raw_name.clone()));
            for (c_idx, key) in col_keys.iter().enumerate().skip(1) {
                let cell = row.get(c_idx).map(|s| s.trim()).unwrap_or("");
                if cell.is_empty() {
                    continue;
                }
                let val = parse_notion_csv_cell(key, cell);
                row_fm.insert(key.clone(), val);
            }
            row_fm.insert(
                "source".to_string(),
                YamlValue::String("notion".to_string()),
            );

            // Merge CSV frontmatter into an existing detail note if Notion exported one in the subfolder
            if let Some(existing) = rewritten_notes.get(&note_rel).cloned() {
                let (existing_fm, existing_body) = split_frontmatter_and_body(&existing);
                let mut merged_fm = existing_fm.map(|(_, m)| m).unwrap_or_default();
                for (k, v) in row_fm {
                    merged_fm.insert(k, v);
                }
                let mut combined = String::new();
                combined.push_str("---\n");
                combined.push_str(&serialize_yaml_document(&merged_fm));
                combined.push_str("---\n");
                combined.push_str(&existing_body);
                rewritten_notes.insert(note_rel, combined);
            } else {
                let mut created = String::new();
                created.push_str("---\n");
                created.push_str(&serialize_yaml_document(&row_fm));
                created.push_str("---\n");
                created.push_str(&format!("# {raw_name}\n"));
                rewritten_notes.insert(note_rel, created);
            }
        }
    }

    // Assemble final deterministic byte map
    let mut output_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let notes_imported = rewritten_notes.len();
    let base_views_generated = base_files.len();
    let assets_imported = assets.len();

    for (p, text) in rewritten_notes {
        output_files.insert(p, text.into_bytes());
    }
    for (p, yaml) in base_files {
        output_files.insert(p, yaml.into_bytes());
    }
    for (p, bytes) in assets {
        output_files.insert(p, bytes);
    }

    let report = NotionImportReport {
        notes_imported,
        csv_databases_converted,
        csv_rows_imported,
        base_views_generated,
        assets_imported,
        links_rewritten,
        nested_zips_unpacked,
        dry_run: opts.dry_run,
        files: output_files.keys().cloned().collect(),
    };

    Ok((output_files, report))
}

/// Read a Notion export `.zip` file from disk and import it atomically into `target_vault_dir`.
pub fn import_notion_zip_to_vault(
    zip_path: impl AsRef<Path>,
    target_vault_dir: impl AsRef<Path>,
    opts: &NotionImportOptions,
) -> Result<NotionImportReport, VaultError> {
    let zp = zip_path.as_ref();
    let meta = fs::metadata(zp).map_err(|source| VaultError::Io {
        path: zp.to_path_buf(),
        source,
    })?;
    if meta.len() > opts.max_zip_bytes as u64 {
        return Err(VaultError::Interop(format!(
            "Notion ZIP file size {} exceeds max_zip_bytes {}",
            meta.len(),
            opts.max_zip_bytes
        )));
    }
    let bytes = fs::read(zp).map_err(|source| VaultError::Io {
        path: zp.to_path_buf(),
        source,
    })?;

    let (output, report) = import_notion_zip_bytes(&bytes, opts)?;
    if !opts.dry_run {
        let target = target_vault_dir.as_ref();
        fs::create_dir_all(target).map_err(|source| VaultError::Io {
            path: target.to_path_buf(),
            source,
        })?;
        for (rel, data) in &output {
            let (_, abs) = resolve_confined_vault_path(target, rel)?;
            atomic_write_file(&abs, data)?;
        }
    }
    Ok(report)
}

/// Create a deterministic standard PKZIP archive (using Deflate compression) from `(path, bytes)` entries.
/// Useful for tests, fixtures, and archive tooling.
pub fn create_zip_bytes(entries: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, VaultError> {
    create_zip_bytes_raw(entries, false)
}

/// Create a raw PKZIP archive without rejecting unsafe entry paths (used exclusively for testing
/// path-traversal and zip-bomb rejection in security fixtures).
pub fn create_unvalidated_zip_for_test(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, VaultError> {
    let mut map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for &(k, v) in entries {
        map.insert(k.to_string(), v.to_vec());
    }
    create_zip_bytes_raw(&map, true)
}

fn create_zip_bytes_raw(
    entries: &BTreeMap<String, Vec<u8>>,
    allow_raw_paths: bool,
) -> Result<Vec<u8>, VaultError> {
    let mut out: Vec<u8> = Vec::new();
    let mut central_dir: Vec<u8> = Vec::new();
    let mut entry_count: u16 = 0;

    for (name, data) in entries {
        if !allow_raw_paths {
            let _ = validate_safe_vault_rel_path(name)?;
        }
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| VaultError::Interop("ZIP entry filename too long".into()))?;
        let crc = crc32_ieee(data);

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(data)
            .map_err(|e| VaultError::Interop(format!("ZIP deflate failed: {e}")))?;
        let deflated = encoder
            .finish()
            .map_err(|e| VaultError::Interop(format!("ZIP deflate finish failed: {e}")))?;

        let (method, payload): (u16, &[u8]) = if deflated.len() < data.len() {
            (8, &deflated)
        } else {
            (0, data)
        };

        let local_offset = u32::try_from(out.len())
            .map_err(|_| VaultError::Interop("ZIP archive exceeds 4 GiB".into()))?;
        let comp_len = u32::try_from(payload.len())
            .map_err(|_| VaultError::Interop("ZIP entry exceeds 4 GiB".into()))?;
        let uncomp_len = u32::try_from(data.len())
            .map_err(|_| VaultError::Interop("ZIP entry exceeds 4 GiB".into()))?;

        // Local file header (30 bytes + name)
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        // Central directory header (46 bytes + name)
        central_dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central_dir.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // version made by UNIX
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central_dir.extend_from_slice(&method.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&comp_len.to_le_bytes());
        central_dir.extend_from_slice(&uncomp_len.to_le_bytes());
        central_dir.extend_from_slice(&name_len.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&(0o100644u32 << 16).to_le_bytes()); // regular file attrs
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);

        entry_count = entry_count
            .checked_add(1)
            .ok_or_else(|| VaultError::Interop("ZIP entry count exceeds u16::MAX".into()))?;
    }

    let cd_offset = u32::try_from(out.len())
        .map_err(|_| VaultError::Interop("ZIP central directory offset exceeds u32".into()))?;
    let cd_size = u32::try_from(central_dir.len())
        .map_err(|_| VaultError::Interop("ZIP central directory size exceeds u32".into()))?;
    out.extend_from_slice(&central_dir);

    // End of Central Directory (22 bytes)
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}

fn unpack_zip_recursive(
    zip_bytes: &[u8],
    prefix: &str,
    depth: usize,
    opts: &NotionImportOptions,
    total_bytes: &mut usize,
    nested_zips_unpacked: &mut usize,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), VaultError> {
    if depth > opts.max_nested_zip_depth {
        return Err(VaultError::Interop(format!(
            "nested ZIP depth {depth} exceeds max_nested_zip_depth {}",
            opts.max_nested_zip_depth
        )));
    }

    let entries = parse_zip_entries_safe(zip_bytes, opts, total_bytes)?;
    for (rel_path, data) in entries {
        let combined = if prefix.is_empty() {
            rel_path
        } else {
            format!("{prefix}/{rel_path}")
        };
        let safe_combined = validate_safe_vault_rel_path(&combined)?;

        if safe_combined.to_lowercase().ends_with(".zip") {
            *nested_zips_unpacked += 1;
            let parent_prefix = safe_combined
                .rsplit_once('/')
                .map(|(dir, _)| dir)
                .unwrap_or("");
            unpack_zip_recursive(
                &data,
                parent_prefix,
                depth + 1,
                opts,
                total_bytes,
                nested_zips_unpacked,
                out,
            )?;
            continue;
        }

        if out.len() >= opts.max_files {
            return Err(VaultError::Interop(format!(
                "Notion ZIP extracted file count exceeds max_files {}",
                opts.max_files
            )));
        }
        out.insert(safe_combined, data);
    }
    Ok(())
}

/// Pure-Rust, zero-unsafe PKZIP parser enforcing path confinement, symlink blocking, CRC32 check,
/// streaming per-file/total size caps, and compression-ratio zip-bomb detection.
fn parse_zip_entries_safe(
    buf: &[u8],
    opts: &NotionImportOptions,
    total_bytes: &mut usize,
) -> Result<Vec<(String, Vec<u8>)>, VaultError> {
    if buf.len() < 22 {
        return Err(VaultError::Interop(
            "invalid ZIP archive: payload shorter than 22-byte EOCD".into(),
        ));
    }

    // Locate End of Central Directory (EOCD) signature `0x06054b50`
    let search_start = buf.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    let mut pos = buf.len() - 22;
    loop {
        if read_u32_le(buf, pos) == Some(0x0605_4b50) {
            let comment_len = read_u16_le(buf, pos + 20).unwrap_or(0) as usize;
            if pos + 22 + comment_len == buf.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos <= search_start {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd_pos.ok_or_else(|| {
        VaultError::Interop("invalid ZIP archive: missing End of Central Directory record".into())
    })?;

    let entry_count = read_u16_le(buf, eocd + 10).unwrap_or(0) as usize;
    let cd_size = read_u32_le(buf, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32_le(buf, eocd + 16).unwrap_or(0) as usize;

    if entry_count > opts.max_files {
        return Err(VaultError::Interop(format!(
            "ZIP entry count {entry_count} exceeds max_files {}",
            opts.max_files
        )));
    }
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > eocd) {
        return Err(VaultError::Interop(
            "invalid ZIP archive: central directory out of bounds".into(),
        ));
    }

    let mut cursor = cd_offset;
    let cd_end = cd_offset + cd_size;
    let mut results: Vec<(String, Vec<u8>)> = Vec::with_capacity(entry_count.min(1024));

    for _ in 0..entry_count {
        if cursor + 46 > cd_end {
            return Err(VaultError::Interop(
                "truncated ZIP central directory header".into(),
            ));
        }
        if read_u32_le(buf, cursor) != Some(0x0201_4b50) {
            return Err(VaultError::Interop(
                "corrupt ZIP central directory signature".into(),
            ));
        }

        let version_made_by = read_u16_le(buf, cursor + 4).unwrap_or(0);
        let method = read_u16_le(buf, cursor + 10).unwrap_or(0);
        let expected_crc = read_u32_le(buf, cursor + 16).unwrap_or(0);
        let comp_size = read_u32_le(buf, cursor + 20).unwrap_or(0) as usize;
        let declared_uncomp = read_u32_le(buf, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16_le(buf, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(buf, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(buf, cursor + 32).unwrap_or(0) as usize;
        let ext_attrs = read_u32_le(buf, cursor + 38).unwrap_or(0);
        let local_offset = read_u32_le(buf, cursor + 42).unwrap_or(0) as usize;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd_end {
            return Err(VaultError::Interop(
                "truncated ZIP central directory entry metadata".into(),
            ));
        }
        let name_bytes = buf.get(name_start..name_end).unwrap_or(&[]);
        let raw_name = std::str::from_utf8(name_bytes)
            .map_err(|_| VaultError::Interop("ZIP entry filename is not valid UTF-8".into()))?;
        cursor = name_end + extra_len + comment_len;

        // Skip macOS resource fork metadata entries
        if raw_name.starts_with("__MACOSX/")
            || raw_name.ends_with("/.DS_Store")
            || raw_name == ".DS_Store"
        {
            continue;
        }

        // Strict path security validation BEFORE inspecting/decompressing entry
        if raw_name.contains('\0')
            || raw_name.starts_with('/')
            || raw_name.starts_with('\\')
            || raw_name.contains("..\\")
            || raw_name.contains("../")
            || raw_name == ".."
            || (raw_name.len() >= 2 && raw_name.as_bytes().get(1) == Some(&b':'))
        {
            return Err(VaultError::Interop(format!(
                "ZIP path traversal or absolute path rejected: '{raw_name}'"
            )));
        }

        // Reject POSIX symlinks packed into ZIP entries
        let host_os = version_made_by >> 8;
        if host_os == 3 {
            let unix_mode = (ext_attrs >> 16) & 0o170000;
            if unix_mode == 0o120000 {
                return Err(VaultError::Interop(format!(
                    "ZIP symlink entry rejected: '{raw_name}'"
                )));
            }
        }

        // Skip directory entries
        if raw_name.ends_with('/') {
            continue;
        }

        let safe_rel = validate_safe_vault_rel_path(raw_name)?;

        // Pre-check declared uncompressed size & declared compression ratio
        if declared_uncomp > opts.max_file_bytes {
            return Err(VaultError::Interop(format!(
                "ZIP entry '{safe_rel}' declared size {declared_uncomp} exceeds max_file_bytes {}",
                opts.max_file_bytes
            )));
        }
        if declared_uncomp > 0 && comp_size == 0 {
            return Err(VaultError::Interop(format!(
                "ZIP bomb detected in '{safe_rel}': zero compressed bytes with {declared_uncomp} uncompressed bytes"
            )));
        }
        if declared_uncomp > 4096 && comp_size > 0 {
            let ratio = declared_uncomp as f64 / comp_size as f64;
            if ratio > opts.max_compression_ratio {
                return Err(VaultError::Interop(format!(
                    "ZIP bomb detected in '{safe_rel}': compression ratio {ratio:.1}x exceeds max {:.1}x",
                    opts.max_compression_ratio
                )));
            }
        }

        // Parse Local File Header at `local_offset`
        if local_offset + 30 > buf.len() {
            return Err(VaultError::Interop(format!(
                "ZIP local file header out of bounds for '{safe_rel}'"
            )));
        }
        if read_u32_le(buf, local_offset) != Some(0x0403_4b50) {
            return Err(VaultError::Interop(format!(
                "corrupt ZIP local header signature for '{safe_rel}'"
            )));
        }
        let l_name_len = read_u16_le(buf, local_offset + 26).unwrap_or(0) as usize;
        let l_extra_len = read_u16_le(buf, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| VaultError::Interop("ZIP entry offset overflow".into()))?;
        if data_end > buf.len() {
            return Err(VaultError::Interop(format!(
                "ZIP entry '{safe_rel}' compressed payload truncated"
            )));
        }
        let comp_slice = buf.get(data_start..data_end).unwrap_or(&[]);

        // Streaming bounded decompression (prevents OOM even if declared header lied!)
        let max_allowed_entry = opts
            .max_file_bytes
            .min(opts.max_total_bytes.saturating_sub(*total_bytes));
        let data = match method {
            0 => {
                if comp_slice.len() > max_allowed_entry {
                    return Err(VaultError::Interop(format!(
                        "ZIP entry '{safe_rel}' exceeds size limit"
                    )));
                }
                comp_slice.to_vec()
            }
            8 => {
                let mut decoder =
                    DeflateDecoder::new(comp_slice).take(max_allowed_entry as u64 + 1);
                let mut decoded = Vec::new();
                decoder.read_to_end(&mut decoded).map_err(|e| {
                    VaultError::Interop(format!("ZIP deflate error in '{safe_rel}': {e}"))
                })?;
                if decoded.len() > max_allowed_entry {
                    return Err(VaultError::Interop(format!(
                        "ZIP bomb detected in '{safe_rel}': decompressed bytes exceed limit ({max_allowed_entry} bytes)"
                    )));
                }
                decoded
            }
            other => {
                return Err(VaultError::Interop(format!(
                    "unsupported ZIP compression method {other} for '{safe_rel}'"
                )));
            }
        };

        // Post-decompression ratio & CRC32 check
        if data.len() > 4096 && !comp_slice.is_empty() {
            let actual_ratio = data.len() as f64 / comp_slice.len() as f64;
            if actual_ratio > opts.max_compression_ratio {
                return Err(VaultError::Interop(format!(
                    "ZIP bomb detected in '{safe_rel}': actual ratio {actual_ratio:.1}x exceeds max {:.1}x",
                    opts.max_compression_ratio
                )));
            }
        }
        let actual_crc = crc32_ieee(&data);
        if actual_crc != expected_crc {
            return Err(VaultError::Interop(format!(
                "ZIP CRC32 mismatch in '{safe_rel}': expected {expected_crc:#010x}, got {actual_crc:#010x}"
            )));
        }

        *total_bytes = total_bytes.saturating_add(data.len());
        if *total_bytes > opts.max_total_bytes {
            return Err(VaultError::Interop(format!(
                "ZIP total decompressed size exceeds max_total_bytes {}",
                opts.max_total_bytes
            )));
        }

        results.push((safe_rel, data));
    }

    Ok(results)
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes = buf.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([*bytes.first()?, *bytes.get(1)?]))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes = buf.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([
        *bytes.first()?,
        *bytes.get(1)?,
        *bytes.get(2)?,
        *bytes.get(3)?,
    ]))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn strip_single_export_wrapper(entries: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    if entries.is_empty() {
        return entries;
    }
    let first_root = entries
        .keys()
        .next()
        .and_then(|k| k.split_once('/').map(|(d, _)| d.to_string()));
    let Some(root_dir) = first_root else {
        return entries;
    };
    let looks_like_export_root = root_dir.starts_with("Export-")
        || root_dir.starts_with("Export ")
        || has_trailing_notion_uuid(&root_dir);
    if !looks_like_export_root {
        return entries;
    }
    let prefix = format!("{root_dir}/");
    if entries.keys().all(|k| k.starts_with(&prefix)) {
        entries
            .into_iter()
            .map(|(k, v)| (k.strip_prefix(&prefix).unwrap_or(&k).to_string(), v))
            .collect()
    } else {
        entries
    }
}

/// Strip Notion's 32-hex UUID suffix from every folder and file segment in a vault-relative path.
/// Example: `Projects a1b2c3d4e5f60718293a4b5c6d7e8f90/Spec 9f1c2e3a4b5c6d7e8f9a0b1c2d3e4f5a.md`
///       -> `Projects/Spec.md`
pub fn strip_notion_uuids_from_path(path: &str) -> String {
    let norm = normalize_vault_path(path);
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    let mut out_parts: Vec<String> = Vec::with_capacity(parts.len());

    for (idx, seg) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        if is_last {
            if let Some((stem, ext)) = seg.rsplit_once('.') {
                let clean_stem = strip_notion_uuid_from_stem(stem);
                let safe = sanitize_filename_segment(&clean_stem);
                out_parts.push(format!("{safe}.{ext}"));
            } else {
                let clean = strip_notion_uuid_from_stem(seg);
                out_parts.push(sanitize_filename_segment(&clean));
            }
        } else {
            let clean = strip_notion_uuid_from_stem(seg);
            out_parts.push(sanitize_filename_segment(&clean));
        }
    }
    out_parts.join("/")
}

fn has_trailing_notion_uuid(s: &str) -> bool {
    strip_notion_uuid_from_stem(s) != s.trim()
}

fn strip_notion_uuid_from_stem(raw: &str) -> String {
    let mut s = raw.trim();
    // Notion appends `_all` after the 32-hex UUID on full CSV database exports
    if let Some(without_all) = s.strip_suffix("_all") {
        if has_32_hex_suffix(without_all) {
            s = without_all;
        }
    }
    if let Some(stripped) = try_strip_32_hex_suffix(s) {
        let trimmed = stripped.trim_end_matches([' ', '_', '-']);
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    s.to_string()
}

fn has_32_hex_suffix(s: &str) -> bool {
    try_strip_32_hex_suffix(s).is_some()
}

fn try_strip_32_hex_suffix(s: &str) -> Option<&str> {
    if s.len() < 33 {
        return None;
    }
    let split_pos = s.len() - 32;
    let tail = s.get(split_pos..)?;
    if !tail.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let sep = s.as_bytes().get(split_pos - 1).copied()?;
    if sep == b' ' || sep == b'_' || sep == b'-' {
        s.get(..split_pos - 1)
    } else {
        None
    }
}

fn rewrite_notion_markdown_links(
    body: &str,
    current_clean_path: &str,
    raw_to_clean_lower: &BTreeMap<String, String>,
) -> (String, usize) {
    let cur_dir = current_clean_path
        .rsplit_once('/')
        .map(|(d, _)| d)
        .unwrap_or("");
    let mut out = String::with_capacity(body.len());
    let mut count = 0usize;
    let mut in_fence = false;

    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_fence || !line.contains("](") {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        let (rewritten, line_count) =
            rewrite_notion_links_in_line(line, cur_dir, raw_to_clean_lower);
        count += line_count;
        out.push_str(&rewritten);
        out.push('\n');
    }
    (out, count)
}

fn rewrite_notion_links_in_line(
    line: &str,
    cur_dir: &str,
    raw_to_clean_lower: &BTreeMap<String, String>,
) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut rewritten = 0usize;

    while i < len {
        let is_img = bytes.get(i) == Some(&b'!') && bytes.get(i + 1) == Some(&b'[');
        let is_lnk = bytes.get(i) == Some(&b'[');
        if is_img || is_lnk {
            let bstart = if is_img { i + 1 } else { i };
            if let Some((label, dest, end_idx)) = parse_md_link_simple(line, bstart) {
                let dtrim = dest.trim();
                let dlower = dtrim.to_lowercase();
                let is_external = dlower.starts_with("http://")
                    || dlower.starts_with("https://")
                    || dlower.starts_with("mailto:")
                    || dtrim.starts_with('#');
                if !is_external {
                    let (path_part, frag) = match dtrim.find('#') {
                        Some(p) => (dtrim.get(..p).unwrap_or(""), dtrim.get(p..).unwrap_or("")),
                        None => (dtrim, ""),
                    };
                    let decoded = percent_decode_utf8(path_part);
                    let joined = resolve_relative_clean(cur_dir, &decoded);
                    let stripped = strip_notion_uuids_from_path(&joined);
                    let target = raw_to_clean_lower
                        .get(&joined.to_lowercase())
                        .or_else(|| raw_to_clean_lower.get(&stripped.to_lowercase()))
                        .cloned()
                        .unwrap_or(stripped);

                    if is_img {
                        out.push_str(&format!("![[{target}]]"));
                        rewritten += 1;
                        i = end_idx;
                        continue;
                    } else if target.to_lowercase().ends_with(".md") {
                        let target_no_ext = strip_md_extension(&target);
                        let stem = target_no_ext.rsplit('/').next().unwrap_or(target_no_ext);
                        if label.trim().eq_ignore_ascii_case(stem) || label.trim().is_empty() {
                            out.push_str(&format!("[[{target_no_ext}{frag}]]"));
                        } else {
                            out.push_str(&format!("[[{target_no_ext}{frag}|{label}]]"));
                        }
                        rewritten += 1;
                        i = end_idx;
                        continue;
                    } else {
                        out.push_str(&format!("[[{target}|{label}]]"));
                        rewritten += 1;
                        i = end_idx;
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
    (out, rewritten)
}

fn parse_md_link_simple(text: &str, bstart: usize) -> Option<(&str, &str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(bstart) != Some(&b'[') {
        return None;
    }
    let mut i = bstart + 1;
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
    let label = text.get(bstart + 1..i)?;
    let dstart = i + 2;
    let mut j = dstart;
    let mut depth = 1usize;
    while j < bytes.len() {
        match bytes.get(j) {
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

fn resolve_relative_clean(base_dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if base_dir.is_empty() || rel.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    let rel_norm = rel.replace('\\', "/");
    for seg in rel_norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// RFC 4180 CSV parser supporting quoted fields, `""` escaped quotes, embedded commas & newlines.
pub fn parse_rfc4180_csv(input: &str) -> Vec<Vec<String>> {
    let cleaned = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = cleaned.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                ',' => {
                    row.push(field.clone());
                    field.clear();
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(field.clone());
                    field.clear();
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(field.clone());
                    field.clear();
                    rows.push(std::mem::take(&mut row));
                }
                other => field.push(other),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn strip_csv_extension(path: &str) -> &str {
    if path.len() >= 4
        && path
            .get(path.len() - 4..)
            .is_some_and(|e| e.eq_ignore_ascii_case(".csv"))
    {
        path.get(..path.len() - 4).unwrap_or(path)
    } else {
        path
    }
}

fn sanitize_csv_prop_key(header: &str) -> String {
    let mut out = String::new();
    let mut prev_us = false;
    for ch in header.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_us = false;
        } else if !out.is_empty() && !prev_us {
            out.push('_');
            prev_us = true;
        }
    }
    out.trim_matches('_').to_string()
}

fn parse_notion_csv_cell(key: &str, cell: &str) -> YamlValue {
    let trimmed = cell.trim();
    if trimmed.eq_ignore_ascii_case("yes") || trimmed.eq_ignore_ascii_case("true") {
        return YamlValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("no") || trimmed.eq_ignore_ascii_case("false") {
        return YamlValue::Bool(false);
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return YamlValue::Int(i);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        if f.is_finite() {
            return YamlValue::Float(f);
        }
    }
    if key == "tags" || key == "tag" || key == "aliases" {
        let items: Vec<YamlValue> = trimmed
            .split(',')
            .map(|s| s.trim().trim_start_matches('#'))
            .filter(|s| !s.is_empty())
            .map(|s| YamlValue::String(s.to_string()))
            .collect();
        return YamlValue::List(items);
    }
    YamlValue::String(trimmed.to_string())
}

// ============================================================================
// Shared Importer Helpers
// ============================================================================

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn percent_decode_utf8(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(d1), Some(d2)) = (hex_nibble(h1), hex_nibble(h2)) {
                    out.push((d1 << 4) | d2);
                    i += 3;
                    continue;
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn sanitize_filename_segment(raw: &str) -> String {
    let mut clean = String::with_capacity(raw.len().min(128));
    for ch in raw.trim().chars() {
        if ch == '\0'
            || ch.is_control()
            || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
        {
            clean.push('-');
        } else {
            clean.push(ch);
        }
    }
    let trimmed = clean
        .trim_matches(|c: char| c == '.' || c == '-' || c.is_whitespace())
        .chars()
        .take(120)
        .collect::<String>();
    let final_s = trimmed.trim_end_matches(['.', ' ']).to_string();
    if final_s.is_empty() || final_s == "." || final_s == ".." {
        "Untitled".to_string()
    } else {
        final_s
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

fn deduplicate_rel_path(base_rel: &str, used: &mut BTreeSet<String>) -> Result<String, VaultError> {
    let safe_base = validate_safe_vault_rel_path(base_rel)?;
    let lower = safe_base.to_lowercase();
    if !used.contains(&lower) {
        used.insert(lower);
        return Ok(safe_base);
    }
    let (stem, ext) = match safe_base.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (safe_base.clone(), String::new()),
    };
    for n in 2..=100_000usize {
        let cand = format!("{stem}-{n}{ext}");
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

fn replace_paired_delimiter(s: &str, from: &str, to: &str) -> String {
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
