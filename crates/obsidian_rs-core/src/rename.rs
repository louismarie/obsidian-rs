use crate::canvas::is_canvas_path;
use crate::error::VaultError;
use crate::graph::LinkResolver;
use crate::index_vault;
use crate::parser::{normalize_vault_path, strip_md_extension};
use crate::templates::{
    atomic_write_file, resolve_confined_vault_path, validate_safe_vault_rel_path,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// A single link, embed, or canvas reference rewrite performed during a vault rename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRewrite {
    pub file: String,
    pub line: usize,
    pub kind: String,
    pub before: String,
    pub after: String,
}

/// Complete deterministic report of a vault-wide note rename operation (or `--dry-run` plan).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameReport {
    pub old_path: String,
    pub new_path: String,
    pub dry_run: bool,
    pub files_modified: Vec<String>,
    pub links_updated: usize,
    pub embeds_updated: usize,
    pub canvas_nodes_updated: usize,
    pub rewrites: Vec<LinkRewrite>,
}

/// Planned file updates produced by `plan_rename_in_memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePlan {
    pub report: RenameReport,
    /// Map of post-rename vault path -> new file content for every modified/moved file.
    pub updated_contents: BTreeMap<String, String>,
}

/// Validate and compute a deterministic vault-wide rename plan in memory without mutating `files`.
pub fn plan_rename_in_memory(
    files: &BTreeMap<String, String>,
    raw_old_path: &str,
    raw_new_path: &str,
    dry_run: bool,
) -> Result<RenamePlan, VaultError> {
    let old_path = validate_relative_vault_path(raw_old_path)?;
    let new_path = validate_relative_vault_path(raw_new_path)?;

    // Build normalized view of the vault
    let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        norm_files.insert(normalize_vault_path(k), v.clone());
    }

    if !norm_files.contains_key(&old_path) {
        return Err(VaultError::Rename(format!(
            "source note does not exist in vault: {old_path}"
        )));
    }
    if old_path == new_path {
        return Ok(RenamePlan {
            report: RenameReport {
                old_path,
                new_path,
                dry_run,
                files_modified: Vec::new(),
                links_updated: 0,
                embeds_updated: 0,
                canvas_nodes_updated: 0,
                rewrites: Vec::new(),
            },
            updated_contents: BTreeMap::new(),
        });
    }
    if norm_files.contains_key(&new_path) {
        return Err(VaultError::Rename(format!(
            "destination already exists in vault: {new_path}"
        )));
    }

    let idx = index_vault(&norm_files);
    let mut attachments: BTreeSet<String> = BTreeSet::new();
    for p in norm_files.keys() {
        if !p.to_lowercase().ends_with(".md") {
            attachments.insert(p.clone());
        }
    }
    let resolver = LinkResolver::new(&idx.notes, &attachments);

    // Determine whether the new note stem will be unique across all Markdown notes after rename
    let new_stem = path_stem(&new_path);
    let new_stem_lower = new_stem.to_lowercase();
    let mut stem_collision = false;
    for p in norm_files.keys() {
        if p == &old_path {
            continue;
        }
        if p.to_lowercase().ends_with(".md") && path_stem(p).to_lowercase() == new_stem_lower {
            stem_collision = true;
            break;
        }
    }
    let new_stem_is_unique = !stem_collision;

    let ctx = RewriteCtx {
        old_path: &old_path,
        new_path: &new_path,
        new_stem_is_unique,
        resolver: &resolver,
    };

    let mut updated_contents: BTreeMap<String, String> = BTreeMap::new();
    let mut files_modified: Vec<String> = Vec::new();
    let mut rewrites: Vec<LinkRewrite> = Vec::new();
    let mut links_updated = 0usize;
    let mut embeds_updated = 0usize;
    let mut canvas_nodes_updated = 0usize;

    for (file_path, content) in &norm_files {
        let post_file_path = if file_path == &old_path {
            new_path.as_str()
        } else {
            file_path.as_str()
        };

        if is_canvas_path(file_path) {
            let canvas_res = rewrite_canvas_content(file_path, content, &ctx)?;
            if canvas_res.changed {
                canvas_nodes_updated += canvas_res.canvas_nodes_updated;
                links_updated += canvas_res.links_updated;
                embeds_updated += canvas_res.embeds_updated;
                rewrites.extend(canvas_res.rewrites);
                files_modified.push(post_file_path.to_string());
                updated_contents.insert(post_file_path.to_string(), canvas_res.new_content);
            }
        } else if file_path.to_lowercase().ends_with(".md") {
            let md_res = rewrite_markdown_content(file_path, post_file_path, content, &ctx);
            if md_res.changed {
                links_updated += md_res.links_updated;
                embeds_updated += md_res.embeds_updated;
                rewrites.extend(md_res.rewrites);
                files_modified.push(post_file_path.to_string());
                updated_contents.insert(post_file_path.to_string(), md_res.new_content);
            } else if file_path == &old_path {
                updated_contents.insert(new_path.clone(), content.clone());
            }
        }
    }

    files_modified.sort();
    files_modified.dedup();

    Ok(RenamePlan {
        report: RenameReport {
            old_path,
            new_path,
            dry_run,
            files_modified,
            links_updated,
            embeds_updated,
            canvas_nodes_updated,
            rewrites,
        },
        updated_contents,
    })
}

/// Apply a safe vault-wide note rename directly to an in-memory vault file map.
pub fn apply_rename_in_memory(
    files: &mut BTreeMap<String, String>,
    raw_old_path: &str,
    raw_new_path: &str,
    dry_run: bool,
) -> Result<RenameReport, VaultError> {
    let plan = plan_rename_in_memory(files, raw_old_path, raw_new_path, dry_run)?;
    if !dry_run && plan.report.old_path != plan.report.new_path {
        files.remove(&plan.report.old_path);
        for (path, content) in plan.updated_contents {
            files.insert(path, content);
        }
    }
    Ok(plan.report)
}

/// Safely rename a note inside an on-disk Obsidian vault, updating all wikilinks, embeds,
/// Markdown links, and `.canvas` file/text nodes deterministically.
/// When `dry_run` is true, computes and returns the exact `RenameReport` without modifying disk.
pub fn rename_note_in_vault(
    root: impl AsRef<Path>,
    raw_old_path: &str,
    raw_new_path: &str,
    dry_run: bool,
) -> Result<RenameReport, VaultError> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    // Strictly validate and confine BOTH source and destination inside `vault_root` (blocking
    // `../`, absolute paths, NUL bytes, dotfiles, and escaping/dangling symlinks) even on dry-run.
    let (safe_old, old_abs) = resolve_confined_vault_path(root, raw_old_path).map_err(|e| {
        VaultError::InvalidPath(format!("invalid vault path '{raw_old_path}': {e}"))
    })?;
    let (safe_new, new_abs) = resolve_confined_vault_path(root, raw_new_path).map_err(|e| {
        VaultError::InvalidPath(format!("invalid vault path '{raw_new_path}': {e}"))
    })?;

    let mut files: BTreeMap<String, String> = BTreeMap::new();
    collect_text_and_attachment_files(root, root, &mut files)?;

    let plan = plan_rename_in_memory(&files, &safe_old, &safe_new, dry_run)?;
    if dry_run || plan.report.old_path == plan.report.new_path {
        return Ok(plan.report);
    }

    // Re-verify confinement of every target file before mutating disk
    let mut confined_targets: Vec<(String, std::path::PathBuf, String)> =
        Vec::with_capacity(plan.updated_contents.len());
    for (rel_path, content) in &plan.updated_contents {
        let (_, target_abs) = resolve_confined_vault_path(root, rel_path)?;
        confined_targets.push((rel_path.clone(), target_abs, content.clone()));
    }

    // Write the moved file atomically to its new location first, then remove the old file,
    // then atomically update all other referencing files.
    if let Some(new_body) = plan.updated_contents.get(&plan.report.new_path) {
        atomic_write_file(&new_abs, new_body.as_bytes())?;
    } else {
        if let Some(parent) = new_abs.parent() {
            fs::create_dir_all(parent).map_err(|source| VaultError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::rename(&old_abs, &new_abs).map_err(|source| VaultError::Io {
            path: old_abs.clone(),
            source,
        })?;
    }

    if old_abs.exists() && old_abs != new_abs {
        fs::remove_file(&old_abs).map_err(|source| VaultError::Io {
            path: old_abs.clone(),
            source,
        })?;
    }

    for (rel_path, target_abs, content) in &confined_targets {
        if rel_path == &plan.report.new_path {
            continue;
        }
        atomic_write_file(target_abs, content.as_bytes())?;
    }

    Ok(plan.report)
}

fn collect_text_and_attachment_files(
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
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if file_type.is_dir() {
            subdirs.push(path);
        } else if file_type.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = normalize_vault_path(&rel);
            if norm.to_lowercase().ends_with(".md") || is_canvas_path(&norm) {
                let text = fs::read_to_string(&path).map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                out.insert(norm, text);
            } else {
                out.insert(norm, String::new());
            }
        }
    }
    for sub in subdirs {
        collect_text_and_attachment_files(root, &sub, out)?;
    }
    Ok(())
}

fn validate_relative_vault_path(raw: &str) -> Result<String, VaultError> {
    validate_safe_vault_rel_path(raw)
        .map_err(|e| VaultError::InvalidPath(format!("invalid vault path '{raw}': {e}")))
}

fn path_stem(path: &str) -> &str {
    let fname = path.rsplit('/').next().unwrap_or(path);
    strip_md_extension(fname)
}

fn path_folder(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

struct RewriteCtx<'a> {
    old_path: &'a str,
    new_path: &'a str,
    new_stem_is_unique: bool,
    resolver: &'a LinkResolver,
}

struct MdRewriteOutput {
    changed: bool,
    new_content: String,
    links_updated: usize,
    embeds_updated: usize,
    rewrites: Vec<LinkRewrite>,
}

struct CanvasRewriteOutput {
    changed: bool,
    new_content: String,
    canvas_nodes_updated: usize,
    links_updated: usize,
    embeds_updated: usize,
    rewrites: Vec<LinkRewrite>,
}

fn rewrite_canvas_content(
    canvas_path: &str,
    content: &str,
    ctx: &RewriteCtx<'_>,
) -> Result<CanvasRewriteOutput, VaultError> {
    let mut val: serde_json::Value = serde_json::from_str(content)
        .map_err(|e| VaultError::CanvasParse(format!("{canvas_path}: {e}")))?;

    let mut changed = false;
    let mut canvas_nodes_updated = 0usize;
    let mut links_updated = 0usize;
    let mut embeds_updated = 0usize;
    let mut rewrites = Vec::new();

    if let Some(nodes) = val
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
    {
        for (idx, node) in nodes.iter_mut().enumerate() {
            let node_type = node
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();

            if node_type == "file" {
                if let Some(file_str) = node.get("file").and_then(serde_json::Value::as_str) {
                    let old_file = file_str.to_string();
                    if let Some(resolved) = ctx.resolver.resolve(canvas_path, &old_file) {
                        if resolved == ctx.old_path {
                            if let Some(obj) = node.as_object_mut() {
                                obj.insert(
                                    "file".to_string(),
                                    serde_json::Value::String(ctx.new_path.to_string()),
                                );
                                changed = true;
                                canvas_nodes_updated += 1;
                                rewrites.push(LinkRewrite {
                                    file: canvas_path.to_string(),
                                    line: idx + 1,
                                    kind: "canvas_file".to_string(),
                                    before: old_file,
                                    after: ctx.new_path.to_string(),
                                });
                            }
                        }
                    }
                }
            } else if node_type == "text" {
                if let Some(text_str) = node.get("text").and_then(serde_json::Value::as_str) {
                    let text_owned = text_str.to_string();
                    let md_res =
                        rewrite_markdown_content(canvas_path, canvas_path, &text_owned, ctx);
                    if md_res.changed {
                        if let Some(obj) = node.as_object_mut() {
                            obj.insert(
                                "text".to_string(),
                                serde_json::Value::String(md_res.new_content),
                            );
                            changed = true;
                            links_updated += md_res.links_updated;
                            embeds_updated += md_res.embeds_updated;
                            rewrites.extend(md_res.rewrites);
                        }
                    }
                }
            }
        }
    }

    let new_content = if changed {
        serde_json::to_string_pretty(&val)
            .map_err(|e| VaultError::CanvasParse(format!("{canvas_path}: {e}")))?
    } else {
        content.to_string()
    };

    Ok(CanvasRewriteOutput {
        changed,
        new_content,
        canvas_nodes_updated,
        links_updated,
        embeds_updated,
        rewrites,
    })
}

fn rewrite_markdown_content(
    pre_file_path: &str,
    post_file_path: &str,
    content: &str,
    ctx: &RewriteCtx<'_>,
) -> MdRewriteOutput {
    let mut out = String::with_capacity(content.len() + 64);
    let mut changed = false;
    let mut links_updated = 0usize;
    let mut embeds_updated = 0usize;
    let mut rewrites = Vec::new();

    // Split while preserving exact line endings (`\n` vs `\r\n` and optional trailing newline)
    let raw_lines = split_lines_preserving_endings(content);
    let fm_end = frontmatter_end_line(&raw_lines);

    let mut in_fence: Option<(char, usize)> = None;

    for (line_idx, raw_line) in raw_lines.iter().enumerate() {
        let (line_body, line_ending) = strip_line_ending(raw_line);

        if line_idx < fm_end {
            out.push_str(raw_line);
            continue;
        }

        let trimmed_start = line_body.trim_start();
        if let Some((fchar, flen)) = in_fence {
            if is_closing_fence(trimmed_start, fchar, flen) {
                in_fence = None;
            }
            out.push_str(raw_line);
            continue;
        } else if let Some(fence) = detect_opening_fence(trimmed_start) {
            in_fence = Some(fence);
            out.push_str(raw_line);
            continue;
        }

        let line_no = line_idx + 1;
        let rewritten = rewrite_markdown_line(
            pre_file_path,
            post_file_path,
            line_body,
            line_no,
            ctx,
            &mut links_updated,
            &mut embeds_updated,
            &mut rewrites,
        );
        if rewritten != line_body {
            changed = true;
        }
        out.push_str(&rewritten);
        out.push_str(line_ending);
    }

    MdRewriteOutput {
        changed,
        new_content: out,
        links_updated,
        embeds_updated,
        rewrites,
    }
}

#[allow(clippy::too_many_arguments)]
fn rewrite_markdown_line(
    pre_file_path: &str,
    post_file_path: &str,
    line: &str,
    line_no: usize,
    ctx: &RewriteCtx<'_>,
    links_updated: &mut usize,
    embeds_updated: &mut usize,
    rewrites: &mut Vec<LinkRewrite>,
) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        // Skip inline code spans (matching exact backtick count)
        if bytes.get(i) == Some(&b'`') {
            let start = i;
            let mut ticks = 0usize;
            while bytes.get(i) == Some(&b'`') {
                ticks += 1;
                i += 1;
            }
            let mut found_close = false;
            while i < len {
                if bytes.get(i) == Some(&b'`') {
                    let close_start = i;
                    let mut close_ticks = 0usize;
                    while bytes.get(i) == Some(&b'`') {
                        close_ticks += 1;
                        i += 1;
                    }
                    if close_ticks == ticks {
                        found_close = true;
                        break;
                    }
                    let _ = close_start;
                } else {
                    i += 1;
                }
            }
            if !found_close {
                // Unclosed backtick run: only consume the opening ticks so rest of line is still scanned
                if let Some(slice) = line.get(start..start + ticks) {
                    out.push_str(slice);
                }
                i = start + ticks;
            } else if let Some(slice) = line.get(start..i) {
                out.push_str(slice);
            }
            continue;
        }

        // Wikilink or embed: `![[...]]` or `[[...]]`
        let is_embed_wiki = bytes.get(i) == Some(&b'!')
            && bytes.get(i + 1) == Some(&b'[')
            && bytes.get(i + 2) == Some(&b'[');
        let is_plain_wiki = bytes.get(i) == Some(&b'[') && bytes.get(i + 1) == Some(&b'[');

        if is_embed_wiki || is_plain_wiki {
            let start = i;
            let content_start = if is_embed_wiki { i + 3 } else { i + 2 };
            if let Some(rel_end) = line.get(content_start..).and_then(|s| s.find("]]")) {
                let inner = line
                    .get(content_start..content_start + rel_end)
                    .unwrap_or("");
                let full_before = line.get(start..content_start + rel_end + 2).unwrap_or("");
                if let Some(rewritten_wiki) = rewrite_single_wikilink(
                    pre_file_path,
                    post_file_path,
                    is_embed_wiki,
                    inner,
                    ctx,
                ) {
                    if rewritten_wiki != full_before {
                        if is_embed_wiki {
                            *embeds_updated += 1;
                        } else {
                            *links_updated += 1;
                        }
                        rewrites.push(LinkRewrite {
                            file: post_file_path.to_string(),
                            line: line_no,
                            kind: if is_embed_wiki {
                                "embed".to_string()
                            } else {
                                "wikilink".to_string()
                            },
                            before: full_before.to_string(),
                            after: rewritten_wiki.clone(),
                        });
                        out.push_str(&rewritten_wiki);
                        i = content_start + rel_end + 2;
                        continue;
                    }
                }
                out.push_str(full_before);
                i = content_start + rel_end + 2;
                continue;
            }
        }

        // Markdown link or embed: `![label](dest)` or `[label](dest)`
        let is_embed_md = bytes.get(i) == Some(&b'!') && bytes.get(i + 1) == Some(&b'[');
        let is_plain_md = bytes.get(i) == Some(&b'[');
        if (is_embed_md || is_plain_md) && !is_embed_wiki && !is_plain_wiki {
            let start = i;
            let bracket_start = if is_embed_md { i + 1 } else { i };
            if let Some((label, dest_raw, end_idx)) = parse_md_link_at(line, bracket_start) {
                let full_before = line.get(start..end_idx).unwrap_or("");
                if let Some(new_dest) =
                    rewrite_single_md_dest(pre_file_path, post_file_path, dest_raw, ctx)
                {
                    let prefix = if is_embed_md { "!" } else { "" };
                    let full_after = format!("{prefix}[{label}]({new_dest})");
                    if full_after != full_before {
                        if is_embed_md {
                            *embeds_updated += 1;
                        } else {
                            *links_updated += 1;
                        }
                        rewrites.push(LinkRewrite {
                            file: post_file_path.to_string(),
                            line: line_no,
                            kind: if is_embed_md {
                                "markdown_embed".to_string()
                            } else {
                                "markdown_link".to_string()
                            },
                            before: full_before.to_string(),
                            after: full_after.clone(),
                        });
                        out.push_str(&full_after);
                        i = end_idx;
                        continue;
                    }
                }
                out.push_str(full_before);
                i = end_idx;
                continue;
            }
        }

        // Advance one UTF-8 character
        if let Some(ch) = line.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn rewrite_single_wikilink(
    pre_file_path: &str,
    post_file_path: &str,
    is_embed: bool,
    inner: &str,
    ctx: &RewriteCtx<'_>,
) -> Option<String> {
    // Split alias (`\|` escaped pipe in tables or regular `|`)
    let (left, pipe_sep, alias_part) = split_wikilink_alias(inner);
    let (target_raw, anchor_part) = match left.find('#') {
        Some(pos) => (left.get(..pos).unwrap_or(""), left.get(pos..).unwrap_or("")),
        None => (left, ""),
    };

    let target_trimmed = target_raw.trim();
    if target_trimmed.is_empty() {
        return None;
    }

    let resolved = ctx.resolver.resolve(pre_file_path, target_trimmed)?;
    let prefix = if is_embed { "!" } else { "" };

    if resolved == ctx.old_path {
        let replacement_target = choose_wikilink_replacement(target_trimmed, post_file_path, ctx);
        let mut built = String::new();
        built.push_str(prefix);
        built.push_str("[[");
        built.push_str(&replacement_target);
        built.push_str(anchor_part);
        if let Some(alias) = alias_part {
            built.push_str(pipe_sep);
            built.push_str(alias);
        }
        built.push_str("]]");
        return Some(built);
    }

    // If THIS file itself moved folders and has a relative wikilink (`./` or `../`) to another note,
    // update that relative link so it stays valid from the new folder!
    if pre_file_path == ctx.old_path
        && path_folder(pre_file_path) != path_folder(post_file_path)
        && (target_trimmed.starts_with("./") || target_trimmed.starts_with("../"))
    {
        let keep_ext = target_trimmed.to_lowercase().ends_with(".md");
        let new_rel = compute_relative_path(path_folder(post_file_path), &resolved, keep_ext);
        let mut built = String::new();
        built.push_str(prefix);
        built.push_str("[[");
        built.push_str(&new_rel);
        built.push_str(anchor_part);
        if let Some(alias) = alias_part {
            built.push_str(pipe_sep);
            built.push_str(alias);
        }
        built.push_str("]]");
        return Some(built);
    }

    None
}

fn choose_wikilink_replacement(
    original_target: &str,
    post_file_path: &str,
    ctx: &RewriteCtx<'_>,
) -> String {
    let keep_md = original_target.to_lowercase().ends_with(".md");
    if original_target.starts_with("./") || original_target.starts_with("../") {
        return compute_relative_path(path_folder(post_file_path), ctx.new_path, keep_md);
    }

    let had_slash = original_target.contains('/') || original_target.contains('\\');
    if had_slash || !ctx.new_stem_is_unique {
        if keep_md {
            ctx.new_path.to_string()
        } else {
            strip_md_extension(ctx.new_path).to_string()
        }
    } else if keep_md {
        ctx.new_path
            .rsplit('/')
            .next()
            .unwrap_or(ctx.new_path)
            .to_string()
    } else {
        path_stem(ctx.new_path).to_string()
    }
}

fn split_wikilink_alias(inner: &str) -> (&str, &str, Option<&str>) {
    let bytes = inner.as_bytes();
    for i in 0..bytes.len() {
        if bytes.get(i) == Some(&b'|') {
            if i > 0 && bytes.get(i - 1) == Some(&b'\\') {
                return (
                    inner.get(..i - 1).unwrap_or(""),
                    "\\|",
                    Some(inner.get(i + 1..).unwrap_or("")),
                );
            }
            return (
                inner.get(..i).unwrap_or(""),
                "|",
                Some(inner.get(i + 1..).unwrap_or("")),
            );
        }
    }
    (inner, "|", None)
}

fn parse_md_link_at(line: &str, bracket_start: usize) -> Option<(&str, &str, usize)> {
    let bytes = line.as_bytes();
    if bytes.get(bracket_start) != Some(&b'[') {
        return None;
    }
    // Find closing `]` (not nested)
    let mut i = bracket_start + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes.get(i) {
            Some(&b'\\') => {
                i += 2;
                continue;
            }
            Some(&b'[') => depth += 1,
            Some(&b']') => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if depth != 0 || bytes.get(i) != Some(&b']') || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = line.get(bracket_start + 1..i)?;
    let dest_start = i + 2;

    // Parse destination until matching `)` (handling `<...>` angle brackets and nested parens)
    let mut j = dest_start;
    if bytes.get(j) == Some(&b'<') {
        j += 1;
        while j < bytes.len() && bytes.get(j) != Some(&b'>') {
            j += 1;
        }
        if bytes.get(j) != Some(&b'>') || bytes.get(j + 1) != Some(&b')') {
            return None;
        }
        let dest = line.get(dest_start..j + 1)?;
        return Some((label, dest, j + 2));
    }

    let mut paren_depth = 1usize;
    while j < bytes.len() {
        match bytes.get(j) {
            Some(&b'\\') => {
                j += 2;
                continue;
            }
            Some(&b'(') => paren_depth += 1,
            Some(&b')') => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    let dest = line.get(dest_start..j)?;
                    return Some((label, dest, j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn rewrite_single_md_dest(
    pre_file_path: &str,
    post_file_path: &str,
    dest_raw: &str,
    ctx: &RewriteCtx<'_>,
) -> Option<String> {
    let trimmed = dest_raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (was_angle, inner) =
        if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() >= 2 {
            (true, trimmed.get(1..trimmed.len() - 1).unwrap_or(""))
        } else {
            (false, trimmed)
        };

    let lower = inner.to_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
        || lower.starts_with("obsidian://")
        || inner.starts_with('#')
    {
        return None;
    }

    let (raw_path, anchor) = match inner.find('#') {
        Some(pos) => (
            inner.get(..pos).unwrap_or(""),
            inner.get(pos..).unwrap_or(""),
        ),
        None => (inner, ""),
    };
    let decoded = percent_decode(raw_path);
    if decoded.trim().is_empty() {
        return None;
    }

    let resolved = ctx.resolver.resolve(pre_file_path, &decoded)?;
    let had_percent_encoding = raw_path.contains('%');
    let keep_ext = decoded.to_lowercase().ends_with(".md");

    let new_path_str = if resolved == ctx.old_path {
        if decoded.starts_with("./") || decoded.starts_with("../") {
            compute_relative_path(path_folder(post_file_path), ctx.new_path, keep_ext)
        } else {
            let new_target = if keep_ext {
                ctx.new_path.to_string()
            } else {
                strip_md_extension(ctx.new_path).to_string()
            };
            // If both are in the same folder and original had no slash, preserve basename-only link
            if !decoded.contains('/') && path_folder(post_file_path) == path_folder(ctx.new_path) {
                new_target
                    .rsplit('/')
                    .next()
                    .unwrap_or(&new_target)
                    .to_string()
            } else {
                new_target
            }
        }
    } else if pre_file_path == ctx.old_path
        && path_folder(pre_file_path) != path_folder(post_file_path)
        && (decoded.starts_with("./") || decoded.starts_with("../"))
    {
        compute_relative_path(path_folder(post_file_path), &resolved, keep_ext)
    } else {
        return None;
    };

    let formatted = if was_angle {
        format!("<{new_path_str}{anchor}>")
    } else if had_percent_encoding || new_path_str.contains(' ') {
        format!("{}{anchor}", percent_encode_path(&new_path_str))
    } else {
        format!("{new_path_str}{anchor}")
    };

    Some(formatted)
}

/// Compute a POSIX relative path from `from_dir` to `target_path` (always prefixed with `./` or `../`).
pub(crate) fn compute_relative_path(from_dir: &str, target_path: &str, keep_md: bool) -> String {
    let target_clean = if keep_md {
        target_path
    } else {
        strip_md_extension(target_path)
    };
    let from_parts: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to_parts: Vec<&str> = target_clean.split('/').filter(|s| !s.is_empty()).collect();

    let mut common = 0usize;
    while common < from_parts.len()
        && common < to_parts.len()
        && from_parts.get(common) == to_parts.get(common)
    {
        common += 1;
    }

    let ups = from_parts.len().saturating_sub(common);
    let mut segs: Vec<String> = Vec::new();
    if ups == 0 {
        segs.push(".".to_string());
    } else {
        for _ in 0..ups {
            segs.push("..".to_string());
        }
    }
    for part in to_parts.iter().skip(common) {
        segs.push((*part).to_string());
    }
    segs.join("/")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(v1), Some(v2)) = (hex_val(h1), hex_val(h2)) {
                    out.push((v1 << 4) | v2);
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

fn percent_encode_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for &b in input.as_bytes() {
        if b == b' ' {
            out.push_str("%20");
        } else if b == b'(' || b == b')' {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        } else {
            out.push(b as char);
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn split_lines_preserving_endings(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        if b == b'\n' {
            if let Some(slice) = s.get(start..=idx) {
                lines.push(slice);
            }
            start = idx + 1;
        }
    }
    if start < s.len() {
        if let Some(slice) = s.get(start..) {
            lines.push(slice);
        }
    }
    lines
}

fn strip_line_ending(line: &str) -> (&str, &str) {
    if let Some(stripped) = line.strip_suffix("\r\n") {
        (stripped, "\r\n")
    } else if let Some(stripped) = line.strip_suffix('\n') {
        (stripped, "\n")
    } else {
        (line, "")
    }
}

fn frontmatter_end_line(lines: &[&str]) -> usize {
    let first = match lines.first() {
        Some(l) => strip_line_ending(l)
            .0
            .strip_prefix('\u{feff}')
            .unwrap_or(strip_line_ending(l).0)
            .trim_end(),
        None => return 0,
    };
    if first != "---" {
        return 0;
    }
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let t = strip_line_ending(line).0.trim_end();
        if t == "---" || t == "..." {
            return idx + 1;
        }
    }
    0
}

fn detect_opening_fence(trimmed_start: &str) -> Option<(char, usize)> {
    let first = trimmed_start.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed_start.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(trimmed_start: &str, fchar: char, min_len: usize) -> bool {
    let count = trimmed_start.chars().take_while(|&c| c == fchar).count();
    count >= min_len
        && trimmed_start
            .get(count..)
            .is_some_and(|rest| rest.trim().is_empty())
}
