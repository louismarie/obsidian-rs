use crate::error::VaultError;
use crate::parser::normalize_vault_path;
use crate::snapshot::{
    DEFAULT_KDF_ITERATIONS, DEFAULT_MAX_COMPRESSION_RATIO, DEFAULT_MAX_FILES,
    DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_TOTAL_BYTES,
};
use crate::templates::{
    atomic_write_file, resolve_confined_vault_path, validate_safe_vault_rel_path,
};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub const BACKUP_FORMAT_ID: &str = "obsidian-rs-backup-v1";
pub const BACKUP_FORMAT_VERSION: u16 = 1;
pub const DEFAULT_BACKUP_CHUNK_SIZE: usize = 64 * 1024;

const OBJ_MAGIC_PLAIN: &[u8; 8] = b"OBROBJ1P";
const OBJ_MAGIC_ENCRYPTED: &[u8; 8] = b"OBROBJ1E";
const SNAP_MAGIC_PLAIN: &[u8; 8] = b"OBRSNP1P";
const SNAP_MAGIC_ENCRYPTED: &[u8; 8] = b"OBRSNP1E";
const KEY_CHECK_PLAINTEXT: &[u8] = b"obsidian-rs-backup-key-check-v1";

const MIN_KDF_ITERATIONS: u32 = 1_000;
const MAX_KDF_ITERATIONS: u32 = 2_000_000;
const MIN_CHUNK_SIZE: usize = 1024;
const MAX_CHUNK_SIZE: usize = 4 * 1024 * 1024;

/// Options controlling incremental content-addressed backup creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupOptions {
    /// Optional passphrase for AES-256-GCM authenticated encryption + keyed content addressing.
    #[serde(default, skip_serializing)]
    pub passphrase: Option<String>,
    /// PBKDF2-HMAC-SHA256 iteration count (used when creating an encrypted repository).
    pub kdf_iterations: u32,
    /// Fixed chunk size in bytes for content-addressed deduplication (default: 64 KiB).
    pub chunk_size: usize,
    /// Optional explicit snapshot ID (auto-generated deterministically if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Optional ISO-8601 UTC timestamp override (defaults to current UTC time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// Maximum number of files allowed in a single snapshot.
    pub max_files: usize,
    /// Maximum total uncompressed vault bytes allowed in a single snapshot.
    pub max_total_bytes: u64,
    /// Optional fixed 16-byte salt for deterministic tests only (default uses OS CSPRNG).
    #[serde(default, skip_serializing)]
    pub deterministic_salt: Option<[u8; 16]>,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            passphrase: None,
            kdf_iterations: DEFAULT_KDF_ITERATIONS,
            chunk_size: DEFAULT_BACKUP_CHUNK_SIZE,
            snapshot_id: None,
            timestamp: None,
            max_files: DEFAULT_MAX_FILES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            deterministic_salt: None,
        }
    }
}

/// Security and resource limits enforced during backup verification and restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRestoreOptions {
    /// Optional passphrase (required for encrypted repositories).
    #[serde(default, skip_serializing)]
    pub passphrase: Option<String>,
    /// Allow overwriting existing files in the destination directory.
    pub overwrite_existing: bool,
    /// Maximum total uncompressed bytes accepted during restore (zip-bomb guard).
    pub max_total_bytes: u64,
    /// Maximum single file size in bytes.
    pub max_file_bytes: u64,
    /// Maximum number of files allowed in a restored snapshot.
    pub max_files: usize,
    /// Maximum decompression ratio allowed for chunks > 64 KiB.
    pub max_compression_ratio: usize,
}

impl Default for BackupRestoreOptions {
    fn default() -> Self {
        Self {
            passphrase: None,
            overwrite_existing: false,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_files: DEFAULT_MAX_FILES,
            max_compression_ratio: DEFAULT_MAX_COMPRESSION_RATIO,
        }
    }
}

/// On-disk repository metadata stored in `<archive-dir>/repo.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRepoMetadata {
    pub format: String,
    pub version: u16,
    pub encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_salt_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_check: Option<String>,
    pub chunk_size: usize,
}

/// Reference to a single content-addressed chunk inside `objects/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupChunkRef {
    pub object_id: String,
    pub raw_len: u64,
    pub stored_len: u64,
}

/// File entry recorded in a point-in-time snapshot manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    pub size: u64,
    pub sha256: String,
    pub chunks: Vec<BackupChunkRef>,
}

/// Complete point-in-time snapshot manifest stored in `snapshots/<id>.snap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSnapshotManifest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub created_at: String,
    pub file_count: usize,
    pub total_raw_bytes: u64,
    pub unique_chunks_referenced: usize,
    pub new_chunks_stored: usize,
    pub reused_chunks: usize,
    pub tree_sha256: String,
    pub files: BTreeMap<String, BackupFileEntry>,
}

/// Summary metadata for listing snapshots in a backup archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSnapshotSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub created_at: String,
    pub file_count: usize,
    pub total_raw_bytes: u64,
    pub new_chunks_stored: usize,
    pub reused_chunks: usize,
    pub tree_sha256: String,
}

/// Report returned after creating an incremental backup snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupCreateReport {
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub created_at: String,
    pub encrypted: bool,
    pub cipher: Option<String>,
    pub file_count: usize,
    pub total_raw_bytes: u64,
    pub total_chunks: usize,
    pub new_chunks_stored: usize,
    pub reused_chunks: usize,
    pub new_object_bytes_written: u64,
    pub dedup_ratio_pct: f64,
    pub tree_sha256: String,
    pub files: Vec<String>,
}

/// Report returned after restoring a point-in-time snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRestoreReport {
    pub snapshot_id: String,
    pub created_at: String,
    pub encrypted: bool,
    pub file_count: usize,
    pub restored_bytes: u64,
    pub tree_sha256: String,
    pub files: Vec<String>,
}

/// Report returned after verifying repository & snapshot integrity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupVerifyReport {
    pub valid: bool,
    pub encrypted: bool,
    pub snapshots_verified: usize,
    pub objects_verified: usize,
    pub total_logical_raw_bytes: u64,
    pub total_object_store_bytes: u64,
    pub dedup_ratio: f64,
    pub snapshot_ids: Vec<String>,
    pub errors: Vec<String>,
}

/// Single added or removed file entry in a snapshot diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupDiffEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Single modified file entry in a snapshot diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupDiffModified {
    pub path: String,
    pub old_size: u64,
    pub new_size: u64,
    pub bytes_delta: i64,
    pub old_sha256: String,
    pub new_sha256: String,
}

/// Structured diff between two point-in-time backup snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupDiffReport {
    pub from_snapshot: String,
    pub to_snapshot: String,
    pub added: Vec<BackupDiffEntry>,
    pub removed: Vec<BackupDiffEntry>,
    pub modified: Vec<BackupDiffModified>,
    pub unchanged_count: usize,
    pub total_bytes_delta: i64,
}

struct DerivedKeys {
    enc_key: Zeroizing<[u8; 32]>,
    id_key: Zeroizing<[u8; 32]>,
}

impl DerivedKeys {
    fn derive(passphrase: &str, salt: &[u8; 16], iterations: u32) -> Result<Self, VaultError> {
        if passphrase.is_empty() {
            return Err(VaultError::Backup(
                "passphrase must not be empty".to_string(),
            ));
        }
        if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&iterations) {
            return Err(VaultError::Backup(format!(
                "kdf_iterations {iterations} out of allowed range {MIN_KDF_ITERATIONS}..={MAX_KDF_ITERATIONS}"
            )));
        }
        let mut master = Zeroizing::new([0u8; 32]);
        pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), salt, iterations, master.as_mut());

        let mut enc_hasher = Sha256::new();
        enc_hasher.update(*master);
        enc_hasher.update(b"obsidian-rs-backup-enc-v1");
        let mut enc_key = Zeroizing::new([0u8; 32]);
        enc_key.copy_from_slice(&enc_hasher.finalize());

        let mut id_hasher = Sha256::new();
        id_hasher.update(*master);
        id_hasher.update(b"obsidian-rs-backup-id-v1");
        let mut id_key = Zeroizing::new([0u8; 32]);
        id_key.copy_from_slice(&id_hasher.finalize());

        Ok(Self { enc_key, id_key })
    }

    fn keyed_object_id(&self, plain_chunk_sha256: &[u8; 32]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(*self.id_key);
        hasher.update(plain_chunk_sha256);
        hex_encode(&hasher.finalize())
    }
}

/// Create an incremental content-addressed (optionally AES-256-GCM encrypted) backup snapshot
/// from an Obsidian vault directory on disk into `archive_dir`.
pub fn create_backup(
    vault_root: impl AsRef<Path>,
    archive_dir: impl AsRef<Path>,
    opts: &BackupOptions,
) -> Result<BackupCreateReport, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_bytes = 0u64;
    collect_vault_files_for_backup(root, root, opts, &mut total_bytes, &mut files)?;
    create_backup_from_memory(&files, archive_dir, opts)
}

/// Create an incremental content-addressed backup snapshot from an in-memory map of
/// `vault-relative path -> raw bytes` into `archive_dir`.
pub fn create_backup_from_memory(
    files: &BTreeMap<String, Vec<u8>>,
    archive_dir: impl AsRef<Path>,
    opts: &BackupOptions,
) -> Result<BackupCreateReport, VaultError> {
    if files.len() > opts.max_files {
        return Err(VaultError::Backup(format!(
            "file count {} exceeds max_files limit {}",
            files.len(),
            opts.max_files
        )));
    }
    if !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&opts.chunk_size) {
        return Err(VaultError::Backup(format!(
            "chunk_size {} out of allowed range {MIN_CHUNK_SIZE}..={MAX_CHUNK_SIZE}",
            opts.chunk_size
        )));
    }

    // Canonicalize & validate all paths deterministically
    let mut canonical: BTreeMap<String, &[u8]> = BTreeMap::new();
    let mut total_raw_bytes = 0u64;
    for (raw_path, bytes) in files {
        let safe = validate_safe_vault_rel_path(raw_path)?;
        total_raw_bytes = total_raw_bytes.saturating_add(bytes.len() as u64);
        if total_raw_bytes > opts.max_total_bytes {
            return Err(VaultError::Backup(format!(
                "total vault bytes {total_raw_bytes} exceeds max_total_bytes limit {}",
                opts.max_total_bytes
            )));
        }
        if canonical.insert(safe.clone(), bytes.as_slice()).is_some() {
            return Err(VaultError::Backup(format!(
                "duplicate normalized vault path in backup: {safe}"
            )));
        }
    }

    let archive = archive_dir.as_ref();
    let (repo, keys_opt) = init_or_open_repo(archive, opts)?;
    let chunk_size = repo.chunk_size;

    let mut manifest_files: BTreeMap<String, BackupFileEntry> = BTreeMap::new();
    let mut total_chunks = 0usize;
    let mut new_chunks_stored = 0usize;
    let mut reused_chunks = 0usize;
    let mut new_object_bytes_written = 0u64;
    let mut unique_chunks: BTreeSet<String> = BTreeSet::new();

    for (rel_path, content) in &canonical {
        let file_sha256 = hex_encode(&Sha256::digest(content));
        let mut chunk_refs: Vec<BackupChunkRef> = Vec::new();

        for chunk in content.chunks(chunk_size) {
            total_chunks += 1;
            let plain_digest: [u8; 32] = Sha256::digest(chunk).into();
            let object_id = match &keys_opt {
                Some(keys) => keys.keyed_object_id(&plain_digest),
                None => hex_encode(&plain_digest),
            };
            unique_chunks.insert(object_id.clone());

            let obj_path = object_file_path(archive, &object_id)?;
            let stored_len = if obj_path.is_file() {
                reused_chunks += 1;
                fs::metadata(&obj_path)
                    .map_err(|e| VaultError::Io {
                        path: obj_path.clone(),
                        source: e,
                    })?
                    .len()
            } else {
                let encoded_obj = encode_chunk_object(chunk, &object_id, keys_opt.as_ref())?;
                atomic_write_file(&obj_path, &encoded_obj)?;
                new_chunks_stored += 1;
                let written = encoded_obj.len() as u64;
                new_object_bytes_written = new_object_bytes_written.saturating_add(written);
                written
            };

            chunk_refs.push(BackupChunkRef {
                object_id,
                raw_len: chunk.len() as u64,
                stored_len,
            });
        }

        manifest_files.insert(
            rel_path.clone(),
            BackupFileEntry {
                size: content.len() as u64,
                sha256: file_sha256,
                chunks: chunk_refs,
            },
        );
    }

    let tree_sha256 = compute_tree_sha256(&manifest_files);
    let parent_id = read_head_snapshot_id(archive)?;
    let existing_ids = collect_snapshot_ids(archive)?;
    let snapshot_id = match &opts.snapshot_id {
        Some(custom) => {
            validate_snapshot_id(custom)?;
            if existing_ids.contains(custom) {
                return Err(VaultError::Backup(format!(
                    "snapshot ID already exists: {custom}"
                )));
            }
            custom.clone()
        }
        None => {
            let short_hash = tree_sha256.get(..8).unwrap_or("00000000");
            let mut seq = existing_ids.len() + 1;
            let mut cand = format!("snap-{seq:04}-{short_hash}");
            while existing_ids.contains(&cand) {
                seq += 1;
                cand = format!("snap-{seq:04}-{short_hash}");
            }
            cand
        }
    };

    let created_at = opts
        .timestamp
        .clone()
        .unwrap_or_else(current_utc_iso_timestamp);

    let manifest = BackupSnapshotManifest {
        id: snapshot_id.clone(),
        parent_id: parent_id.clone(),
        created_at: created_at.clone(),
        file_count: manifest_files.len(),
        total_raw_bytes,
        unique_chunks_referenced: unique_chunks.len(),
        new_chunks_stored,
        reused_chunks,
        tree_sha256: tree_sha256.clone(),
        files: manifest_files,
    };

    let snap_bytes = encode_snapshot_manifest(&manifest, keys_opt.as_ref())?;
    let snap_path = snapshot_file_path(archive, &snapshot_id)?;
    atomic_write_file(&snap_path, &snap_bytes)?;
    atomic_write_file(&archive.join("HEAD"), format!("{snapshot_id}\n").as_bytes())?;

    let dedup_ratio_pct = if total_chunks == 0 {
        0.0
    } else {
        ((reused_chunks as f64) / (total_chunks as f64)) * 100.0
    };

    Ok(BackupCreateReport {
        snapshot_id,
        parent_id,
        created_at,
        encrypted: repo.encrypted,
        cipher: repo.cipher,
        file_count: canonical.len(),
        total_raw_bytes,
        total_chunks,
        new_chunks_stored,
        reused_chunks,
        new_object_bytes_written,
        dedup_ratio_pct,
        tree_sha256,
        files: canonical.keys().cloned().collect(),
    })
}

/// Authenticate, verify, and restore a point-in-time snapshot into memory.
pub fn restore_backup_to_memory(
    archive_dir: impl AsRef<Path>,
    snapshot_id: &str,
    opts: &BackupRestoreOptions,
) -> Result<(BTreeMap<String, Vec<u8>>, BackupRestoreReport), VaultError> {
    let archive = archive_dir.as_ref();
    let (repo, keys_opt) = open_existing_repo(archive, opts.passphrase.as_deref())?;
    let resolved_id = resolve_snapshot_id(archive, snapshot_id)?;
    let manifest = load_snapshot_manifest(archive, &resolved_id, keys_opt.as_ref())?;

    verify_manifest_tree_hash(&manifest)?;
    if manifest.files.len() > opts.max_files {
        return Err(VaultError::Backup(format!(
            "snapshot file count {} exceeds max_files limit {}",
            manifest.files.len(),
            opts.max_files
        )));
    }

    let mut restored: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut restored_bytes = 0u64;

    for (raw_path, entry) in &manifest.files {
        let safe_path = validate_safe_vault_rel_path(raw_path)?;
        if entry.size > opts.max_file_bytes {
            return Err(VaultError::Backup(format!(
                "file '{safe_path}' size {} exceeds max_file_bytes limit {}",
                entry.size, opts.max_file_bytes
            )));
        }
        restored_bytes = restored_bytes.saturating_add(entry.size);
        if restored_bytes > opts.max_total_bytes {
            return Err(VaultError::Backup(format!(
                "restored total bytes {restored_bytes} exceeds max_total_bytes limit {}",
                opts.max_total_bytes
            )));
        }

        let file_bytes = reconstruct_file_bytes(archive, entry, keys_opt.as_ref(), opts)?;
        if file_bytes.len() as u64 != entry.size {
            return Err(VaultError::Backup(format!(
                "size mismatch restoring '{safe_path}': got {}, expected {}",
                file_bytes.len(),
                entry.size
            )));
        }
        let actual_sha = hex_encode(&Sha256::digest(&file_bytes));
        if actual_sha != entry.sha256 {
            return Err(VaultError::Backup(format!(
                "SHA-256 mismatch restoring '{safe_path}': content tampered or corrupted"
            )));
        }
        restored.insert(safe_path, file_bytes);
    }

    let report = BackupRestoreReport {
        snapshot_id: manifest.id,
        created_at: manifest.created_at,
        encrypted: repo.encrypted,
        file_count: restored.len(),
        restored_bytes,
        tree_sha256: manifest.tree_sha256,
        files: restored.keys().cloned().collect(),
    };
    Ok((restored, report))
}

/// Authenticate, verify, and atomically restore a point-in-time snapshot into `dest_dir`.
/// Every chunk, MAC, SHA-256, and path-confinement check completes BEFORE writing to disk.
pub fn restore_backup(
    archive_dir: impl AsRef<Path>,
    snapshot_id: &str,
    dest_dir: impl AsRef<Path>,
    opts: &BackupRestoreOptions,
) -> Result<BackupRestoreReport, VaultError> {
    let (files, report) = restore_backup_to_memory(archive_dir, snapshot_id, opts)?;
    let dest = dest_dir.as_ref();
    fs::create_dir_all(dest).map_err(|e| VaultError::Io {
        path: dest.to_path_buf(),
        source: e,
    })?;

    // Pre-check path confinement & overwrite policy before mutating disk
    let mut write_plan: Vec<(PathBuf, &Vec<u8>)> = Vec::with_capacity(files.len());
    for (rel_path, bytes) in &files {
        let (_, target) = resolve_confined_vault_path(dest, rel_path)?;
        if target.exists() && !opts.overwrite_existing {
            return Err(VaultError::Backup(format!(
                "destination file already exists (use overwrite_existing/--overwrite to replace): {rel_path}"
            )));
        }
        write_plan.push((target, bytes));
    }

    for (target, bytes) in write_plan {
        atomic_write_file(&target, bytes)?;
    }

    Ok(report)
}

/// Verify cryptographic integrity (AEAD MACs / SHA-256 hashes, tree hashes, and object completeness)
/// of all snapshots (or a single `snapshot_id`) in `archive_dir`.
pub fn verify_backup(
    archive_dir: impl AsRef<Path>,
    snapshot_id: Option<&str>,
    passphrase: Option<&str>,
    opts: &BackupRestoreOptions,
) -> Result<BackupVerifyReport, VaultError> {
    let archive = archive_dir.as_ref();
    let (repo, keys_opt) = open_existing_repo(archive, passphrase)?;

    let target_ids: Vec<String> = match snapshot_id {
        Some(id) => vec![resolve_snapshot_id(archive, id)?],
        None => collect_snapshot_ids(archive)?.into_iter().collect(),
    };

    let mut verified_objects: BTreeSet<String> = BTreeSet::new();
    let mut total_logical_raw_bytes = 0u64;
    let mut errors: Vec<String> = Vec::new();
    let mut snapshots_verified = 0usize;

    let mut verify_opts = opts.clone();
    verify_opts.passphrase = passphrase.map(ToString::to_string);

    for snap_id in &target_ids {
        match load_snapshot_manifest(archive, snap_id, keys_opt.as_ref()) {
            Ok(manifest) => {
                if let Err(err) = verify_manifest_tree_hash(&manifest) {
                    errors.push(format!("snapshot {snap_id}: {err}"));
                    continue;
                }
                let mut snap_ok = true;
                for (raw_path, entry) in &manifest.files {
                    if let Err(err) = validate_safe_vault_rel_path(raw_path) {
                        errors.push(format!("snapshot {snap_id} path '{raw_path}': {err}"));
                        snap_ok = false;
                        continue;
                    }
                    total_logical_raw_bytes = total_logical_raw_bytes.saturating_add(entry.size);
                    match reconstruct_file_bytes(archive, entry, keys_opt.as_ref(), &verify_opts) {
                        Ok(bytes) => {
                            if bytes.len() as u64 != entry.size {
                                errors.push(format!(
                                    "snapshot {snap_id} file '{raw_path}': size mismatch"
                                ));
                                snap_ok = false;
                                continue;
                            }
                            let sha = hex_encode(&Sha256::digest(&bytes));
                            if sha != entry.sha256 {
                                errors.push(format!(
                                    "snapshot {snap_id} file '{raw_path}': SHA-256 mismatch"
                                ));
                                snap_ok = false;
                                continue;
                            }
                            for c in &entry.chunks {
                                verified_objects.insert(c.object_id.clone());
                            }
                        }
                        Err(err) => {
                            errors.push(format!("snapshot {snap_id} file '{raw_path}': {err}"));
                            snap_ok = false;
                        }
                    }
                }
                if snap_ok {
                    snapshots_verified += 1;
                }
            }
            Err(err) => {
                errors.push(format!("snapshot {snap_id}: {err}"));
            }
        }
    }

    let total_object_store_bytes = sum_object_store_bytes(archive)?;
    let dedup_ratio = if total_object_store_bytes == 0 {
        1.0
    } else {
        (total_logical_raw_bytes as f64) / (total_object_store_bytes as f64)
    };

    Ok(BackupVerifyReport {
        valid: errors.is_empty(),
        encrypted: repo.encrypted,
        snapshots_verified,
        objects_verified: verified_objects.len(),
        total_logical_raw_bytes,
        total_object_store_bytes,
        dedup_ratio,
        snapshot_ids: target_ids,
        errors,
    })
}

/// Compute a deterministic file-level diff between two snapshots (`snap_a` -> `snap_b`).
pub fn diff_backup_snapshots(
    archive_dir: impl AsRef<Path>,
    snap_a: &str,
    snap_b: &str,
    passphrase: Option<&str>,
) -> Result<BackupDiffReport, VaultError> {
    let archive = archive_dir.as_ref();
    let (_repo, keys_opt) = open_existing_repo(archive, passphrase)?;
    let id_a = resolve_snapshot_id(archive, snap_a)?;
    let id_b = resolve_snapshot_id(archive, snap_b)?;
    let man_a = load_snapshot_manifest(archive, &id_a, keys_opt.as_ref())?;
    let man_b = load_snapshot_manifest(archive, &id_b, keys_opt.as_ref())?;

    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for p in man_a.files.keys() {
        all_paths.insert(p.as_str());
    }
    for p in man_b.files.keys() {
        all_paths.insert(p.as_str());
    }

    let mut added: Vec<BackupDiffEntry> = Vec::new();
    let mut removed: Vec<BackupDiffEntry> = Vec::new();
    let mut modified: Vec<BackupDiffModified> = Vec::new();
    let mut unchanged_count = 0usize;
    let mut total_bytes_delta = 0i64;

    for path in all_paths {
        match (man_a.files.get(path), man_b.files.get(path)) {
            (None, Some(b)) => {
                total_bytes_delta = total_bytes_delta.saturating_add(b.size as i64);
                added.push(BackupDiffEntry {
                    path: path.to_string(),
                    size: b.size,
                    sha256: b.sha256.clone(),
                });
            }
            (Some(a), None) => {
                total_bytes_delta = total_bytes_delta.saturating_sub(a.size as i64);
                removed.push(BackupDiffEntry {
                    path: path.to_string(),
                    size: a.size,
                    sha256: a.sha256.clone(),
                });
            }
            (Some(a), Some(b)) => {
                if a.sha256 == b.sha256 && a.size == b.size {
                    unchanged_count += 1;
                } else {
                    let delta = (b.size as i64).saturating_sub(a.size as i64);
                    total_bytes_delta = total_bytes_delta.saturating_add(delta);
                    modified.push(BackupDiffModified {
                        path: path.to_string(),
                        old_size: a.size,
                        new_size: b.size,
                        bytes_delta: delta,
                        old_sha256: a.sha256.clone(),
                        new_sha256: b.sha256.clone(),
                    });
                }
            }
            (None, None) => {}
        }
    }

    Ok(BackupDiffReport {
        from_snapshot: id_a,
        to_snapshot: id_b,
        added,
        removed,
        modified,
        unchanged_count,
        total_bytes_delta,
    })
}

/// List all point-in-time snapshots recorded in `archive_dir` deterministically.
pub fn list_backup_snapshots(
    archive_dir: impl AsRef<Path>,
    passphrase: Option<&str>,
) -> Result<Vec<BackupSnapshotSummary>, VaultError> {
    let archive = archive_dir.as_ref();
    let (_repo, keys_opt) = open_existing_repo(archive, passphrase)?;
    let ids = collect_snapshot_ids(archive)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let man = load_snapshot_manifest(archive, &id, keys_opt.as_ref())?;
        out.push(BackupSnapshotSummary {
            id: man.id,
            parent_id: man.parent_id,
            created_at: man.created_at,
            file_count: man.file_count,
            total_raw_bytes: man.total_raw_bytes,
            new_chunks_stored: man.new_chunks_stored,
            reused_chunks: man.reused_chunks,
            tree_sha256: man.tree_sha256,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Internal repository, chunk encoding/decoding, AEAD & verification helpers
// ---------------------------------------------------------------------------

fn init_or_open_repo(
    archive: &Path,
    opts: &BackupOptions,
) -> Result<(BackupRepoMetadata, Option<DerivedKeys>), VaultError> {
    let repo_json_path = archive.join("repo.json");
    if repo_json_path.is_file() {
        return open_existing_repo(archive, opts.passphrase.as_deref());
    }

    fs::create_dir_all(archive.join("objects")).map_err(|e| VaultError::Io {
        path: archive.join("objects"),
        source: e,
    })?;
    fs::create_dir_all(archive.join("snapshots")).map_err(|e| VaultError::Io {
        path: archive.join("snapshots"),
        source: e,
    })?;

    let (repo, keys_opt) = if let Some(pass) = opts.passphrase.as_deref() {
        if pass.is_empty() {
            return Err(VaultError::Backup(
                "passphrase must not be empty".to_string(),
            ));
        }
        let salt = match opts.deterministic_salt {
            Some(s) => s,
            None => random_bytes::<16>()?,
        };
        let keys = DerivedKeys::derive(pass, &salt, opts.kdf_iterations)?;
        let salt_hex = hex_encode(&salt);
        let aad = key_check_aad(&salt_hex, opts.kdf_iterations, opts.chunk_size);
        let nonce_bytes = random_bytes::<12>()?;
        let cipher = Aes256Gcm::new_from_slice(&*keys.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: KEY_CHECK_PLAINTEXT,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|e| VaultError::Backup(format!("key_check encryption failed: {e}")))?;
        let mut kc = Vec::with_capacity(12 + ciphertext.len());
        kc.extend_from_slice(&nonce_bytes);
        kc.extend_from_slice(&ciphertext);

        let repo = BackupRepoMetadata {
            format: BACKUP_FORMAT_ID.to_string(),
            version: BACKUP_FORMAT_VERSION,
            encrypted: true,
            cipher: Some("AES-256-GCM+PBKDF2-HMAC-SHA256".to_string()),
            kdf_salt_hex: Some(salt_hex),
            kdf_iterations: Some(opts.kdf_iterations),
            key_check: Some(hex_encode(&kc)),
            chunk_size: opts.chunk_size,
        };
        (repo, Some(keys))
    } else {
        let repo = BackupRepoMetadata {
            format: BACKUP_FORMAT_ID.to_string(),
            version: BACKUP_FORMAT_VERSION,
            encrypted: false,
            cipher: None,
            kdf_salt_hex: None,
            kdf_iterations: None,
            key_check: None,
            chunk_size: opts.chunk_size,
        };
        (repo, None)
    };

    let json_bytes = serde_json::to_vec_pretty(&repo)
        .map_err(|e| VaultError::Backup(format!("failed to serialize repo.json: {e}")))?;
    atomic_write_file(&repo_json_path, &json_bytes)?;
    Ok((repo, keys_opt))
}

fn open_existing_repo(
    archive: &Path,
    passphrase: Option<&str>,
) -> Result<(BackupRepoMetadata, Option<DerivedKeys>), VaultError> {
    let repo_json_path = archive.join("repo.json");
    if !repo_json_path.is_file() {
        return Err(VaultError::Backup(format!(
            "backup repository metadata not found: {}",
            repo_json_path.display()
        )));
    }
    let raw = fs::read(&repo_json_path).map_err(|e| VaultError::Io {
        path: repo_json_path.clone(),
        source: e,
    })?;
    let repo: BackupRepoMetadata = serde_json::from_slice(&raw)
        .map_err(|e| VaultError::Backup(format!("corrupt repo.json: {e}")))?;

    if repo.format != BACKUP_FORMAT_ID || repo.version != BACKUP_FORMAT_VERSION {
        return Err(VaultError::Backup(format!(
            "unsupported backup repository format '{}' v{}",
            repo.format, repo.version
        )));
    }
    if !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&repo.chunk_size) {
        return Err(VaultError::Backup(format!(
            "invalid repository chunk_size {}",
            repo.chunk_size
        )));
    }

    if repo.encrypted {
        let pass = passphrase.ok_or_else(|| {
            VaultError::Backup(
                "repository is encrypted; provide a passphrase (--passphrase-env)".to_string(),
            )
        })?;
        let salt_hex = repo
            .kdf_salt_hex
            .as_deref()
            .ok_or_else(|| VaultError::Backup("encrypted repo missing kdf_salt_hex".to_string()))?;
        let salt_vec = hex_decode(salt_hex)?;
        let salt: [u8; 16] = salt_vec
            .try_into()
            .map_err(|_| VaultError::Backup("invalid kdf_salt_hex length".to_string()))?;
        let iterations = repo.kdf_iterations.ok_or_else(|| {
            VaultError::Backup("encrypted repo missing kdf_iterations".to_string())
        })?;
        let kc_hex = repo
            .key_check
            .as_deref()
            .ok_or_else(|| VaultError::Backup("encrypted repo missing key_check".to_string()))?;
        let kc_bytes = hex_decode(kc_hex)?;
        if kc_bytes.len() < 12 + 16 {
            return Err(VaultError::Backup("truncated repo key_check".to_string()));
        }
        let keys = DerivedKeys::derive(pass, &salt, iterations)?;
        let nonce_slice = kc_bytes
            .get(..12)
            .ok_or_else(|| VaultError::Backup("missing key_check nonce".to_string()))?;
        let ct_slice = kc_bytes
            .get(12..)
            .ok_or_else(|| VaultError::Backup("missing key_check ciphertext".to_string()))?;
        let aad = key_check_aad(salt_hex, iterations, repo.chunk_size);
        let cipher = Aes256Gcm::new_from_slice(&*keys.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let pt = cipher
            .decrypt(
                Nonce::from_slice(nonce_slice),
                Payload {
                    msg: ct_slice,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                VaultError::Backup(
                    "authentication failed: wrong passphrase or tampered repository metadata"
                        .to_string(),
                )
            })?;
        if pt.as_slice() != KEY_CHECK_PLAINTEXT {
            return Err(VaultError::Backup(
                "authentication failed: invalid key_check plaintext".to_string(),
            ));
        }
        Ok((repo, Some(keys)))
    } else {
        if passphrase.is_some() {
            return Err(VaultError::Backup(
                "passphrase supplied for an unencrypted backup repository".to_string(),
            ));
        }
        Ok((repo, None))
    }
}

fn key_check_aad(salt_hex: &str, iterations: u32, chunk_size: usize) -> String {
    format!("repo:v1:{salt_hex}:{iterations}:{chunk_size}")
}

fn encode_chunk_object(
    chunk: &[u8],
    object_id: &str,
    keys: Option<&DerivedKeys>,
) -> Result<Vec<u8>, VaultError> {
    let compressed = zlib_compress(chunk)?;
    let raw_len = chunk.len() as u64;

    if let Some(k) = keys {
        let nonce_bytes = random_bytes::<12>()?;
        let aad = object_aad(object_id, raw_len);
        let cipher = Aes256Gcm::new_from_slice(&*k.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &compressed,
                    aad: &aad,
                },
            )
            .map_err(|e| VaultError::Backup(format!("chunk encryption failed: {e}")))?;
        let mut out = Vec::with_capacity(8 + 8 + 12 + ciphertext.len());
        out.extend_from_slice(OBJ_MAGIC_ENCRYPTED);
        out.extend_from_slice(&raw_len.to_be_bytes());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    } else {
        let mut out = Vec::with_capacity(8 + 8 + compressed.len());
        out.extend_from_slice(OBJ_MAGIC_PLAIN);
        out.extend_from_slice(&raw_len.to_be_bytes());
        out.extend_from_slice(&compressed);
        Ok(out)
    }
}

fn decode_chunk_object(
    archive: &Path,
    chunk_ref: &BackupChunkRef,
    keys: Option<&DerivedKeys>,
    opts: &BackupRestoreOptions,
) -> Result<Vec<u8>, VaultError> {
    let obj_path = object_file_path(archive, &chunk_ref.object_id)?;
    let raw = fs::read(&obj_path).map_err(|e| {
        VaultError::Backup(format!(
            "missing or unreadable object '{}': {e}",
            chunk_ref.object_id
        ))
    })?;

    if let Some(k) = keys {
        if raw.len() < 8 + 8 + 12 + 16 {
            return Err(VaultError::Backup(format!(
                "truncated encrypted object '{}'",
                chunk_ref.object_id
            )));
        }
        if raw.get(..8) != Some(OBJ_MAGIC_ENCRYPTED.as_slice()) {
            return Err(VaultError::Backup(format!(
                "invalid magic in encrypted object '{}'",
                chunk_ref.object_id
            )));
        }
        let stored_raw_len = read_u64_be(&raw, 8)?;
        if stored_raw_len != chunk_ref.raw_len {
            return Err(VaultError::Backup(format!(
                "object '{}' length header mismatch",
                chunk_ref.object_id
            )));
        }
        let nonce_slice = raw
            .get(16..28)
            .ok_or_else(|| VaultError::Backup("missing object nonce".to_string()))?;
        let ciphertext = raw
            .get(28..)
            .ok_or_else(|| VaultError::Backup("missing object ciphertext".to_string()))?;
        let aad = object_aad(&chunk_ref.object_id, chunk_ref.raw_len);
        let cipher = Aes256Gcm::new_from_slice(&*k.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let compressed = cipher
            .decrypt(
                Nonce::from_slice(nonce_slice),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                VaultError::Backup(format!(
                    "AEAD authentication failed for object '{}': ciphertext tampered or wrong key",
                    chunk_ref.object_id
                ))
            })?;
        let decompressed =
            zlib_decompress_guarded(&compressed, opts.max_file_bytes, opts.max_compression_ratio)?;
        let plain_digest: [u8; 32] = Sha256::digest(&decompressed).into();
        let expected_id = k.keyed_object_id(&plain_digest);
        if expected_id != chunk_ref.object_id {
            return Err(VaultError::Backup(format!(
                "content-address verification failed for encrypted object '{}'",
                chunk_ref.object_id
            )));
        }
        Ok(decompressed)
    } else {
        if raw.len() < 16 {
            return Err(VaultError::Backup(format!(
                "truncated object '{}'",
                chunk_ref.object_id
            )));
        }
        if raw.get(..8) != Some(OBJ_MAGIC_PLAIN.as_slice()) {
            return Err(VaultError::Backup(format!(
                "invalid magic in unencrypted object '{}'",
                chunk_ref.object_id
            )));
        }
        let stored_raw_len = read_u64_be(&raw, 8)?;
        if stored_raw_len != chunk_ref.raw_len {
            return Err(VaultError::Backup(format!(
                "object '{}' length header mismatch",
                chunk_ref.object_id
            )));
        }
        let compressed = raw
            .get(16..)
            .ok_or_else(|| VaultError::Backup("missing object payload".to_string()))?;
        let decompressed =
            zlib_decompress_guarded(compressed, opts.max_file_bytes, opts.max_compression_ratio)?;
        let actual_id = hex_encode(&Sha256::digest(&decompressed));
        if actual_id != chunk_ref.object_id {
            return Err(VaultError::Backup(format!(
                "SHA-256 tamper detected in object '{}'",
                chunk_ref.object_id
            )));
        }
        Ok(decompressed)
    }
}

fn reconstruct_file_bytes(
    archive: &Path,
    entry: &BackupFileEntry,
    keys: Option<&DerivedKeys>,
    opts: &BackupRestoreOptions,
) -> Result<Vec<u8>, VaultError> {
    let mut out = Vec::with_capacity(entry.size.min(opts.max_file_bytes) as usize);
    for chunk_ref in &entry.chunks {
        let chunk = decode_chunk_object(archive, chunk_ref, keys, opts)?;
        if chunk.len() as u64 != chunk_ref.raw_len {
            return Err(VaultError::Backup(format!(
                "chunk '{}' raw length mismatch",
                chunk_ref.object_id
            )));
        }
        if (out.len() as u64).saturating_add(chunk.len() as u64) > opts.max_file_bytes {
            return Err(VaultError::Backup(format!(
                "reconstructed file exceeds max_file_bytes limit {}",
                opts.max_file_bytes
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn encode_snapshot_manifest(
    manifest: &BackupSnapshotManifest,
    keys: Option<&DerivedKeys>,
) -> Result<Vec<u8>, VaultError> {
    let json_bytes = serde_json::to_vec(manifest)
        .map_err(|e| VaultError::Backup(format!("failed to serialize snapshot manifest: {e}")))?;

    if let Some(k) = keys {
        let compressed = zlib_compress(&json_bytes)?;
        let nonce_bytes = random_bytes::<12>()?;
        let aad = snapshot_aad(&manifest.id);
        let cipher = Aes256Gcm::new_from_slice(&*k.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &compressed,
                    aad: &aad,
                },
            )
            .map_err(|e| VaultError::Backup(format!("snapshot encryption failed: {e}")))?;
        let mut out = Vec::with_capacity(8 + 12 + ct.len());
        out.extend_from_slice(SNAP_MAGIC_ENCRYPTED);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    } else {
        let digest = Sha256::digest(&json_bytes);
        let mut out = Vec::with_capacity(8 + 32 + json_bytes.len());
        out.extend_from_slice(SNAP_MAGIC_PLAIN);
        out.extend_from_slice(&digest);
        out.extend_from_slice(&json_bytes);
        Ok(out)
    }
}

fn load_snapshot_manifest(
    archive: &Path,
    snapshot_id: &str,
    keys: Option<&DerivedKeys>,
) -> Result<BackupSnapshotManifest, VaultError> {
    let snap_path = snapshot_file_path(archive, snapshot_id)?;
    let raw = fs::read(&snap_path).map_err(|e| {
        VaultError::Backup(format!(
            "snapshot '{snapshot_id}' not found or unreadable: {e}"
        ))
    })?;

    let json_bytes = if let Some(k) = keys {
        if raw.len() < 8 + 12 + 16 {
            return Err(VaultError::Backup(format!(
                "truncated encrypted snapshot '{snapshot_id}'"
            )));
        }
        if raw.get(..8) != Some(SNAP_MAGIC_ENCRYPTED.as_slice()) {
            return Err(VaultError::Backup(format!(
                "invalid magic in encrypted snapshot '{snapshot_id}'"
            )));
        }
        let nonce_slice = raw
            .get(8..20)
            .ok_or_else(|| VaultError::Backup("missing snapshot nonce".to_string()))?;
        let ct = raw
            .get(20..)
            .ok_or_else(|| VaultError::Backup("missing snapshot ciphertext".to_string()))?;
        let aad = snapshot_aad(snapshot_id);
        let cipher = Aes256Gcm::new_from_slice(&*k.enc_key)
            .map_err(|e| VaultError::Backup(format!("AES-256-GCM init error: {e}")))?;
        let compressed = cipher
            .decrypt(
                Nonce::from_slice(nonce_slice),
                Payload {
                    msg: ct,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                VaultError::Backup(format!(
                    "AEAD authentication failed for snapshot '{snapshot_id}': tampered or wrong passphrase"
                ))
            })?;
        zlib_decompress_guarded(
            &compressed,
            DEFAULT_MAX_TOTAL_BYTES,
            DEFAULT_MAX_COMPRESSION_RATIO,
        )?
    } else {
        if raw.len() < 40 {
            return Err(VaultError::Backup(format!(
                "truncated snapshot '{snapshot_id}'"
            )));
        }
        if raw.get(..8) != Some(SNAP_MAGIC_PLAIN.as_slice()) {
            return Err(VaultError::Backup(format!(
                "invalid magic in snapshot '{snapshot_id}'"
            )));
        }
        let stored_digest = raw
            .get(8..40)
            .ok_or_else(|| VaultError::Backup("missing snapshot digest".to_string()))?;
        let body = raw
            .get(40..)
            .ok_or_else(|| VaultError::Backup("missing snapshot body".to_string()))?;
        let actual_digest = Sha256::digest(body);
        if actual_digest.as_slice() != stored_digest {
            return Err(VaultError::Backup(format!(
                "SHA-256 tamper detected in snapshot manifest '{snapshot_id}'"
            )));
        }
        body.to_vec()
    };

    let manifest: BackupSnapshotManifest = serde_json::from_slice(&json_bytes)
        .map_err(|e| VaultError::Backup(format!("corrupt snapshot '{snapshot_id}' JSON: {e}")))?;
    if manifest.id != snapshot_id {
        return Err(VaultError::Backup(format!(
            "snapshot manifest ID mismatch: expected '{snapshot_id}', got '{}'",
            manifest.id
        )));
    }
    Ok(manifest)
}

fn object_aad(object_id: &str, raw_len: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(8 + object_id.len() + 8);
    aad.extend_from_slice(OBJ_MAGIC_ENCRYPTED);
    aad.extend_from_slice(object_id.as_bytes());
    aad.extend_from_slice(&raw_len.to_be_bytes());
    aad
}

fn snapshot_aad(snapshot_id: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(8 + snapshot_id.len());
    aad.extend_from_slice(SNAP_MAGIC_ENCRYPTED);
    aad.extend_from_slice(snapshot_id.as_bytes());
    aad
}

fn compute_tree_sha256(files: &BTreeMap<String, BackupFileEntry>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"obsidian-rs-tree-v1\n");
    for (path, entry) in files {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.size.to_be_bytes());
        hasher.update(entry.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hex_encode(&hasher.finalize())
}

fn verify_manifest_tree_hash(manifest: &BackupSnapshotManifest) -> Result<(), VaultError> {
    let recomputed = compute_tree_sha256(&manifest.files);
    if recomputed != manifest.tree_sha256 {
        return Err(VaultError::Backup(format!(
            "tree_sha256 mismatch in snapshot '{}'",
            manifest.id
        )));
    }
    Ok(())
}

fn object_file_path(archive: &Path, object_id: &str) -> Result<PathBuf, VaultError> {
    if object_id.len() != 64 || !object_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VaultError::Backup(format!(
            "invalid content-addressed object_id: '{object_id}'"
        )));
    }
    let shard = object_id
        .get(..2)
        .ok_or_else(|| VaultError::Backup("invalid object_id prefix".to_string()))?;
    Ok(archive
        .join("objects")
        .join(shard)
        .join(format!("{object_id}.obj")))
}

fn snapshot_file_path(archive: &Path, snapshot_id: &str) -> Result<PathBuf, VaultError> {
    validate_snapshot_id(snapshot_id)?;
    Ok(archive
        .join("snapshots")
        .join(format!("{snapshot_id}.snap")))
}

fn validate_snapshot_id(id: &str) -> Result<(), VaultError> {
    if id.is_empty() || id.len() > 128 || id == "latest" {
        return Err(VaultError::Backup(format!("invalid snapshot ID: '{id}'")));
    }
    if id.contains("..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(VaultError::Backup(format!(
            "snapshot ID contains disallowed characters: '{id}'"
        )));
    }
    Ok(())
}

fn resolve_snapshot_id(archive: &Path, id_or_latest: &str) -> Result<String, VaultError> {
    if id_or_latest.eq_ignore_ascii_case("latest") {
        read_head_snapshot_id(archive)?.ok_or_else(|| {
            VaultError::Backup("backup repository contains no snapshots (HEAD missing)".to_string())
        })
    } else {
        validate_snapshot_id(id_or_latest)?;
        Ok(id_or_latest.to_string())
    }
}

fn read_head_snapshot_id(archive: &Path) -> Result<Option<String>, VaultError> {
    let head = archive.join("HEAD");
    if !head.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&head).map_err(|e| VaultError::Io {
        path: head.clone(),
        source: e,
    })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_snapshot_id(trimmed)?;
    Ok(Some(trimmed.to_string()))
}

fn collect_snapshot_ids(archive: &Path) -> Result<BTreeSet<String>, VaultError> {
    let dir = archive.join("snapshots");
    let mut ids = BTreeSet::new();
    if !dir.is_dir() {
        return Ok(ids);
    }
    let entries = fs::read_dir(&dir).map_err(|e| VaultError::Io {
        path: dir.clone(),
        source: e,
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| VaultError::Io {
            path: dir.clone(),
            source: e,
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if let Some(stem) = name_str.strip_suffix(".snap") {
            ids.insert(stem.to_string());
        }
    }
    Ok(ids)
}

fn sum_object_store_bytes(archive: &Path) -> Result<u64, VaultError> {
    let objects_dir = archive.join("objects");
    if !objects_dir.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    let shards = fs::read_dir(&objects_dir).map_err(|e| VaultError::Io {
        path: objects_dir.clone(),
        source: e,
    })?;
    for shard_res in shards {
        let shard = shard_res.map_err(|e| VaultError::Io {
            path: objects_dir.clone(),
            source: e,
        })?;
        let shard_path = shard.path();
        if !shard_path.is_dir() {
            continue;
        }
        let objs = fs::read_dir(&shard_path).map_err(|e| VaultError::Io {
            path: shard_path.clone(),
            source: e,
        })?;
        for obj_res in objs {
            let obj = obj_res.map_err(|e| VaultError::Io {
                path: shard_path.clone(),
                source: e,
            })?;
            if let Ok(meta) = obj.metadata() {
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    Ok(total)
}

fn collect_vault_files_for_backup(
    root: &Path,
    dir: &Path,
    opts: &BackupOptions,
    total_bytes: &mut u64,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), VaultError> {
    let entries = fs::read_dir(dir).map_err(|e| VaultError::Io {
        path: dir.to_path_buf(),
        source: e,
    })?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry_res in entries {
        let entry = entry_res.map_err(|e| VaultError::Io {
            path: dir.to_path_buf(),
            source: e,
        })?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let meta = fs::symlink_metadata(&path).map_err(|e| VaultError::Io {
            path: path.clone(),
            source: e,
        })?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_vault_files_for_backup(root, &path, opts, total_bytes, out)?;
        } else if meta.is_file() {
            if out.len() >= opts.max_files {
                return Err(VaultError::Backup(format!(
                    "vault file count exceeds max_files limit {}",
                    opts.max_files
                )));
            }
            let bytes = fs::read(&path).map_err(|e| VaultError::Io {
                path: path.clone(),
                source: e,
            })?;
            *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
            if *total_bytes > opts.max_total_bytes {
                return Err(VaultError::Backup(format!(
                    "vault total size {} exceeds max_total_bytes limit {}",
                    *total_bytes, opts.max_total_bytes
                )));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| VaultError::InvalidPath(path.display().to_string()))?;
            let norm = normalize_vault_path(&rel.to_string_lossy());
            out.insert(norm, bytes);
        }
    }
    Ok(())
}

fn zlib_compress(data: &[u8]) -> Result<Vec<u8>, VaultError> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| VaultError::Backup(format!("zlib compress error: {e}")))?;
    encoder
        .finish()
        .map_err(|e| VaultError::Backup(format!("zlib finish error: {e}")))
}

fn zlib_decompress_guarded(
    compressed: &[u8],
    max_bytes: u64,
    max_ratio: usize,
) -> Result<Vec<u8>, VaultError> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| VaultError::Backup(format!("zlib decompress error: {e}")))?;
        if n == 0 {
            break;
        }
        if (out.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(VaultError::Backup(format!(
                "decompressed chunk exceeds max_bytes limit {max_bytes}"
            )));
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > 64 * 1024 && !compressed.is_empty() {
            let ratio = out.len() / compressed.len().max(1);
            if ratio > max_ratio {
                return Err(VaultError::Backup(format!(
                    "decompression ratio {ratio}x exceeds zip-bomb guard {max_ratio}x"
                )));
            }
        }
    }
    Ok(out)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut buf = [0u8; N];
    getrandom::getrandom(&mut buf).map_err(|e| VaultError::Backup(format!("CSPRNG error: {e}")))?;
    Ok(buf)
}

fn read_u64_be(data: &[u8], offset: usize) -> Result<u64, VaultError> {
    let slice = data
        .get(offset..offset + 8)
        .ok_or_else(|| VaultError::Backup("truncated u64 field".to_string()))?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| VaultError::Backup("invalid u64 field".to_string()))?;
    Ok(u64::from_be_bytes(arr))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_decode(hex: &str) -> Result<Vec<u8>, VaultError> {
    if !hex.len().is_multiple_of(2) {
        return Err(VaultError::Backup("odd-length hex string".to_string()));
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, VaultError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(VaultError::Backup(format!("invalid hex byte: {b}"))),
    }
}

fn current_utc_iso_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hh = rem / 3_600;
    let mm = (rem % 3_600) / 60;
    let ss = rem % 60;
    // Civil date from Unix days (Howard Hinnant algorithm)
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir =
            std::env::temp_dir().join(format!("obsidian_rs_backup_test_{prefix}_{pid}_{seq}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn fast_opts(passphrase: Option<&str>) -> BackupOptions {
        BackupOptions {
            passphrase: passphrase.map(ToString::to_string),
            kdf_iterations: 1_000,
            ..BackupOptions::default()
        }
    }

    #[test]
    fn backup_incremental_deduplication_and_point_in_time_restore() {
        for encrypted in [false, true] {
            let pass = if encrypted {
                Some("vault-passphrase-2026")
            } else {
                None
            };
            let archive = temp_test_dir(if encrypted {
                "enc_dedup"
            } else {
                "plain_dedup"
            });

            let mut v1: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            for i in 0..10 {
                v1.insert(
                    format!("Notes/Note_{i:02}.md"),
                    format!("# Note {i}\n\nInitial content for note {i}.\n").into_bytes(),
                );
            }

            let rep1 = create_backup_from_memory(&v1, &archive, &fast_opts(pass)).expect("snap1");
            assert_eq!(rep1.file_count, 10);
            assert_eq!(rep1.new_chunks_stored, 10);
            assert_eq!(rep1.reused_chunks, 0);
            assert_eq!(rep1.encrypted, encrypted);

            // Edit only 1 note out of 10 -> 2nd snapshot MUST store only 1 new chunk and reuse 9!
            let mut v2 = v1.clone();
            v2.insert(
                "Notes/Note_03.md".to_string(),
                b"# Note 3\n\nUpdated content in version 2!\n".to_vec(),
            );
            let rep2 = create_backup_from_memory(&v2, &archive, &fast_opts(pass)).expect("snap2");
            assert_eq!(rep2.parent_id.as_deref(), Some(rep1.snapshot_id.as_str()));
            assert_eq!(rep2.new_chunks_stored, 1);
            assert_eq!(rep2.reused_chunks, 9);
            assert!((rep2.dedup_ratio_pct - 90.0).abs() < 0.01);

            // Verify entire archive
            let vrep = verify_backup(
                &archive,
                None,
                pass,
                &BackupRestoreOptions {
                    passphrase: pass.map(ToString::to_string),
                    ..BackupRestoreOptions::default()
                },
            )
            .expect("verify");
            assert!(vrep.valid, "errors: {:?}", vrep.errors);
            assert_eq!(vrep.snapshots_verified, 2);
            assert_eq!(vrep.objects_verified, 11);

            // Point-in-time restore of snap1 recovers original v1
            let restore_opts = BackupRestoreOptions {
                passphrase: pass.map(ToString::to_string),
                ..BackupRestoreOptions::default()
            };
            let (restored_v1, rrep1) =
                restore_backup_to_memory(&archive, &rep1.snapshot_id, &restore_opts).expect("r1");
            assert_eq!(restored_v1, v1);
            assert_eq!(rrep1.file_count, 10);

            // Point-in-time restore of `latest` recovers v2
            let (restored_v2, _) =
                restore_backup_to_memory(&archive, "latest", &restore_opts).expect("r2");
            assert_eq!(restored_v2, v2);

            let _ = fs::remove_dir_all(&archive);
        }
    }

    #[test]
    fn backup_encrypted_wrong_passphrase_and_tamper_rejection() {
        let archive = temp_test_dir("enc_tamper");
        let pass = "correct-horse-battery-staple";

        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        files.insert("A.md".to_string(), b"Secret Alpha Content".to_vec());
        files.insert("B.md".to_string(), b"Secret Beta Content".to_vec());

        let rep = create_backup_from_memory(&files, &archive, &fast_opts(Some(pass))).expect("bak");

        // 1. Wrong passphrase rejected immediately
        let wrong_opts = BackupRestoreOptions {
            passphrase: Some("wrong-passphrase".to_string()),
            ..BackupRestoreOptions::default()
        };
        assert!(restore_backup_to_memory(&archive, &rep.snapshot_id, &wrong_opts).is_err());
        assert!(verify_backup(&archive, None, Some("wrong-passphrase"), &wrong_opts).is_err());
        assert!(create_backup_from_memory(&files, &archive, &fast_opts(Some("wrong"))).is_err());
        assert!(verify_backup(&archive, None, None, &BackupRestoreOptions::default()).is_err());

        // 2. Flip 1 bit in an object ciphertext -> verify & restore MUST detect tamper
        let mut obj_paths: Vec<PathBuf> = Vec::new();
        for shard in fs::read_dir(archive.join("objects")).expect("objects") {
            let shard_path = shard.expect("shard").path();
            if shard_path.is_dir() {
                for obj in fs::read_dir(shard_path).expect("shard dir") {
                    obj_paths.push(obj.expect("obj").path());
                }
            }
        }
        obj_paths.sort();
        assert_eq!(obj_paths.len(), 2);

        let orig_obj0 = fs::read(&obj_paths[0]).expect("read obj0");
        let mut flipped = orig_obj0.clone();
        if let Some(last) = flipped.last_mut() {
            *last ^= 0x01;
        }
        fs::write(&obj_paths[0], &flipped).expect("write flipped");

        let right_opts = BackupRestoreOptions {
            passphrase: Some(pass.to_string()),
            ..BackupRestoreOptions::default()
        };
        assert!(restore_backup_to_memory(&archive, &rep.snapshot_id, &right_opts).is_err());
        let vrep = verify_backup(&archive, None, Some(pass), &right_opts).expect("verify");
        assert!(!vrep.valid);
        assert!(!vrep.errors.is_empty());

        // Restore obj0, then swap obj0 and obj1 -> AEAD AAD MUST reject object swap!
        fs::write(&obj_paths[0], &orig_obj0).expect("restore obj0");
        let orig_obj1 = fs::read(&obj_paths[1]).expect("read obj1");
        fs::write(&obj_paths[0], &orig_obj1).expect("swap 0<-1");
        fs::write(&obj_paths[1], &orig_obj0).expect("swap 1<-0");
        assert!(restore_backup_to_memory(&archive, &rep.snapshot_id, &right_opts).is_err());

        // Restore both objects, then flip 1 bit in snapshot manifest -> MUST reject!
        fs::write(&obj_paths[0], &orig_obj0).expect("restore obj0");
        fs::write(&obj_paths[1], &orig_obj1).expect("restore obj1");
        let snap_path = archive
            .join("snapshots")
            .join(format!("{}.snap", rep.snapshot_id));
        let mut snap_bytes = fs::read(&snap_path).expect("read snap");
        if let Some(last) = snap_bytes.last_mut() {
            *last ^= 0x80;
        }
        fs::write(&snap_path, &snap_bytes).expect("write tampered snap");
        assert!(restore_backup_to_memory(&archive, &rep.snapshot_id, &right_opts).is_err());

        let _ = fs::remove_dir_all(&archive);
    }

    #[test]
    fn backup_diff_and_multi_chunk_dedup() {
        let archive = temp_test_dir("diff_chunks");
        let mut opts = fast_opts(Some("diff-key"));
        opts.chunk_size = 1024;

        let mut big = vec![b'A'; 1024];
        big.extend_from_slice(&vec![b'B'; 1024]);
        big.extend_from_slice(&vec![b'C'; 1024]);

        let mut v1 = BTreeMap::new();
        v1.insert("Keep.md".to_string(), b"unchanged".to_vec());
        v1.insert("Drop.md".to_string(), b"will be deleted".to_vec());
        v1.insert("Large.md".to_string(), big.clone());

        let r1 = create_backup_from_memory(&v1, &archive, &opts).expect("r1");
        assert_eq!(r1.new_chunks_stored, 5); // Keep(1) + Drop(1) + Large(3)

        // Modify only the middle 1 KiB chunk of Large.md, drop Drop.md, add New.md
        let mut big2 = big;
        for byte in big2.iter_mut().take(2048).skip(1024) {
            *byte = b'Z';
        }
        let mut v2 = BTreeMap::new();
        v2.insert("Keep.md".to_string(), b"unchanged".to_vec());
        v2.insert("Large.md".to_string(), big2.clone());
        v2.insert("New.md".to_string(), b"brand new note".to_vec());

        let r2 = create_backup_from_memory(&v2, &archive, &opts).expect("r2");
        // Keep(reused) + Large chunk 0(reused) + Large chunk 1(NEW) + Large chunk 2(reused) + New(NEW)
        assert_eq!(r2.reused_chunks, 3);
        assert_eq!(r2.new_chunks_stored, 2);

        let diff =
            diff_backup_snapshots(&archive, &r1.snapshot_id, &r2.snapshot_id, Some("diff-key"))
                .expect("diff");
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].path, "New.md");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].path, "Drop.md");
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.modified[0].path, "Large.md");
        assert_eq!(diff.unchanged_count, 1);

        let _ = fs::remove_dir_all(&archive);
    }

    fn cached_proptest_keys() -> &'static DerivedKeys {
        static KEYS: std::sync::OnceLock<DerivedKeys> = std::sync::OnceLock::new();
        KEYS.get_or_init(|| {
            let salt = [0x42u8; 16];
            DerivedKeys::derive("proptest-secret-key", &salt, 1_000).expect("derive")
        })
    }

    proptest! {
        #[test]
        fn prop_encrypted_chunk_aead_roundtrip_and_bitflip_rejection(
            payload in proptest::collection::vec(any::<u8>(), 0..2048),
            flip_pos in 0usize..4096,
            flip_bit in 0u8..8
        ) {
            let keys = cached_proptest_keys();
            let plain_digest: [u8; 32] = Sha256::digest(&payload).into();
            let object_id = keys.keyed_object_id(&plain_digest);
            let encoded = encode_chunk_object(&payload, &object_id, Some(keys)).expect("encode");

            // Decode using an in-memory decrypt check matching decode_chunk_object
            let stored_raw_len = read_u64_be(&encoded, 8).expect("len");
            prop_assert_eq!(stored_raw_len, payload.len() as u64);
            let nonce = &encoded[16..28];
            let ct = &encoded[28..];
            let aad = object_aad(&object_id, payload.len() as u64);
            let cipher = Aes256Gcm::new_from_slice(&*keys.enc_key).expect("cipher");
            let decomp_in = cipher
                .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &aad })
                .expect("decrypt");
            let roundtrip = zlib_decompress_guarded(&decomp_in, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_COMPRESSION_RATIO).expect("decomp");
            prop_assert_eq!(roundtrip, payload);

            // Flipping ANY single bit in nonce or ciphertext MUST fail AEAD authentication!
            let mut tampered = encoded.clone();
            let idx = 16 + (flip_pos % (tampered.len() - 16));
            tampered[idx] ^= 1u8 << flip_bit;
            let t_nonce = &tampered[16..28];
            let t_ct = &tampered[28..];
            let dec_res = cipher.decrypt(
                Nonce::from_slice(t_nonce),
                Payload {
                    msg: t_ct,
                    aad: &aad,
                },
            );
            prop_assert!(dec_res.is_err());
        }

        #[test]
        fn prop_snapshot_id_validation_rejects_traversal(
            raw in "[a-zA-Z0-9._/\\\\-]{0,64}"
        ) {
            let res = validate_snapshot_id(&raw);
            if raw.contains('/') || raw.contains('\\') || raw.contains("..") || raw.is_empty() || raw == "latest" {
                prop_assert!(res.is_err());
            }
        }
    }
}
