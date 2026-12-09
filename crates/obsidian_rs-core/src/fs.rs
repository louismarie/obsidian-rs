use crate::bases::{is_base_path, parse_base, BaseDocument};
use crate::canvas::{is_canvas_path, parse_canvas, CanvasDocument};
use crate::error::VaultError;
use crate::parser::{normalize_vault_path, parse_note_owned, Note};
use crate::{build_vault_index_from_vec, VaultIndex};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Walk a vault directory on disk, parse all Markdown notes (and `.canvas` files) in parallel
/// across CPU cores, and return a deterministic `VaultIndex`.
pub fn index_directory(root: impl AsRef<Path>) -> Result<VaultIndex, VaultError> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let mut md_entries: Vec<(PathBuf, String)> = Vec::new();
    let mut canvas_entries: Vec<(PathBuf, String)> = Vec::new();
    let mut base_entries: Vec<(PathBuf, String)> = Vec::new();
    let mut attachments: BTreeSet<String> = BTreeSet::new();
    collect_vault_entries(
        root,
        root,
        &mut md_entries,
        &mut canvas_entries,
        &mut base_entries,
        &mut attachments,
    )?;

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);

    let parsed_notes: Vec<Note> = if md_entries.len() < 64 || worker_count <= 1 {
        let mut out = Vec::with_capacity(md_entries.len());
        for (abs_path, rel_path) in &md_entries {
            let mtime_ns = fs::metadata(abs_path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
                .unwrap_or(0);
            let content = fs::read_to_string(abs_path).map_err(|source| VaultError::Io {
                path: abs_path.clone(),
                source,
            })?;
            let mut note = parse_note_owned(rel_path, content);
            note.mtime_ns = mtime_ns;
            out.push(note);
        }
        out
    } else {
        let chunk_size = md_entries.len().div_ceil(worker_count);
        let mut results: Vec<Result<Vec<Note>, VaultError>> = Vec::with_capacity(worker_count);

        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in md_entries.chunks(chunk_size) {
                handles.push(scope.spawn(move || -> Result<Vec<Note>, VaultError> {
                    let mut local = Vec::with_capacity(chunk.len());
                    for (abs_path, rel_path) in chunk {
                        let mtime_ns = fs::metadata(abs_path)
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
                            .unwrap_or(0);
                        let content =
                            fs::read_to_string(abs_path).map_err(|source| VaultError::Io {
                                path: abs_path.clone(),
                                source,
                            })?;
                        let mut note = parse_note_owned(rel_path, content);
                        note.mtime_ns = mtime_ns;
                        local.push(note);
                    }
                    Ok(local)
                }));
            }
            for handle in handles {
                match handle.join() {
                    Ok(res) => results.push(res),
                    Err(_) => {
                        results.push(Err(VaultError::Io {
                            path: root.to_path_buf(),
                            source: std::io::Error::other("worker thread panicked"),
                        }));
                    }
                }
            }
        });

        let mut merged = Vec::with_capacity(md_entries.len());
        for res in results {
            merged.extend(res?);
        }
        merged
    };

    let mut canvases: BTreeMap<String, CanvasDocument> = BTreeMap::new();
    for (abs_path, rel_path) in &canvas_entries {
        let content = fs::read_to_string(abs_path).map_err(|source| VaultError::Io {
            path: abs_path.clone(),
            source,
        })?;
        if let Ok(doc) = parse_canvas(rel_path, &content) {
            canvases.insert(doc.path.clone(), doc);
        }
    }

    let mut bases: BTreeMap<String, BaseDocument> = BTreeMap::new();
    for (abs_path, rel_path) in &base_entries {
        let content = fs::read_to_string(abs_path).map_err(|source| VaultError::Io {
            path: abs_path.clone(),
            source,
        })?;
        if let Ok(doc) = parse_base(rel_path, &content) {
            bases.insert(doc.path.clone(), doc);
        }
    }

    Ok(build_vault_index_from_vec(
        parsed_notes,
        canvases,
        bases,
        &attachments,
    ))
}

fn collect_vault_entries(
    root: &Path,
    dir: &Path,
    md_entries: &mut Vec<(PathBuf, String)>,
    canvas_entries: &mut Vec<(PathBuf, String)>,
    base_entries: &mut Vec<(PathBuf, String)>,
    attachments: &mut BTreeSet<String>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;

    let mut stack_dirs: Vec<PathBuf> = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        // Skip hidden dotfiles/dirs such as .obsidian, .git, .trash, .obsidian-rs-index.db
        if name_str.starts_with('.') {
            continue;
        }

        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;

        if file_type.is_dir() {
            stack_dirs.push(path);
        } else if file_type.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let rel_norm = normalize_vault_path(&rel);
            if is_markdown_path(&rel_norm) {
                md_entries.push((path, rel_norm));
            } else if is_canvas_path(&rel_norm) {
                attachments.insert(rel_norm.clone());
                canvas_entries.push((path, rel_norm));
            } else if is_base_path(&rel_norm) {
                attachments.insert(rel_norm.clone());
                base_entries.push((path, rel_norm));
            } else {
                attachments.insert(rel_norm);
            }
        }
    }

    for sub in stack_dirs {
        collect_vault_entries(
            root,
            &sub,
            md_entries,
            canvas_entries,
            base_entries,
            attachments,
        )?;
    }
    Ok(())
}

fn is_markdown_path(path: &str) -> bool {
    path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
}

const SYNTHETIC_FOLDERS: [&str; 5] = ["Projects", "Areas", "Resources", "Daily", "People"];
const SYNTHETIC_STATUSES: [&str; 3] = ["active", "review", "archived"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntheticVaultSummary {
    pub note_count: usize,
    pub total_bytes: usize,
}

/// Deterministic synthetic note path and Markdown content for index `i` out of `note_count`.
pub fn render_synthetic_note(i: usize, note_count: usize) -> (String, String) {
    let folder = SYNTHETIC_FOLDERS
        .get(i % SYNTHETIC_FOLDERS.len())
        .copied()
        .unwrap_or("Projects");
    let status = SYNTHETIC_STATUSES
        .get(i % SYNTHETIC_STATUSES.len())
        .copied()
        .unwrap_or("active");
    let priority = (i % 5) + 1;
    let topic = i % 10;
    let day = (i % 28) + 1;

    let name = format!("Note_{i:05}");
    let path = format!("{folder}/{name}.md");

    let next_idx = if note_count == 0 {
        0
    } else {
        (i + 1) % note_count
    };
    let jump_idx = if note_count == 0 {
        0
    } else {
        (i + 7) % note_count
    };

    let mut body = String::with_capacity(384);
    body.push_str("---\n");
    body.push_str(&format!("status: {status}\n"));
    body.push_str(&format!("priority: {priority}\n"));
    body.push_str(&format!("tags: [vault/synthetic, topic/t{topic}]\n"));
    body.push_str(&format!("aliases: [Alias_{i:05}]\n"));
    body.push_str(&format!("created: 2026-01-{day:02}\n"));
    body.push_str("---\n");
    body.push_str(&format!("# {name}\n"));
    body.push_str(&format!(
        "Linked to [[Note_{next_idx:05}]] and [[Alias_{jump_idx:05}|Jump]].\n"
    ));
    body.push_str(&format!(
        "Inline #domain/d{topic} color #ff00aa and `inline #ignored`.\n"
    ));
    if i.is_multiple_of(4) {
        body.push_str("> [!note] Summary\n> Synthetic benchmark callout body.\n");
    }
    if i.is_multiple_of(10) {
        body.push_str("```rust\n// #not_a_tag [[NotALink]]\nlet x = 42;\n```\n");
    }
    body.push_str(&format!(
        "- [ ] Open task {i} [due:: 2026-12-{day:02}]\n- [x] Done task {i}\n"
    ));
    body.push_str(&format!("Anchor block ^blk-{i:05}\n"));

    (path, body)
}

/// Generate a realistic synthetic vault in memory (deterministic).
pub fn generate_synthetic_vault_in_memory(note_count: usize) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for i in 0..note_count {
        let (path, content) = render_synthetic_note(i, note_count);
        files.insert(path, content);
    }
    files
}

/// Generate a realistic synthetic vault on disk across subfolders in parallel.
pub fn generate_synthetic_vault(
    dir: impl AsRef<Path>,
    note_count: usize,
) -> Result<SyntheticVaultSummary, VaultError> {
    let root = dir.as_ref();
    fs::create_dir_all(root).map_err(|source| VaultError::Io {
        path: root.to_path_buf(),
        source,
    })?;

    for folder in SYNTHETIC_FOLDERS {
        let sub = root.join(folder);
        fs::create_dir_all(&sub).map_err(|source| VaultError::Io { path: sub, source })?;
    }

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);

    let total_bytes: usize = if note_count < 64 || worker_count <= 1 {
        let mut bytes = 0usize;
        for i in 0..note_count {
            let (rel, content) = render_synthetic_note(i, note_count);
            bytes += content.len();
            let full = root.join(rel);
            fs::write(&full, content).map_err(|source| VaultError::Io { path: full, source })?;
        }
        bytes
    } else {
        let chunk_size = note_count.div_ceil(worker_count);
        let mut results: Vec<Result<usize, VaultError>> = Vec::with_capacity(worker_count);

        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk_idx in 0..worker_count {
                let start = chunk_idx * chunk_size;
                if start >= note_count {
                    break;
                }
                let end = (start + chunk_size).min(note_count);
                handles.push(scope.spawn(move || -> Result<usize, VaultError> {
                    let mut local_bytes = 0usize;
                    for i in start..end {
                        let (rel, content) = render_synthetic_note(i, note_count);
                        local_bytes += content.len();
                        let full = root.join(rel);
                        fs::write(&full, content)
                            .map_err(|source| VaultError::Io { path: full, source })?;
                    }
                    Ok(local_bytes)
                }));
            }

            for handle in handles {
                match handle.join() {
                    Ok(res) => results.push(res),
                    Err(_) => {
                        results.push(Err(VaultError::Io {
                            path: root.to_path_buf(),
                            source: std::io::Error::other("synthetic generator worker panicked"),
                        }));
                    }
                }
            }
        });

        let mut bytes = 0usize;
        for res in results {
            bytes += res?;
        }
        bytes
    };

    Ok(SyntheticVaultSummary {
        note_count,
        total_bytes,
    })
}
