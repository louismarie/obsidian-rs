use crate::discovery::{
    hybrid_search, hybrid_search_with_store, HybridSearchConfig, HybridSearchHit,
};
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::search::{execute_search, SearchHit};
use crate::store::VaultStore;
use crate::templates::validate_safe_vault_rel_path;
use crate::uri::validate_safe_vault_name;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Search mode used by Multi-Vault Federation (`federated-search`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FederatedSearchMode {
    /// Reciprocal Rank Fusion combining BM25/FTS5 + TF-IDF cosine + fuzzy scoring per vault.
    Hybrid,
    /// Structured Obsidian search syntax (`tag:`, `path:`, `file:`, `line:()`, `"phrase"`, `-exclude`).
    Structured,
}

/// Configuration for `federated_search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederatedSearchConfig {
    pub mode: FederatedSearchMode,
    /// Maximum total hits returned across all vaults (default: 30).
    pub limit: usize,
    /// Optional subset of vault names to restrict search to (empty = search all registered vaults).
    #[serde(default)]
    pub vault_filter: BTreeSet<String>,
    /// Underlying hybrid RRF settings when `mode == Hybrid`.
    #[serde(default)]
    pub hybrid: HybridSearchConfig,
}

impl Default for FederatedSearchConfig {
    fn default() -> Self {
        Self {
            mode: FederatedSearchMode::Hybrid,
            limit: 30,
            vault_filter: BTreeSet::new(),
            hybrid: HybridSearchConfig::default(),
        }
    }
}

/// Single search hit originating from a specific isolated vault in a federated query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederatedSearchHit {
    pub vault: String,
    pub path: String,
    pub name: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_field: Option<String>,
}

/// Complete deterministic report returned by Multi-Vault Federated Search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederatedSearchReport {
    pub query: String,
    pub mode: FederatedSearchMode,
    pub vaults_searched: Vec<String>,
    pub total_hits: usize,
    pub per_vault_counts: BTreeMap<String, usize>,
    pub hits: Vec<FederatedSearchHit>,
}

/// Isolated multi-vault federation coordinator supporting both in-memory and strictly confined
/// on-disk vaults (each vault keeps its own isolated index and SQLite WAL cache, and symlinks
/// escaping a vault's canonical root — even into another registered vault — are rejected).
pub struct FederatedVaults {
    in_memory: BTreeMap<String, VaultIndex>,
    disk_roots: BTreeMap<String, PathBuf>,
}

impl FederatedVaults {
    /// Create a federation over in-memory vault file maps (`vault_name -> (rel_path -> content)`).
    pub fn from_in_memory(
        vaults: &BTreeMap<String, BTreeMap<String, String>>,
    ) -> Result<Self, VaultError> {
        let mut indices = BTreeMap::new();
        for (name, files) in vaults {
            validate_federation_vault_name(name)?;
            for rel in files.keys() {
                validate_safe_vault_rel_path(rel).map_err(|e| {
                    VaultError::Federation(format!("unsafe path '{rel}' in vault '{name}': {e}"))
                })?;
            }
            indices.insert(name.clone(), index_vault(files));
        }
        Ok(Self {
            in_memory: indices,
            disk_roots: BTreeMap::new(),
        })
    }

    /// Register and verify multiple on-disk vault roots with strict canonical confinement.
    /// Rejects duplicate/invalid names, non-directory paths, and escaping symlinks inside any vault.
    pub fn open_dirs(specs: &[(String, PathBuf)]) -> Result<Self, VaultError> {
        let mut disk_roots = BTreeMap::new();
        let mut in_memory = BTreeMap::new();
        for (name, root) in specs {
            validate_federation_vault_name(name)?;
            if disk_roots.contains_key(name) {
                return Err(VaultError::Federation(format!(
                    "duplicate vault name '{name}' in federation"
                )));
            }
            if !root.is_dir() {
                return Err(VaultError::InvalidVaultDir(root.clone()));
            }
            let canonical_root = fs::canonicalize(root).map_err(|source| VaultError::Io {
                path: root.clone(),
                source,
            })?;
            // Enforce strict per-vault symlink confinement before indexing
            verify_no_escaping_symlinks(&canonical_root, &canonical_root, name)?;
            let idx = index_directory(&canonical_root)?;
            disk_roots.insert(name.clone(), canonical_root);
            in_memory.insert(name.clone(), idx);
        }
        Ok(Self {
            in_memory,
            disk_roots,
        })
    }

    /// Return the sorted list of registered vault names.
    pub fn vault_names(&self) -> Vec<String> {
        self.in_memory.keys().cloned().collect()
    }

    /// Access an individual isolated vault's `VaultIndex`.
    pub fn get_index(&self, vault_name: &str) -> Option<&VaultIndex> {
        self.in_memory.get(vault_name)
    }

    /// Access the registered disk roots map (e.g. for multi-vault `obsidian://` URI routing).
    pub fn disk_roots(&self) -> &BTreeMap<String, PathBuf> {
        &self.disk_roots
    }

    /// Execute a federated search across all (or filtered) registered vaults using in-memory indices.
    pub fn search(
        &self,
        query: &str,
        config: &FederatedSearchConfig,
    ) -> Result<FederatedSearchReport, VaultError> {
        self.search_internal(query, config, false)
    }

    /// Execute a federated search across registered on-disk vaults backed by each vault's isolated
    /// SQLite WAL FTS5 cache (`<vault>/.obsidian-rs-index.db`).
    pub fn search_with_fts_stores(
        &self,
        query: &str,
        config: &FederatedSearchConfig,
    ) -> Result<FederatedSearchReport, VaultError> {
        self.search_internal(query, config, true)
    }

    fn search_internal(
        &self,
        query: &str,
        config: &FederatedSearchConfig,
        use_fts_stores: bool,
    ) -> Result<FederatedSearchReport, VaultError> {
        // Validate any explicitly requested vault filter names
        for v in &config.vault_filter {
            if !self.in_memory.contains_key(v) {
                return Err(VaultError::Federation(format!(
                    "unknown vault '{v}' in vault_filter"
                )));
            }
        }

        let target_vaults: Vec<String> = self
            .in_memory
            .keys()
            .filter(|name| config.vault_filter.is_empty() || config.vault_filter.contains(*name))
            .cloned()
            .collect();

        let mut per_vault_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut all_hits: Vec<FederatedSearchHit> = Vec::new();

        for vault_name in &target_vaults {
            let Some(idx) = self.in_memory.get(vault_name) else {
                continue;
            };
            let mut vault_hits: Vec<FederatedSearchHit> = match config.mode {
                FederatedSearchMode::Hybrid => {
                    let mut hcfg = config.hybrid.clone();
                    hcfg.limit = hcfg.limit.max(config.limit);
                    let raw_hits: Vec<HybridSearchHit> = if use_fts_stores {
                        if let Some(root) = self.disk_roots.get(vault_name) {
                            let mut store = VaultStore::open(root)?;
                            store.refresh()?;
                            hybrid_search_with_store(idx, &store, query, &hcfg)?
                        } else {
                            hybrid_search(idx, query, &hcfg)
                        }
                    } else {
                        hybrid_search(idx, query, &hcfg)
                    };
                    raw_hits
                        .into_iter()
                        .map(|h| FederatedSearchHit {
                            vault: vault_name.clone(),
                            path: h.path,
                            name: h.name,
                            score: h.rrf_score,
                            snippet: h.snippet,
                            tags: h.tags,
                            matched_field: h.matched_field,
                        })
                        .collect()
                }
                FederatedSearchMode::Structured => {
                    let raw_hits: Vec<SearchHit> = execute_search(&idx.notes, query)?;
                    raw_hits
                        .into_iter()
                        .map(|h| {
                            let tags: Vec<String> = idx
                                .notes
                                .get(&h.path)
                                .map(|n| n.tags.iter().cloned().collect())
                                .unwrap_or_default();
                            FederatedSearchHit {
                                vault: vault_name.clone(),
                                path: h.path,
                                name: h.name,
                                score: 1.0,
                                snippet: h.snippet,
                                tags,
                                matched_field: None,
                            }
                        })
                        .collect()
                }
            };

            per_vault_counts.insert(vault_name.clone(), vault_hits.len());
            all_hits.append(&mut vault_hits);
        }

        all_hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.vault.cmp(&b.vault))
                .then_with(|| a.path.cmp(&b.path))
        });
        let total_hits = all_hits.len();
        all_hits.truncate(config.limit);

        Ok(FederatedSearchReport {
            query: query.to_string(),
            mode: config.mode,
            vaults_searched: target_vaults,
            total_hits,
            per_vault_counts,
            hits: all_hits,
        })
    }
}

fn validate_federation_vault_name(name: &str) -> Result<(), VaultError> {
    validate_safe_vault_name(name)
        .map_err(|e| VaultError::Federation(format!("invalid vault name '{name}': {e}")))
}

fn verify_no_escaping_symlinks(
    canonical_root: &Path,
    dir: &Path,
    vault_name: &str,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let fname = entry.file_name();
        if fname.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            let target = fs::canonicalize(&path).map_err(|_| {
                VaultError::Federation(format!(
                    "dangling symlink rejected inside federated vault '{vault_name}': {}",
                    path.display()
                ))
            })?;
            if !target.starts_with(canonical_root) {
                return Err(VaultError::Federation(format!(
                    "escaping symlink rejected inside federated vault '{vault_name}': {} -> {}",
                    path.display(),
                    target.display()
                )));
            }
        } else if meta.is_dir() {
            verify_no_escaping_symlinks(canonical_root, &path, vault_name)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn federated_search_aggregates_and_isolates_multiple_vaults() {
        let mut work = BTreeMap::new();
        work.insert(
            "Architecture/Search.md".into(),
            "---\ntags: [rust, search]\n---\nHybrid RRF search engine architecture.\n".into(),
        );
        let mut personal = BTreeMap::new();
        personal.insert(
            "Reading/IRBook.md".into(),
            "---\ntags: [books, search]\n---\nReciprocal Rank Fusion and BM25 notes.\n".into(),
        );

        let mut all = BTreeMap::new();
        all.insert("work".into(), work);
        all.insert("personal".into(), personal);

        let fed = FederatedVaults::from_in_memory(&all).ok();
        let fed = fed.unwrap_or(FederatedVaults {
            in_memory: BTreeMap::new(),
            disk_roots: BTreeMap::new(),
        });
        let report = fed
            .search("Hybrid RRF search", &FederatedSearchConfig::default())
            .ok();
        let report = report.unwrap_or(FederatedSearchReport {
            query: String::new(),
            mode: FederatedSearchMode::Hybrid,
            vaults_searched: Vec::new(),
            total_hits: 0,
            per_vault_counts: BTreeMap::new(),
            hits: Vec::new(),
        });
        assert_eq!(report.vaults_searched, vec!["personal", "work"]);
        assert_eq!(report.hits.len(), 2);
        assert!(report.hits.iter().any(|h| h.vault == "work"));
        assert!(report.hits.iter().any(|h| h.vault == "personal"));

        // Vault filter isolates strictly to `work`
        let mut filtered_cfg = FederatedSearchConfig::default();
        filtered_cfg.vault_filter.insert("work".into());
        let filtered = fed.search("search", &filtered_cfg).ok();
        assert_eq!(
            filtered.as_ref().map(|r| r.vaults_searched.clone()),
            Some(vec!["work".to_string()])
        );
        assert!(filtered
            .as_ref()
            .is_some_and(|r| r.hits.iter().all(|h| h.vault == "work")));
    }

    #[test]
    fn federation_rejects_unsafe_vault_names() {
        let mut bad = BTreeMap::new();
        bad.insert("../escape".into(), BTreeMap::new());
        assert!(FederatedVaults::from_in_memory(&bad).is_err());
    }
}
