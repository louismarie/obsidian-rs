use crate::error::VaultError;
use crate::parser::normalize_vault_path;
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
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use zeroize::Zeroizing;

pub const SNAPSHOT_MAGIC: &[u8; 8] = b"OBRSNAP1";
pub const SNAPSHOT_VERSION: u16 = 1;
const KDF_PBKDF2_SHA256: u8 = 1;
const FLAG_ZLIB_COMPRESSED: u8 = 1;
const HEADER_LEN: usize = 52;
const GCM_TAG_LEN: usize = 16;
const MIN_KDF_ITERATIONS: u32 = 1_000;
const MAX_KDF_ITERATIONS: u32 = 2_000_000;
const MAX_PATH_BYTES: usize = 4_096;

/// Default PBKDF2-HMAC-SHA256 iterations for CLI snapshot creation.
pub const DEFAULT_KDF_ITERATIONS: u32 = 100_000;
/// Default max uncompressed snapshot payload size (256 MiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Default max single file size inside a snapshot (32 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Default max file count inside a snapshot.
pub const DEFAULT_MAX_FILES: usize = 50_000;
/// Default max decompression ratio allowed for payloads > 64 KiB (zip-bomb guard).
pub const DEFAULT_MAX_COMPRESSION_RATIO: usize = 100;

/// Options controlling encrypted vault snapshot creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotCreateOptions {
    /// PBKDF2-HMAC-SHA256 iteration count (default: 100,000; minimum: 1,000).
    pub kdf_iterations: u32,
    /// Maximum total raw vault bytes packed into one snapshot.
    pub max_total_bytes: u64,
    /// Maximum number of files packed into one snapshot.
    pub max_files: usize,
    /// Optional fixed 16-byte salt (for deterministic testing only; default `None` uses OS CSPRNG).
    #[serde(default, skip_serializing)]
    pub deterministic_salt: Option<[u8; 16]>,
    /// Optional fixed 12-byte nonce (for deterministic testing only; default `None` uses OS CSPRNG).
    #[serde(default, skip_serializing)]
    pub deterministic_nonce: Option<[u8; 12]>,
}

impl Default for SnapshotCreateOptions {
    fn default() -> Self {
        Self {
            kdf_iterations: DEFAULT_KDF_ITERATIONS,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_files: DEFAULT_MAX_FILES,
            deterministic_salt: None,
            deterministic_nonce: None,
        }
    }
}

/// Security & resource limits enforced when decrypting or restoring a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRestoreOptions {
    /// Maximum total uncompressed archive bytes accepted (zip-bomb protection).
    pub max_total_bytes: u64,
    /// Maximum single restored file size in bytes.
    pub max_file_bytes: u64,
    /// Maximum number of files allowed in the snapshot.
    pub max_files: usize,
    /// Maximum allowed decompressed/compressed ratio for archives larger than 64 KiB.
    pub max_compression_ratio: usize,
    /// Allow overwriting existing files in `target_dir`.
    pub overwrite_existing: bool,
}

impl Default for SnapshotRestoreOptions {
    fn default() -> Self {
        Self {
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_files: DEFAULT_MAX_FILES,
            max_compression_ratio: DEFAULT_MAX_COMPRESSION_RATIO,
            overwrite_existing: false,
        }
    }
}

/// Report returned after creating an encrypted snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotCreateReport {
    pub file_count: usize,
    pub raw_bytes: u64,
    pub compressed_bytes: u64,
    pub encrypted_bytes: u64,
    pub kdf_iterations: u32,
    pub cipher: String,
    pub snapshot_sha256: String,
    pub files: Vec<String>,
}

/// Report returned after verifying or restoring an encrypted snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRestoreReport {
    pub file_count: usize,
    pub restored_bytes: u64,
    pub kdf_iterations: u32,
    pub verified: bool,
    pub files: Vec<String>,
}

/// Encrypt an in-memory map of `vault-relative path -> raw bytes` into an authenticated
/// AES-256-GCM snapshot blob.
pub fn create_encrypted_snapshot_bytes(
    files: &BTreeMap<String, Vec<u8>>,
    passphrase: &str,
    opts: &SnapshotCreateOptions,
) -> Result<(Vec<u8>, SnapshotCreateReport), VaultError> {
    if passphrase.is_empty() {
        return Err(VaultError::Snapshot(
            "passphrase must not be empty".to_string(),
        ));
    }
    if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&opts.kdf_iterations) {
        return Err(VaultError::Snapshot(format!(
            "kdf_iterations {} out of allowed range {}..={}",
            opts.kdf_iterations, MIN_KDF_ITERATIONS, MAX_KDF_ITERATIONS
        )));
    }
    if files.len() > opts.max_files {
        return Err(VaultError::Snapshot(format!(
            "vault file count {} exceeds max_files limit {}",
            files.len(),
            opts.max_files
        )));
    }

    // Validate and canonicalize all paths into a deterministic sorted map
    let mut canonical: BTreeMap<String, &[u8]> = BTreeMap::new();
    let mut raw_total: u64 = 0;
    for (raw_path, bytes) in files {
        let safe_path = validate_safe_vault_rel_path(raw_path)?;
        raw_total = raw_total.saturating_add(bytes.len() as u64);
        if raw_total > opts.max_total_bytes {
            return Err(VaultError::Snapshot(format!(
                "vault total size {} exceeds max_total_bytes limit {}",
                raw_total, opts.max_total_bytes
            )));
        }
        if canonical
            .insert(safe_path.clone(), bytes.as_slice())
            .is_some()
        {
            return Err(VaultError::Snapshot(format!(
                "duplicate normalized path in snapshot: {safe_path}"
            )));
        }
    }

    let archive = pack_archive_bytes(&canonical)?;
    let (blob, compressed_len) = encrypt_archive_payload(&archive, passphrase, opts)?;
    let snapshot_sha256 = hex_encode(&Sha256::digest(&blob));

    let report = SnapshotCreateReport {
        file_count: canonical.len(),
        raw_bytes: raw_total,
        compressed_bytes: compressed_len as u64,
        encrypted_bytes: blob.len() as u64,
        kdf_iterations: opts.kdf_iterations,
        cipher: "AES-256-GCM+PBKDF2-HMAC-SHA256".to_string(),
        snapshot_sha256,
        files: canonical.keys().cloned().collect(),
    };
    Ok((blob, report))
}

/// Walk a vault directory on disk (skipping hidden dotfiles and symlinks), pack all files
/// deterministically, encrypt with AES-256-GCM, and atomically write `output_file`.
pub fn create_encrypted_snapshot(
    vault_root: impl AsRef<Path>,
    output_file: impl AsRef<Path>,
    passphrase: &str,
    opts: &SnapshotCreateOptions,
) -> Result<SnapshotCreateReport, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_bytes: u64 = 0;
    collect_snapshot_files(root, root, opts, &mut total_bytes, &mut files)?;

    let (blob, report) = create_encrypted_snapshot_bytes(&files, passphrase, opts)?;
    atomic_write_file(output_file.as_ref(), &blob)?;
    Ok(report)
}

/// Authenticate, decrypt, decompress (with strict zip-bomb guards), and validate every entry
/// of an AES-256-GCM encrypted vault snapshot in memory.
pub fn decrypt_snapshot_bytes(
    blob: &[u8],
    passphrase: &str,
    opts: &SnapshotRestoreOptions,
) -> Result<(BTreeMap<String, Vec<u8>>, SnapshotRestoreReport), VaultError> {
    if passphrase.is_empty() {
        return Err(VaultError::Snapshot(
            "passphrase must not be empty".to_string(),
        ));
    }
    if blob.len() < HEADER_LEN + GCM_TAG_LEN {
        return Err(VaultError::Snapshot(
            "snapshot blob is truncated or too small".to_string(),
        ));
    }

    let header = blob
        .get(..HEADER_LEN)
        .ok_or_else(|| VaultError::Snapshot("missing snapshot header".to_string()))?;
    let ciphertext = blob
        .get(HEADER_LEN..)
        .ok_or_else(|| VaultError::Snapshot("missing snapshot ciphertext".to_string()))?;

    if header.get(..8) != Some(SNAPSHOT_MAGIC.as_slice()) {
        return Err(VaultError::Snapshot(
            "invalid snapshot magic bytes".to_string(),
        ));
    }

    let version = read_u16_be(header, 8)?;
    if version != SNAPSHOT_VERSION {
        return Err(VaultError::Snapshot(format!(
            "unsupported snapshot version: {version}"
        )));
    }
    let kdf_id = *header
        .get(10)
        .ok_or_else(|| VaultError::Snapshot("truncated header kdf_id".to_string()))?;
    if kdf_id != KDF_PBKDF2_SHA256 {
        return Err(VaultError::Snapshot(format!(
            "unsupported KDF identifier: {kdf_id}"
        )));
    }
    let flags = *header
        .get(11)
        .ok_or_else(|| VaultError::Snapshot("truncated header flags".to_string()))?;
    if flags != FLAG_ZLIB_COMPRESSED {
        return Err(VaultError::Snapshot(format!(
            "unsupported snapshot flags: {flags}"
        )));
    }

    let kdf_iterations = read_u32_be(header, 12)?;
    if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&kdf_iterations) {
        return Err(VaultError::Snapshot(format!(
            "invalid snapshot kdf_iterations: {kdf_iterations}"
        )));
    }

    let salt = header
        .get(16..32)
        .ok_or_else(|| VaultError::Snapshot("truncated salt".to_string()))?;
    let nonce_bytes = header
        .get(32..44)
        .ok_or_else(|| VaultError::Snapshot("truncated nonce".to_string()))?;
    let declared_uncompressed_len = read_u64_be(header, 44)?;

    // Zip-bomb pre-check on authenticated header field
    if declared_uncompressed_len > opts.max_total_bytes {
        return Err(VaultError::Snapshot(format!(
            "zip-bomb rejected: declared archive size {} exceeds max_total_bytes {}",
            declared_uncompressed_len, opts.max_total_bytes
        )));
    }

    // Derive AES-256 key and zeroize immediately after cipher instantiation
    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), salt, kdf_iterations, &mut *key);

    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|_| VaultError::Snapshot("failed to initialize AES-256-GCM cipher".to_string()))?;
    let nonce = Nonce::from_slice(nonce_bytes);

    let compressed = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: header,
            },
        )
        .map_err(|_| {
            VaultError::Snapshot(
                "authentication failed: invalid passphrase or tampered snapshot".to_string(),
            )
        })?;

    // Streaming bounded zlib decompression to defeat zip bombs
    let max_read = opts.max_total_bytes.saturating_add(1);
    let mut decoder = ZlibDecoder::new(compressed.as_slice()).take(max_read);
    let mut archive = Vec::new();
    decoder
        .read_to_end(&mut archive)
        .map_err(|e| VaultError::Snapshot(format!("corrupt compressed archive stream: {e}")))?;

    if (archive.len() as u64) > opts.max_total_bytes {
        return Err(VaultError::Snapshot(format!(
            "zip-bomb rejected: decompressed archive exceeded max_total_bytes {}",
            opts.max_total_bytes
        )));
    }
    if (archive.len() as u64) != declared_uncompressed_len {
        return Err(VaultError::Snapshot(format!(
            "archive size mismatch: decompressed {} bytes vs declared {} bytes",
            archive.len(),
            declared_uncompressed_len
        )));
    }
    if archive.len() > 65_536 && !compressed.is_empty() {
        let ratio = archive.len() / compressed.len();
        if ratio > opts.max_compression_ratio {
            return Err(VaultError::Snapshot(format!(
                "zip-bomb rejected: compression ratio {ratio}x exceeds max_compression_ratio {}x",
                opts.max_compression_ratio
            )));
        }
    }

    let files = unpack_archive_bytes(&archive, opts)?;
    let restored_bytes: u64 = files.values().map(|v| v.len() as u64).sum();
    let report = SnapshotRestoreReport {
        file_count: files.len(),
        restored_bytes,
        kdf_iterations,
        verified: true,
        files: files.keys().cloned().collect(),
    };
    Ok((files, report))
}

/// Verify an encrypted snapshot file on disk without extracting any files.
pub fn verify_encrypted_snapshot(
    snapshot_file: impl AsRef<Path>,
    passphrase: &str,
    opts: &SnapshotRestoreOptions,
) -> Result<SnapshotRestoreReport, VaultError> {
    let p = snapshot_file.as_ref();
    let blob = fs::read(p).map_err(|source| VaultError::Io {
        path: p.to_path_buf(),
        source,
    })?;
    let (_, report) = decrypt_snapshot_bytes(&blob, passphrase, opts)?;
    Ok(report)
}

/// Decrypt, validate, and restore an AES-256-GCM encrypted snapshot file into `target_dir`
/// with strict path-traversal and symlink-escape confinement.
pub fn restore_encrypted_snapshot(
    snapshot_file: impl AsRef<Path>,
    target_dir: impl AsRef<Path>,
    passphrase: &str,
    opts: &SnapshotRestoreOptions,
) -> Result<SnapshotRestoreReport, VaultError> {
    let sp = snapshot_file.as_ref();
    let target = target_dir.as_ref();

    let blob = fs::read(sp).map_err(|source| VaultError::Io {
        path: sp.to_path_buf(),
        source,
    })?;
    let (files, report) = decrypt_snapshot_bytes(&blob, passphrase, opts)?;

    fs::create_dir_all(target).map_err(|source| VaultError::Io {
        path: target.to_path_buf(),
        source,
    })?;

    // First pass: strictly validate confinement and collision rules for EVERY path before writing anything
    let mut write_plan: Vec<(std::path::PathBuf, &[u8])> = Vec::with_capacity(files.len());
    for (rel_path, content) in &files {
        let (_, abs_path) = resolve_confined_vault_path(target, rel_path)?;
        if abs_path.exists() && !opts.overwrite_existing {
            return Err(VaultError::Snapshot(format!(
                "refusing to overwrite existing file without overwrite_existing: {rel_path}"
            )));
        }
        write_plan.push((abs_path, content.as_slice()));
    }

    // Second pass: atomically write every verified file
    for (abs_path, bytes) in write_plan {
        atomic_write_file(&abs_path, bytes)?;
    }

    Ok(report)
}

/// Encrypt raw archive bytes (exposed internally/for adversarial security tests such as
/// crafting authenticated zip-bomb or path-traversal payloads to prove restore rejects them).
pub fn encrypt_raw_archive_payload(
    raw_archive: &[u8],
    passphrase: &str,
    opts: &SnapshotCreateOptions,
) -> Result<Vec<u8>, VaultError> {
    let (blob, _) = encrypt_archive_payload(raw_archive, passphrase, opts)?;
    Ok(blob)
}

/// Pack a map of `(raw_path, bytes)` WITHOUT path validation (used exclusively to test
/// restore-side path-traversal rejection against maliciously crafted archives).
pub fn pack_unvalidated_archive_for_test(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (path, data) in entries {
        let pb = path.as_bytes();
        out.extend_from_slice(&(pb.len() as u32).to_be_bytes());
        out.extend_from_slice(pb);
        out.extend_from_slice(&(data.len() as u64).to_be_bytes());
        out.extend_from_slice(data);
        let digest = Sha256::digest(data);
        out.extend_from_slice(&digest);
    }
    out
}

fn encrypt_archive_payload(
    archive: &[u8],
    passphrase: &str,
    opts: &SnapshotCreateOptions,
) -> Result<(Vec<u8>, usize), VaultError> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(archive)
        .map_err(|e| VaultError::Snapshot(format!("zlib compression failed: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| VaultError::Snapshot(format!("zlib finish failed: {e}")))?;

    let salt = match opts.deterministic_salt {
        Some(s) => s,
        None => {
            let mut s = [0u8; 16];
            getrandom::getrandom(&mut s)
                .map_err(|e| VaultError::Snapshot(format!("CSPRNG salt error: {e}")))?;
            s
        }
    };
    let nonce_bytes = match opts.deterministic_nonce {
        Some(n) => n,
        None => {
            let mut n = [0u8; 12];
            getrandom::getrandom(&mut n)
                .map_err(|e| VaultError::Snapshot(format!("CSPRNG nonce error: {e}")))?;
            n
        }
    };

    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(SNAPSHOT_MAGIC);
    header.extend_from_slice(&SNAPSHOT_VERSION.to_be_bytes());
    header.push(KDF_PBKDF2_SHA256);
    header.push(FLAG_ZLIB_COMPRESSED);
    header.extend_from_slice(&opts.kdf_iterations.to_be_bytes());
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce_bytes);
    header.extend_from_slice(&(archive.len() as u64).to_be_bytes());

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, opts.kdf_iterations, &mut *key);

    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|_| VaultError::Snapshot("failed to initialize AES-256-GCM cipher".to_string()))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: compressed.as_slice(),
                aad: header.as_slice(),
            },
        )
        .map_err(|_| VaultError::Snapshot("AES-256-GCM encryption failed".to_string()))?;

    let mut blob = Vec::with_capacity(header.len() + ciphertext.len());
    blob.extend_from_slice(&header);
    blob.extend_from_slice(&ciphertext);
    Ok((blob, compressed.len()))
}

fn pack_archive_bytes(canonical: &BTreeMap<String, &[u8]>) -> Result<Vec<u8>, VaultError> {
    let count = u32::try_from(canonical.len())
        .map_err(|_| VaultError::Snapshot("too many files in snapshot".to_string()))?;
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_be_bytes());
    for (path, data) in canonical {
        let pb = path.as_bytes();
        if pb.len() > MAX_PATH_BYTES {
            return Err(VaultError::InvalidPath(format!(
                "path exceeds maximum length ({MAX_PATH_BYTES}): {path}"
            )));
        }
        out.extend_from_slice(&(pb.len() as u32).to_be_bytes());
        out.extend_from_slice(pb);
        out.extend_from_slice(&(data.len() as u64).to_be_bytes());
        out.extend_from_slice(data);
        let digest = Sha256::digest(data);
        out.extend_from_slice(&digest);
    }
    Ok(out)
}

fn unpack_archive_bytes(
    archive: &[u8],
    opts: &SnapshotRestoreOptions,
) -> Result<BTreeMap<String, Vec<u8>>, VaultError> {
    let mut pos = 0usize;
    let count = read_u32_be(archive, pos)? as usize;
    pos += 4;

    if count > opts.max_files {
        return Err(VaultError::Snapshot(format!(
            "zip-bomb rejected: archive file count {count} exceeds max_files {}",
            opts.max_files
        )));
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_file_bytes: u64 = 0;

    for _ in 0..count {
        let path_len = read_u32_be(archive, pos)? as usize;
        pos += 4;
        if path_len == 0 || path_len > MAX_PATH_BYTES {
            return Err(VaultError::Snapshot(format!(
                "invalid archive entry path length: {path_len}"
            )));
        }
        let path_end = pos
            .checked_add(path_len)
            .ok_or_else(|| VaultError::Snapshot("archive path offset overflow".to_string()))?;
        let raw_path_bytes = archive
            .get(pos..path_end)
            .ok_or_else(|| VaultError::Snapshot("truncated archive path".to_string()))?;
        pos = path_end;

        let raw_path = std::str::from_utf8(raw_path_bytes)
            .map_err(|_| VaultError::Snapshot("non-UTF-8 path in snapshot archive".to_string()))?;
        let safe_path = validate_safe_vault_rel_path(raw_path)?;

        let data_len = read_u64_be(archive, pos)?;
        pos += 8;
        if data_len > opts.max_file_bytes {
            return Err(VaultError::Snapshot(format!(
                "file '{safe_path}' size {data_len} exceeds max_file_bytes {}",
                opts.max_file_bytes
            )));
        }
        total_file_bytes = total_file_bytes.saturating_add(data_len);
        if total_file_bytes > opts.max_total_bytes {
            return Err(VaultError::Snapshot(format!(
                "total restored bytes {total_file_bytes} exceeds max_total_bytes {}",
                opts.max_total_bytes
            )));
        }
        let data_len_usize = usize::try_from(data_len)
            .map_err(|_| VaultError::Snapshot("file size exceeds platform address space".into()))?;
        let data_end = pos
            .checked_add(data_len_usize)
            .ok_or_else(|| VaultError::Snapshot("archive data offset overflow".to_string()))?;
        let data = archive
            .get(pos..data_end)
            .ok_or_else(|| VaultError::Snapshot("truncated archive file data".to_string()))?;
        pos = data_end;

        let sha_end = pos
            .checked_add(32)
            .ok_or_else(|| VaultError::Snapshot("archive digest offset overflow".to_string()))?;
        let expected_sha = archive
            .get(pos..sha_end)
            .ok_or_else(|| VaultError::Snapshot("truncated archive file digest".to_string()))?;
        pos = sha_end;

        let actual_sha = Sha256::digest(data);
        if actual_sha.as_slice() != expected_sha {
            return Err(VaultError::Snapshot(format!(
                "per-file SHA-256 integrity mismatch for '{safe_path}'"
            )));
        }

        if files.insert(safe_path.clone(), data.to_vec()).is_some() {
            return Err(VaultError::Snapshot(format!(
                "duplicate entry path in snapshot archive: {safe_path}"
            )));
        }
    }

    if pos != archive.len() {
        return Err(VaultError::Snapshot(format!(
            "unexpected trailing {} byte(s) in snapshot archive",
            archive.len().saturating_sub(pos)
        )));
    }

    Ok(files)
}

fn collect_snapshot_files(
    root: &Path,
    dir: &Path,
    opts: &SnapshotCreateOptions,
    total_bytes: &mut u64,
    out: &mut BTreeMap<String, Vec<u8>>,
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
        let fname = entry.file_name();
        let name_str = fname.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_symlink() {
            // Never follow symlinks when snapshotting a vault
            continue;
        }
        if ftype.is_dir() {
            subdirs.push(path);
        } else if ftype.is_file() {
            if out.len() >= opts.max_files {
                return Err(VaultError::Snapshot(format!(
                    "vault exceeds max_files limit {}",
                    opts.max_files
                )));
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = normalize_vault_path(&rel);
            let safe = validate_safe_vault_rel_path(&norm)?;
            let data = fs::read(&path).map_err(|source| VaultError::Io {
                path: path.clone(),
                source,
            })?;
            *total_bytes = total_bytes.saturating_add(data.len() as u64);
            if *total_bytes > opts.max_total_bytes {
                return Err(VaultError::Snapshot(format!(
                    "vault exceeds max_total_bytes limit {}",
                    opts.max_total_bytes
                )));
            }
            out.insert(safe, data);
        }
    }

    subdirs.sort();
    for sub in subdirs {
        collect_snapshot_files(root, &sub, opts, total_bytes, out)?;
    }
    Ok(())
}

fn read_u16_be(buf: &[u8], offset: usize) -> Result<u16, VaultError> {
    let b0 = *buf
        .get(offset)
        .ok_or_else(|| VaultError::Snapshot("truncated u16".to_string()))?;
    let b1 = *buf
        .get(offset + 1)
        .ok_or_else(|| VaultError::Snapshot("truncated u16".to_string()))?;
    Ok(u16::from_be_bytes([b0, b1]))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Result<u32, VaultError> {
    let slice = buf
        .get(offset..offset + 4)
        .ok_or_else(|| VaultError::Snapshot("truncated u32".to_string()))?;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(slice);
    Ok(u32::from_be_bytes(arr))
}

fn read_u64_be(buf: &[u8], offset: usize) -> Result<u64, VaultError> {
    let slice = buf
        .get(offset..offset + 8)
        .ok_or_else(|| VaultError::Snapshot("truncated u64".to_string()))?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Ok(u64::from_be_bytes(arr))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if let Some(&hi) = HEX.get((b >> 4) as usize) {
            out.push(hi as char);
        }
        if let Some(&lo) = HEX.get((b & 0x0f) as usize) {
            out.push(lo as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast_create_opts() -> SnapshotCreateOptions {
        SnapshotCreateOptions {
            kdf_iterations: 1_000,
            ..SnapshotCreateOptions::default()
        }
    }

    #[test]
    fn roundtrip_and_tamper_rejection() {
        let mut files = BTreeMap::new();
        files.insert(
            "Notes/Hello.md".to_string(),
            b"# Hello\nVault content\n".to_vec(),
        );
        files.insert("Assets/data.bin".to_string(), vec![0, 1, 2, 3, 255, 128]);

        let created =
            create_encrypted_snapshot_bytes(&files, "correct-horse-battery", &fast_create_opts());
        assert!(created.is_ok());
        let Ok((blob, create_rep)) = created else {
            return;
        };
        assert_eq!(create_rep.file_count, 2);

        let decrypted = decrypt_snapshot_bytes(
            &blob,
            "correct-horse-battery",
            &SnapshotRestoreOptions::default(),
        );
        assert!(decrypted.is_ok());
        let Ok((restored, restore_rep)) = decrypted else {
            return;
        };
        assert_eq!(restored, files);
        assert!(restore_rep.verified);

        // Wrong passphrase must fail
        assert!(
            decrypt_snapshot_bytes(&blob, "wrong-pass", &SnapshotRestoreOptions::default())
                .is_err()
        );

        // Flip 1 bit in ciphertext -> must fail authentication
        let mut tampered_ct = blob.clone();
        if let Some(last) = tampered_ct.last_mut() {
            *last ^= 0x01;
        }
        assert!(decrypt_snapshot_bytes(
            &tampered_ct,
            "correct-horse-battery",
            &SnapshotRestoreOptions::default()
        )
        .is_err());

        // Flip 1 bit in AAD header -> must fail authentication
        let mut tampered_hdr = blob;
        if let Some(byte) = tampered_hdr.get_mut(15) {
            *byte ^= 0x01;
        }
        assert!(decrypt_snapshot_bytes(
            &tampered_hdr,
            "correct-horse-battery",
            &SnapshotRestoreOptions::default()
        )
        .is_err());
    }

    #[test]
    fn rejects_zip_bomb_and_path_traversal_inside_authenticated_archive() {
        // 1. Path traversal payload inside an authenticated archive
        let bad_archive = pack_unvalidated_archive_for_test(&[("../escape.md", b"pwned")]);
        let bad_res = encrypt_raw_archive_payload(&bad_archive, "secret", &fast_create_opts());
        assert!(bad_res.is_ok());
        let Ok(bad_blob) = bad_res else {
            return;
        };
        let err = decrypt_snapshot_bytes(&bad_blob, "secret", &SnapshotRestoreOptions::default());
        assert!(err
            .err()
            .is_some_and(|e| e.to_string().contains("forbidden path segment")));

        // 2. Zip bomb (2 MiB of zeroes compresses tiny, exceeds strict ratio/max_total_bytes)
        let bomb_data = vec![0u8; 2 * 1024 * 1024];
        let bomb_archive = pack_unvalidated_archive_for_test(&[("bomb.bin", &bomb_data)]);
        let bomb_res = encrypt_raw_archive_payload(&bomb_archive, "secret", &fast_create_opts());
        assert!(bomb_res.is_ok());
        let Ok(bomb_blob) = bomb_res else {
            return;
        };
        let strict_opts = SnapshotRestoreOptions {
            max_total_bytes: 512 * 1024,
            ..SnapshotRestoreOptions::default()
        };
        let err_bomb = decrypt_snapshot_bytes(&bomb_blob, "secret", &strict_opts);
        assert!(err_bomb
            .err()
            .is_some_and(|e| e.to_string().contains("zip-bomb")));

        // 3. Even if max_total_bytes allows 4 MiB, compression ratio guard catches 2 MiB zeroes!
        let ratio_opts = SnapshotRestoreOptions {
            max_total_bytes: 4 * 1024 * 1024,
            max_compression_ratio: 50,
            ..SnapshotRestoreOptions::default()
        };
        let err_ratio = decrypt_snapshot_bytes(&bomb_blob, "secret", &ratio_opts);
        assert!(err_ratio
            .err()
            .is_some_and(|e| e.to_string().contains("compression ratio")));
    }
}
