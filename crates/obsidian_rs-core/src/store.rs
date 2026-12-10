use crate::bases::{evaluate_base_yaml, is_base_path, parse_base, BaseDocument, BaseViewResult};
use crate::canvas::{is_canvas_path, parse_canvas, CanvasDocument};
use crate::dataview::DataviewResult;
use crate::error::VaultError;
use crate::flashcards::{
    parse_flashcards_from_markdown, FlashcardDeckStats, FlashcardDirection, FlashcardKind,
    FlashcardRecord, FlashcardSyncStats, Sm2State,
};
use crate::fsrs::{
    compute_fsrs_deck_stats, parse_fsrs_flashcards_from_markdown, FsrsCardRecord, FsrsDeckStats,
    FsrsParameters, FsrsPhase, FsrsRating, FsrsReviewLogEntry, FsrsState,
};
use crate::parser::{normalize_vault_path, parse_note_owned, Note, Task};
use crate::templates::parse_iso_date;
use crate::{build_vault_index_from_vec, VaultIndex};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Default filename for the persistent incremental SQLite FTS5 cache inside a vault.
pub const DEFAULT_INDEX_DB_NAME: &str = ".obsidian-rs-index.db";

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedFileMeta {
    mtime_ns: i64,
    size_bytes: u64,
    sha256: String,
}

/// Summary statistics from an incremental `VaultStore::refresh` run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshStats {
    pub scanned_files: usize,
    pub added_or_updated: usize,
    pub mtime_only_touched: usize,
    pub unchanged_skipped: usize,
    pub deleted: usize,
    pub canvases_updated: usize,
    pub canvases_deleted: usize,
    #[serde(default)]
    pub bases_updated: usize,
    #[serde(default)]
    pub bases_deleted: usize,
    pub total_notes: usize,
    pub total_canvases: usize,
    #[serde(default)]
    pub total_bases: usize,
    pub changed_paths: Vec<String>,
    pub deleted_paths: Vec<String>,
}

/// Ranked full-text search hit returned by SQLite FTS5 BM25.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FtsSearchHit {
    pub path: String,
    pub title: String,
    /// Positive BM25 relevance score (higher = stronger match).
    pub score: f64,
    pub snippet: String,
    pub tags: Vec<String>,
}

/// Persistent row snapshot retrieved from the SQLite vault store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredNoteRow {
    pub path: String,
    pub mtime_ns: i64,
    pub size_bytes: u64,
    pub sha256: String,
    pub title: String,
    pub frontmatter_json: String,
    pub inline_fields_json: String,
    pub tags: String,
    pub links: String,
    pub tasks: String,
    pub body: String,
}

/// Indexed frontmatter or inline `key:: value` field row stored in SQLite `note_fields`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFieldRow {
    pub note_path: String,
    pub field_key: String,
    pub field_value: String,
    pub source: String,
}

/// Indexed Obsidian task row (including emoji & inline metadata) stored in SQLite `note_tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTaskRow {
    pub note_path: String,
    pub line: usize,
    pub status_char: String,
    pub completed: bool,
    pub text: String,
    pub due: Option<String>,
    pub scheduled: Option<String>,
    pub start_date: Option<String>,
    pub created_date: Option<String>,
    pub completion_date: Option<String>,
    pub cancelled_date: Option<String>,
    pub priority: Option<String>,
    pub recurrence: Option<String>,
    pub tags: Vec<String>,
    pub inline_fields_json: String,
}

/// Persistent incremental SQLite + FTS5 cache for an Obsidian vault.
pub struct VaultStore {
    vault_root: PathBuf,
    db_path: PathBuf,
    conn: Connection,
    known_notes: HashMap<String, CachedFileMeta>,
    known_canvases: HashMap<String, CachedFileMeta>,
    known_bases: HashMap<String, CachedFileMeta>,
}

impl VaultStore {
    /// Open (or create) the default `<vault>/.obsidian-rs-index.db` SQLite FTS5 store.
    pub fn open(vault_root: impl AsRef<Path>) -> Result<Self, VaultError> {
        let root = vault_root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(VaultError::InvalidVaultDir(root));
        }
        let db_path = root.join(DEFAULT_INDEX_DB_NAME);
        Self::open_with_db_path(root, db_path)
    }

    /// Open (or create) a store for `vault_root` using a custom SQLite database file path.
    pub fn open_with_db_path(
        vault_root: impl AsRef<Path>,
        db_path: impl AsRef<Path>,
    ) -> Result<Self, VaultError> {
        let root = vault_root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(VaultError::InvalidVaultDir(root));
        }
        let db_path = db_path.as_ref().to_path_buf();
        let conn = Connection::open(&db_path)
            .map_err(|e| VaultError::Store(format!("failed to open {}: {e}", db_path.display())))?;

        configure_connection(&conn)?;
        init_schema(&conn)?;

        let known_notes = load_known_notes(&conn)?;
        let known_canvases = load_known_canvases(&conn)?;
        let known_bases = load_known_bases(&conn)?;

        Ok(Self {
            vault_root: root,
            db_path,
            conn,
            known_notes,
            known_canvases,
            known_bases,
        })
    }

    pub fn vault_root(&self) -> &Path {
        &self.vault_root
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn note_count(&self) -> usize {
        self.known_notes.len()
    }

    pub fn canvas_count(&self) -> usize {
        self.known_canvases.len()
    }

    pub fn base_count(&self) -> usize {
        self.known_bases.len()
    }

    /// Incrementally refresh the SQLite FTS5 cache against the vault directory on disk.
    /// Files whose `(mtime_ns, size_bytes)` are unchanged are skipped without opening or parsing.
    /// Files whose metadata changed are SHA-256 hashed; if content hash is unchanged only `mtime_ns`
    /// is updated; otherwise the file is re-parsed and updated inside a single SQLite transaction.
    pub fn refresh(&mut self) -> Result<RefreshStats, VaultError> {
        let scanned = scan_vault_metadata_parallel(&self.vault_root)?;
        let mut stats = RefreshStats {
            scanned_files: scanned.md_files.len()
                + scanned.canvas_files.len()
                + scanned.base_files.len(),
            ..RefreshStats::default()
        };

        let mut seen_md: HashMap<&str, ()> = HashMap::with_capacity(scanned.md_files.len());
        let mut changed_md: Vec<&DiskFileEntry> = Vec::new();

        for entry in &scanned.md_files {
            seen_md.insert(entry.rel_path.as_str(), ());
            match self.known_notes.get(&entry.rel_path) {
                Some(meta)
                    if meta.mtime_ns == entry.mtime_ns && meta.size_bytes == entry.size_bytes =>
                {
                    stats.unchanged_skipped += 1;
                }
                _ => {
                    changed_md.push(entry);
                }
            }
        }

        let deleted_md: Vec<String> = self
            .known_notes
            .keys()
            .filter(|k| !seen_md.contains_key(k.as_str()))
            .cloned()
            .collect();

        let mut seen_canvases: HashMap<&str, ()> =
            HashMap::with_capacity(scanned.canvas_files.len());
        let mut changed_canvases: Vec<&DiskFileEntry> = Vec::new();
        for entry in &scanned.canvas_files {
            seen_canvases.insert(entry.rel_path.as_str(), ());
            match self.known_canvases.get(&entry.rel_path) {
                Some(meta)
                    if meta.mtime_ns == entry.mtime_ns && meta.size_bytes == entry.size_bytes =>
                {
                    stats.unchanged_skipped += 1;
                }
                _ => {
                    changed_canvases.push(entry);
                }
            }
        }

        let deleted_canvases: Vec<String> = self
            .known_canvases
            .keys()
            .filter(|k| !seen_canvases.contains_key(k.as_str()))
            .cloned()
            .collect();

        let mut seen_bases: HashMap<&str, ()> = HashMap::with_capacity(scanned.base_files.len());
        let mut changed_bases: Vec<&DiskFileEntry> = Vec::new();
        for entry in &scanned.base_files {
            seen_bases.insert(entry.rel_path.as_str(), ());
            match self.known_bases.get(&entry.rel_path) {
                Some(meta)
                    if meta.mtime_ns == entry.mtime_ns && meta.size_bytes == entry.size_bytes =>
                {
                    stats.unchanged_skipped += 1;
                }
                _ => {
                    changed_bases.push(entry);
                }
            }
        }

        let deleted_bases: Vec<String> = self
            .known_bases
            .keys()
            .filter(|k| !seen_bases.contains_key(k.as_str()))
            .cloned()
            .collect();

        if changed_md.is_empty()
            && deleted_md.is_empty()
            && changed_canvases.is_empty()
            && deleted_canvases.is_empty()
            && changed_bases.is_empty()
            && deleted_bases.is_empty()
        {
            stats.total_notes = self.known_notes.len();
            stats.total_canvases = self.known_canvases.len();
            stats.total_bases = self.known_bases.len();
            return Ok(stats);
        }

        // Cold bulk-load fast path: batch parse in 4,000-note chunks & single-pass FTS5 rebuild
        if self.known_notes.is_empty() && deleted_md.is_empty() && changed_md.len() >= 1000 {
            self.cold_bulk_insert(&changed_md, &changed_canvases, &changed_bases, &mut stats)?;
            stats.changed_paths.sort();
            stats.total_notes = self.known_notes.len();
            stats.total_canvases = self.known_canvases.len();
            stats.total_bases = self.known_bases.len();
            return Ok(stats);
        }

        // Parse changed Markdown files in parallel
        let prepared_md = prepare_md_updates(&changed_md, &self.known_notes)?;
        let prepared_canvases = prepare_canvas_updates(&changed_canvases, &self.known_canvases)?;
        let prepared_bases = prepare_base_updates(&changed_bases, &self.known_bases)?;

        self.apply_prepared_updates(
            prepared_md,
            deleted_md,
            prepared_canvases,
            deleted_canvases,
            prepared_bases,
            deleted_bases,
            &mut stats,
        )?;

        stats.changed_paths.sort();
        stats.deleted_paths.sort();
        stats.total_notes = self.known_notes.len();
        stats.total_canvases = self.known_canvases.len();
        stats.total_bases = self.known_bases.len();
        Ok(stats)
    }

    fn cold_bulk_insert(
        &mut self,
        changed_md: &[&DiskFileEntry],
        changed_canvases: &[&DiskFileEntry],
        changed_bases: &[&DiskFileEntry],
        stats: &mut RefreshStats,
    ) -> Result<(), VaultError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| VaultError::Store(format!("failed to begin cold transaction: {e}")))?;

        // Temporarily pause per-row FTS5 trigger & secondary indexes and rebuild in one optimal pass
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS notes_ai;
             DROP INDEX IF EXISTS idx_note_fields_path;
             DROP INDEX IF EXISTS idx_note_fields_kv;
             DROP INDEX IF EXISTS idx_note_tasks_path;
             DROP INDEX IF EXISTS idx_note_tasks_due;",
        )
        .map_err(|e| VaultError::Store(format!("drop cold trigger/indexes failed: {e}")))?;

        {
            let mut insert_stmt = tx
                .prepare(
                    "INSERT INTO notes (path, mtime_ns, size_bytes, sha256, title, frontmatter_json, inline_fields_json, tags, links, tasks, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )
                .map_err(|e| VaultError::Store(format!("prepare cold insert failed: {e}")))?;

            let mut insert_field_stmt = tx
                .prepare(
                    "INSERT INTO note_fields (note_path, field_key, field_value, source)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(|e| VaultError::Store(format!("prepare cold field insert failed: {e}")))?;

            let mut insert_task_stmt = tx
                .prepare(
                    "INSERT INTO note_tasks (
                        note_path, line, status_char, completed, text,
                        due, scheduled, start_date, created_date, completion_date, cancelled_date,
                        priority, recurrence, tags, inline_fields_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                )
                .map_err(|e| VaultError::Store(format!("prepare cold task insert failed: {e}")))?;

            for batch in changed_md.chunks(4000) {
                let prepared = prepare_md_updates(batch, &self.known_notes)?;
                for upd in prepared {
                    if let PreparedMdUpdate::Full(full) = upd {
                        let row = full.row;
                        insert_stmt
                            .execute(params![
                                &row.path,
                                row.mtime_ns,
                                row.size_bytes as i64,
                                &row.sha256,
                                &row.title,
                                &row.frontmatter_json,
                                &row.inline_fields_json,
                                &row.tags,
                                &row.links,
                                &row.tasks,
                                &row.body,
                            ])
                            .map_err(|e| VaultError::Store(format!("cold insert failed: {e}")))?;
                        for (k, v, src) in &full.fields {
                            insert_field_stmt
                                .execute(params![&row.path, k, v, src])
                                .map_err(|e| {
                                    VaultError::Store(format!("cold field insert failed: {e}"))
                                })?;
                        }
                        for t in &full.tasks {
                            insert_task_row(&mut insert_task_stmt, t)?;
                        }
                        self.known_notes.insert(
                            row.path,
                            CachedFileMeta {
                                mtime_ns: row.mtime_ns,
                                size_bytes: row.size_bytes,
                                sha256: row.sha256,
                            },
                        );
                        stats.added_or_updated += 1;
                    }
                }
            }

            if !changed_canvases.is_empty() {
                let prepared_c = prepare_canvas_updates(changed_canvases, &self.known_canvases)?;
                let mut insert_canvas = tx
                    .prepare(
                        "INSERT OR REPLACE INTO canvases (path, mtime_ns, size_bytes, sha256, canvas_json)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare cold canvas failed: {e}")))?;
                for upd in prepared_c {
                    if let PreparedCanvasUpdate::Full {
                        path,
                        mtime_ns,
                        size_bytes,
                        sha256,
                        canvas_json,
                    } = upd
                    {
                        insert_canvas
                            .execute(params![
                                &path,
                                mtime_ns,
                                size_bytes as i64,
                                &sha256,
                                &canvas_json,
                            ])
                            .map_err(|e| {
                                VaultError::Store(format!("cold canvas insert failed: {e}"))
                            })?;
                        self.known_canvases.insert(
                            path,
                            CachedFileMeta {
                                mtime_ns,
                                size_bytes,
                                sha256,
                            },
                        );
                        stats.canvases_updated += 1;
                    }
                }
            }

            if !changed_bases.is_empty() {
                let prepared_b = prepare_base_updates(changed_bases, &self.known_bases)?;
                let mut insert_base = tx
                    .prepare(
                        "INSERT OR REPLACE INTO bases (path, mtime_ns, size_bytes, sha256, base_yaml)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare cold base failed: {e}")))?;
                for upd in prepared_b {
                    if let PreparedBaseUpdate::Full {
                        path,
                        mtime_ns,
                        size_bytes,
                        sha256,
                        base_yaml,
                    } = upd
                    {
                        insert_base
                            .execute(params![
                                &path,
                                mtime_ns,
                                size_bytes as i64,
                                &sha256,
                                &base_yaml,
                            ])
                            .map_err(|e| {
                                VaultError::Store(format!("cold base insert failed: {e}"))
                            })?;
                        self.known_bases.insert(
                            path,
                            CachedFileMeta {
                                mtime_ns,
                                size_bytes,
                                sha256,
                            },
                        );
                        stats.bases_updated += 1;
                    }
                }
            }
        }

        tx.execute_batch(
            "INSERT INTO notes_fts(notes_fts) VALUES('rebuild');
             CREATE INDEX IF NOT EXISTS idx_note_fields_path ON note_fields(note_path);
             CREATE INDEX IF NOT EXISTS idx_note_fields_kv ON note_fields(field_key, field_value);
             CREATE INDEX IF NOT EXISTS idx_note_tasks_path ON note_tasks(note_path);
             CREATE INDEX IF NOT EXISTS idx_note_tasks_due ON note_tasks(completed, due, priority);
             CREATE TRIGGER IF NOT EXISTS notes_ai AFTER INSERT ON notes BEGIN
                 INSERT INTO notes_fts(rowid, path, title, tags, body)
                 VALUES (new.id, new.path, new.title, new.tags, new.body);
             END;",
        )
        .map_err(|e| VaultError::Store(format!("FTS5 cold rebuild failed: {e}")))?;

        tx.commit()
            .map_err(|e| VaultError::Store(format!("cold commit failed: {e}")))?;
        Ok(())
    }

    /// Targeted sub-millisecond incremental refresh for a specific set of vault-relative paths
    /// (ideal for filesystem watcher events or immediately after a vault rename).
    pub fn refresh_paths(&mut self, rel_paths: &[String]) -> Result<RefreshStats, VaultError> {
        let mut stats = RefreshStats::default();
        let mut md_entries = Vec::new();
        let mut deleted_md = Vec::new();
        let mut canvas_entries = Vec::new();
        let mut deleted_canvases = Vec::new();
        let mut base_entries = Vec::new();
        let mut deleted_bases = Vec::new();

        for raw in rel_paths {
            let rel = normalize_vault_path(raw);
            if rel.is_empty() {
                continue;
            }
            let abs = self.vault_root.join(&rel);
            stats.scanned_files += 1;
            if is_markdown_path(&rel) {
                match fs::metadata(&abs) {
                    Ok(meta) if meta.is_file() => {
                        md_entries.push(DiskFileEntry {
                            abs_path: abs,
                            rel_path: rel,
                            mtime_ns: file_mtime_ns(&meta),
                            size_bytes: meta.len(),
                        });
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if self.known_notes.contains_key(&rel) {
                            deleted_md.push(rel);
                        }
                    }
                    Err(source) => {
                        return Err(VaultError::Io { path: abs, source });
                    }
                }
            } else if is_canvas_path(&rel) {
                match fs::metadata(&abs) {
                    Ok(meta) if meta.is_file() => {
                        canvas_entries.push(DiskFileEntry {
                            abs_path: abs,
                            rel_path: rel,
                            mtime_ns: file_mtime_ns(&meta),
                            size_bytes: meta.len(),
                        });
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if self.known_canvases.contains_key(&rel) {
                            deleted_canvases.push(rel);
                        }
                    }
                    Err(source) => {
                        return Err(VaultError::Io { path: abs, source });
                    }
                }
            } else if is_base_path(&rel) {
                match fs::metadata(&abs) {
                    Ok(meta) if meta.is_file() => {
                        base_entries.push(DiskFileEntry {
                            abs_path: abs,
                            rel_path: rel,
                            mtime_ns: file_mtime_ns(&meta),
                            size_bytes: meta.len(),
                        });
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if self.known_bases.contains_key(&rel) {
                            deleted_bases.push(rel);
                        }
                    }
                    Err(source) => {
                        return Err(VaultError::Io { path: abs, source });
                    }
                }
            }
        }

        let md_refs: Vec<&DiskFileEntry> = md_entries.iter().collect();
        let canvas_refs: Vec<&DiskFileEntry> = canvas_entries.iter().collect();
        let base_refs: Vec<&DiskFileEntry> = base_entries.iter().collect();
        let prepared_md = prepare_md_updates(&md_refs, &self.known_notes)?;
        let prepared_canvases = prepare_canvas_updates(&canvas_refs, &self.known_canvases)?;
        let prepared_bases = prepare_base_updates(&base_refs, &self.known_bases)?;

        self.apply_prepared_updates(
            prepared_md,
            deleted_md,
            prepared_canvases,
            deleted_canvases,
            prepared_bases,
            deleted_bases,
            &mut stats,
        )?;

        stats.changed_paths.sort();
        stats.deleted_paths.sort();
        stats.total_notes = self.known_notes.len();
        stats.total_canvases = self.known_canvases.len();
        stats.total_bases = self.known_bases.len();
        Ok(stats)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_prepared_updates(
        &mut self,
        prepared_md: Vec<PreparedMdUpdate>,
        deleted_md: Vec<String>,
        prepared_canvases: Vec<PreparedCanvasUpdate>,
        deleted_canvases: Vec<String>,
        prepared_bases: Vec<PreparedBaseUpdate>,
        deleted_bases: Vec<String>,
        stats: &mut RefreshStats,
    ) -> Result<(), VaultError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| VaultError::Store(format!("failed to begin transaction: {e}")))?;

        {
            if !prepared_md.is_empty() {
                let mut upsert_stmt = tx
                    .prepare_cached(
                        "INSERT INTO notes (path, mtime_ns, size_bytes, sha256, title, frontmatter_json, inline_fields_json, tags, links, tasks, body)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                         ON CONFLICT(path) DO UPDATE SET
                             mtime_ns = excluded.mtime_ns,
                             size_bytes = excluded.size_bytes,
                             sha256 = excluded.sha256,
                             title = excluded.title,
                             frontmatter_json = excluded.frontmatter_json,
                             inline_fields_json = excluded.inline_fields_json,
                             tags = excluded.tags,
                             links = excluded.links,
                             tasks = excluded.tasks,
                             body = excluded.body",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare upsert note failed: {e}")))?;

                let mut del_fields_stmt = tx
                    .prepare_cached("DELETE FROM note_fields WHERE note_path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete fields failed: {e}")))?;

                let mut ins_field_stmt = tx
                    .prepare_cached(
                        "INSERT INTO note_fields (note_path, field_key, field_value, source)
                         VALUES (?1, ?2, ?3, ?4)",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare insert field failed: {e}")))?;

                let mut del_tasks_stmt = tx
                    .prepare_cached("DELETE FROM note_tasks WHERE note_path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete tasks failed: {e}")))?;

                let mut ins_task_stmt = tx
                    .prepare_cached(
                        "INSERT INTO note_tasks (
                            note_path, line, status_char, completed, text,
                            due, scheduled, start_date, created_date, completion_date, cancelled_date,
                            priority, recurrence, tags, inline_fields_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare insert task failed: {e}")))?;

                let mut touch_stmt = tx
                    .prepare_cached(
                        "UPDATE notes SET mtime_ns = ?1, size_bytes = ?2 WHERE path = ?3",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare touch note failed: {e}")))?;

                for upd in prepared_md {
                    match upd {
                        PreparedMdUpdate::TouchOnly {
                            path,
                            mtime_ns,
                            size_bytes,
                            sha256,
                        } => {
                            touch_stmt
                                .execute(params![mtime_ns, size_bytes as i64, &path])
                                .map_err(|e| {
                                    VaultError::Store(format!("touch note failed: {e}"))
                                })?;
                            self.known_notes.insert(
                                path,
                                CachedFileMeta {
                                    mtime_ns,
                                    size_bytes,
                                    sha256,
                                },
                            );
                            stats.mtime_only_touched += 1;
                        }
                        PreparedMdUpdate::Full(full) => {
                            let row = full.row;
                            upsert_stmt
                                .execute(params![
                                    &row.path,
                                    row.mtime_ns,
                                    row.size_bytes as i64,
                                    &row.sha256,
                                    &row.title,
                                    &row.frontmatter_json,
                                    &row.inline_fields_json,
                                    &row.tags,
                                    &row.links,
                                    &row.tasks,
                                    &row.body,
                                ])
                                .map_err(|e| {
                                    VaultError::Store(format!("upsert note failed: {e}"))
                                })?;
                            del_fields_stmt.execute(params![&row.path]).map_err(|e| {
                                VaultError::Store(format!("delete note_fields failed: {e}"))
                            })?;
                            for (k, v, src) in &full.fields {
                                ins_field_stmt
                                    .execute(params![&row.path, k, v, src])
                                    .map_err(|e| {
                                        VaultError::Store(format!("insert note_fields failed: {e}"))
                                    })?;
                            }
                            del_tasks_stmt.execute(params![&row.path]).map_err(|e| {
                                VaultError::Store(format!("delete note_tasks failed: {e}"))
                            })?;
                            for t in &full.tasks {
                                insert_task_row(&mut ins_task_stmt, t)?;
                            }
                            stats.changed_paths.push(row.path.clone());
                            self.known_notes.insert(
                                row.path,
                                CachedFileMeta {
                                    mtime_ns: row.mtime_ns,
                                    size_bytes: row.size_bytes,
                                    sha256: row.sha256,
                                },
                            );
                            stats.added_or_updated += 1;
                        }
                    }
                }
            }

            if !deleted_md.is_empty() {
                let mut delete_stmt = tx
                    .prepare_cached("DELETE FROM notes WHERE path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete note failed: {e}")))?;
                let mut del_fields_stmt = tx
                    .prepare_cached("DELETE FROM note_fields WHERE note_path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete fields failed: {e}")))?;
                let mut del_tasks_stmt = tx
                    .prepare_cached("DELETE FROM note_tasks WHERE note_path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete tasks failed: {e}")))?;
                for path in deleted_md {
                    delete_stmt
                        .execute(params![&path])
                        .map_err(|e| VaultError::Store(format!("delete note failed: {e}")))?;
                    del_fields_stmt
                        .execute(params![&path])
                        .map_err(|e| VaultError::Store(format!("delete fields failed: {e}")))?;
                    del_tasks_stmt
                        .execute(params![&path])
                        .map_err(|e| VaultError::Store(format!("delete tasks failed: {e}")))?;
                    self.known_notes.remove(&path);
                    stats.deleted_paths.push(path);
                    stats.deleted += 1;
                }
            }

            if !prepared_canvases.is_empty() {
                let mut upsert_canvas = tx
                    .prepare_cached(
                        "INSERT INTO canvases (path, mtime_ns, size_bytes, sha256, canvas_json)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(path) DO UPDATE SET
                             mtime_ns = excluded.mtime_ns,
                             size_bytes = excluded.size_bytes,
                             sha256 = excluded.sha256,
                             canvas_json = excluded.canvas_json",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare upsert canvas failed: {e}")))?;

                let mut touch_canvas = tx
                    .prepare_cached(
                        "UPDATE canvases SET mtime_ns = ?1, size_bytes = ?2 WHERE path = ?3",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare touch canvas failed: {e}")))?;

                for upd in prepared_canvases {
                    match upd {
                        PreparedCanvasUpdate::TouchOnly {
                            path,
                            mtime_ns,
                            size_bytes,
                            sha256,
                        } => {
                            touch_canvas
                                .execute(params![mtime_ns, size_bytes as i64, &path])
                                .map_err(|e| {
                                    VaultError::Store(format!("touch canvas failed: {e}"))
                                })?;
                            self.known_canvases.insert(
                                path,
                                CachedFileMeta {
                                    mtime_ns,
                                    size_bytes,
                                    sha256,
                                },
                            );
                            stats.mtime_only_touched += 1;
                        }
                        PreparedCanvasUpdate::Full {
                            path,
                            mtime_ns,
                            size_bytes,
                            sha256,
                            canvas_json,
                        } => {
                            upsert_canvas
                                .execute(params![
                                    &path,
                                    mtime_ns,
                                    size_bytes as i64,
                                    &sha256,
                                    &canvas_json,
                                ])
                                .map_err(|e| {
                                    VaultError::Store(format!("upsert canvas failed: {e}"))
                                })?;
                            stats.changed_paths.push(path.clone());
                            self.known_canvases.insert(
                                path,
                                CachedFileMeta {
                                    mtime_ns,
                                    size_bytes,
                                    sha256,
                                },
                            );
                            stats.canvases_updated += 1;
                        }
                    }
                }
            }

            if !deleted_canvases.is_empty() {
                let mut delete_canvas = tx
                    .prepare_cached("DELETE FROM canvases WHERE path = ?1")
                    .map_err(|e| {
                    VaultError::Store(format!("prepare delete canvas failed: {e}"))
                })?;
                for path in deleted_canvases {
                    delete_canvas
                        .execute(params![&path])
                        .map_err(|e| VaultError::Store(format!("delete canvas failed: {e}")))?;
                    self.known_canvases.remove(&path);
                    stats.deleted_paths.push(path);
                    stats.canvases_deleted += 1;
                }
            }

            if !prepared_bases.is_empty() {
                let mut upsert_base = tx
                    .prepare_cached(
                        "INSERT INTO bases (path, mtime_ns, size_bytes, sha256, base_yaml)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(path) DO UPDATE SET
                             mtime_ns = excluded.mtime_ns,
                             size_bytes = excluded.size_bytes,
                             sha256 = excluded.sha256,
                             base_yaml = excluded.base_yaml",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare upsert base failed: {e}")))?;

                let mut touch_base = tx
                    .prepare_cached(
                        "UPDATE bases SET mtime_ns = ?1, size_bytes = ?2 WHERE path = ?3",
                    )
                    .map_err(|e| VaultError::Store(format!("prepare touch base failed: {e}")))?;

                for upd in prepared_bases {
                    match upd {
                        PreparedBaseUpdate::TouchOnly {
                            path,
                            mtime_ns,
                            size_bytes,
                            sha256,
                        } => {
                            touch_base
                                .execute(params![mtime_ns, size_bytes as i64, &path])
                                .map_err(|e| {
                                    VaultError::Store(format!("touch base failed: {e}"))
                                })?;
                            self.known_bases.insert(
                                path,
                                CachedFileMeta {
                                    mtime_ns,
                                    size_bytes,
                                    sha256,
                                },
                            );
                            stats.mtime_only_touched += 1;
                        }
                        PreparedBaseUpdate::Full {
                            path,
                            mtime_ns,
                            size_bytes,
                            sha256,
                            base_yaml,
                        } => {
                            upsert_base
                                .execute(params![
                                    &path,
                                    mtime_ns,
                                    size_bytes as i64,
                                    &sha256,
                                    &base_yaml,
                                ])
                                .map_err(|e| {
                                    VaultError::Store(format!("upsert base failed: {e}"))
                                })?;
                            stats.changed_paths.push(path.clone());
                            self.known_bases.insert(
                                path,
                                CachedFileMeta {
                                    mtime_ns,
                                    size_bytes,
                                    sha256,
                                },
                            );
                            stats.bases_updated += 1;
                        }
                    }
                }
            }

            if !deleted_bases.is_empty() {
                let mut delete_base = tx
                    .prepare_cached("DELETE FROM bases WHERE path = ?1")
                    .map_err(|e| VaultError::Store(format!("prepare delete base failed: {e}")))?;
                for path in deleted_bases {
                    delete_base
                        .execute(params![&path])
                        .map_err(|e| VaultError::Store(format!("delete base failed: {e}")))?;
                    self.known_bases.remove(&path);
                    stats.deleted_paths.push(path);
                    stats.bases_deleted += 1;
                }
            }
        }

        tx.commit()
            .map_err(|e| VaultError::Store(format!("failed to commit transaction: {e}")))?;
        Ok(())
    }

    /// Execute an instant BM25-ranked full-text search via SQLite FTS5.
    /// Automatically falls back to safe token quoting if the user enters non-FTS5 punctuation.
    pub fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<FtsSearchHit>, VaultError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        match self.run_fts_query(trimmed, limit) {
            Ok(hits) => Ok(hits),
            Err(_) => {
                let sanitized = sanitize_fts_query(trimmed);
                if sanitized.is_empty() {
                    return Ok(Vec::new());
                }
                self.run_fts_query(&sanitized, limit)
            }
        }
    }

    fn run_fts_query(&self, fts_expr: &str, limit: usize) -> Result<Vec<FtsSearchHit>, VaultError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT
                     n.path,
                     n.title,
                     bm25(notes_fts, 2.0, 5.0, 3.0, 1.0) AS rank_score,
                     snippet(notes_fts, 3, '<mark>', '</mark>', '…', 20) AS snip,
                     n.tags
                 FROM notes_fts
                 JOIN notes n ON n.id = notes_fts.rowid
                 WHERE notes_fts MATCH ?1
                 ORDER BY rank_score ASC, n.path ASC
                 LIMIT ?2",
            )
            .map_err(|e| VaultError::Store(format!("prepare FTS5 search failed: {e}")))?;

        let rows = stmt
            .query_map(params![fts_expr, limit as i64], |row| {
                let path: String = row.get(0)?;
                let title: String = row.get(1)?;
                let raw_bm25: f64 = row.get(2)?;
                let snippet: String = row.get(3)?;
                let tags_str: String = row.get(4)?;
                Ok((path, title, raw_bm25, snippet, tags_str))
            })
            .map_err(|e| VaultError::Store(format!("FTS5 search query failed: {e}")))?;

        let mut hits = Vec::new();
        for item in rows {
            let (path, title, raw_bm25, snippet, tags_str) =
                item.map_err(|e| VaultError::Store(format!("FTS5 row read failed: {e}")))?;
            let tags: Vec<String> = tags_str
                .split_whitespace()
                .filter(|t| !t.is_empty())
                .map(ToString::to_string)
                .collect();
            // SQLite FTS5 bm25() returns negative scores (more negative = better match).
            // Expose positive relevance magnitude for intuitive API consumers.
            let score = if raw_bm25.is_finite() {
                (-raw_bm25).max(0.0)
            } else {
                0.0
            };
            hits.push(FtsSearchHit {
                path,
                title,
                score,
                snippet,
                tags,
            });
        }

        Ok(hits)
    }

    /// Retrieve a single stored note row by vault-relative path.
    pub fn get_stored_note(&self, path: &str) -> Result<Option<StoredNoteRow>, VaultError> {
        let norm = normalize_vault_path(path);
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT path, mtime_ns, size_bytes, sha256, title, frontmatter_json, inline_fields_json, tags, links, tasks, body
                 FROM notes WHERE path = ?1",
            )
            .map_err(|e| VaultError::Store(format!("prepare get_stored_note failed: {e}")))?;

        stmt.query_row(params![norm], |row| {
            let size_i64: i64 = row.get(2)?;
            Ok(StoredNoteRow {
                path: row.get(0)?,
                mtime_ns: row.get(1)?,
                size_bytes: size_i64.max(0) as u64,
                sha256: row.get(3)?,
                title: row.get(4)?,
                frontmatter_json: row.get(5)?,
                inline_fields_json: row.get(6)?,
                tags: row.get(7)?,
                links: row.get(8)?,
                tasks: row.get(9)?,
                body: row.get(10)?,
            })
        })
        .optional()
        .map_err(|e| VaultError::Store(format!("get_stored_note failed: {e}")))
    }

    /// Query indexed frontmatter & inline `key:: value` fields directly from SQLite `note_fields`.
    pub fn query_fields(
        &self,
        key: Option<&str>,
        value: Option<&str>,
    ) -> Result<Vec<StoredFieldRow>, VaultError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT note_path, field_key, field_value, source
                 FROM note_fields
                 WHERE (?1 IS NULL OR lower(field_key) = lower(?1))
                   AND (?2 IS NULL OR field_value = ?2)
                 ORDER BY note_path ASC, field_key ASC, source ASC, field_value ASC",
            )
            .map_err(|e| VaultError::Store(format!("prepare query_fields failed: {e}")))?;

        let rows = stmt
            .query_map(params![key, value], |row| {
                Ok(StoredFieldRow {
                    note_path: row.get(0)?,
                    field_key: row.get(1)?,
                    field_value: row.get(2)?,
                    source: row.get(3)?,
                })
            })
            .map_err(|e| VaultError::Store(format!("query_fields failed: {e}")))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| VaultError::Store(format!("field row decode failed: {e}")))?);
        }
        Ok(out)
    }

    /// Query indexed Obsidian Tasks (including emoji due/priority/recurrence metadata) directly from SQLite `note_tasks`.
    pub fn query_tasks(
        &self,
        completed: Option<bool>,
        priority: Option<&str>,
        max_due: Option<&str>,
    ) -> Result<Vec<StoredTaskRow>, VaultError> {
        let completed_int = completed.map(|b| if b { 1i64 } else { 0i64 });
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT note_path, line, status_char, completed, text,
                        due, scheduled, start_date, created_date, completion_date, cancelled_date,
                        priority, recurrence, tags, inline_fields_json
                 FROM note_tasks
                 WHERE (?1 IS NULL OR completed = ?1)
                   AND (?2 IS NULL OR lower(priority) = lower(?2))
                   AND (?3 IS NULL OR (due IS NOT NULL AND due <= ?3))
                 ORDER BY COALESCE(due, '9999-99-99') ASC, note_path ASC, line ASC",
            )
            .map_err(|e| VaultError::Store(format!("prepare query_tasks failed: {e}")))?;

        let rows = stmt
            .query_map(params![completed_int, priority, max_due], |row| {
                let line_i64: i64 = row.get(1)?;
                let comp_i64: i64 = row.get(3)?;
                let tags_str: String = row.get(13)?;
                Ok(StoredTaskRow {
                    note_path: row.get(0)?,
                    line: line_i64.max(0) as usize,
                    status_char: row.get(2)?,
                    completed: comp_i64 != 0,
                    text: row.get(4)?,
                    due: row.get(5)?,
                    scheduled: row.get(6)?,
                    start_date: row.get(7)?,
                    created_date: row.get(8)?,
                    completion_date: row.get(9)?,
                    cancelled_date: row.get(10)?,
                    priority: row.get(11)?,
                    recurrence: row.get(12)?,
                    tags: tags_str
                        .split_whitespace()
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect(),
                    inline_fields_json: row.get(14)?,
                })
            })
            .map_err(|e| VaultError::Store(format!("query_tasks failed: {e}")))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| VaultError::Store(format!("task row decode failed: {e}")))?);
        }
        Ok(out)
    }

    /// Execute a Dataview DQL query against the SQLite-backed vault index.
    pub fn execute_dataview(&self, query: &str) -> Result<DataviewResult, VaultError> {
        let idx = self.load_vault_index()?;
        idx.query_dataview(query)
    }

    /// Retrieve raw YAML content of a `.base` file stored in SQLite `bases`.
    pub fn get_stored_base(&self, path: &str) -> Result<Option<String>, VaultError> {
        let norm = normalize_vault_path(path);
        let mut stmt = self
            .conn
            .prepare_cached("SELECT base_yaml FROM bases WHERE path = ?1")
            .map_err(|e| VaultError::Store(format!("prepare get_stored_base failed: {e}")))?;
        stmt.query_row(params![norm], |row| row.get::<_, String>(0))
            .optional()
            .map_err(|e| VaultError::Store(format!("get_stored_base failed: {e}")))
    }

    /// Evaluate an Obsidian `.base` view over the SQLite-backed frontmatter, inline-field, and graph index.
    pub fn evaluate_base(
        &self,
        base_path: &str,
        view_name: Option<&str>,
    ) -> Result<BaseViewResult, VaultError> {
        let norm = normalize_vault_path(base_path);
        let yaml = self
            .get_stored_base(&norm)?
            .or_else(|| {
                let with_ext = format!("{norm}.base");
                self.get_stored_base(&with_ext).ok().flatten()
            })
            .ok_or_else(|| VaultError::BaseEval(format!("base file not found in store: {norm}")))?;
        let idx = self.load_vault_index()?;
        evaluate_base_yaml(&norm, &yaml, view_name, &idx.notes, &idx.graph)
    }

    /// Verify FTS5 internal index consistency (used in tests and diagnostics).
    pub fn verify_fts_integrity(&self) -> Result<(), VaultError> {
        self.conn
            .execute(
                "INSERT INTO notes_fts(notes_fts) VALUES('integrity-check')",
                [],
            )
            .map_err(|e| VaultError::Store(format!("FTS5 integrity check failed: {e}")))?;
        Ok(())
    }

    /// Build a full `VaultIndex` directly from the cached SQLite rows (parallel parsing + attachments).
    pub fn load_vault_index(&self) -> Result<VaultIndex, VaultError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, mtime_ns, body FROM notes ORDER BY path ASC")
            .map_err(|e| VaultError::Store(format!("prepare load notes failed: {e}")))?;

        let mut raw_notes: Vec<(String, i64, String)> = Vec::with_capacity(self.known_notes.len());
        let rows = stmt
            .query_map([], |row| {
                let p: String = row.get(0)?;
                let mtime_ns: i64 = row.get(1)?;
                let b: String = row.get(2)?;
                Ok((p, mtime_ns, b))
            })
            .map_err(|e| VaultError::Store(format!("query notes failed: {e}")))?;

        for row in rows {
            raw_notes.push(row.map_err(|e| VaultError::Store(format!("row decode failed: {e}")))?);
        }

        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(16);

        let parsed_notes: Vec<Note> = if raw_notes.len() < 128 || worker_count <= 1 {
            raw_notes
                .into_iter()
                .map(|(p, mtime_ns, b)| {
                    let mut n = parse_note_owned(&p, b);
                    n.mtime_ns = mtime_ns;
                    n
                })
                .collect()
        } else {
            let chunk_size = raw_notes.len().div_ceil(worker_count);
            let mut slices: Vec<Vec<(String, i64, String)>> = Vec::with_capacity(worker_count);
            let mut iter = raw_notes.into_iter();
            loop {
                let chunk: Vec<(String, i64, String)> = iter.by_ref().take(chunk_size).collect();
                if chunk.is_empty() {
                    break;
                }
                slices.push(chunk);
            }
            let mut all = Vec::with_capacity(self.known_notes.len());
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in slices {
                    handles.push(scope.spawn(move || -> Vec<Note> {
                        chunk
                            .into_iter()
                            .map(|(p, mtime_ns, b)| {
                                let mut n = parse_note_owned(&p, b);
                                n.mtime_ns = mtime_ns;
                                n
                            })
                            .collect()
                    }));
                }
                for handle in handles {
                    if let Ok(part) = handle.join() {
                        all.extend(part);
                    }
                }
            });
            all
        };

        let mut canvases: BTreeMap<String, CanvasDocument> = BTreeMap::new();
        let mut attachments: BTreeSet<String> = BTreeSet::new();
        let mut cstmt = self
            .conn
            .prepare("SELECT path, canvas_json FROM canvases ORDER BY path ASC")
            .map_err(|e| VaultError::Store(format!("prepare load canvases failed: {e}")))?;
        let crows = cstmt
            .query_map([], |row| {
                let p: String = row.get(0)?;
                let j: String = row.get(1)?;
                Ok((p, j))
            })
            .map_err(|e| VaultError::Store(format!("query canvases failed: {e}")))?;
        for row in crows {
            let (p, j) = row.map_err(|e| VaultError::Store(format!("canvas row failed: {e}")))?;
            attachments.insert(p.clone());
            if let Ok(doc) = parse_canvas(&p, &j) {
                canvases.insert(doc.path.clone(), doc);
            }
        }

        let mut bases: BTreeMap<String, BaseDocument> = BTreeMap::new();
        let mut bstmt = self
            .conn
            .prepare("SELECT path, base_yaml FROM bases ORDER BY path ASC")
            .map_err(|e| VaultError::Store(format!("prepare load bases failed: {e}")))?;
        let brows = bstmt
            .query_map([], |row| {
                let p: String = row.get(0)?;
                let y: String = row.get(1)?;
                Ok((p, y))
            })
            .map_err(|e| VaultError::Store(format!("query bases failed: {e}")))?;
        for row in brows {
            let (p, y) = row.map_err(|e| VaultError::Store(format!("base row failed: {e}")))?;
            attachments.insert(p.clone());
            if let Ok(doc) = parse_base(&p, &y) {
                bases.insert(doc.path.clone(), doc);
            }
        }

        // Also scan attachment filenames (non-md, non-canvas, non-base) lightly so image embeds resolve
        collect_attachments_only(&self.vault_root, &self.vault_root, &mut attachments)?;

        Ok(build_vault_index_from_vec(
            parsed_notes,
            canvases,
            bases,
            &attachments,
        ))
    }

    /// Synchronize flashcards parsed from all stored Markdown notes into the persistent SQLite WAL
    /// `flashcard_reviews` table. Preserves existing SM-2 review schedules for unchanged cards,
    /// inserts newly discovered cards due on `today` (`YYYY-MM-DD`), and prunes deleted cards.
    pub fn sync_flashcards(&mut self, today: &str) -> Result<FlashcardSyncStats, VaultError> {
        let initial_state = Sm2State::new(today)?;
        let mut parsed_cards = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT path, tags, body FROM notes ORDER BY path ASC")
                .map_err(|e| VaultError::Store(format!("prepare flashcard scan failed: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    let path: String = row.get(0)?;
                    let tags_str: String = row.get(1)?;
                    let body: String = row.get(2)?;
                    Ok((path, tags_str, body))
                })
                .map_err(|e| {
                    VaultError::Store(format!("query notes for flashcards failed: {e}"))
                })?;

            for item in rows {
                let (path, tags_str, body) =
                    item.map_err(|e| VaultError::Store(format!("decode note row failed: {e}")))?;
                let tags: Vec<String> = tags_str
                    .split_whitespace()
                    .map(ToString::to_string)
                    .collect();
                parsed_cards.extend(parse_flashcards_from_markdown(&path, &body, &tags));
            }
        }

        // Deduplicate by card_id deterministically (first occurrence wins)
        let mut by_id: BTreeMap<String, crate::flashcards::Flashcard> = BTreeMap::new();
        for card in parsed_cards {
            by_id.entry(card.card_id.clone()).or_insert(card);
        }

        let mut existing_ids: BTreeSet<String> = BTreeSet::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT card_id FROM flashcard_reviews")
                .map_err(|e| VaultError::Store(format!("load existing flashcards failed: {e}")))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| VaultError::Store(format!("query existing flashcards failed: {e}")))?;
            for r in rows {
                existing_ids.insert(
                    r.map_err(|e| VaultError::Store(format!("decode card_id failed: {e}")))?,
                );
            }
        }

        let mut added = 0usize;
        let mut updated = 0usize;
        let mut pruned = 0usize;
        let mut decks: BTreeSet<String> = BTreeSet::new();

        let tx = self
            .conn
            .transaction()
            .map_err(|e| VaultError::Store(format!("begin flashcard sync tx failed: {e}")))?;
        {
            let mut insert_stmt = tx
                .prepare_cached(
                    "INSERT INTO flashcard_reviews
                     (card_id, note_path, deck, front, back, direction, repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 0)",
                )
                .map_err(|e| VaultError::Store(format!("prepare insert flashcard failed: {e}")))?;
            let mut update_stmt = tx
                .prepare_cached(
                    "UPDATE flashcard_reviews
                     SET note_path = ?2, deck = ?3, front = ?4, back = ?5, direction = ?6
                     WHERE card_id = ?1",
                )
                .map_err(|e| VaultError::Store(format!("prepare update flashcard failed: {e}")))?;
            let mut delete_stmt = tx
                .prepare_cached("DELETE FROM flashcard_reviews WHERE card_id = ?1")
                .map_err(|e| VaultError::Store(format!("prepare delete flashcard failed: {e}")))?;

            for (card_id, card) in &by_id {
                decks.insert(card.deck.clone());
                if existing_ids.contains(card_id) {
                    update_stmt
                        .execute(params![
                            card_id,
                            &card.note_path,
                            &card.deck,
                            &card.front,
                            &card.back,
                            card.direction.as_str(),
                        ])
                        .map_err(|e| VaultError::Store(format!("update flashcard failed: {e}")))?;
                    updated += 1;
                } else {
                    insert_stmt
                        .execute(params![
                            card_id,
                            &card.note_path,
                            &card.deck,
                            &card.front,
                            &card.back,
                            card.direction.as_str(),
                            i64::from(initial_state.repetitions),
                            i64::from(initial_state.interval_days),
                            initial_state.ease_factor,
                            &initial_state.due_date,
                        ])
                        .map_err(|e| VaultError::Store(format!("insert flashcard failed: {e}")))?;
                    added += 1;
                }
            }

            for old_id in &existing_ids {
                if !by_id.contains_key(old_id) {
                    delete_stmt
                        .execute(params![old_id])
                        .map_err(|e| VaultError::Store(format!("prune flashcard failed: {e}")))?;
                    pruned += 1;
                }
            }
        }
        tx.commit()
            .map_err(|e| VaultError::Store(format!("commit flashcard sync tx failed: {e}")))?;

        Ok(FlashcardSyncStats {
            total_cards: by_id.len(),
            added,
            updated,
            pruned,
            decks: decks.into_iter().collect(),
        })
    }

    /// Return all flashcards due on or before `as_of_date` (`YYYY-MM-DD`), optionally filtered by
    /// deck name, ordered deterministically by `(due_date ASC, note_path ASC, card_id ASC)`.
    pub fn due_flashcards(
        &self,
        as_of_date: &str,
        deck: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FlashcardRecord>, VaultError> {
        let (y, m, d) = parse_iso_date(as_of_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
        let canonical = format!("{y:04}-{m:02}-{d:02}");
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut records = Vec::new();
        if let Some(deck_filter) = deck {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, deck, front, back, direction,
                            repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses
                     FROM flashcard_reviews
                     WHERE due_date <= ?1 AND deck = ?2
                     ORDER BY due_date ASC, note_path ASC, card_id ASC
                     LIMIT ?3",
                )
                .map_err(|e| VaultError::Store(format!("prepare due_flashcards failed: {e}")))?;
            let rows = stmt
                .query_map(
                    params![&canonical, deck_filter, limit as i64],
                    decode_flashcard_row,
                )
                .map_err(|e| VaultError::Store(format!("query due_flashcards failed: {e}")))?;
            for r in rows {
                records.push(
                    r.map_err(|e| VaultError::Store(format!("decode flashcard failed: {e}")))?,
                );
            }
        } else {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, deck, front, back, direction,
                            repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses
                     FROM flashcard_reviews
                     WHERE due_date <= ?1
                     ORDER BY due_date ASC, note_path ASC, card_id ASC
                     LIMIT ?2",
                )
                .map_err(|e| VaultError::Store(format!("prepare due_flashcards failed: {e}")))?;
            let rows = stmt
                .query_map(params![&canonical, limit as i64], decode_flashcard_row)
                .map_err(|e| VaultError::Store(format!("query due_flashcards failed: {e}")))?;
            for r in rows {
                records.push(
                    r.map_err(|e| VaultError::Store(format!("decode flashcard failed: {e}")))?,
                );
            }
        }
        Ok(records)
    }

    /// Record an SM-2 review (`quality` in `0..=5`) for `card_id` on `review_date` (`YYYY-MM-DD`)
    /// and persist the updated `ease_factor`, `interval_days`, `repetitions`, `lapses`, and
    /// `due_date` atomically in SQLite WAL.
    pub fn review_flashcard(
        &mut self,
        card_id: &str,
        quality: u8,
        review_date: &str,
    ) -> Result<FlashcardRecord, VaultError> {
        let mut current: FlashcardRecord = self
            .conn
            .query_row(
                "SELECT card_id, note_path, deck, front, back, direction,
                        repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses
                 FROM flashcard_reviews
                 WHERE card_id = ?1",
                params![card_id],
                decode_flashcard_row,
            )
            .optional()
            .map_err(|e| VaultError::Store(format!("lookup flashcard failed: {e}")))?
            .ok_or_else(|| VaultError::Flashcard(format!("flashcard not found: '{card_id}'")))?;

        let next_state = current.state.apply_review(quality, review_date)?;
        self.conn
            .execute(
                "UPDATE flashcard_reviews
                 SET repetitions = ?2,
                     interval_days = ?3,
                     ease_factor = ?4,
                     due_date = ?5,
                     last_reviewed = ?6,
                     lapses = ?7
                 WHERE card_id = ?1",
                params![
                    card_id,
                    i64::from(next_state.repetitions),
                    i64::from(next_state.interval_days),
                    next_state.ease_factor,
                    &next_state.due_date,
                    next_state.last_reviewed.as_deref(),
                    i64::from(next_state.lapses),
                ],
            )
            .map_err(|e| VaultError::Store(format!("persist SM-2 review failed: {e}")))?;

        current.state = next_state;
        Ok(current)
    }

    /// List all persisted flashcards, optionally filtered by deck name.
    pub fn list_flashcards(&self, deck: Option<&str>) -> Result<Vec<FlashcardRecord>, VaultError> {
        let mut records = Vec::new();
        if let Some(deck_filter) = deck {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, deck, front, back, direction,
                            repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses
                     FROM flashcard_reviews
                     WHERE deck = ?1
                     ORDER BY note_path ASC, card_id ASC",
                )
                .map_err(|e| VaultError::Store(format!("prepare list_flashcards failed: {e}")))?;
            let rows = stmt
                .query_map(params![deck_filter], decode_flashcard_row)
                .map_err(|e| VaultError::Store(format!("query list_flashcards failed: {e}")))?;
            for r in rows {
                records.push(
                    r.map_err(|e| VaultError::Store(format!("decode flashcard failed: {e}")))?,
                );
            }
        } else {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, deck, front, back, direction,
                            repetitions, interval_days, ease_factor, due_date, last_reviewed, lapses
                     FROM flashcard_reviews
                     ORDER BY note_path ASC, card_id ASC",
                )
                .map_err(|e| VaultError::Store(format!("prepare list_flashcards failed: {e}")))?;
            let rows = stmt
                .query_map([], decode_flashcard_row)
                .map_err(|e| VaultError::Store(format!("query list_flashcards failed: {e}")))?;
            for r in rows {
                records.push(
                    r.map_err(|e| VaultError::Store(format!("decode flashcard failed: {e}")))?,
                );
            }
        }
        Ok(records)
    }

    /// Compute aggregate SM-2 deck statistics as of `as_of_date` (`YYYY-MM-DD`).
    pub fn flashcard_stats(&self, as_of_date: &str) -> Result<FlashcardDeckStats, VaultError> {
        let (y, m, d) = parse_iso_date(as_of_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
        let canonical = format!("{y:04}-{m:02}-{d:02}");
        let all = self.list_flashcards(None)?;
        let mut due_cards = 0usize;
        let mut new_cards = 0usize;
        let mut mature_cards = 0usize;
        let mut ef_sum = 0.0f64;
        let mut per_deck_due: BTreeMap<String, usize> = BTreeMap::new();

        for rec in &all {
            ef_sum += rec.state.ease_factor;
            if rec.state.repetitions == 0 && rec.state.last_reviewed.is_none() {
                new_cards += 1;
            }
            if rec.state.interval_days >= 21 {
                mature_cards += 1;
            }
            if rec.state.due_date <= canonical {
                due_cards += 1;
                *per_deck_due.entry(rec.deck.clone()).or_insert(0) += 1;
            }
        }
        let avg_ef = if all.is_empty() {
            0.0
        } else {
            ((ef_sum / all.len() as f64) * 10_000.0).round() / 10_000.0
        };

        Ok(FlashcardDeckStats {
            as_of_date: canonical,
            total_cards: all.len(),
            due_cards,
            new_cards,
            mature_cards,
            average_ease_factor: avg_ef,
            per_deck_due,
        })
    }

    /// Synchronize `#flashcards`-scoped cards from all stored Markdown notes into the persistent
    /// SQLite WAL `fsrs_flashcards` table. Preserves existing FSRS-4.5 scheduling state (`stability`,
    /// `difficulty`, `reps`, `lapses`, `due_date`, `phase`) for unchanged `card_id` entries,
    /// updates source `note_path`/`line`/`deck`, inserts newly discovered cards due on `today`, and
    /// prunes removed cards.
    pub fn sync_fsrs_flashcards(&mut self, today: &str) -> Result<FlashcardSyncStats, VaultError> {
        let initial_state = FsrsState::new(today)?;
        let mut parsed_cards = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT path, tags, body FROM notes ORDER BY path ASC")
                .map_err(|e| {
                    VaultError::Store(format!("prepare FSRS flashcard scan failed: {e}"))
                })?;
            let rows = stmt
                .query_map([], |row| {
                    let path: String = row.get(0)?;
                    let tags_str: String = row.get(1)?;
                    let body: String = row.get(2)?;
                    Ok((path, tags_str, body))
                })
                .map_err(|e| {
                    VaultError::Store(format!("query notes for FSRS flashcards failed: {e}"))
                })?;

            for item in rows {
                let (path, tags_str, body) =
                    item.map_err(|e| VaultError::Store(format!("decode note row failed: {e}")))?;
                let tags: Vec<String> = tags_str
                    .split_whitespace()
                    .map(ToString::to_string)
                    .collect();
                parsed_cards.extend(parse_fsrs_flashcards_from_markdown(&path, &body, &tags));
            }
        }

        let mut by_id: BTreeMap<String, crate::flashcards::Flashcard> = BTreeMap::new();
        for card in parsed_cards {
            by_id.entry(card.card_id.clone()).or_insert(card);
        }

        let mut existing_ids: BTreeSet<String> = BTreeSet::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT card_id FROM fsrs_flashcards")
                .map_err(|e| {
                    VaultError::Store(format!("load existing FSRS flashcards failed: {e}"))
                })?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| {
                    VaultError::Store(format!("query existing FSRS flashcards failed: {e}"))
                })?;
            for r in rows {
                existing_ids.insert(
                    r.map_err(|e| VaultError::Store(format!("decode FSRS card_id failed: {e}")))?,
                );
            }
        }

        let mut added = 0usize;
        let mut updated = 0usize;
        let mut pruned = 0usize;
        let mut decks: BTreeSet<String> = BTreeSet::new();

        let tx = self
            .conn
            .transaction()
            .map_err(|e| VaultError::Store(format!("begin FSRS sync tx failed: {e}")))?;
        {
            let mut insert_stmt = tx
                .prepare_cached(
                    "INSERT INTO fsrs_flashcards
                     (card_id, note_path, line, deck, front, back, direction, kind,
                      phase, stability, difficulty, elapsed_days, scheduled_days,
                      reps, lapses, due_date, last_reviewed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, 0, 0, 0, ?12, NULL)",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare insert FSRS flashcard failed: {e}"))
                })?;
            let mut update_stmt = tx
                .prepare_cached(
                    "UPDATE fsrs_flashcards
                     SET note_path = ?2, line = ?3, deck = ?4, front = ?5, back = ?6,
                         direction = ?7, kind = ?8
                     WHERE card_id = ?1",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare update FSRS flashcard failed: {e}"))
                })?;
            let mut delete_stmt = tx
                .prepare_cached("DELETE FROM fsrs_flashcards WHERE card_id = ?1")
                .map_err(|e| {
                    VaultError::Store(format!("prepare delete FSRS flashcard failed: {e}"))
                })?;

            for (card_id, card) in &by_id {
                decks.insert(card.deck.clone());
                if existing_ids.contains(card_id) {
                    update_stmt
                        .execute(params![
                            card_id,
                            &card.note_path,
                            card.line as i64,
                            &card.deck,
                            &card.front,
                            &card.back,
                            card.direction.as_str(),
                            card.kind.as_str(),
                        ])
                        .map_err(|e| {
                            VaultError::Store(format!("update FSRS flashcard failed: {e}"))
                        })?;
                    updated += 1;
                } else {
                    insert_stmt
                        .execute(params![
                            card_id,
                            &card.note_path,
                            card.line as i64,
                            &card.deck,
                            &card.front,
                            &card.back,
                            card.direction.as_str(),
                            card.kind.as_str(),
                            initial_state.phase.as_str(),
                            initial_state.stability,
                            initial_state.difficulty,
                            &initial_state.due_date,
                        ])
                        .map_err(|e| {
                            VaultError::Store(format!("insert FSRS flashcard failed: {e}"))
                        })?;
                    added += 1;
                }
            }

            for old_id in &existing_ids {
                if !by_id.contains_key(old_id) {
                    delete_stmt.execute(params![old_id]).map_err(|e| {
                        VaultError::Store(format!("prune FSRS flashcard failed: {e}"))
                    })?;
                    pruned += 1;
                }
            }
        }
        tx.commit()
            .map_err(|e| VaultError::Store(format!("commit FSRS sync tx failed: {e}")))?;

        Ok(FlashcardSyncStats {
            total_cards: by_id.len(),
            added,
            updated,
            pruned,
            decks: decks.into_iter().collect(),
        })
    }

    /// Return all FSRS-4.5 flashcards due on or before `as_of_date` (`YYYY-MM-DD`), optionally
    /// filtered by deck name, ordered deterministically by `(due_date ASC, note_path ASC, line ASC, card_id ASC)`.
    pub fn due_fsrs_flashcards(
        &self,
        as_of_date: &str,
        deck: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FsrsCardRecord>, VaultError> {
        let (y, m, d) = parse_iso_date(as_of_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
        let canonical = format!("{y:04}-{m:02}-{d:02}");
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut records = Vec::new();
        if let Some(deck_filter) = deck {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, line, deck, front, back, direction, kind,
                            phase, stability, difficulty, elapsed_days, scheduled_days,
                            reps, lapses, due_date, last_reviewed
                     FROM fsrs_flashcards
                     WHERE due_date <= ?1 AND deck = ?2
                     ORDER BY due_date ASC, note_path ASC, line ASC, card_id ASC
                     LIMIT ?3",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare due_fsrs_flashcards failed: {e}"))
                })?;
            let rows = stmt
                .query_map(
                    params![&canonical, deck_filter, limit as i64],
                    decode_fsrs_flashcard_row,
                )
                .map_err(|e| VaultError::Store(format!("query due_fsrs_flashcards failed: {e}")))?;
            for r in rows {
                let mut rec =
                    r.map_err(|e| VaultError::Store(format!("decode FSRS flashcard failed: {e}")))?;
                rec.retrievability = Some(rec.state.retrievability_on(&canonical)?);
                records.push(rec);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, line, deck, front, back, direction, kind,
                            phase, stability, difficulty, elapsed_days, scheduled_days,
                            reps, lapses, due_date, last_reviewed
                     FROM fsrs_flashcards
                     WHERE due_date <= ?1
                     ORDER BY due_date ASC, note_path ASC, line ASC, card_id ASC
                     LIMIT ?2",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare due_fsrs_flashcards failed: {e}"))
                })?;
            let rows = stmt
                .query_map(params![&canonical, limit as i64], decode_fsrs_flashcard_row)
                .map_err(|e| VaultError::Store(format!("query due_fsrs_flashcards failed: {e}")))?;
            for r in rows {
                let mut rec =
                    r.map_err(|e| VaultError::Store(format!("decode FSRS flashcard failed: {e}")))?;
                rec.retrievability = Some(rec.state.retrievability_on(&canonical)?);
                records.push(rec);
            }
        }
        Ok(records)
    }

    /// Record an FSRS-4.5 rating (`Again`, `Hard`, `Good`, or `Easy`) for `card_id` on
    /// `review_date` (`YYYY-MM-DD`), persisting updated stability/difficulty/due_date and an
    /// immutable `fsrs_review_log` audit entry atomically in SQLite WAL.
    pub fn rate_fsrs_flashcard(
        &mut self,
        card_id: &str,
        rating: FsrsRating,
        review_date: &str,
        params: &FsrsParameters,
    ) -> Result<(FsrsCardRecord, FsrsReviewLogEntry), VaultError> {
        let mut current: FsrsCardRecord = self
            .conn
            .query_row(
                "SELECT card_id, note_path, line, deck, front, back, direction, kind,
                        phase, stability, difficulty, elapsed_days, scheduled_days,
                        reps, lapses, due_date, last_reviewed
                 FROM fsrs_flashcards
                 WHERE card_id = ?1",
                params![card_id],
                decode_fsrs_flashcard_row,
            )
            .optional()
            .map_err(|e| VaultError::Store(format!("lookup FSRS flashcard failed: {e}")))?
            .ok_or_else(|| {
                VaultError::Flashcard(format!("FSRS flashcard not found: '{card_id}'"))
            })?;

        let (next_state, mut log) = current.state.apply_review(rating, review_date, params)?;
        log.card_id = card_id.to_string();

        let tx = self
            .conn
            .transaction()
            .map_err(|e| VaultError::Store(format!("begin FSRS rate tx failed: {e}")))?;
        tx.execute(
            "UPDATE fsrs_flashcards
             SET phase = ?2,
                 stability = ?3,
                 difficulty = ?4,
                 elapsed_days = ?5,
                 scheduled_days = ?6,
                 reps = ?7,
                 lapses = ?8,
                 due_date = ?9,
                 last_reviewed = ?10
             WHERE card_id = ?1",
            params![
                card_id,
                next_state.phase.as_str(),
                next_state.stability,
                next_state.difficulty,
                i64::from(next_state.elapsed_days),
                i64::from(next_state.scheduled_days),
                i64::from(next_state.reps),
                i64::from(next_state.lapses),
                &next_state.due_date,
                next_state.last_reviewed.as_deref(),
            ],
        )
        .map_err(|e| VaultError::Store(format!("persist FSRS state failed: {e}")))?;
        tx.execute(
            "INSERT INTO fsrs_review_log
             (card_id, rating, review_date, elapsed_days, prev_stability, new_stability,
              prev_difficulty, new_difficulty, retrievability, scheduled_days)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                &log.card_id,
                log.rating.as_str(),
                &log.review_date,
                i64::from(log.elapsed_days),
                log.prev_stability,
                log.new_stability,
                log.prev_difficulty,
                log.new_difficulty,
                log.retrievability,
                i64::from(log.scheduled_days),
            ],
        )
        .map_err(|e| VaultError::Store(format!("append FSRS review log failed: {e}")))?;
        tx.commit()
            .map_err(|e| VaultError::Store(format!("commit FSRS rate tx failed: {e}")))?;

        current.state = next_state;
        current.retrievability = Some(1.0);
        Ok((current, log))
    }

    /// List all persisted FSRS-4.5 flashcards, optionally filtered by deck name and enriched with
    /// retrievability as of `as_of_date`.
    pub fn list_fsrs_flashcards(
        &self,
        deck: Option<&str>,
        as_of_date: Option<&str>,
    ) -> Result<Vec<FsrsCardRecord>, VaultError> {
        let canonical_date = match as_of_date {
            Some(raw) => {
                let (y, m, d) = parse_iso_date(raw)
                    .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
                Some(format!("{y:04}-{m:02}-{d:02}"))
            }
            None => None,
        };

        let mut records = Vec::new();
        if let Some(deck_filter) = deck {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, line, deck, front, back, direction, kind,
                            phase, stability, difficulty, elapsed_days, scheduled_days,
                            reps, lapses, due_date, last_reviewed
                     FROM fsrs_flashcards
                     WHERE deck = ?1
                     ORDER BY note_path ASC, line ASC, card_id ASC",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare list_fsrs_flashcards failed: {e}"))
                })?;
            let rows = stmt
                .query_map(params![deck_filter], decode_fsrs_flashcard_row)
                .map_err(|e| {
                    VaultError::Store(format!("query list_fsrs_flashcards failed: {e}"))
                })?;
            for r in rows {
                let mut rec =
                    r.map_err(|e| VaultError::Store(format!("decode FSRS flashcard failed: {e}")))?;
                if let Some(dt) = canonical_date.as_deref() {
                    rec.retrievability = Some(rec.state.retrievability_on(dt)?);
                }
                records.push(rec);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT card_id, note_path, line, deck, front, back, direction, kind,
                            phase, stability, difficulty, elapsed_days, scheduled_days,
                            reps, lapses, due_date, last_reviewed
                     FROM fsrs_flashcards
                     ORDER BY note_path ASC, line ASC, card_id ASC",
                )
                .map_err(|e| {
                    VaultError::Store(format!("prepare list_fsrs_flashcards failed: {e}"))
                })?;
            let rows = stmt.query_map([], decode_fsrs_flashcard_row).map_err(|e| {
                VaultError::Store(format!("query list_fsrs_flashcards failed: {e}"))
            })?;
            for r in rows {
                let mut rec =
                    r.map_err(|e| VaultError::Store(format!("decode FSRS flashcard failed: {e}")))?;
                if let Some(dt) = canonical_date.as_deref() {
                    rec.retrievability = Some(rec.state.retrievability_on(dt)?);
                }
                records.push(rec);
            }
        }
        Ok(records)
    }

    /// Retrieve the chronological FSRS-4.5 review history for a card.
    pub fn fsrs_review_history(
        &self,
        card_id: &str,
    ) -> Result<Vec<FsrsReviewLogEntry>, VaultError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT card_id, rating, review_date, elapsed_days, prev_stability, new_stability,
                        prev_difficulty, new_difficulty, retrievability, scheduled_days
                 FROM fsrs_review_log
                 WHERE card_id = ?1
                 ORDER BY id ASC",
            )
            .map_err(|e| VaultError::Store(format!("prepare fsrs_review_history failed: {e}")))?;
        let rows = stmt
            .query_map(params![card_id], |row| {
                let cid: String = row.get(0)?;
                let rating_str: String = row.get(1)?;
                let review_date: String = row.get(2)?;
                let elapsed_days: i64 = row.get(3)?;
                let prev_stability: f64 = row.get(4)?;
                let new_stability: f64 = row.get(5)?;
                let prev_difficulty: f64 = row.get(6)?;
                let new_difficulty: f64 = row.get(7)?;
                let retrievability: f64 = row.get(8)?;
                let scheduled_days: i64 = row.get(9)?;
                Ok(FsrsReviewLogEntry {
                    card_id: cid,
                    rating: FsrsRating::parse_str(&rating_str).unwrap_or(FsrsRating::Good),
                    review_date,
                    elapsed_days: elapsed_days.max(0) as u32,
                    prev_stability,
                    new_stability,
                    prev_difficulty,
                    new_difficulty,
                    retrievability,
                    scheduled_days: scheduled_days.max(0) as u32,
                })
            })
            .map_err(|e| VaultError::Store(format!("query fsrs_review_history failed: {e}")))?;
        let mut entries = Vec::new();
        for r in rows {
            entries.push(
                r.map_err(|e| VaultError::Store(format!("decode FSRS review log failed: {e}")))?,
            );
        }
        Ok(entries)
    }

    /// Compute aggregate FSRS-4.5 deck statistics & 30-day review-load forecast as of `as_of_date`.
    pub fn fsrs_flashcard_stats(
        &self,
        as_of_date: &str,
        deck: Option<&str>,
        desired_retention: f64,
        horizon_days: u32,
    ) -> Result<FsrsDeckStats, VaultError> {
        let cards = self.list_fsrs_flashcards(deck, None)?;
        compute_fsrs_deck_stats(&cards, as_of_date, desired_retention, horizon_days)
    }
}

fn decode_fsrs_flashcard_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FsrsCardRecord> {
    let card_id: String = row.get(0)?;
    let note_path: String = row.get(1)?;
    let line: i64 = row.get(2)?;
    let deck: String = row.get(3)?;
    let front: String = row.get(4)?;
    let back: String = row.get(5)?;
    let dir_str: String = row.get(6)?;
    let kind_str: String = row.get(7)?;
    let phase_str: String = row.get(8)?;
    let stability: f64 = row.get(9)?;
    let difficulty: f64 = row.get(10)?;
    let elapsed_days: i64 = row.get(11)?;
    let scheduled_days: i64 = row.get(12)?;
    let reps: i64 = row.get(13)?;
    let lapses: i64 = row.get(14)?;
    let due_date: String = row.get(15)?;
    let last_reviewed: Option<String> = row.get(16)?;
    Ok(FsrsCardRecord {
        card_id,
        note_path,
        line: line.max(1) as usize,
        deck,
        front,
        back,
        direction: FlashcardDirection::parse_str(&dir_str),
        kind: FlashcardKind::parse_str(&kind_str),
        state: FsrsState {
            phase: FsrsPhase::parse_str(&phase_str),
            stability,
            difficulty,
            elapsed_days: elapsed_days.max(0) as u32,
            scheduled_days: scheduled_days.max(0) as u32,
            reps: reps.max(0) as u32,
            lapses: lapses.max(0) as u32,
            due_date,
            last_reviewed,
        },
        retrievability: None,
    })
}

fn decode_flashcard_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlashcardRecord> {
    let card_id: String = row.get(0)?;
    let note_path: String = row.get(1)?;
    let deck: String = row.get(2)?;
    let front: String = row.get(3)?;
    let back: String = row.get(4)?;
    let dir_str: String = row.get(5)?;
    let reps: i64 = row.get(6)?;
    let interval: i64 = row.get(7)?;
    let ease_factor: f64 = row.get(8)?;
    let due_date: String = row.get(9)?;
    let last_reviewed: Option<String> = row.get(10)?;
    let lapses: i64 = row.get(11)?;
    Ok(FlashcardRecord {
        card_id,
        note_path,
        deck,
        front,
        back,
        direction: FlashcardDirection::parse_str(&dir_str),
        state: Sm2State {
            repetitions: reps.max(0) as u32,
            interval_days: interval.max(0) as u32,
            ease_factor,
            due_date,
            last_reviewed,
            lapses: lapses.max(0) as u32,
        },
    })
}

fn configure_connection(conn: &Connection) -> Result<(), VaultError> {
    conn.execute_batch(
        "PRAGMA page_size = 8192;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA wal_autocheckpoint = 25000;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -64000;
         PRAGMA mmap_size = 268435456;",
    )
    .map_err(|e| VaultError::Store(format!("failed to configure SQLite PRAGMAs: {e}")))
}

fn init_schema(conn: &Connection) -> Result<(), VaultError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS notes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            path TEXT NOT NULL UNIQUE,
            mtime_ns INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            title TEXT NOT NULL,
            frontmatter_json TEXT NOT NULL,
            inline_fields_json TEXT NOT NULL DEFAULT '{}',
            tags TEXT NOT NULL,
            links TEXT NOT NULL,
            tasks TEXT NOT NULL,
            body TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS note_fields (
            note_path TEXT NOT NULL,
            field_key TEXT NOT NULL,
            field_value TEXT NOT NULL,
            source TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_note_fields_path ON note_fields(note_path);
        CREATE INDEX IF NOT EXISTS idx_note_fields_kv ON note_fields(field_key, field_value);

        CREATE TABLE IF NOT EXISTS note_tasks (
            note_path TEXT NOT NULL,
            line INTEGER NOT NULL,
            status_char TEXT NOT NULL,
            completed INTEGER NOT NULL,
            text TEXT NOT NULL,
            due TEXT,
            scheduled TEXT,
            start_date TEXT,
            created_date TEXT,
            completion_date TEXT,
            cancelled_date TEXT,
            priority TEXT,
            recurrence TEXT,
            tags TEXT NOT NULL,
            inline_fields_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_note_tasks_path ON note_tasks(note_path);
        CREATE INDEX IF NOT EXISTS idx_note_tasks_due ON note_tasks(completed, due, priority);

        CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
            path,
            title,
            tags,
            body,
            content='notes',
            content_rowid='id',
            tokenize='unicode61 remove_diacritics 2'
        );

        CREATE TRIGGER IF NOT EXISTS notes_ai AFTER INSERT ON notes BEGIN
            INSERT INTO notes_fts(rowid, path, title, tags, body)
            VALUES (new.id, new.path, new.title, new.tags, new.body);
        END;

        CREATE TRIGGER IF NOT EXISTS notes_ad AFTER DELETE ON notes BEGIN
            INSERT INTO notes_fts(notes_fts, rowid, path, title, tags, body)
            VALUES ('delete', old.id, old.path, old.title, old.tags, old.body);
        END;

        CREATE TRIGGER IF NOT EXISTS notes_au AFTER UPDATE OF path, title, tags, body ON notes BEGIN
            INSERT INTO notes_fts(notes_fts, rowid, path, title, tags, body)
            VALUES ('delete', old.id, old.path, old.title, old.tags, old.body);
            INSERT INTO notes_fts(rowid, path, title, tags, body)
            VALUES (new.id, new.path, new.title, new.tags, new.body);
        END;

        CREATE TABLE IF NOT EXISTS canvases (
            path TEXT PRIMARY KEY,
            mtime_ns INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            canvas_json TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS bases (
            path TEXT PRIMARY KEY,
            mtime_ns INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            base_yaml TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS flashcard_reviews (
            card_id TEXT PRIMARY KEY,
            note_path TEXT NOT NULL,
            deck TEXT NOT NULL,
            front TEXT NOT NULL,
            back TEXT NOT NULL,
            direction TEXT NOT NULL,
            repetitions INTEGER NOT NULL,
            interval_days INTEGER NOT NULL,
            ease_factor REAL NOT NULL,
            due_date TEXT NOT NULL,
            last_reviewed TEXT,
            lapses INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_flashcard_reviews_due ON flashcard_reviews(due_date);
        CREATE INDEX IF NOT EXISTS idx_flashcard_reviews_deck ON flashcard_reviews(deck);

        CREATE TABLE IF NOT EXISTS fsrs_flashcards (
            card_id TEXT PRIMARY KEY,
            note_path TEXT NOT NULL,
            line INTEGER NOT NULL,
            deck TEXT NOT NULL,
            front TEXT NOT NULL,
            back TEXT NOT NULL,
            direction TEXT NOT NULL,
            kind TEXT NOT NULL,
            phase TEXT NOT NULL,
            stability REAL NOT NULL,
            difficulty REAL NOT NULL,
            elapsed_days INTEGER NOT NULL,
            scheduled_days INTEGER NOT NULL,
            reps INTEGER NOT NULL,
            lapses INTEGER NOT NULL DEFAULT 0,
            due_date TEXT NOT NULL,
            last_reviewed TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_fsrs_flashcards_due ON fsrs_flashcards(due_date);
        CREATE INDEX IF NOT EXISTS idx_fsrs_flashcards_deck ON fsrs_flashcards(deck);

        CREATE TABLE IF NOT EXISTS fsrs_review_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            card_id TEXT NOT NULL,
            rating TEXT NOT NULL,
            review_date TEXT NOT NULL,
            elapsed_days INTEGER NOT NULL,
            prev_stability REAL NOT NULL,
            new_stability REAL NOT NULL,
            prev_difficulty REAL NOT NULL,
            new_difficulty REAL NOT NULL,
            retrievability REAL NOT NULL,
            scheduled_days INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_fsrs_review_log_card ON fsrs_review_log(card_id, id);

        INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '5');",
    )
    .map_err(|e| VaultError::Store(format!("failed to initialize SQLite FTS5 schema: {e}")))?;

    // Migrate older v1 databases cleanly if `inline_fields_json` column was missing
    let has_inline_col: bool = conn
        .prepare("PRAGMA table_info(notes)")
        .and_then(|mut s| {
            let mut found = false;
            let rows = s.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "inline_fields_json" {
                    found = true;
                }
            }
            Ok(found)
        })
        .unwrap_or(true);
    if !has_inline_col {
        conn.execute(
            "ALTER TABLE notes ADD COLUMN inline_fields_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )
        .map_err(|e| VaultError::Store(format!("failed to migrate notes schema: {e}")))?;
    }
    Ok(())
}

fn load_known_notes(conn: &Connection) -> Result<HashMap<String, CachedFileMeta>, VaultError> {
    let mut stmt = conn
        .prepare("SELECT path, mtime_ns, size_bytes, sha256 FROM notes")
        .map_err(|e| VaultError::Store(format!("load known notes failed: {e}")))?;
    let rows = stmt
        .query_map([], |row| {
            let path: String = row.get(0)?;
            let mtime_ns: i64 = row.get(1)?;
            let size_i64: i64 = row.get(2)?;
            let sha256: String = row.get(3)?;
            Ok((
                path,
                CachedFileMeta {
                    mtime_ns,
                    size_bytes: size_i64.max(0) as u64,
                    sha256,
                },
            ))
        })
        .map_err(|e| VaultError::Store(format!("query known notes failed: {e}")))?;

    let mut map = HashMap::new();
    for item in rows {
        let (path, meta) =
            item.map_err(|e| VaultError::Store(format!("decode meta failed: {e}")))?;
        map.insert(path, meta);
    }
    Ok(map)
}

fn load_known_canvases(conn: &Connection) -> Result<HashMap<String, CachedFileMeta>, VaultError> {
    let mut stmt = conn
        .prepare("SELECT path, mtime_ns, size_bytes, sha256 FROM canvases")
        .map_err(|e| VaultError::Store(format!("load known canvases failed: {e}")))?;
    let rows = stmt
        .query_map([], |row| {
            let path: String = row.get(0)?;
            let mtime_ns: i64 = row.get(1)?;
            let size_i64: i64 = row.get(2)?;
            let sha256: String = row.get(3)?;
            Ok((
                path,
                CachedFileMeta {
                    mtime_ns,
                    size_bytes: size_i64.max(0) as u64,
                    sha256,
                },
            ))
        })
        .map_err(|e| VaultError::Store(format!("query known canvases failed: {e}")))?;

    let mut map = HashMap::new();
    for item in rows {
        let (path, meta) =
            item.map_err(|e| VaultError::Store(format!("decode canvas meta failed: {e}")))?;
        map.insert(path, meta);
    }
    Ok(map)
}

fn load_known_bases(conn: &Connection) -> Result<HashMap<String, CachedFileMeta>, VaultError> {
    let mut stmt = conn
        .prepare("SELECT path, mtime_ns, size_bytes, sha256 FROM bases")
        .map_err(|e| VaultError::Store(format!("load known bases failed: {e}")))?;
    let rows = stmt
        .query_map([], |row| {
            let path: String = row.get(0)?;
            let mtime_ns: i64 = row.get(1)?;
            let size_i64: i64 = row.get(2)?;
            let sha256: String = row.get(3)?;
            Ok((
                path,
                CachedFileMeta {
                    mtime_ns,
                    size_bytes: size_i64.max(0) as u64,
                    sha256,
                },
            ))
        })
        .map_err(|e| VaultError::Store(format!("query known bases failed: {e}")))?;

    let mut map = HashMap::new();
    for item in rows {
        let (path, meta) =
            item.map_err(|e| VaultError::Store(format!("decode base meta failed: {e}")))?;
        map.insert(path, meta);
    }
    Ok(map)
}

#[derive(Debug, Clone)]
struct DiskFileEntry {
    abs_path: PathBuf,
    rel_path: String,
    mtime_ns: i64,
    size_bytes: u64,
}

struct DiskScanResult {
    md_files: Vec<DiskFileEntry>,
    canvas_files: Vec<DiskFileEntry>,
    base_files: Vec<DiskFileEntry>,
}

fn scan_vault_metadata_parallel(root: &Path) -> Result<DiskScanResult, VaultError> {
    let read_dir = fs::read_dir(root).map_err(|source| VaultError::Io {
        path: root.to_path_buf(),
        source,
    })?;

    let mut top_dirs: Vec<PathBuf> = Vec::new();
    let mut md_files: Vec<DiskFileEntry> = Vec::new();
    let mut canvas_files: Vec<DiskFileEntry> = Vec::new();
    let mut base_files: Vec<DiskFileEntry> = Vec::new();

    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if file_type.is_dir() {
            top_dirs.push(path);
        } else if file_type.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let rel_norm = normalize_vault_path(&rel);
            if is_markdown_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                md_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            } else if is_canvas_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                canvas_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            } else if is_base_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                base_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            }
        }
    }

    if top_dirs.len() <= 1 {
        for dir in top_dirs {
            scan_dir_recursive(
                root,
                &dir,
                &mut md_files,
                &mut canvas_files,
                &mut base_files,
            )?;
        }
    } else {
        let mut results: Vec<Result<DiskScanResult, VaultError>> =
            Vec::with_capacity(top_dirs.len());
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for dir in top_dirs {
                handles.push(scope.spawn(move || {
                    let mut local_md = Vec::new();
                    let mut local_canvas = Vec::new();
                    let mut local_base = Vec::new();
                    scan_dir_recursive(
                        root,
                        &dir,
                        &mut local_md,
                        &mut local_canvas,
                        &mut local_base,
                    )?;
                    Ok(DiskScanResult {
                        md_files: local_md,
                        canvas_files: local_canvas,
                        base_files: local_base,
                    })
                }));
            }
            for handle in handles {
                match handle.join() {
                    Ok(res) => results.push(res),
                    Err(_) => results.push(Err(VaultError::Io {
                        path: root.to_path_buf(),
                        source: std::io::Error::other("metadata scan thread panicked"),
                    })),
                }
            }
        });
        for res in results {
            let part = res?;
            md_files.extend(part.md_files);
            canvas_files.extend(part.canvas_files);
            base_files.extend(part.base_files);
        }
    }

    Ok(DiskScanResult {
        md_files,
        canvas_files,
        base_files,
    })
}

fn scan_dir_recursive(
    root: &Path,
    dir: &Path,
    md_files: &mut Vec<DiskFileEntry>,
    canvas_files: &mut Vec<DiskFileEntry>,
    base_files: &mut Vec<DiskFileEntry>,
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
        let file_type = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if file_type.is_dir() {
            subdirs.push(path);
        } else if file_type.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let rel_norm = normalize_vault_path(&rel);
            if is_markdown_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                md_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            } else if is_canvas_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                canvas_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            } else if is_base_path(&rel_norm) {
                let meta = entry.metadata().map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                base_files.push(DiskFileEntry {
                    abs_path: path,
                    rel_path: rel_norm,
                    mtime_ns: file_mtime_ns(&meta),
                    size_bytes: meta.len(),
                });
            }
        }
    }
    for sub in subdirs {
        scan_dir_recursive(root, &sub, md_files, canvas_files, base_files)?;
    }
    Ok(())
}

fn collect_attachments_only(
    root: &Path,
    dir: &Path,
    attachments: &mut BTreeSet<String>,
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
            let rel_norm = normalize_vault_path(&rel);
            if !is_markdown_path(&rel_norm)
                && !is_canvas_path(&rel_norm)
                && !is_base_path(&rel_norm)
            {
                attachments.insert(rel_norm);
            }
        }
    }
    for sub in subdirs {
        collect_attachments_only(root, &sub, attachments)?;
    }
    Ok(())
}

struct PreparedFullNote {
    row: StoredNoteRow,
    fields: Vec<(String, String, &'static str)>,
    tasks: Vec<Task>,
}

enum PreparedMdUpdate {
    TouchOnly {
        path: String,
        mtime_ns: i64,
        size_bytes: u64,
        sha256: String,
    },
    Full(Box<PreparedFullNote>),
}

fn insert_task_row(stmt: &mut rusqlite::Statement<'_>, task: &Task) -> Result<(), VaultError> {
    let tags_str = task.tags.join(" ");
    let inline_json = serde_json::to_string(&task.inline_fields)
        .map_err(|e| VaultError::Store(format!("serialize task inline fields failed: {e}")))?;
    stmt.execute(params![
        &task.path,
        task.line as i64,
        task.status_char.to_string(),
        if task.completed { 1i64 } else { 0i64 },
        &task.text,
        task.due.as_deref(),
        task.scheduled.as_deref(),
        task.start.as_deref(),
        task.created.as_deref(),
        task.completion.as_deref(),
        task.cancelled.as_deref(),
        task.priority.as_deref(),
        task.recurrence.as_deref(),
        &tags_str,
        &inline_json,
    ])
    .map_err(|e| VaultError::Store(format!("insert note_tasks row failed: {e}")))?;
    Ok(())
}

enum PreparedCanvasUpdate {
    TouchOnly {
        path: String,
        mtime_ns: i64,
        size_bytes: u64,
        sha256: String,
    },
    Full {
        path: String,
        mtime_ns: i64,
        size_bytes: u64,
        sha256: String,
        canvas_json: String,
    },
}

enum PreparedBaseUpdate {
    TouchOnly {
        path: String,
        mtime_ns: i64,
        size_bytes: u64,
        sha256: String,
    },
    Full {
        path: String,
        mtime_ns: i64,
        size_bytes: u64,
        sha256: String,
        base_yaml: String,
    },
}

fn prepare_single_md(
    entry: &DiskFileEntry,
    existing_sha: Option<&str>,
) -> Result<PreparedMdUpdate, VaultError> {
    let content = fs::read_to_string(&entry.abs_path).map_err(|source| VaultError::Io {
        path: entry.abs_path.clone(),
        source,
    })?;
    let sha256 = sha256_hex(content.as_bytes());
    if existing_sha == Some(sha256.as_str()) {
        return Ok(PreparedMdUpdate::TouchOnly {
            path: entry.rel_path.clone(),
            mtime_ns: entry.mtime_ns,
            size_bytes: entry.size_bytes,
            sha256,
        });
    }

    let note = parse_note_owned(&entry.rel_path, content);
    let title = note
        .get_property("title")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| note.headings.first().map(|h| h.text.clone()))
        .unwrap_or_else(|| note.name.clone());

    let frontmatter_json = serde_json::to_string(&note.frontmatter)
        .map_err(|e| VaultError::Store(format!("serialize frontmatter failed: {e}")))?;
    let inline_fields_json = serde_json::to_string(&note.inline_fields)
        .map_err(|e| VaultError::Store(format!("serialize inline_fields failed: {e}")))?;
    let tags = note.tags.iter().cloned().collect::<Vec<_>>().join(" ");
    let links = serde_json::to_string(&note.links)
        .map_err(|e| VaultError::Store(format!("serialize links failed: {e}")))?;
    let tasks = serde_json::to_string(&note.tasks)
        .map_err(|e| VaultError::Store(format!("serialize tasks failed: {e}")))?;

    let mut fields = Vec::with_capacity(note.frontmatter.len() + note.inline_fields.len());
    for (k, v) in &note.frontmatter {
        fields.push((k.clone(), v.display_string(), "frontmatter"));
    }
    for (k, v) in &note.inline_fields {
        fields.push((k.clone(), v.display_string(), "inline"));
    }

    Ok(PreparedMdUpdate::Full(Box::new(PreparedFullNote {
        row: StoredNoteRow {
            path: note.path,
            mtime_ns: entry.mtime_ns,
            size_bytes: entry.size_bytes,
            sha256,
            title,
            frontmatter_json,
            inline_fields_json,
            tags,
            links,
            tasks,
            body: if note.content.contains("%%") {
                crate::parser::strip_obsidian_comments(&note.content)
            } else {
                note.content
            },
        },
        fields,
        tasks: note.tasks,
    })))
}

fn prepare_md_updates(
    entries: &[&DiskFileEntry],
    known_notes: &HashMap<String, CachedFileMeta>,
) -> Result<Vec<PreparedMdUpdate>, VaultError> {
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);

    if entries.len() < 64 || worker_count <= 1 {
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let existing_sha = known_notes.get(&entry.rel_path).map(|m| m.sha256.as_str());
            out.push(prepare_single_md(entry, existing_sha)?);
        }
        return Ok(out);
    }

    let chunk_size = entries.len().div_ceil(worker_count);
    let mut results: Vec<Result<Vec<PreparedMdUpdate>, VaultError>> =
        Vec::with_capacity(worker_count);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in entries.chunks(chunk_size) {
            handles.push(
                scope.spawn(move || -> Result<Vec<PreparedMdUpdate>, VaultError> {
                    let mut local = Vec::with_capacity(chunk.len());
                    for entry in chunk {
                        let existing_sha =
                            known_notes.get(&entry.rel_path).map(|m| m.sha256.as_str());
                        local.push(prepare_single_md(entry, existing_sha)?);
                    }
                    Ok(local)
                }),
            );
        }
        for handle in handles {
            match handle.join() {
                Ok(res) => results.push(res),
                Err(_) => results.push(Err(VaultError::Store(
                    "store prepare worker thread panicked".into(),
                ))),
            }
        }
    });

    let mut merged = Vec::with_capacity(entries.len());
    for res in results {
        merged.extend(res?);
    }
    Ok(merged)
}

fn prepare_canvas_updates(
    entries: &[&DiskFileEntry],
    known_canvases: &HashMap<String, CachedFileMeta>,
) -> Result<Vec<PreparedCanvasUpdate>, VaultError> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let content = fs::read_to_string(&entry.abs_path).map_err(|source| VaultError::Io {
            path: entry.abs_path.clone(),
            source,
        })?;
        let sha256 = sha256_hex(content.as_bytes());
        if known_canvases
            .get(&entry.rel_path)
            .is_some_and(|m| m.sha256 == sha256)
        {
            out.push(PreparedCanvasUpdate::TouchOnly {
                path: entry.rel_path.clone(),
                mtime_ns: entry.mtime_ns,
                size_bytes: entry.size_bytes,
                sha256,
            });
        } else {
            out.push(PreparedCanvasUpdate::Full {
                path: entry.rel_path.clone(),
                mtime_ns: entry.mtime_ns,
                size_bytes: entry.size_bytes,
                sha256,
                canvas_json: content,
            });
        }
    }
    Ok(out)
}

fn prepare_base_updates(
    entries: &[&DiskFileEntry],
    known_bases: &HashMap<String, CachedFileMeta>,
) -> Result<Vec<PreparedBaseUpdate>, VaultError> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let content = fs::read_to_string(&entry.abs_path).map_err(|source| VaultError::Io {
            path: entry.abs_path.clone(),
            source,
        })?;
        let sha256 = sha256_hex(content.as_bytes());
        if known_bases
            .get(&entry.rel_path)
            .is_some_and(|m| m.sha256 == sha256)
        {
            out.push(PreparedBaseUpdate::TouchOnly {
                path: entry.rel_path.clone(),
                mtime_ns: entry.mtime_ns,
                size_bytes: entry.size_bytes,
                sha256,
            });
        } else {
            out.push(PreparedBaseUpdate::Full {
                path: entry.rel_path.clone(),
                mtime_ns: entry.mtime_ns,
                size_bytes: entry.size_bytes,
                sha256,
                base_yaml: content,
            });
        }
    }
    Ok(out)
}

fn file_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn is_markdown_path(path: &str) -> bool {
    path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
}

/// Convert arbitrary user text into a safe FTS5 query by double-quoting each token.
pub fn sanitize_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter_map(|tok| {
            let cleaned: String = tok.chars().filter(|&c| c != '"').collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{cleaned}\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pure-Rust, zero-`unsafe` FIPS 180-4 SHA-256 returning lowercase 64-char hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let pad_len = {
        let rem = (data.len() + 9) % 64;
        if rem == 0 {
            0
        } else {
            64 - rem
        }
    };
    let mut padded = Vec::with_capacity(data.len() + 9 + pad_len);
    padded.extend_from_slice(data);
    padded.push(0x80);
    padded.resize(padded.len() + pad_len, 0);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            let b0 = chunk.get(off).copied().unwrap_or(0);
            let b1 = chunk.get(off + 1).copied().unwrap_or(0);
            let b2 = chunk.get(off + 2).copied().unwrap_or(0);
            let b3 = chunk.get(off + 3).copied().unwrap_or(0);
            *word = u32::from_be_bytes([b0, b1, b2, b3]);
        }
        for i in 16..64 {
            let w15 = w.get(i - 15).copied().unwrap_or(0);
            let w2 = w.get(i - 2).copied().unwrap_or(0);
            let w16 = w.get(i - 16).copied().unwrap_or(0);
            let w7 = w.get(i - 7).copied().unwrap_or(0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = w.get_mut(i) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let ki = K.get(i).copied().unwrap_or(0);
            let wi = w.get(i).copied().unwrap_or(0);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}
