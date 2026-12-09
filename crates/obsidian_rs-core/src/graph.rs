use crate::canvas::CanvasDocument;
use crate::parser::{normalize_vault_path, strip_md_extension, Note};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadLink {
    pub source: String,
    pub target: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultGraph {
    pub outgoing_links: BTreeMap<String, BTreeSet<String>>,
    pub backlinks: BTreeMap<String, BTreeSet<String>>,
    pub orphans: Vec<String>,
    pub dead_links: Vec<DeadLink>,
    pub cycles: Vec<Vec<String>>,
}

impl VaultGraph {
    /// Render the resolved note graph as deterministic Graphviz DOT.
    pub fn to_dot(&self) -> String {
        let mut out = String::from("digraph obsidian_vault {\n");
        for node in self.outgoing_links.keys() {
            let escaped = escape_dot(node);
            out.push_str(&format!("  \"{escaped}\";\n"));
        }
        for (src, targets) in &self.outgoing_links {
            let src_esc = escape_dot(src);
            for dst in targets {
                let dst_esc = escape_dot(dst);
                out.push_str(&format!("  \"{src_esc}\" -> \"{dst_esc}\";\n"));
            }
        }
        out.push_str("}\n");
        out
    }
}

fn escape_dot(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Fast, deterministic Obsidian shortest-path & case-insensitive link resolver.
pub struct LinkResolver {
    /// All known canonical paths (`0..note_count` are Markdown notes, `note_count..` are attachments).
    paths: Vec<String>,
    note_count: usize,
    /// Lowercased normalized path (both with and without `.md`) -> index into `paths`.
    exact_path: FastMap<String, usize>,
    /// Lowercased filename stem (and basename for attachments) -> indices sorted by shortest path.
    by_stem: FastMap<String, Vec<usize>>,
    /// Lowercased alias -> owning note indices sorted by shortest path.
    by_alias: FastMap<String, Vec<usize>>,
}

impl LinkResolver {
    pub fn new(notes: &BTreeMap<String, Note>, attachments: &BTreeSet<String>) -> Self {
        let slice: Vec<&Note> = notes.values().collect();
        Self::from_note_refs(&slice, attachments)
    }

    pub(crate) fn from_slice(notes: &[Note], attachments: &BTreeSet<String>) -> Self {
        let refs: Vec<&Note> = notes.iter().collect();
        Self::from_note_refs(&refs, attachments)
    }

    fn from_note_refs(notes: &[&Note], attachments: &BTreeSet<String>) -> Self {
        let note_count = notes.len();
        let total = note_count + attachments.len();
        let mut paths: Vec<String> = Vec::with_capacity(total);
        let mut exact_path: FastMap<String, usize> = FastMap::with_capacity_and_hasher(
            note_count * 2 + attachments.len(),
            Default::default(),
        );
        let mut by_stem: FastMap<String, Vec<usize>> =
            FastMap::with_capacity_and_hasher(total, Default::default());
        let mut by_alias: FastMap<String, Vec<usize>> =
            FastMap::with_capacity_and_hasher(note_count, Default::default());

        for (idx, note) in notes.iter().enumerate() {
            paths.push(note.path.clone());
            let lower_full = note.path.to_lowercase();
            let lower_no_md = strip_md_extension(&lower_full).to_string();
            exact_path.insert(lower_full, idx);
            exact_path.entry(lower_no_md).or_insert(idx);

            let stem_lower = note.name.to_lowercase();
            by_stem.entry(stem_lower).or_default().push(idx);

            for alias in &note.aliases {
                let alias_lower = alias.trim().to_lowercase();
                if !alias_lower.is_empty() {
                    by_alias.entry(alias_lower).or_default().push(idx);
                }
            }
        }

        for att in attachments {
            let idx = paths.len();
            let norm = normalize_vault_path(att);
            let lower_full = norm.to_lowercase();
            let basename = norm
                .rsplit('/')
                .next()
                .unwrap_or(norm.as_str())
                .to_lowercase();
            paths.push(norm);
            exact_path.entry(lower_full).or_insert(idx);
            by_stem.entry(basename).or_default().push(idx);
        }

        for candidates in by_stem.values_mut() {
            if candidates.len() > 1 {
                candidates.sort_by(|&a, &b| {
                    let pa = paths.get(a).map(String::as_str).unwrap_or("");
                    let pb = paths.get(b).map(String::as_str).unwrap_or("");
                    shortest_path_key(pa).cmp(&shortest_path_key(pb))
                });
                candidates.dedup();
            }
        }
        for candidates in by_alias.values_mut() {
            if candidates.len() > 1 {
                candidates.sort_by(|&a, &b| {
                    let pa = paths.get(a).map(String::as_str).unwrap_or("");
                    let pb = paths.get(b).map(String::as_str).unwrap_or("");
                    shortest_path_key(pa).cmp(&shortest_path_key(pb))
                });
                candidates.dedup();
            }
        }

        Self {
            paths,
            note_count,
            exact_path,
            by_stem,
            by_alias,
        }
    }

    pub fn path_of(&self, idx: usize) -> Option<&str> {
        self.paths.get(idx).map(String::as_str)
    }

    /// Resolve a link target from `source_path` following Obsidian's shortest-path,
    /// relative-path, suffix-path, case-insensitive, and alias resolution rules.
    pub fn resolve(&self, source_path: &str, raw_target: &str) -> Option<String> {
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return Some(source_path.to_string());
        }
        let source_dir_lower = source_path
            .rsplit_once('/')
            .map(|(d, _)| d.to_lowercase())
            .unwrap_or_default();
        let idx = self.resolve_idx_non_empty(&source_dir_lower, trimmed)?;
        self.paths.get(idx).cloned()
    }

    fn resolve_idx(
        &self,
        source_idx: usize,
        source_dir_lower: &str,
        raw_target: &str,
    ) -> Option<usize> {
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return Some(source_idx);
        }
        self.resolve_idx_non_empty(source_dir_lower, trimmed)
    }

    fn resolve_idx_non_empty(&self, source_dir_lower: &str, trimmed: &str) -> Option<usize> {
        // 1. Explicit relative path starting with `./` or `../`
        if trimmed.starts_with("./") || trimmed.starts_with("../") {
            let resolved_rel = resolve_relative_path(source_dir_lower, trimmed)?;
            let lower = resolved_rel.to_lowercase();
            if let Some(&hit) = self.exact_path.get(&lower) {
                return Some(hit);
            }
            let lower_no_md = strip_md_extension(&lower);
            if let Some(&hit) = self.exact_path.get(lower_no_md) {
                return Some(hit);
            }
            return None;
        }

        let has_slash = trimmed.contains('/') || trimmed.contains('\\');
        let lower = if trimmed.contains('\\') || trimmed.starts_with('/') {
            normalize_vault_path(trimmed).to_lowercase()
        } else {
            trimmed.to_lowercase()
        };
        let lower_no_md = strip_md_extension(&lower);

        // 2. Exact path from vault root (case-insensitive, with or without `.md`)
        if let Some(&hit) = self.exact_path.get(&lower) {
            return Some(hit);
        }
        if lower_no_md.len() != lower.len() {
            if let Some(&hit) = self.exact_path.get(lower_no_md) {
                return Some(hit);
            }
        }

        // 3. Relative to source note's folder
        if !source_dir_lower.is_empty() {
            let mut rel_buf = String::with_capacity(source_dir_lower.len() + 1 + lower.len());
            rel_buf.push_str(source_dir_lower);
            rel_buf.push('/');
            rel_buf.push_str(&lower);
            if let Some(&hit) = self.exact_path.get(&rel_buf) {
                return Some(hit);
            }
            if lower_no_md.len() != lower.len() {
                rel_buf.truncate(source_dir_lower.len() + 1);
                rel_buf.push_str(lower_no_md);
                if let Some(&hit) = self.exact_path.get(&rel_buf) {
                    return Some(hit);
                }
            }
        }

        // 4. Suffix match when target includes folder segments (e.g. `Sub/Note` -> `A/Sub/Note.md`)
        if has_slash {
            let last_seg = lower_no_md.rsplit('/').next().unwrap_or(lower_no_md);
            let suffix = format!("/{lower_no_md}");
            if let Some(candidates) = self.by_stem.get(last_seg) {
                for &cand_idx in candidates {
                    if let Some(cand) = self.paths.get(cand_idx) {
                        let cand_lower = cand.to_lowercase();
                        let cand_no_md = strip_md_extension(&cand_lower);
                        if cand_no_md.ends_with(&suffix) {
                            return Some(cand_idx);
                        }
                    }
                }
            }
            let last_full = lower.rsplit('/').next().unwrap_or(&lower);
            let suffix_full = format!("/{lower}");
            if let Some(candidates) = self.by_stem.get(last_full) {
                for &cand_idx in candidates {
                    if let Some(cand) = self.paths.get(cand_idx) {
                        if cand.to_lowercase().ends_with(&suffix_full) {
                            return Some(cand_idx);
                        }
                    }
                }
            }
        } else {
            // 5. Shortest-path basename/stem match across vault
            if let Some(candidates) = self.by_stem.get(lower_no_md) {
                if let Some(&best) = candidates.first() {
                    return Some(best);
                }
            }
            if lower_no_md.len() != lower.len() {
                if let Some(candidates) = self.by_stem.get(&lower) {
                    if let Some(&best) = candidates.first() {
                        return Some(best);
                    }
                }
            }
        }

        // 6. Case-insensitive alias match (shortest path of owning note)
        if let Some(candidates) = self.by_alias.get(&lower) {
            if let Some(&best) = candidates.first() {
                return Some(best);
            }
        }

        None
    }
}

fn shortest_path_key(path: &str) -> (usize, usize, &str) {
    let depth = path.bytes().filter(|&b| b == b'/').count();
    (depth, path.len(), path)
}

fn resolve_relative_path(base_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };

    let normalized = rel.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

struct ChunkResolveOutput {
    edges: Vec<(usize, usize)>,
    resolved_links: usize,
    unresolved_links: Vec<String>,
    dead_links: Vec<DeadLink>,
    resolved_embeds: usize,
    unresolved_embeds: Vec<String>,
}

fn resolve_note_chunk(
    start_idx: usize,
    chunk: &mut [Note],
    resolver: &LinkResolver,
) -> ChunkResolveOutput {
    let mut out = ChunkResolveOutput {
        edges: Vec::with_capacity(chunk.len() * 2),
        resolved_links: 0,
        unresolved_links: Vec::new(),
        dead_links: Vec::new(),
        resolved_embeds: 0,
        unresolved_embeds: Vec::new(),
    };

    for (offset, note) in chunk.iter_mut().enumerate() {
        let src_idx = start_idx + offset;
        let source_dir_lower = note.folder.to_lowercase();

        for link in &mut note.links {
            if let Some(target_idx) = resolver.resolve_idx(src_idx, &source_dir_lower, &link.target)
            {
                out.resolved_links += 1;
                if let Some(target_path) = resolver.path_of(target_idx) {
                    link.resolved_path = Some(target_path.to_string());
                }
                if target_idx < resolver.note_count {
                    out.edges.push((src_idx, target_idx));
                }
            } else {
                out.unresolved_links.push(link.target.clone());
                out.dead_links.push(DeadLink {
                    source: note.path.clone(),
                    target: link.target.clone(),
                    line: link.line,
                });
            }
        }

        for embed in &mut note.embeds {
            if let Some(target_idx) =
                resolver.resolve_idx(src_idx, &source_dir_lower, &embed.target)
            {
                out.resolved_embeds += 1;
                if let Some(target_path) = resolver.path_of(target_idx) {
                    embed.resolved_path = Some(target_path.to_string());
                }
            } else if !embed.target.is_empty() {
                out.unresolved_embeds.push(embed.target.clone());
            }
        }
    }

    out
}

/// Resolve links & embeds in-place across a sorted slice of notes and parsed `.canvas` documents
/// (using parallel workers for large vaults) and build the deterministic bidirectional graph,
/// orphans, dead links, and cycles.
pub(crate) fn build_graph_from_sorted_notes(
    notes: &mut [Note],
    canvases: &mut BTreeMap<String, CanvasDocument>,
    attachments: &BTreeSet<String>,
) -> (VaultGraph, usize, BTreeSet<String>, usize, BTreeSet<String>) {
    let resolver = LinkResolver::from_slice(notes, attachments);
    let n = notes.len();

    let worker_count = std::thread::available_parallelism()
        .map(|c| c.get())
        .unwrap_or(1)
        .min(16);

    let chunk_outputs: Vec<ChunkResolveOutput> = if n < 128 || worker_count <= 1 {
        vec![resolve_note_chunk(0, notes, &resolver)]
    } else {
        let chunk_size = n.div_ceil(worker_count);
        let resolver_ref = &resolver;
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (chunk_i, chunk) in notes.chunks_mut(chunk_size).enumerate() {
                let start_idx = chunk_i * chunk_size;
                handles
                    .push(scope.spawn(move || resolve_note_chunk(start_idx, chunk, resolver_ref)));
            }
            let mut merged = Vec::with_capacity(handles.len());
            for handle in handles {
                if let Ok(res) = handle.join() {
                    merged.push(res);
                }
            }
            merged
        })
    };

    let mut out_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut resolved_link_count = 0usize;
    let mut unresolved_link_targets: BTreeSet<String> = BTreeSet::new();
    let mut resolved_embed_count = 0usize;
    let mut unresolved_embed_targets: BTreeSet<String> = BTreeSet::new();
    let mut dead_links: Vec<DeadLink> = Vec::new();

    for part in chunk_outputs {
        resolved_link_count += part.resolved_links;
        resolved_embed_count += part.resolved_embeds;
        for u in part.unresolved_links {
            unresolved_link_targets.insert(u);
        }
        for u in part.unresolved_embeds {
            unresolved_embed_targets.insert(u);
        }
        dead_links.extend(part.dead_links);
        for (src, dst) in part.edges {
            if let Some(list) = out_adj.get_mut(src) {
                list.push(dst);
            }
            if let Some(list) = in_adj.get_mut(dst) {
                list.push(src);
            }
        }
    }

    // Deduplicate and sort integer adjacency lists (since `notes` is sorted by path, integer order == path order!)
    for list in &mut out_adj {
        if list.len() > 1 {
            list.sort_unstable();
            list.dedup();
        }
    }
    for list in &mut in_adj {
        if list.len() > 1 {
            list.sort_unstable();
            list.dedup();
        }
    }

    dead_links.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.target.cmp(&b.target))
    });

    let cycles = detect_cycles_indexed(&out_adj, &resolver.paths);

    // Construct deterministic BTreeMap/BTreeSet graph views via sorted bulk-collect
    let mut outgoing_links: BTreeMap<String, BTreeSet<String>> = (0..n)
        .filter_map(|i| {
            let src_path = resolver.path_of(i)?;
            let out_set: BTreeSet<String> = out_adj
                .get(i)
                .into_iter()
                .flatten()
                .filter_map(|&dst| resolver.path_of(dst).map(ToString::to_string))
                .collect();
            Some((src_path.to_string(), out_set))
        })
        .collect();
    let mut backlinks: BTreeMap<String, BTreeSet<String>> = (0..n)
        .filter_map(|i| {
            let src_path = resolver.path_of(i)?;
            let in_set: BTreeSet<String> = in_adj
                .get(i)
                .into_iter()
                .flatten()
                .filter_map(|&src| resolver.path_of(src).map(ToString::to_string))
                .collect();
            Some((src_path.to_string(), in_set))
        })
        .collect();

    // Integrate `.canvas` documents into outgoing_links & backlinks symmetrically
    let mut canvas_linked_notes: BTreeSet<String> = BTreeSet::new();
    if !canvases.is_empty() {
        for (canvas_path, canvas_doc) in canvases.iter_mut() {
            outgoing_links.entry(canvas_path.clone()).or_default();
            backlinks.entry(canvas_path.clone()).or_default();

            for fref in &mut canvas_doc.file_refs {
                if let Some(resolved) = resolver.resolve(canvas_path, &fref.raw_target) {
                    fref.resolved_path = Some(resolved.clone());
                    if resolved != *canvas_path
                        && (outgoing_links.contains_key(&resolved)
                            || backlinks.contains_key(&resolved))
                    {
                        outgoing_links
                            .entry(canvas_path.clone())
                            .or_default()
                            .insert(resolved.clone());
                        backlinks
                            .entry(resolved.clone())
                            .or_default()
                            .insert(canvas_path.clone());
                        canvas_linked_notes.insert(resolved);
                    }
                }
            }
        }

        // Also record note -> canvas edges when a Markdown note links or embeds a known `.canvas`
        for note in notes.iter() {
            for target in note
                .links
                .iter()
                .filter_map(|l| l.resolved_path.as_deref())
                .chain(
                    note.embeds
                        .iter()
                        .filter_map(|e| e.resolved_path.as_deref()),
                )
            {
                if canvases.contains_key(target) {
                    outgoing_links
                        .entry(note.path.clone())
                        .or_default()
                        .insert(target.to_string());
                    backlinks
                        .entry(target.to_string())
                        .or_default()
                        .insert(note.path.clone());
                    canvas_linked_notes.insert(note.path.clone());
                }
            }
        }
    }

    // Orphans: Markdown notes with no outgoing links to other notes/canvases and no incoming backlinks
    let mut orphans = Vec::new();
    for i in 0..n {
        let has_other_out = out_adj
            .get(i)
            .is_some_and(|list| list.iter().any(|&t| t != i));
        let has_other_in = in_adj
            .get(i)
            .is_some_and(|list| list.iter().any(|&s| s != i));
        if !has_other_out && !has_other_in {
            if let Some(p) = resolver.path_of(i) {
                if !canvas_linked_notes.contains(p) {
                    orphans.push(p.to_string());
                }
            }
        }
    }

    let graph = VaultGraph {
        outgoing_links,
        backlinks,
        orphans,
        dead_links,
        cycles,
    };

    (
        graph,
        resolved_link_count,
        unresolved_link_targets,
        resolved_embed_count,
        unresolved_embed_targets,
    )
}

/// Deterministic linear-time $O(V + E)$ cycle detection via iterative Tarjan's SCC +
/// flat-vector BFS shortest cycle extraction per cyclic SCC.
fn detect_cycles_indexed(edges: &[Vec<usize>], paths: &[String]) -> Vec<Vec<String>> {
    let n = edges.len();
    if n == 0 {
        return Vec::new();
    }

    let mut index_counter = 0usize;
    let mut indices: Vec<Option<usize>> = vec![None; n];
    let mut lowlink: Vec<usize> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::with_capacity(n.min(1024));
    let mut sccs: Vec<Vec<usize>> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::with_capacity(n.min(1024));

    for start in 0..n {
        if indices.get(start).copied().flatten().is_some() {
            continue;
        }
        call_stack.push((start, 0));
        while let Some((v, edge_idx)) = call_stack.last_mut() {
            let v_val = *v;
            if *edge_idx == 0 && indices.get(v_val).copied().flatten().is_none() {
                if let Some(slot) = indices.get_mut(v_val) {
                    *slot = Some(index_counter);
                }
                if let Some(slot) = lowlink.get_mut(v_val) {
                    *slot = index_counter;
                }
                index_counter += 1;
                tarjan_stack.push(v_val);
                if let Some(slot) = on_stack.get_mut(v_val) {
                    *slot = true;
                }
            }

            let next_neighbor = edges
                .get(v_val)
                .and_then(|list| list.get(*edge_idx))
                .copied();
            if let Some(w) = next_neighbor {
                *edge_idx += 1;
                if indices.get(w).copied().flatten().is_none() {
                    call_stack.push((w, 0));
                } else if on_stack.get(w).copied().unwrap_or(false) {
                    if let Some(w_idx) = indices.get(w).copied().flatten() {
                        if let Some(v_low) = lowlink.get_mut(v_val) {
                            *v_low = (*v_low).min(w_idx);
                        }
                    }
                }
            } else {
                let v_low = lowlink.get(v_val).copied().unwrap_or(0);
                let v_idx = indices.get(v_val).copied().flatten().unwrap_or(0);
                if v_low == v_idx {
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        if let Some(slot) = on_stack.get_mut(w) {
                            *slot = false;
                        }
                        comp.push(w);
                        if w == v_val {
                            break;
                        }
                    }
                    if comp.len() > 1 {
                        comp.sort_unstable();
                    }
                    sccs.push(comp);
                }

                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    if let Some(parent_low) = lowlink.get_mut(parent) {
                        *parent_low = (*parent_low).min(v_low);
                    }
                }
            }
        }
    }

    let mut in_scc = vec![false; n];
    let mut parent = vec![usize::MAX; n];
    let mut touched = Vec::new();
    let mut cycles: Vec<Vec<String>> = Vec::new();

    for scc in sccs {
        if scc.len() == 1 {
            if let Some(&u) = scc.first() {
                if edges.get(u).is_some_and(|list| list.contains(&u)) {
                    if let Some(name) = paths.get(u) {
                        cycles.push(vec![name.clone(), name.clone()]);
                    }
                }
            }
            continue;
        }

        for &u in &scc {
            if let Some(slot) = in_scc.get_mut(u) {
                *slot = true;
            }
        }

        if let Some(&root) = scc.first() {
            if let Some(cycle_ids) =
                shortest_cycle_from_flat(root, &in_scc, edges, &mut parent, &mut touched)
            {
                let cycle_names: Vec<String> = cycle_ids
                    .into_iter()
                    .filter_map(|id| paths.get(id).cloned())
                    .collect();
                if cycle_names.len() >= 2 {
                    cycles.push(cycle_names);
                }
            }
        }

        for &u in &scc {
            if let Some(slot) = in_scc.get_mut(u) {
                *slot = false;
            }
        }
        for u in touched.drain(..) {
            if let Some(slot) = parent.get_mut(u) {
                *slot = usize::MAX;
            }
        }
    }

    cycles.sort();
    cycles
}

fn shortest_cycle_from_flat(
    root: usize,
    in_scc: &[bool],
    edges: &[Vec<usize>],
    parent: &mut [usize],
    touched: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    let mut queue: VecDeque<usize> = VecDeque::new();

    for &next in edges.get(root)? {
        if !in_scc.get(next).copied().unwrap_or(false) {
            continue;
        }
        if next == root {
            return Some(vec![root, root]);
        }
        if parent.get(next).copied() == Some(usize::MAX) {
            if let Some(slot) = parent.get_mut(next) {
                *slot = root;
            }
            touched.push(next);
            queue.push_back(next);
        }
    }

    while let Some(u) = queue.pop_front() {
        if let Some(neighbors) = edges.get(u) {
            for &v in neighbors {
                if !in_scc.get(v).copied().unwrap_or(false) {
                    continue;
                }
                if v == root {
                    let mut path = vec![root];
                    let mut cur = u;
                    while cur != root {
                        path.push(cur);
                        cur = *parent.get(cur)?;
                        if cur == usize::MAX {
                            return None;
                        }
                    }
                    path.push(root);
                    path.reverse();
                    return Some(path);
                }
                if parent.get(v).copied() == Some(usize::MAX) {
                    if let Some(slot) = parent.get_mut(v) {
                        *slot = u;
                    }
                    touched.push(v);
                    queue.push_back(v);
                }
            }
        }
    }

    None
}
