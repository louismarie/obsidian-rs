use crate::error::VaultError;
use crate::templates::atomic_write_file;
use crate::yaml::{serialize_yaml_entry, split_frontmatter_and_body, YamlValue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Totally ordered causal Lamport timestamp for conflict-free CRDT operations.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CrdtClock {
    pub lamport: u64,
    pub replica: String,
    pub seq: u32,
}

/// Last-Writer-Wins Register for scalar/structured YAML frontmatter properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LwwRegister {
    pub clock: CrdtClock,
    pub value: Option<YamlValue>,
}

/// Add-wins LWW-Element-Set entry for Obsidian collection properties (`tags`, `aliases`, `cssclasses`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwSetEntry {
    pub added: Option<CrdtClock>,
    pub removed: Option<CrdtClock>,
}

impl LwwSetEntry {
    fn is_present(&self) -> bool {
        match (&self.added, &self.removed) {
            (Some(a), Some(r)) => a >= r, // Add-wins on tie
            (Some(_), None) => true,
            _ => false,
        }
    }

    fn merge(&self, other: &Self) -> Self {
        Self {
            added: max_opt_clock(&self.added, &other.added),
            removed: max_opt_clock(&self.removed, &other.removed),
        }
    }
}

/// Immutable RGA (Replicated Growable Array) line node with monotonic deletion tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgaNode {
    pub id: CrdtClock,
    pub origin_left: Option<CrdtClock>,
    pub text: String,
    pub deleted: bool,
}

/// State-based CRDT representing an Obsidian Markdown note (LWW-Map + Add-Wins Sets for YAML
/// frontmatter, and causal RGA for Markdown body lines).
///
/// Strictly satisfies Strong Eventual Consistency (SEC) join-semilattice laws:
/// - Commutative: `a.merge(&b) == b.merge(&a)`
/// - Associative: `a.merge(&b).merge(&c) == a.merge(&b.merge(&c))`
/// - Idempotent:  `a.merge(&a) == a`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrdtNoteDoc {
    pub replica_id: String,
    pub lamport: u64,
    pub had_frontmatter: bool,
    pub fm_registers: BTreeMap<String, LwwRegister>,
    pub fm_sets: BTreeMap<String, BTreeMap<String, LwwSetEntry>>,
    pub lines: BTreeMap<CrdtClock, RgaNode>,
}

/// Deterministic summary returned by `crdt_merge_notes` and `crdt_merge_files`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrdtMergeReport {
    pub merged: String,
    pub replicas_merged: Vec<String>,
    pub final_lamport: u64,
    pub total_rga_nodes: usize,
    pub visible_lines: usize,
    pub tombstoned_lines: usize,
    pub frontmatter_keys: Vec<String>,
    pub state: CrdtNoteDoc,
}

impl CrdtNoteDoc {
    /// Initialize a CRDT note document from an initial Markdown baseline attributed to `replica_id`.
    pub fn from_markdown(replica_id: impl Into<String>, markdown: &str) -> Self {
        let mut doc = Self {
            replica_id: replica_id.into(),
            lamport: 0,
            had_frontmatter: false,
            fm_registers: BTreeMap::new(),
            fm_sets: BTreeMap::new(),
            lines: BTreeMap::new(),
        };
        doc.apply_local_markdown(markdown);
        doc
    }

    /// Fork this CRDT state for a distinct collaborating replica (preserving identical base clocks
    /// so concurrent edits can be merged causally).
    pub fn fork(&self, new_replica_id: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.replica_id = new_replica_id.into();
        cloned
    }

    /// Apply a local edit (expressed as the new full Markdown text) by diffing against the current
    /// materialized frontmatter and visible RGA lines, advancing the Lamport clock monotonically.
    pub fn apply_local_markdown(&mut self, new_markdown: &str) {
        let (new_fm_opt, new_body) = split_frontmatter_and_body(new_markdown);
        let new_fm_map = new_fm_opt.map(|(_, m)| m).unwrap_or_default();
        let cur_fm_map = self.materialize_frontmatter();

        let mut seq_counter = 0u32;
        let next_lamport = self.lamport.saturating_add(1);
        let mut mutated = false;

        if !new_fm_map.is_empty() {
            self.had_frontmatter = true;
        }

        // 1. Diff YAML frontmatter keys
        let all_keys: BTreeSet<String> = cur_fm_map
            .keys()
            .chain(new_fm_map.keys())
            .cloned()
            .collect();

        for key in all_keys {
            let cur_val = cur_fm_map.get(&key);
            let new_val = new_fm_map.get(&key);
            if cur_val == new_val {
                continue;
            }
            mutated = true;

            if is_set_frontmatter_key(&key) {
                let cur_items = cur_val.map(YamlValue::to_string_list).unwrap_or_default();
                let new_items = new_val.map(YamlValue::to_string_list).unwrap_or_default();
                let cur_set: BTreeSet<String> = cur_items.into_iter().collect();
                let new_set: BTreeSet<String> = new_items.into_iter().collect();
                let entry_map = self.fm_sets.entry(key.clone()).or_default();

                for added in new_set.difference(&cur_set) {
                    let clk = CrdtClock {
                        lamport: next_lamport,
                        replica: self.replica_id.clone(),
                        seq: seq_counter,
                    };
                    seq_counter = seq_counter.saturating_add(1);
                    let e = entry_map.entry(added.clone()).or_insert(LwwSetEntry {
                        added: None,
                        removed: None,
                    });
                    e.added = max_opt_clock(&e.added, &Some(clk));
                }
                for removed in cur_set.difference(&new_set) {
                    let clk = CrdtClock {
                        lamport: next_lamport,
                        replica: self.replica_id.clone(),
                        seq: seq_counter,
                    };
                    seq_counter = seq_counter.saturating_add(1);
                    let e = entry_map.entry(removed.clone()).or_insert(LwwSetEntry {
                        added: None,
                        removed: None,
                    });
                    e.removed = max_opt_clock(&e.removed, &Some(clk));
                }
            } else {
                let clk = CrdtClock {
                    lamport: next_lamport,
                    replica: self.replica_id.clone(),
                    seq: seq_counter,
                };
                seq_counter = seq_counter.saturating_add(1);
                self.fm_registers.insert(
                    key,
                    LwwRegister {
                        clock: clk,
                        value: new_val.cloned(),
                    },
                );
            }
        }

        // 2. Diff body lines against current visible RGA sequence via deterministic LCS
        let cur_visible: Vec<(CrdtClock, String)> = self
            .visible_rga_nodes()
            .into_iter()
            .map(|n| (n.id.clone(), n.text.clone()))
            .collect();
        let cur_texts: Vec<&str> = cur_visible.iter().map(|(_, t)| t.as_str()).collect();
        let new_lines: Vec<String> = split_body_lines(&new_body);
        let new_refs: Vec<&str> = new_lines.iter().map(String::as_str).collect();

        if cur_texts != new_refs {
            mutated = true;
            let matches = lcs_line_matches(&cur_texts, &new_refs);
            let mut matched_old: BTreeSet<usize> = BTreeSet::new();
            let mut matched_new_to_old: BTreeMap<usize, usize> = BTreeMap::new();
            for (oi, ni) in matches {
                matched_old.insert(oi);
                matched_new_to_old.insert(ni, oi);
            }

            // Tombstone deleted old lines
            for (oi, (node_id, _)) in cur_visible.iter().enumerate() {
                if !matched_old.contains(&oi) {
                    if let Some(slot) = self.lines.get_mut(node_id) {
                        slot.deleted = true;
                    }
                }
            }

            // Insert new lines anchored to their causal `origin_left` predecessor
            let mut prev_id: Option<CrdtClock> = None;
            for (ni, text) in new_lines.into_iter().enumerate() {
                if let Some(&oi) = matched_new_to_old.get(&ni) {
                    prev_id = cur_visible.get(oi).map(|(id, _)| id.clone());
                } else {
                    let id = CrdtClock {
                        lamport: next_lamport,
                        replica: self.replica_id.clone(),
                        seq: seq_counter,
                    };
                    seq_counter = seq_counter.saturating_add(1);
                    let node = RgaNode {
                        id: id.clone(),
                        origin_left: prev_id.clone(),
                        text,
                        deleted: false,
                    };
                    self.lines.insert(id.clone(), node);
                    prev_id = Some(id);
                }
            }
        }

        if mutated {
            self.lamport = next_lamport;
        }
    }

    /// Join two CRDT states into a new conflict-free converged state.
    /// Provably commutative, associative, and idempotent (Strong Eventual Consistency).
    pub fn merge(&self, other: &Self) -> Self {
        let mut fm_registers = self.fm_registers.clone();
        for (k, o_reg) in &other.fm_registers {
            match fm_registers.get(k) {
                Some(s_reg) if s_reg.clock >= o_reg.clock => {}
                _ => {
                    fm_registers.insert(k.clone(), o_reg.clone());
                }
            }
        }

        let mut fm_sets = self.fm_sets.clone();
        for (k, o_map) in &other.fm_sets {
            let entry_map = fm_sets.entry(k.clone()).or_default();
            for (item, o_entry) in o_map {
                let merged_entry = match entry_map.get(item) {
                    Some(s_entry) => s_entry.merge(o_entry),
                    None => o_entry.clone(),
                };
                entry_map.insert(item.clone(), merged_entry);
            }
        }

        let mut lines = self.lines.clone();
        for (id, o_node) in &other.lines {
            match lines.get_mut(id) {
                Some(s_node) => {
                    s_node.deleted = s_node.deleted || o_node.deleted;
                }
                None => {
                    lines.insert(id.clone(), o_node.clone());
                }
            }
        }

        // Canonicalize replica_id to lexicographically smaller ID so `a.merge(&b) == b.merge(&a)` holds structurally too!
        let merged_replica = if self.replica_id <= other.replica_id {
            self.replica_id.clone()
        } else {
            other.replica_id.clone()
        };

        Self {
            replica_id: merged_replica,
            lamport: self.lamport.max(other.lamport),
            had_frontmatter: self.had_frontmatter || other.had_frontmatter,
            fm_registers,
            fm_sets,
            lines,
        }
    }

    /// Materialize the converged YAML frontmatter map deterministically.
    pub fn materialize_frontmatter(&self) -> BTreeMap<String, YamlValue> {
        let mut out: BTreeMap<String, YamlValue> = BTreeMap::new();
        for (k, reg) in &self.fm_registers {
            if let Some(v) = &reg.value {
                out.insert(k.clone(), v.clone());
            }
        }
        for (k, set_map) in &self.fm_sets {
            let items: Vec<YamlValue> = set_map
                .iter()
                .filter(|(_, entry)| entry.is_present())
                .map(|(item, _)| YamlValue::String(item.clone()))
                .collect();
            if !items.is_empty() {
                out.insert(k.clone(), YamlValue::List(items));
            }
        }
        out
    }

    /// Linearize all non-tombstoned RGA body lines in deterministic causal order.
    pub fn visible_rga_nodes(&self) -> Vec<&RgaNode> {
        let mut children: BTreeMap<Option<&CrdtClock>, Vec<&RgaNode>> = BTreeMap::new();
        for node in self.lines.values() {
            // If origin_left points to a missing node (should never happen in valid history), treat as root
            let parent_key = node
                .origin_left
                .as_ref()
                .filter(|pid| self.lines.contains_key(*pid));
            children.entry(parent_key).or_default().push(node);
        }
        // Standard RGA ordering: among concurrent siblings sharing the same origin_left,
        // higher CrdtClock IDs come first (descending), yielding deterministic total order!
        for list in children.values_mut() {
            list.sort_by(|a, b| b.id.cmp(&a.id));
        }

        // Iterative DFS pre-order traversal (zero recursion stack overflow risk on huge notes)
        let mut ordered: Vec<&RgaNode> = Vec::with_capacity(self.lines.len());
        let mut stack: Vec<&RgaNode> = Vec::new();
        if let Some(roots) = children.get(&None) {
            for &node in roots.iter().rev() {
                stack.push(node);
            }
        }
        while let Some(node) = stack.pop() {
            if !node.deleted {
                ordered.push(node);
            }
            if let Some(kids) = children.get(&Some(&node.id)) {
                for &kid in kids.iter().rev() {
                    stack.push(kid);
                }
            }
        }
        ordered
    }

    /// Materialize the converged CRDT document as clean, deterministic Obsidian Markdown.
    pub fn to_markdown(&self) -> String {
        let fm = self.materialize_frontmatter();
        let visible = self.visible_rga_nodes();

        let mut out = String::new();
        if self.had_frontmatter && !fm.is_empty() {
            out.push_str("---\n");
            for (k, v) in &fm {
                out.push_str(&serialize_yaml_entry(k, v, 0));
            }
            out.push_str("---\n");
        }
        for (idx, node) in visible.iter().enumerate() {
            out.push_str(&node.text);
            if idx + 1 < visible.len() || !node.text.is_empty() {
                out.push('\n');
            }
        }
        out
    }
}

/// Perform a deterministic, conflict-free CRDT merge across `N` concurrent replica edits branching
/// from a shared `base` Markdown note.
pub fn crdt_merge_notes(
    base: &str,
    replicas: &[(&str, &str)],
) -> Result<CrdtMergeReport, VaultError> {
    if replicas.is_empty() {
        return Err(VaultError::Crdt(
            "crdt_merge_notes requires at least one replica".into(),
        ));
    }

    let base_doc = CrdtNoteDoc::from_markdown("base", base);
    let mut replica_names: Vec<String> = Vec::with_capacity(replicas.len());
    let mut merged_opt: Option<CrdtNoteDoc> = None;

    for &(rid, content) in replicas {
        let name = if rid.trim().is_empty() {
            "replica".to_string()
        } else {
            rid.trim().to_string()
        };
        replica_names.push(name.clone());
        let mut forked = base_doc.fork(name);
        forked.apply_local_markdown(content);
        merged_opt = match merged_opt {
            None => Some(forked),
            Some(acc) => Some(acc.merge(&forked)),
        };
    }

    let final_state = merged_opt.unwrap_or(base_doc);
    let merged = final_state.to_markdown();
    let visible_lines = final_state.visible_rga_nodes().len();
    let total_rga_nodes = final_state.lines.len();
    let tombstoned_lines = total_rga_nodes.saturating_sub(visible_lines);
    let frontmatter_keys: Vec<String> = final_state
        .materialize_frontmatter()
        .keys()
        .cloned()
        .collect();
    let final_lamport = final_state.lamport;

    Ok(CrdtMergeReport {
        merged,
        replicas_merged: replica_names,
        final_lamport,
        total_rga_nodes,
        visible_lines,
        tombstoned_lines,
        frontmatter_keys,
        state: final_state,
    })
}

/// Read `<base>`, `<replica_a>`, `<replica_b>` (and optional additional replicas) from disk, run a
/// deterministic conflict-free CRDT merge, and optionally write the result atomically to `output`.
pub fn crdt_merge_files(
    base_path: impl AsRef<Path>,
    replica_paths: &[(String, &Path)],
    output_path: Option<&Path>,
) -> Result<CrdtMergeReport, VaultError> {
    let bp = base_path.as_ref();
    let base_str = fs::read_to_string(bp).map_err(|source| VaultError::Io {
        path: bp.to_path_buf(),
        source,
    })?;

    let mut owned_replicas: Vec<(String, String)> = Vec::with_capacity(replica_paths.len());
    for (rid, path) in replica_paths {
        let text = fs::read_to_string(path).map_err(|source| VaultError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        owned_replicas.push((rid.clone(), text));
    }

    let borrowed: Vec<(&str, &str)> = owned_replicas
        .iter()
        .map(|(r, c)| (r.as_str(), c.as_str()))
        .collect();
    let report = crdt_merge_notes(&base_str, &borrowed)?;

    if let Some(out) = output_path {
        atomic_write_file(out, report.merged.as_bytes())?;
    }
    Ok(report)
}

fn is_set_frontmatter_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "tags" | "tag" | "aliases" | "alias" | "cssclasses" | "cssclass"
    )
}

fn max_opt_clock(a: &Option<CrdtClock>, b: &Option<CrdtClock>) -> Option<CrdtClock> {
    match (a, b) {
        (Some(ca), Some(cb)) => Some(if ca >= cb { ca.clone() } else { cb.clone() }),
        (Some(ca), None) => Some(ca.clone()),
        (None, Some(cb)) => Some(cb.clone()),
        (None, None) => None,
    }
}

fn split_body_lines(body: &str) -> Vec<String> {
    if body.is_empty() {
        return Vec::new();
    }
    body.lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

/// Deterministic LCS line matching returning sorted `(old_idx, new_idx)` pairs.
/// Uses prefix/suffix stripping and an O(N*M) DP table bounded safely to avoid quadratic blowup on
/// huge inputs (falling back to greedy forward match above 2048 differing lines).
fn lcs_line_matches(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let mut prefix = 0usize;
    let min_len = old.len().min(new.len());
    while prefix < min_len && old.get(prefix) == new.get(prefix) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    while suffix < max_suffix && old.get(old.len() - 1 - suffix) == new.get(new.len() - 1 - suffix)
    {
        suffix += 1;
    }

    let mut out = Vec::with_capacity(min_len);
    for idx in 0..prefix {
        out.push((idx, idx));
    }

    let old_mid = old.get(prefix..old.len() - suffix).unwrap_or(&[]);
    let new_mid = new.get(prefix..new.len() - suffix).unwrap_or(&[]);

    if !old_mid.is_empty() && !new_mid.is_empty() {
        if old_mid.len().saturating_mul(new_mid.len()) <= 2_000_000 {
            let m = old_mid.len();
            let n = new_mid.len();
            let stride = n + 1;
            let mut dp = vec![0u32; (m + 1) * stride];
            for i in (0..m).rev() {
                for j in (0..n).rev() {
                    let val = if old_mid.get(i) == new_mid.get(j) {
                        dp.get((i + 1) * stride + (j + 1))
                            .copied()
                            .unwrap_or(0)
                            .saturating_add(1)
                    } else {
                        let down = dp.get((i + 1) * stride + j).copied().unwrap_or(0);
                        let right = dp.get(i * stride + (j + 1)).copied().unwrap_or(0);
                        down.max(right)
                    };
                    if let Some(slot) = dp.get_mut(i * stride + j) {
                        *slot = val;
                    }
                }
            }
            let mut i = 0usize;
            let mut j = 0usize;
            while i < m && j < n {
                if old_mid.get(i) == new_mid.get(j) {
                    out.push((prefix + i, prefix + j));
                    i += 1;
                    j += 1;
                } else {
                    let down = dp.get((i + 1) * stride + j).copied().unwrap_or(0);
                    let right = dp.get(i * stride + (j + 1)).copied().unwrap_or(0);
                    if down >= right {
                        i += 1;
                    } else {
                        j += 1;
                    }
                }
            }
        } else {
            // Linear fallback for huge differing files
            let mut j_cursor = 0usize;
            for (i, &ol) in old_mid.iter().enumerate() {
                if let Some(rel) = new_mid
                    .get(j_cursor..)
                    .and_then(|sl| sl.iter().position(|&nl| nl == ol))
                {
                    let j = j_cursor + rel;
                    out.push((prefix + i, prefix + j));
                    j_cursor = j + 1;
                }
            }
        }
    }

    for s in 0..suffix {
        out.push((old.len() - suffix + s, new.len() - suffix + s));
    }
    out
}
