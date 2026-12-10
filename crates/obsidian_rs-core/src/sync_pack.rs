use crate::crdt::crdt_merge_notes;
use crate::error::VaultError;
use crate::git_merge::{run_git_merge_driver_in_memory, GitMergeDriverOptions, GitMergeStrategy};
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
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub const MERKLE_MANIFEST_FORMAT: &str = "obsidian-rs-merkle-manifest-v1";
pub const SYNC_PACK_FORMAT: &str = "obsidian-rs-sync-pack-v1";
pub const SYNC_PACK_MAGIC: &[u8; 8] = b"OBRSYNC1";
pub const SYNC_PACK_VERSION: u16 = 1;

const FLAG_ZLIB: u8 = 0x01;
const FLAG_ENCRYPTED_AES256GCM: u8 = 0x02;
const KDF_PBKDF2_SHA256: u8 = 1;
const HEADER_LEN: usize = 44;
const GCM_TAG_LEN: usize = 16;
const MIN_KDF_ITERATIONS: u32 = 1_000;
const MAX_KDF_ITERATIONS: u32 = 2_000_000;
const MAX_PATH_BYTES: usize = 4_096;

/// Per-file content digest entry inside a deterministic `VaultMerkleManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleFileEntry {
    pub sha256: String,
    pub size: u64,
    pub is_markdown: bool,
}

/// Deterministic hierarchical Merkle manifest capturing a point-in-time vault state.
///
/// Can be serialized as a peer manifest JSON file (`--write-manifest` / `--peer-manifest`) so
/// another peer can compute a minimal content-hash delta bundle without transferring unchanged files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultMerkleManifest {
    pub format: String,
    pub version: u16,
    pub created_at: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub merkle_root: String,
    pub dir_hashes: BTreeMap<String, String>,
    pub files: BTreeMap<String, MerkleFileEntry>,
}

/// Kind of delta file entry carried inside a sync pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDeltaKind {
    Added,
    Modified,
}

/// Metadata for a single added or modified file included in a sync pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPackEntryMeta {
    pub path: String,
    pub kind: SyncDeltaKind,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    pub has_base_content: bool,
    pub is_markdown: bool,
}

/// Explicit delete tombstone for a file present in the base/peer state and removed in the current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTombstone {
    pub path: String,
    pub base_sha256: String,
    pub deleted_at: String,
}

/// Signed/verified manifest embedded inside every Merkle delta sync pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPackManifest {
    pub format: String,
    pub version: u16,
    pub created_at: String,
    pub base_merkle_root: String,
    pub target_merkle_root: String,
    pub source_file_count: usize,
    pub unchanged_count: usize,
    pub pruned_subtrees: usize,
    pub entries: Vec<SyncPackEntryMeta>,
    pub tombstones: Vec<SyncTombstone>,
    pub payload_sha256: String,
}

/// Decoded and verified in-memory sync pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSyncPack {
    pub encrypted: bool,
    pub manifest: SyncPackManifest,
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub base_blobs: BTreeMap<String, Vec<u8>>,
}

/// Options controlling Merkle delta sync pack creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPackOptions {
    /// Optional passphrase enabling AES-256-GCM AEAD encryption + PBKDF2-HMAC-SHA256 KDF.
    #[serde(default, skip_serializing)]
    pub passphrase: Option<String>,
    /// PBKDF2-HMAC-SHA256 iteration count (when `passphrase` is set).
    pub kdf_iterations: u32,
    /// Include ancestor bytes for modified Markdown files (when created from two snapshots)
    /// to allow exact 3-way semantic+CRDT merges on diverged targets.
    pub include_base_for_merge: bool,
    /// Optional deterministic ISO-8601 UTC timestamp override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// Resource limits.
    pub max_files: usize,
    pub max_total_bytes: u64,
    /// Deterministic salt/nonce overrides for testing only (defaults use OS CSPRNG).
    #[serde(default, skip_serializing)]
    pub deterministic_salt: Option<[u8; 16]>,
    #[serde(default, skip_serializing)]
    pub deterministic_nonce: Option<[u8; 12]>,
}

impl Default for SyncPackOptions {
    fn default() -> Self {
        Self {
            passphrase: None,
            kdf_iterations: DEFAULT_KDF_ITERATIONS,
            include_base_for_merge: true,
            timestamp: None,
            max_files: DEFAULT_MAX_FILES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            deterministic_salt: None,
            deterministic_nonce: None,
        }
    }
}

/// Options controlling sync pack verification and application onto a target vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncApplyOptions {
    /// Passphrase required when applying an AEAD-encrypted sync pack.
    #[serde(default, skip_serializing)]
    pub passphrase: Option<String>,
    /// Merge strategy invoked when a target Markdown note has diverged from `base_sha256`.
    pub merge_strategy: GitMergeStrategy,
    /// Preview all actions without mutating the target vault.
    pub dry_run: bool,
    /// If `false` (default), delete tombstones skip files that were modified locally after `base_sha256`.
    /// If `true`, delete tombstones remove the target file even if modified locally.
    pub force_delete: bool,
    /// Decompression & payload safety caps.
    pub max_total_bytes: u64,
    pub max_file_bytes: u64,
    pub max_files: usize,
    pub max_compression_ratio: usize,
}

impl Default for SyncApplyOptions {
    fn default() -> Self {
        Self {
            passphrase: None,
            merge_strategy: GitMergeStrategy::Hybrid,
            dry_run: false,
            force_delete: false,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_files: DEFAULT_MAX_FILES,
            max_compression_ratio: DEFAULT_MAX_COMPRESSION_RATIO,
        }
    }
}

/// Summary report returned after generating a Merkle delta sync pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPackReport {
    pub format: String,
    pub encrypted: bool,
    pub cipher: Option<String>,
    pub base_merkle_root: String,
    pub target_merkle_root: String,
    pub total_source_files: usize,
    pub unchanged_files: usize,
    pub pruned_subtrees: usize,
    pub added_files: usize,
    pub modified_files: usize,
    pub deleted_tombstones: usize,
    pub full_vault_bytes: u64,
    pub delta_raw_bytes: u64,
    pub pack_bytes: u64,
    /// `pack_bytes / full_vault_bytes` (0.0 when source vault is empty).
    pub delta_ratio: f64,
    pub pack_sha256: String,
    pub payload_sha256: String,
    pub added_paths: Vec<String>,
    pub modified_paths: Vec<String>,
    pub deleted_paths: Vec<String>,
}

/// Kind of action executed on a single path during `sync-apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncActionKind {
    Added,
    Updated,
    Merged,
    MergedWithConflicts,
    Deleted,
    DeleteSkippedModified,
    Unchanged,
}

/// Per-file apply record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncApplyAction {
    pub path: String,
    pub action: SyncActionKind,
    pub conflicts: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Summary report returned after verifying or applying a Merkle delta sync pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncApplyReport {
    pub dry_run: bool,
    pub encrypted: bool,
    pub strategy: GitMergeStrategy,
    pub base_merkle_root: String,
    pub expected_target_merkle_root: String,
    pub resulting_merkle_root: String,
    pub added: usize,
    pub updated: usize,
    pub merged: usize,
    pub deleted: usize,
    pub delete_skipped_modified: usize,
    pub unchanged: usize,
    pub conflict_files: Vec<String>,
    pub actions: Vec<SyncApplyAction>,
}

/// Build a deterministic `VaultMerkleManifest` from an in-memory map (`rel_path -> raw bytes`).
pub fn build_merkle_manifest_from_memory(
    files: &BTreeMap<String, Vec<u8>>,
    timestamp: Option<&str>,
) -> Result<VaultMerkleManifest, VaultError> {
    let mut entries: BTreeMap<String, MerkleFileEntry> = BTreeMap::new();
    let mut total_bytes = 0u64;

    for (raw_path, bytes) in files {
        let safe_path = validate_safe_vault_rel_path(raw_path)?;
        let sha256 = sha256_hex(bytes);
        let size = bytes.len() as u64;
        total_bytes = total_bytes.saturating_add(size);
        let is_markdown = is_markdown_path(&safe_path);
        if entries
            .insert(
                safe_path.clone(),
                MerkleFileEntry {
                    sha256,
                    size,
                    is_markdown,
                },
            )
            .is_some()
        {
            return Err(VaultError::SyncPack(format!(
                "duplicate normalized path in vault: {safe_path}"
            )));
        }
    }

    let dir_hashes = compute_directory_merkle_hashes(&entries);
    let merkle_root = dir_hashes
        .get("")
        .cloned()
        .unwrap_or_else(|| sha256_hex(b"dir\0\0"));
    let created_at = timestamp
        .map(ToString::to_string)
        .unwrap_or_else(current_utc_iso_timestamp);

    Ok(VaultMerkleManifest {
        format: MERKLE_MANIFEST_FORMAT.to_string(),
        version: SYNC_PACK_VERSION,
        created_at,
        file_count: entries.len(),
        total_bytes,
        merkle_root,
        dir_hashes,
        files: entries,
    })
}

/// Build a deterministic `VaultMerkleManifest` by walking a vault directory on disk
/// (skipping hidden dotfiles and symlinks).
pub fn build_merkle_manifest(
    vault_root: impl AsRef<Path>,
    timestamp: Option<&str>,
) -> Result<VaultMerkleManifest, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }
    let mut files = BTreeMap::new();
    let mut total_bytes = 0u64;
    collect_vault_bytes(
        root,
        root,
        DEFAULT_MAX_FILES,
        DEFAULT_MAX_TOTAL_BYTES,
        &mut total_bytes,
        &mut files,
    )?;
    build_merkle_manifest_from_memory(&files, timestamp)
}

/// Create a deterministic Merkle delta sync pack in memory between two vault snapshots
/// (`base_files -> current_files`).
///
/// Only added/modified files plus explicit delete tombstones are packed (unchanged files are
/// omitted). When `opts.include_base_for_merge` is `true`, modified Markdown files also carry
/// their ancestor text so `apply_sync_pack` can run a true 3-way semantic+CRDT merge if the
/// target vault has concurrently modified the same note.
pub fn create_sync_pack_from_memory(
    base_files: &BTreeMap<String, Vec<u8>>,
    current_files: &BTreeMap<String, Vec<u8>>,
    opts: &SyncPackOptions,
) -> Result<(Vec<u8>, SyncPackReport), VaultError> {
    let ts = opts.timestamp.as_deref();
    let base_manifest = build_merkle_manifest_from_memory(base_files, ts)?;
    let mut canonical_base: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (p, b) in base_files {
        canonical_base.insert(validate_safe_vault_rel_path(p)?, b.clone());
    }
    create_sync_pack_against_manifest_internal(
        &base_manifest,
        Some(&canonical_base),
        current_files,
        opts,
    )
}

/// Create a deterministic Merkle delta sync pack in memory comparing `current_files` against
/// a saved `peer_manifest` (without needing access to the peer's full file contents).
pub fn create_sync_pack_against_manifest_in_memory(
    peer_manifest: &VaultMerkleManifest,
    current_files: &BTreeMap<String, Vec<u8>>,
    opts: &SyncPackOptions,
) -> Result<(Vec<u8>, SyncPackReport), VaultError> {
    create_sync_pack_against_manifest_internal(peer_manifest, None, current_files, opts)
}

/// Create a Merkle delta sync pack on disk comparing two vault directories (`base_vault -> current_vault`)
/// and atomically write it to `output_pack`.
pub fn create_sync_pack(
    base_vault: impl AsRef<Path>,
    current_vault: impl AsRef<Path>,
    output_pack: impl AsRef<Path>,
    opts: &SyncPackOptions,
) -> Result<SyncPackReport, VaultError> {
    let base_root = base_vault.as_ref();
    let cur_root = current_vault.as_ref();
    if !base_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(base_root.to_path_buf()));
    }
    if !cur_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(cur_root.to_path_buf()));
    }
    let mut base_files = BTreeMap::new();
    let mut base_total = 0u64;
    collect_vault_bytes(
        base_root,
        base_root,
        opts.max_files,
        opts.max_total_bytes,
        &mut base_total,
        &mut base_files,
    )?;

    let mut cur_files = BTreeMap::new();
    let mut cur_total = 0u64;
    collect_vault_bytes(
        cur_root,
        cur_root,
        opts.max_files,
        opts.max_total_bytes,
        &mut cur_total,
        &mut cur_files,
    )?;

    let (blob, report) = create_sync_pack_from_memory(&base_files, &cur_files, opts)?;
    atomic_write_file(output_pack.as_ref(), &blob)?;
    Ok(report)
}

/// Create a Merkle delta sync pack on disk comparing `current_vault` against a saved
/// `VaultMerkleManifest` JSON and atomically write it to `output_pack`.
pub fn create_sync_pack_against_manifest(
    peer_manifest: &VaultMerkleManifest,
    current_vault: impl AsRef<Path>,
    output_pack: impl AsRef<Path>,
    opts: &SyncPackOptions,
) -> Result<SyncPackReport, VaultError> {
    let cur_root = current_vault.as_ref();
    if !cur_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(cur_root.to_path_buf()));
    }
    let mut cur_files = BTreeMap::new();
    let mut cur_total = 0u64;
    collect_vault_bytes(
        cur_root,
        cur_root,
        opts.max_files,
        opts.max_total_bytes,
        &mut cur_total,
        &mut cur_files,
    )?;
    let (blob, report) =
        create_sync_pack_against_manifest_in_memory(peer_manifest, &cur_files, opts)?;
    atomic_write_file(output_pack.as_ref(), &blob)?;
    Ok(report)
}

fn create_sync_pack_against_manifest_internal(
    base_manifest: &VaultMerkleManifest,
    base_contents: Option<&BTreeMap<String, Vec<u8>>>,
    current_files: &BTreeMap<String, Vec<u8>>,
    opts: &SyncPackOptions,
) -> Result<(Vec<u8>, SyncPackReport), VaultError> {
    if current_files.len() > opts.max_files {
        return Err(VaultError::SyncPack(format!(
            "source vault file count {} exceeds max_files {}",
            current_files.len(),
            opts.max_files
        )));
    }

    let mut canonical_current: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut full_vault_bytes = 0u64;
    for (p, b) in current_files {
        let safe = validate_safe_vault_rel_path(p)?;
        full_vault_bytes = full_vault_bytes.saturating_add(b.len() as u64);
        if full_vault_bytes > opts.max_total_bytes {
            return Err(VaultError::SyncPack(format!(
                "source vault size {} exceeds max_total_bytes {}",
                full_vault_bytes, opts.max_total_bytes
            )));
        }
        if canonical_current.insert(safe.clone(), b.clone()).is_some() {
            return Err(VaultError::SyncPack(format!(
                "duplicate normalized path in source vault: {safe}"
            )));
        }
    }

    let created_at = opts
        .timestamp
        .clone()
        .unwrap_or_else(current_utc_iso_timestamp);
    let current_manifest =
        build_merkle_manifest_from_memory(&canonical_current, Some(&created_at))?;

    // Count unchanged subtrees via hierarchical Merkle directory hashes
    let mut pruned_subtrees = 0usize;
    for (dir, cur_hash) in &current_manifest.dir_hashes {
        if base_manifest.dir_hashes.get(dir) == Some(cur_hash) {
            pruned_subtrees += 1;
        }
    }

    let mut entries: Vec<SyncPackEntryMeta> = Vec::new();
    let mut tombstones: Vec<SyncTombstone> = Vec::new();
    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut base_blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut unchanged_count = 0usize;
    let mut added_paths: Vec<String> = Vec::new();
    let mut modified_paths: Vec<String> = Vec::new();
    let mut deleted_paths: Vec<String> = Vec::new();
    let mut delta_raw_bytes = 0u64;

    if base_manifest.merkle_root == current_manifest.merkle_root {
        unchanged_count = current_manifest.file_count;
    } else {
        for (path, cur_meta) in &current_manifest.files {
            let Some(cur_bytes) = canonical_current.get(path) else {
                continue;
            };
            match base_manifest.files.get(path) {
                None => {
                    delta_raw_bytes = delta_raw_bytes.saturating_add(cur_meta.size);
                    entries.push(SyncPackEntryMeta {
                        path: path.clone(),
                        kind: SyncDeltaKind::Added,
                        size: cur_meta.size,
                        sha256: cur_meta.sha256.clone(),
                        base_sha256: None,
                        has_base_content: false,
                        is_markdown: cur_meta.is_markdown,
                    });
                    blobs.insert(path.clone(), cur_bytes.clone());
                    added_paths.push(path.clone());
                }
                Some(base_meta) if base_meta.sha256 == cur_meta.sha256 => {
                    unchanged_count += 1;
                }
                Some(base_meta) => {
                    let mut has_base_content = false;
                    if opts.include_base_for_merge && cur_meta.is_markdown {
                        if let Some(base_bytes) = base_contents.and_then(|m| m.get(path)) {
                            base_blobs.insert(path.clone(), base_bytes.clone());
                            has_base_content = true;
                        }
                    }
                    delta_raw_bytes = delta_raw_bytes.saturating_add(cur_meta.size);
                    entries.push(SyncPackEntryMeta {
                        path: path.clone(),
                        kind: SyncDeltaKind::Modified,
                        size: cur_meta.size,
                        sha256: cur_meta.sha256.clone(),
                        base_sha256: Some(base_meta.sha256.clone()),
                        has_base_content,
                        is_markdown: cur_meta.is_markdown,
                    });
                    blobs.insert(path.clone(), cur_bytes.clone());
                    modified_paths.push(path.clone());
                }
            }
        }

        for (path, base_meta) in &base_manifest.files {
            if !current_manifest.files.contains_key(path) {
                tombstones.push(SyncTombstone {
                    path: path.clone(),
                    base_sha256: base_meta.sha256.clone(),
                    deleted_at: created_at.clone(),
                });
                deleted_paths.push(path.clone());
            }
        }
    }

    let payload_sha256 = compute_payload_sha256(&blobs, &base_blobs);
    let manifest = SyncPackManifest {
        format: SYNC_PACK_FORMAT.to_string(),
        version: SYNC_PACK_VERSION,
        created_at,
        base_merkle_root: base_manifest.merkle_root.clone(),
        target_merkle_root: current_manifest.merkle_root.clone(),
        source_file_count: current_manifest.file_count,
        unchanged_count,
        pruned_subtrees,
        entries,
        tombstones,
        payload_sha256: payload_sha256.clone(),
    };

    let pack_bytes = encode_sync_pack(&manifest, &blobs, &base_blobs, opts)?;
    let encrypted = opts.passphrase.is_some();
    let pack_sha256 = sha256_hex(&pack_bytes);
    let delta_ratio = if full_vault_bytes == 0 {
        0.0
    } else {
        (pack_bytes.len() as f64) / (full_vault_bytes as f64)
    };

    let report = SyncPackReport {
        format: SYNC_PACK_FORMAT.to_string(),
        encrypted,
        cipher: if encrypted {
            Some("AES-256-GCM+PBKDF2-HMAC-SHA256".to_string())
        } else {
            None
        },
        base_merkle_root: manifest.base_merkle_root,
        target_merkle_root: manifest.target_merkle_root,
        total_source_files: current_manifest.file_count,
        unchanged_files: unchanged_count,
        pruned_subtrees,
        added_files: added_paths.len(),
        modified_files: modified_paths.len(),
        deleted_tombstones: deleted_paths.len(),
        full_vault_bytes,
        delta_raw_bytes,
        pack_bytes: pack_bytes.len() as u64,
        delta_ratio,
        pack_sha256,
        payload_sha256,
        added_paths,
        modified_paths,
        deleted_paths,
    };

    Ok((pack_bytes, report))
}

/// Authenticate, decrypt (if encrypted), decompress (with zip-bomb guards), and SHA-256 verify
/// a Merkle delta sync pack in memory.
pub fn decode_and_verify_sync_pack(
    pack_bytes: &[u8],
    opts: &SyncApplyOptions,
) -> Result<DecodedSyncPack, VaultError> {
    if pack_bytes.len() < HEADER_LEN {
        return Err(VaultError::SyncPack(
            "sync pack is truncated or smaller than header".to_string(),
        ));
    }
    let header = pack_bytes
        .get(..HEADER_LEN)
        .ok_or_else(|| VaultError::SyncPack("missing sync pack header".to_string()))?;
    let body = pack_bytes
        .get(HEADER_LEN..)
        .ok_or_else(|| VaultError::SyncPack("missing sync pack body".to_string()))?;

    if header.get(..8) != Some(SYNC_PACK_MAGIC.as_slice()) {
        return Err(VaultError::SyncPack(
            "invalid sync pack magic bytes".to_string(),
        ));
    }
    let version = read_u16_be(header, 8)?;
    if version != SYNC_PACK_VERSION {
        return Err(VaultError::SyncPack(format!(
            "unsupported sync pack version: {version}"
        )));
    }
    let flags = *header
        .get(10)
        .ok_or_else(|| VaultError::SyncPack("missing sync pack flags".to_string()))?;
    if flags & FLAG_ZLIB == 0 {
        return Err(VaultError::SyncPack(format!(
            "unsupported sync pack compression flags: {flags:#x}"
        )));
    }
    let encrypted = (flags & FLAG_ENCRYPTED_AES256GCM) != 0;

    let compressed = if encrypted {
        if body.len() < GCM_TAG_LEN {
            return Err(VaultError::SyncPack(
                "encrypted sync pack ciphertext is truncated".to_string(),
            ));
        }
        let pass = opts.passphrase.as_deref().ok_or_else(|| {
            VaultError::SyncPack("sync pack is encrypted; passphrase is required".to_string())
        })?;
        if pass.is_empty() {
            return Err(VaultError::SyncPack(
                "passphrase must not be empty".to_string(),
            ));
        }
        let kdf_id = *header
            .get(11)
            .ok_or_else(|| VaultError::SyncPack("missing kdf_id".to_string()))?;
        if kdf_id != KDF_PBKDF2_SHA256 {
            return Err(VaultError::SyncPack(format!(
                "unsupported sync pack KDF id: {kdf_id}"
            )));
        }
        let kdf_iterations = read_u32_be(header, 12)?;
        if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&kdf_iterations) {
            return Err(VaultError::SyncPack(format!(
                "sync pack kdf_iterations {kdf_iterations} out of allowed bounds"
            )));
        }
        let salt = header
            .get(16..32)
            .ok_or_else(|| VaultError::SyncPack("missing salt in header".to_string()))?;
        let nonce_bytes = header
            .get(32..44)
            .ok_or_else(|| VaultError::SyncPack("missing nonce in header".to_string()))?;

        let mut key = Zeroizing::new([0u8; 32]);
        pbkdf2::pbkdf2_hmac::<Sha256>(pass.as_bytes(), salt, kdf_iterations, key.as_mut());
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| VaultError::SyncPack("failed to initialize AES-256-GCM".to_string()))?;
        let nonce = Nonce::from_slice(nonce_bytes);
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: body,
                    aad: header,
                },
            )
            .map_err(|_| {
                VaultError::SyncPack(
                    "AEAD authentication failed (wrong passphrase or tampered sync pack)"
                        .to_string(),
                )
            })?
    } else {
        let expected_digest = header
            .get(12..44)
            .ok_or_else(|| VaultError::SyncPack("missing header SHA-256".to_string()))?;
        let actual_digest = Sha256::digest(body);
        if actual_digest.as_slice() != expected_digest {
            return Err(VaultError::SyncPack(
                "sync pack SHA-256 verification failed (corrupted or tampered bundle)".to_string(),
            ));
        }
        body.to_vec()
    };

    let raw = decompress_bounded(&compressed, opts)?;
    let (manifest, blobs, base_blobs) = unpack_inner_archive(&raw, opts)?;

    // Verify format, safe paths, per-entry SHA-256, and whole-payload SHA-256
    if manifest.format != SYNC_PACK_FORMAT || manifest.version != SYNC_PACK_VERSION {
        return Err(VaultError::SyncPack(format!(
            "unsupported sync pack manifest format '{}' v{}",
            manifest.format, manifest.version
        )));
    }
    if manifest.entries.len() > opts.max_files {
        return Err(VaultError::SyncPack(format!(
            "sync pack entry count {} exceeds max_files {}",
            manifest.entries.len(),
            opts.max_files
        )));
    }

    let mut seen_paths: BTreeSet<String> = BTreeSet::new();
    for entry in &manifest.entries {
        let safe = validate_safe_vault_rel_path(&entry.path)?;
        if safe != entry.path {
            return Err(VaultError::SyncPack(format!(
                "non-canonical path in sync pack manifest: {}",
                entry.path
            )));
        }
        if !seen_paths.insert(safe) {
            return Err(VaultError::SyncPack(format!(
                "duplicate entry path in sync pack manifest: {}",
                entry.path
            )));
        }
        let data = blobs.get(&entry.path).ok_or_else(|| {
            VaultError::SyncPack(format!(
                "missing blob payload for manifest entry: {}",
                entry.path
            ))
        })?;
        if data.len() as u64 != entry.size {
            return Err(VaultError::SyncPack(format!(
                "size mismatch for '{}': manifest says {}, payload has {}",
                entry.path,
                entry.size,
                data.len()
            )));
        }
        let actual_sha = sha256_hex(data);
        if actual_sha != entry.sha256 {
            return Err(VaultError::SyncPack(format!(
                "SHA-256 mismatch for '{}' in sync pack",
                entry.path
            )));
        }
        if entry.has_base_content && !base_blobs.contains_key(&entry.path) {
            return Err(VaultError::SyncPack(format!(
                "missing expected ancestor base blob for '{}'",
                entry.path
            )));
        }
    }

    for tomb in &manifest.tombstones {
        let safe = validate_safe_vault_rel_path(&tomb.path)?;
        if safe != tomb.path {
            return Err(VaultError::SyncPack(format!(
                "non-canonical tombstone path in sync pack manifest: {}",
                tomb.path
            )));
        }
        if !seen_paths.insert(safe) {
            return Err(VaultError::SyncPack(format!(
                "path appears in both entries and tombstones: {}",
                tomb.path
            )));
        }
    }

    if blobs.len() != manifest.entries.len() {
        return Err(VaultError::SyncPack(
            "sync pack contains unreferenced orphan blobs".to_string(),
        ));
    }

    let computed_payload_sha = compute_payload_sha256(&blobs, &base_blobs);
    if computed_payload_sha != manifest.payload_sha256 {
        return Err(VaultError::SyncPack(
            "sync pack payload_sha256 mismatch".to_string(),
        ));
    }

    Ok(DecodedSyncPack {
        encrypted,
        manifest,
        blobs,
        base_blobs,
    })
}

/// Apply a Merkle delta sync pack onto an in-memory target vault (`target_files`).
///
/// Fast-forwards unmodified files, deletes unmodified tombstoned files safely (preserving locally
/// modified files unless `opts.force_delete` is set), and runs our semantic 3-way frontmatter+CRDT
/// merger whenever a Markdown note was concurrently edited on both peers.
pub fn apply_sync_pack_in_memory(
    target_files: &BTreeMap<String, Vec<u8>>,
    pack_bytes: &[u8],
    opts: &SyncApplyOptions,
) -> Result<(BTreeMap<String, Vec<u8>>, SyncApplyReport), VaultError> {
    let decoded = decode_and_verify_sync_pack(pack_bytes, opts)?;

    let mut result_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (p, b) in target_files {
        let safe = validate_safe_vault_rel_path(p)?;
        result_files.insert(safe, b.clone());
    }

    let mut actions: Vec<SyncApplyAction> = Vec::new();
    let mut added = 0usize;
    let mut updated = 0usize;
    let mut merged = 0usize;
    let mut deleted = 0usize;
    let mut delete_skipped_modified = 0usize;
    let mut unchanged = 0usize;
    let mut conflict_files: Vec<String> = Vec::new();

    // 1. Apply Added & Modified entries
    for entry in &decoded.manifest.entries {
        let Some(incoming_bytes) = decoded.blobs.get(&entry.path) else {
            return Err(VaultError::SyncPack(format!(
                "missing blob for '{}'",
                entry.path
            )));
        };

        let existing = result_files.get(&entry.path).cloned();
        match (entry.kind, existing) {
            (SyncDeltaKind::Added, None) => {
                if !opts.dry_run {
                    result_files.insert(entry.path.clone(), incoming_bytes.clone());
                }
                added += 1;
                actions.push(SyncApplyAction {
                    path: entry.path.clone(),
                    action: SyncActionKind::Added,
                    conflicts: 0,
                    detail: None,
                });
            }
            (SyncDeltaKind::Added, Some(target_bytes)) => {
                let target_sha = sha256_hex(&target_bytes);
                if target_sha == entry.sha256 {
                    unchanged += 1;
                    actions.push(SyncApplyAction {
                        path: entry.path.clone(),
                        action: SyncActionKind::Unchanged,
                        conflicts: 0,
                        detail: Some("already identical on target".to_string()),
                    });
                } else {
                    let (merged_bytes, conflicts, detail) = merge_diverged_file(
                        &entry.path,
                        entry.is_markdown,
                        None,
                        &target_bytes,
                        incoming_bytes,
                        opts.merge_strategy,
                    )?;
                    if !opts.dry_run {
                        result_files.insert(entry.path.clone(), merged_bytes);
                    }
                    merged += 1;
                    let kind = if conflicts > 0 {
                        conflict_files.push(entry.path.clone());
                        SyncActionKind::MergedWithConflicts
                    } else {
                        SyncActionKind::Merged
                    };
                    actions.push(SyncApplyAction {
                        path: entry.path.clone(),
                        action: kind,
                        conflicts,
                        detail: Some(detail),
                    });
                }
            }
            (SyncDeltaKind::Modified, None) => {
                if !opts.dry_run {
                    result_files.insert(entry.path.clone(), incoming_bytes.clone());
                }
                added += 1;
                actions.push(SyncApplyAction {
                    path: entry.path.clone(),
                    action: SyncActionKind::Added,
                    conflicts: 0,
                    detail: Some("restored missing modified file".to_string()),
                });
            }
            (SyncDeltaKind::Modified, Some(target_bytes)) => {
                let target_sha = sha256_hex(&target_bytes);
                if target_sha == entry.sha256 {
                    unchanged += 1;
                    actions.push(SyncApplyAction {
                        path: entry.path.clone(),
                        action: SyncActionKind::Unchanged,
                        conflicts: 0,
                        detail: Some("already at target digest".to_string()),
                    });
                } else if entry.base_sha256.as_deref() == Some(target_sha.as_str()) {
                    // Fast-forward: target matches ancestor digest
                    if !opts.dry_run {
                        result_files.insert(entry.path.clone(), incoming_bytes.clone());
                    }
                    updated += 1;
                    actions.push(SyncApplyAction {
                        path: entry.path.clone(),
                        action: SyncActionKind::Updated,
                        conflicts: 0,
                        detail: Some("fast-forward update".to_string()),
                    });
                } else {
                    // Concurrent modification on both peers -> semantic 3-way frontmatter+CRDT merge
                    let base_bytes = decoded.base_blobs.get(&entry.path).map(Vec::as_slice);
                    let (merged_bytes, conflicts, detail) = merge_diverged_file(
                        &entry.path,
                        entry.is_markdown,
                        base_bytes,
                        &target_bytes,
                        incoming_bytes,
                        opts.merge_strategy,
                    )?;
                    if !opts.dry_run {
                        result_files.insert(entry.path.clone(), merged_bytes);
                    }
                    merged += 1;
                    let kind = if conflicts > 0 {
                        conflict_files.push(entry.path.clone());
                        SyncActionKind::MergedWithConflicts
                    } else {
                        SyncActionKind::Merged
                    };
                    actions.push(SyncApplyAction {
                        path: entry.path.clone(),
                        action: kind,
                        conflicts,
                        detail: Some(detail),
                    });
                }
            }
        }
    }

    // 2. Apply Delete Tombstones
    for tomb in &decoded.manifest.tombstones {
        match result_files.get(&tomb.path) {
            None => {
                unchanged += 1;
                actions.push(SyncApplyAction {
                    path: tomb.path.clone(),
                    action: SyncActionKind::Unchanged,
                    conflicts: 0,
                    detail: Some("already absent on target".to_string()),
                });
            }
            Some(target_bytes) => {
                let target_sha = sha256_hex(target_bytes);
                if target_sha == tomb.base_sha256 || opts.force_delete {
                    if !opts.dry_run {
                        result_files.remove(&tomb.path);
                    }
                    deleted += 1;
                    actions.push(SyncApplyAction {
                        path: tomb.path.clone(),
                        action: SyncActionKind::Deleted,
                        conflicts: 0,
                        detail: None,
                    });
                } else {
                    delete_skipped_modified += 1;
                    actions.push(SyncApplyAction {
                        path: tomb.path.clone(),
                        action: SyncActionKind::DeleteSkippedModified,
                        conflicts: 0,
                        detail: Some(
                            "preserved locally modified file instead of applying delete tombstone"
                                .to_string(),
                        ),
                    });
                }
            }
        }
    }

    actions.sort_by(|a, b| a.path.cmp(&b.path));
    let resulting_manifest = build_merkle_manifest_from_memory(&result_files, None)?;

    let report = SyncApplyReport {
        dry_run: opts.dry_run,
        encrypted: decoded.encrypted,
        strategy: opts.merge_strategy,
        base_merkle_root: decoded.manifest.base_merkle_root,
        expected_target_merkle_root: decoded.manifest.target_merkle_root,
        resulting_merkle_root: resulting_manifest.merkle_root,
        added,
        updated,
        merged,
        deleted,
        delete_skipped_modified,
        unchanged,
        conflict_files,
        actions,
    };

    Ok((result_files, report))
}

/// Apply a Merkle delta sync pack file on disk onto `target_vault` with strict path confinement
/// and atomic file writes.
pub fn apply_sync_pack(
    target_vault: impl AsRef<Path>,
    pack_file: impl AsRef<Path>,
    opts: &SyncApplyOptions,
) -> Result<SyncApplyReport, VaultError> {
    let target_root = target_vault.as_ref();
    if !target_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(target_root.to_path_buf()));
    }
    let pack_path = pack_file.as_ref();
    let pack_bytes = fs::read(pack_path).map_err(|source| VaultError::Io {
        path: pack_path.to_path_buf(),
        source,
    })?;

    let mut current_target = BTreeMap::new();
    let mut total_bytes = 0u64;
    collect_vault_bytes(
        target_root,
        target_root,
        opts.max_files,
        opts.max_total_bytes,
        &mut total_bytes,
        &mut current_target,
    )?;

    let (next_files, report) = apply_sync_pack_in_memory(&current_target, &pack_bytes, opts)?;
    if opts.dry_run {
        return Ok(report);
    }

    // Apply only the computed actions atomically within confined vault paths
    for act in &report.actions {
        match act.action {
            SyncActionKind::Added
            | SyncActionKind::Updated
            | SyncActionKind::Merged
            | SyncActionKind::MergedWithConflicts => {
                if let Some(bytes) = next_files.get(&act.path) {
                    let (_, dest) = resolve_confined_vault_path(target_root, &act.path)?;
                    atomic_write_file(&dest, bytes)?;
                }
            }
            SyncActionKind::Deleted => {
                let (_, dest) = resolve_confined_vault_path(target_root, &act.path)?;
                if dest.is_file() {
                    fs::remove_file(&dest)
                        .map_err(|source| VaultError::Io { path: dest, source })?;
                }
            }
            SyncActionKind::DeleteSkippedModified | SyncActionKind::Unchanged => {}
        }
    }

    Ok(report)
}

fn merge_diverged_file(
    path: &str,
    is_markdown: bool,
    base_bytes: Option<&[u8]>,
    target_bytes: &[u8],
    incoming_bytes: &[u8],
    strategy: GitMergeStrategy,
) -> Result<(Vec<u8>, usize, String), VaultError> {
    if is_markdown {
        if let (Ok(ours), Ok(theirs)) = (
            std::str::from_utf8(target_bytes),
            std::str::from_utf8(incoming_bytes),
        ) {
            let base_str_opt = base_bytes.and_then(|b| std::str::from_utf8(b).ok());
            // When ancestor content is unavailable (peer-manifest-only pack) and strategy is
            // Hybrid/Crdt, run conflict-free CRDT join directly so we never fabricate full-file conflicts.
            if base_str_opt.is_none()
                && matches!(strategy, GitMergeStrategy::Crdt | GitMergeStrategy::Hybrid)
            {
                let crdt = crdt_merge_notes("", &[("target", ours), ("incoming", theirs)])?;
                return Ok((
                    crdt.merged.into_bytes(),
                    0,
                    "CRDT merge (without ancestor snapshot)".to_string(),
                ));
            }
            let base_str = base_str_opt.unwrap_or("");
            let driver_opts = GitMergeDriverOptions {
                strategy,
                ours_label: "target".to_string(),
                theirs_label: "incoming".to_string(),
                base_label: "base".to_string(),
                marker_size: 7,
                show_base: false,
                logical_path: Some(path.to_string()),
                write_in_place: false,
            };
            let res = run_git_merge_driver_in_memory(base_str, ours, theirs, &driver_opts)?;
            let conflicts = res.conflicts.len();
            let detail = format!(
                "{} 3-way merge ({} conflict(s))",
                strategy.as_str(),
                conflicts
            );
            return Ok((res.merged.into_bytes(), conflicts, detail));
        }
    }
    // Non-Markdown / binary concurrent modification: deterministic incoming-wins update
    Ok((
        incoming_bytes.to_vec(),
        0,
        "binary/non-markdown concurrent update (incoming applied)".to_string(),
    ))
}

fn encode_sync_pack(
    manifest: &SyncPackManifest,
    blobs: &BTreeMap<String, Vec<u8>>,
    base_blobs: &BTreeMap<String, Vec<u8>>,
    opts: &SyncPackOptions,
) -> Result<Vec<u8>, VaultError> {
    let inner = pack_inner_archive(manifest, blobs, base_blobs)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&inner)
        .map_err(|e| VaultError::SyncPack(format!("zlib write failed: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| VaultError::SyncPack(format!("zlib finish failed: {e}")))?;

    if let Some(passphrase) = opts.passphrase.as_deref() {
        if passphrase.is_empty() {
            return Err(VaultError::SyncPack(
                "passphrase must not be empty".to_string(),
            ));
        }
        if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&opts.kdf_iterations) {
            return Err(VaultError::SyncPack(format!(
                "kdf_iterations {} out of allowed range {}..={}",
                opts.kdf_iterations, MIN_KDF_ITERATIONS, MAX_KDF_ITERATIONS
            )));
        }
        let salt = match opts.deterministic_salt {
            Some(s) => s,
            None => {
                let mut s = [0u8; 16];
                getrandom::getrandom(&mut s)
                    .map_err(|e| VaultError::SyncPack(format!("CSPRNG salt failed: {e}")))?;
                s
            }
        };
        let nonce_bytes = match opts.deterministic_nonce {
            Some(n) => n,
            None => {
                let mut n = [0u8; 12];
                getrandom::getrandom(&mut n)
                    .map_err(|e| VaultError::SyncPack(format!("CSPRNG nonce failed: {e}")))?;
                n
            }
        };

        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(SYNC_PACK_MAGIC);
        header.extend_from_slice(&SYNC_PACK_VERSION.to_be_bytes());
        header.push(FLAG_ZLIB | FLAG_ENCRYPTED_AES256GCM);
        header.push(KDF_PBKDF2_SHA256);
        header.extend_from_slice(&opts.kdf_iterations.to_be_bytes());
        header.extend_from_slice(&salt);
        header.extend_from_slice(&nonce_bytes);

        let mut key = Zeroizing::new([0u8; 32]);
        pbkdf2::pbkdf2_hmac::<Sha256>(
            passphrase.as_bytes(),
            &salt,
            opts.kdf_iterations,
            key.as_mut(),
        );
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| VaultError::SyncPack("failed to initialize AES-256-GCM".to_string()))?;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: &compressed,
                    aad: &header,
                },
            )
            .map_err(|_| VaultError::SyncPack("AEAD encryption failed".to_string()))?;

        let mut out = Vec::with_capacity(header.len() + ciphertext.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    } else {
        let digest = Sha256::digest(&compressed);
        let mut out = Vec::with_capacity(HEADER_LEN + compressed.len());
        out.extend_from_slice(SYNC_PACK_MAGIC);
        out.extend_from_slice(&SYNC_PACK_VERSION.to_be_bytes());
        out.push(FLAG_ZLIB);
        out.push(0u8);
        out.extend_from_slice(&digest);
        out.extend_from_slice(&compressed);
        Ok(out)
    }
}

fn pack_inner_archive(
    manifest: &SyncPackManifest,
    blobs: &BTreeMap<String, Vec<u8>>,
    base_blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, VaultError> {
    let manifest_bytes = serde_json::to_vec(manifest)
        .map_err(|e| VaultError::SyncPack(format!("manifest serialize error: {e}")))?;
    let mlen = u32::try_from(manifest_bytes.len())
        .map_err(|_| VaultError::SyncPack("manifest exceeds u32 size".to_string()))?;

    let mut buf = Vec::with_capacity(manifest_bytes.len() + 256);
    buf.extend_from_slice(&mlen.to_be_bytes());
    buf.extend_from_slice(&manifest_bytes);

    write_blob_map(&mut buf, blobs)?;
    write_blob_map(&mut buf, base_blobs)?;
    Ok(buf)
}

fn write_blob_map(buf: &mut Vec<u8>, map: &BTreeMap<String, Vec<u8>>) -> Result<(), VaultError> {
    let count = u32::try_from(map.len())
        .map_err(|_| VaultError::SyncPack("blob count exceeds u32".to_string()))?;
    buf.extend_from_slice(&count.to_be_bytes());
    for (path, data) in map {
        let pbytes = path.as_bytes();
        let plen = u32::try_from(pbytes.len())
            .map_err(|_| VaultError::SyncPack("path length exceeds u32".to_string()))?;
        let dlen = data.len() as u64;
        buf.extend_from_slice(&plen.to_be_bytes());
        buf.extend_from_slice(pbytes);
        buf.extend_from_slice(&dlen.to_be_bytes());
        buf.extend_from_slice(data);
    }
    Ok(())
}

type UnpackedInnerArchive = (
    SyncPackManifest,
    BTreeMap<String, Vec<u8>>,
    BTreeMap<String, Vec<u8>>,
);

fn unpack_inner_archive(
    raw: &[u8],
    opts: &SyncApplyOptions,
) -> Result<UnpackedInnerArchive, VaultError> {
    let mut pos = 0usize;
    let mlen = read_u32_be(raw, pos)? as usize;
    pos = pos
        .checked_add(4)
        .ok_or_else(|| VaultError::SyncPack("archive offset overflow".to_string()))?;
    let manifest_slice = raw
        .get(pos..pos.saturating_add(mlen))
        .ok_or_else(|| VaultError::SyncPack("truncated sync pack manifest".to_string()))?;
    pos += mlen;
    let manifest: SyncPackManifest = serde_json::from_slice(manifest_slice)
        .map_err(|e| VaultError::SyncPack(format!("invalid sync pack manifest JSON: {e}")))?;

    let blobs = read_blob_map(raw, &mut pos, opts)?;
    let base_blobs = read_blob_map(raw, &mut pos, opts)?;
    if pos != raw.len() {
        return Err(VaultError::SyncPack(
            "unexpected trailing bytes in sync pack archive".to_string(),
        ));
    }
    Ok((manifest, blobs, base_blobs))
}

fn read_blob_map(
    raw: &[u8],
    pos: &mut usize,
    opts: &SyncApplyOptions,
) -> Result<BTreeMap<String, Vec<u8>>, VaultError> {
    let count = read_u32_be(raw, *pos)? as usize;
    *pos = pos
        .checked_add(4)
        .ok_or_else(|| VaultError::SyncPack("blob map offset overflow".to_string()))?;
    if count > opts.max_files {
        return Err(VaultError::SyncPack(format!(
            "blob count {count} exceeds max_files {}",
            opts.max_files
        )));
    }
    let mut map = BTreeMap::new();
    let mut total_bytes = 0u64;
    for _ in 0..count {
        let plen = read_u32_be(raw, *pos)? as usize;
        *pos = pos
            .checked_add(4)
            .ok_or_else(|| VaultError::SyncPack("path offset overflow".to_string()))?;
        if plen == 0 || plen > MAX_PATH_BYTES {
            return Err(VaultError::SyncPack(format!(
                "invalid blob path length: {plen}"
            )));
        }
        let pslice = raw
            .get(*pos..pos.saturating_add(plen))
            .ok_or_else(|| VaultError::SyncPack("truncated blob path".to_string()))?;
        *pos += plen;
        let path_str = std::str::from_utf8(pslice)
            .map_err(|_| VaultError::SyncPack("non-UTF-8 path in sync pack".to_string()))?;
        let safe_path = validate_safe_vault_rel_path(path_str)?;

        let dlen = read_u64_be(raw, *pos)?;
        *pos = pos
            .checked_add(8)
            .ok_or_else(|| VaultError::SyncPack("data offset overflow".to_string()))?;
        if dlen > opts.max_file_bytes {
            return Err(VaultError::SyncPack(format!(
                "blob '{}' size {dlen} exceeds max_file_bytes {}",
                safe_path, opts.max_file_bytes
            )));
        }
        total_bytes = total_bytes.saturating_add(dlen);
        if total_bytes > opts.max_total_bytes {
            return Err(VaultError::SyncPack(format!(
                "sync pack decoded bytes {total_bytes} exceeds max_total_bytes {}",
                opts.max_total_bytes
            )));
        }
        let dlen_usize = usize::try_from(dlen).map_err(|_| {
            VaultError::SyncPack("blob size exceeds addressable memory".to_string())
        })?;
        let dslice = raw
            .get(*pos..pos.saturating_add(dlen_usize))
            .ok_or_else(|| VaultError::SyncPack("truncated blob payload".to_string()))?;
        *pos += dlen_usize;
        if map.insert(safe_path.clone(), dslice.to_vec()).is_some() {
            return Err(VaultError::SyncPack(format!(
                "duplicate blob path in sync pack: {safe_path}"
            )));
        }
    }
    Ok(map)
}

fn decompress_bounded(compressed: &[u8], opts: &SyncApplyOptions) -> Result<Vec<u8>, VaultError> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let comp_len = compressed.len().max(1) as u64;

    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|e| VaultError::SyncPack(format!("zlib decompression failed: {e}")))?;
        if n == 0 {
            break;
        }
        let next_len = (out.len() as u64).saturating_add(n as u64);
        if next_len > opts.max_total_bytes {
            return Err(VaultError::SyncPack(format!(
                "decompressed sync pack exceeds max_total_bytes limit ({})",
                opts.max_total_bytes
            )));
        }
        if next_len > 64 * 1024
            && opts.max_compression_ratio > 0
            && next_len / comp_len > opts.max_compression_ratio as u64
        {
            return Err(VaultError::SyncPack(format!(
                "sync pack rejected by zip-bomb guard (compression ratio > {}x)",
                opts.max_compression_ratio
            )));
        }
        if let Some(slice) = chunk.get(..n) {
            out.extend_from_slice(slice);
        }
    }
    Ok(out)
}

fn compute_directory_merkle_hashes(
    files: &BTreeMap<String, MerkleFileEntry>,
) -> BTreeMap<String, String> {
    let mut child_files: BTreeMap<String, Vec<(&str, &MerkleFileEntry)>> = BTreeMap::new();
    let mut child_dirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut all_dirs: BTreeSet<String> = BTreeSet::new();
    all_dirs.insert(String::new());

    for (path, meta) in files {
        let (parent, fname) = split_parent_and_name(path);
        child_files
            .entry(parent.to_string())
            .or_default()
            .push((fname, meta));

        let mut cur = parent.to_string();
        loop {
            all_dirs.insert(cur.clone());
            if cur.is_empty() {
                break;
            }
            let (grandparent, dname) = split_parent_and_name(&cur);
            child_dirs
                .entry(grandparent.to_string())
                .or_default()
                .insert(dname.to_string());
            cur = grandparent.to_string();
        }
    }

    // Order directories deepest-first so child hashes are always available before parent hashes
    let mut ordered_dirs: Vec<String> = all_dirs.into_iter().collect();
    ordered_dirs.sort_by(|a, b| {
        let da = dir_depth(a);
        let db = dir_depth(b);
        db.cmp(&da).then_with(|| a.cmp(b))
    });

    let mut dir_hashes: BTreeMap<String, String> = BTreeMap::new();
    for dir in ordered_dirs {
        let mut hasher = Sha256::new();
        hasher.update(b"dir\0");
        hasher.update(dir.as_bytes());
        hasher.update(b"\0");

        if let Some(subs) = child_dirs.get(&dir) {
            for sub_name in subs {
                let sub_full = if dir.is_empty() {
                    sub_name.clone()
                } else {
                    format!("{dir}/{sub_name}")
                };
                if let Some(sub_hash) = dir_hashes.get(&sub_full) {
                    hasher.update(b"D\0");
                    hasher.update(sub_name.as_bytes());
                    hasher.update(b"\0");
                    hasher.update(sub_hash.as_bytes());
                    hasher.update(b"\0");
                }
            }
        }

        if let Some(flist) = child_files.get(&dir) {
            let mut sorted = flist.clone();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            for (fname, meta) in sorted {
                hasher.update(b"F\0");
                hasher.update(fname.as_bytes());
                hasher.update(b"\0");
                hasher.update(meta.sha256.as_bytes());
                hasher.update(meta.size.to_be_bytes());
            }
        }

        dir_hashes.insert(dir, hex_encode(&hasher.finalize()));
    }

    dir_hashes
}

fn dir_depth(dir: &str) -> usize {
    if dir.is_empty() {
        0
    } else {
        dir.matches('/').count() + 1
    }
}

fn split_parent_and_name(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((p, n)) => (p, n),
        None => ("", path),
    }
}

fn compute_payload_sha256(
    blobs: &BTreeMap<String, Vec<u8>>,
    base_blobs: &BTreeMap<String, Vec<u8>>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"payload-v1\0");
    for (path, data) in blobs {
        hasher.update(b"B\0");
        hasher.update((path.len() as u32).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update((data.len() as u64).to_be_bytes());
        hasher.update(Sha256::digest(data));
    }
    for (path, data) in base_blobs {
        hasher.update(b"A\0");
        hasher.update((path.len() as u32).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update((data.len() as u64).to_be_bytes());
        hasher.update(Sha256::digest(data));
    }
    hex_encode(&hasher.finalize())
}

fn collect_vault_bytes(
    root: &Path,
    dir: &Path,
    max_files: usize,
    max_total_bytes: u64,
    total_bytes: &mut u64,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut entries: Vec<_> =
        read_dir
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| VaultError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let fname = entry.file_name();
        if fname.to_string_lossy().starts_with('.') {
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
            collect_vault_bytes(root, &path, max_files, max_total_bytes, total_bytes, out)?;
        } else if ftype.is_file() {
            if out.len() >= max_files {
                return Err(VaultError::SyncPack(format!(
                    "vault file count exceeds max_files limit ({max_files})"
                )));
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let safe_rel = validate_safe_vault_rel_path(&rel)?;
            let bytes = fs::read(&path).map_err(|source| VaultError::Io {
                path: path.clone(),
                source,
            })?;
            *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
            if *total_bytes > max_total_bytes {
                return Err(VaultError::SyncPack(format!(
                    "vault size exceeds max_total_bytes limit ({max_total_bytes})"
                )));
            }
            out.insert(safe_rel, bytes);
        }
    }
    Ok(())
}

fn is_markdown_path(path: &str) -> bool {
    path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
}

fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&Sha256::digest(data))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn read_u16_be(buf: &[u8], offset: usize) -> Result<u16, VaultError> {
    let slice = buf
        .get(offset..offset.saturating_add(2))
        .ok_or_else(|| VaultError::SyncPack("truncated u16 in sync pack".to_string()))?;
    let b0 = *slice.first().unwrap_or(&0);
    let b1 = *slice.get(1).unwrap_or(&0);
    Ok(u16::from_be_bytes([b0, b1]))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Result<u32, VaultError> {
    let slice = buf
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| VaultError::SyncPack("truncated u32 in sync pack".to_string()))?;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(slice);
    Ok(u32::from_be_bytes(arr))
}

fn read_u64_be(buf: &[u8], offset: usize) -> Result<u64, VaultError> {
    let slice = buf
        .get(offset..offset.saturating_add(8))
        .ok_or_else(|| VaultError::SyncPack("truncated u64 in sync pack".to_string()))?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Ok(u64::from_be_bytes(arr))
}

fn current_utc_iso_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_str(pairs: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn merkle_delta_pack_and_fast_forward_apply_with_tombstones() {
        let base = map_str(&[
            ("Notes/Keep.md", "# Keep\nUnchanged content.\n"),
            ("Notes/Edit.md", "---\ntags: [v1]\n---\n# Edit\nOriginal.\n"),
            ("Notes/DeleteMe.md", "# Old\nRemove me.\n"),
        ]);
        let current = map_str(&[
            ("Notes/Keep.md", "# Keep\nUnchanged content.\n"),
            ("Notes/Edit.md", "---\ntags: [v2]\n---\n# Edit\nUpdated!\n"),
            ("Notes/New.md", "# New\nBrand new note.\n"),
        ]);

        let opts = SyncPackOptions {
            timestamp: Some("2026-12-10T10:00:00Z".to_string()),
            ..SyncPackOptions::default()
        };
        let (pack, rep) = create_sync_pack_from_memory(&base, &current, &opts).unwrap();
        assert_eq!(rep.unchanged_files, 1);
        assert_eq!(rep.added_files, 1);
        assert_eq!(rep.modified_files, 1);
        assert_eq!(rep.deleted_tombstones, 1);
        assert_eq!(rep.added_paths, vec!["Notes/New.md"]);
        assert_eq!(rep.modified_paths, vec!["Notes/Edit.md"]);
        assert_eq!(rep.deleted_paths, vec!["Notes/DeleteMe.md"]);

        let (applied, apply_rep) =
            apply_sync_pack_in_memory(&base, &pack, &SyncApplyOptions::default()).unwrap();
        assert_eq!(apply_rep.added, 1);
        assert_eq!(apply_rep.updated, 1);
        assert_eq!(apply_rep.deleted, 1);
        assert_eq!(apply_rep.merged, 0);
        assert_eq!(
            apply_rep.resulting_merkle_root,
            apply_rep.expected_target_merkle_root
        );
        assert_eq!(applied, current);

        // Idempotency: re-applying the same pack is a complete no-op
        let (applied2, apply_rep2) =
            apply_sync_pack_in_memory(&applied, &pack, &SyncApplyOptions::default()).unwrap();
        assert_eq!(applied2, current);
        assert_eq!(apply_rep2.added, 0);
        assert_eq!(apply_rep2.updated, 0);
        assert_eq!(apply_rep2.deleted, 0);
        assert_eq!(apply_rep2.unchanged, 3);
    }

    #[test]
    fn merkle_sync_apply_three_way_semantic_crdt_merge_on_concurrent_edits() {
        let base_note = "---\ntags: [core]\nstatus: draft\n---\n# Spec\n\n## Alpha\nbase alpha\n\n## Beta\nbase beta\n";
        let peer_a_note = "---\ntags: [core, peer-a]\nstatus: draft\nowner: alice\n---\n# Spec\n\n## Alpha\nbase alpha\n\n## Beta\nupdated by peer A\n";
        let peer_b_note = "---\ntags: [core, peer-b]\nstatus: review\n---\n# Spec\n\n## Alpha\nupdated by peer B\n\n## Beta\nbase beta\n";

        let base = map_str(&[("Spec.md", base_note)]);
        let peer_a = map_str(&[("Spec.md", peer_a_note)]);
        let peer_b = map_str(&[("Spec.md", peer_b_note)]);

        let (pack, _) =
            create_sync_pack_from_memory(&base, &peer_a, &SyncPackOptions::default()).unwrap();
        let (merged_vault, rep) =
            apply_sync_pack_in_memory(&peer_b, &pack, &SyncApplyOptions::default()).unwrap();
        assert_eq!(rep.merged, 1);
        assert!(rep.conflict_files.is_empty());

        let merged_text = String::from_utf8(merged_vault["Spec.md"].clone()).unwrap();
        assert!(merged_text.contains("peer-a"));
        assert!(merged_text.contains("peer-b"));
        assert!(merged_text.contains("owner: alice"));
        assert!(merged_text.contains("updated by peer A"));
        assert!(merged_text.contains("updated by peer B"));
        assert!(!merged_text.contains("<<<<<<<"));
    }

    #[test]
    fn merkle_sync_pack_aead_encryption_and_tamper_rejection() {
        let base = map_str(&[("A.md", "v1")]);
        let cur = map_str(&[("A.md", "v2")]);
        let opts = SyncPackOptions {
            passphrase: Some("sync-secret-pass-42".to_string()),
            kdf_iterations: 2_000,
            deterministic_salt: Some([7u8; 16]),
            deterministic_nonce: Some([3u8; 12]),
            ..SyncPackOptions::default()
        };
        let (mut pack, rep) = create_sync_pack_from_memory(&base, &cur, &opts).unwrap();
        assert!(rep.encrypted);

        // Wrong passphrase rejected
        let bad_opts = SyncApplyOptions {
            passphrase: Some("wrong-pass".to_string()),
            ..SyncApplyOptions::default()
        };
        assert!(apply_sync_pack_in_memory(&base, &pack, &bad_opts).is_err());

        // Correct passphrase succeeds
        let ok_opts = SyncApplyOptions {
            passphrase: Some("sync-secret-pass-42".to_string()),
            ..SyncApplyOptions::default()
        };
        let (res, _) = apply_sync_pack_in_memory(&base, &pack, &ok_opts).unwrap();
        assert_eq!(res["A.md"], b"v2");

        // Single bit-flip rejected by AEAD
        let last = pack.len() - 1;
        pack[last] ^= 0x01;
        assert!(apply_sync_pack_in_memory(&base, &pack, &ok_opts).is_err());
    }
}
