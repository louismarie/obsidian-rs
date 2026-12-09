use crate::graph::LinkResolver;
use crate::parser::normalize_vault_path;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

/// Configuration for Knowledge Graph analytics computation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphAnalyticsConfig {
    /// PageRank damping factor (default: `0.85`).
    pub damping: f64,
    /// Maximum power-iteration steps for PageRank (default: `50`).
    pub max_iterations: usize,
    /// L1 convergence tolerance for PageRank (default: `1e-9`).
    pub tolerance: f64,
    /// Maximum top entries returned for PageRank authority and hub leaderboards (default: `20`).
    pub top_n: usize,
    /// Maximum topic tags listed per connected-component cluster (default: `5`).
    pub max_cluster_tags: usize,
    /// Whether to include full cluster node lists (capped safely for huge vaults when `false`).
    pub include_cluster_nodes: bool,
}

impl Default for GraphAnalyticsConfig {
    fn default() -> Self {
        Self {
            damping: 0.85,
            max_iterations: 50,
            tolerance: 1e-9,
            top_n: 20,
            max_cluster_tags: 5,
            include_cluster_nodes: true,
        }
    }
}

/// Authority score entry produced by power-iteration PageRank.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageRankEntry {
    pub path: String,
    pub score: f64,
    pub in_degree: usize,
    pub out_degree: usize,
}

/// Tag frequency inside a topic cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagFrequency {
    pub tag: String,
    pub count: usize,
}

/// Weakly-connected component / topic cluster in the vault knowledge graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopicCluster {
    pub id: usize,
    pub size: usize,
    pub hub: String,
    pub hub_pagerank: f64,
    pub top_tags: Vec<TagFrequency>,
    pub nodes: Vec<String>,
}

/// High-degree hub note summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubNode {
    pub path: String,
    pub out_degree: usize,
    pub in_degree: usize,
    pub total_degree: usize,
    pub pagerank: f64,
}

/// Bridge edge whose removal disconnects part of the undirected knowledge graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeEdge {
    pub from: String,
    pub to: String,
}

/// Grouped report of an unresolved wikilink target and all notes referencing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedLinkReport {
    pub target: String,
    pub count: usize,
    pub sources: Vec<String>,
}

/// Shortest-path query result between two notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortestPathResult {
    pub from: String,
    pub to: String,
    pub undirected: bool,
    pub found: bool,
    pub hops: usize,
    pub path: Vec<String>,
}

/// Complete deterministic Knowledge Graph Analytics report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphAnalyticsReport {
    pub node_count: usize,
    pub directed_edge_count: usize,
    pub undirected_edge_count: usize,
    pub damping: f64,
    pub pagerank_iterations: usize,
    pub pagerank_sum: f64,
    pub top_pagerank: Vec<PageRankEntry>,
    pub cluster_count: usize,
    pub largest_cluster_size: usize,
    pub clusters: Vec<TopicCluster>,
    pub top_hubs: Vec<HubNode>,
    pub bridge_count: usize,
    pub bridges: Vec<BridgeEdge>,
    pub articulation_points: Vec<String>,
    pub orphan_count: usize,
    pub orphans: Vec<String>,
    pub unresolved_link_count: usize,
    pub unresolved_links: Vec<UnresolvedLinkReport>,
}

impl GraphAnalyticsReport {
    /// Render a concise, human-readable Markdown report of the analytics.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Knowledge Graph Analytics\n\n");
        out.push_str(&format!(
            "- **Nodes:** {}\n- **Directed Edges:** {}\n- **Undirected Edges:** {}\n- **Connected Clusters:** {} (largest: {})\n- **Bridges:** {} · **Articulation Points:** {}\n- **Orphans:** {} · **Unresolved Targets:** {}\n- **PageRank:** converged in {} iteration(s) (d={:.2}, sum={:.6})\n\n",
            self.node_count,
            self.directed_edge_count,
            self.undirected_edge_count,
            self.cluster_count,
            self.largest_cluster_size,
            self.bridge_count,
            self.articulation_points.len(),
            self.orphan_count,
            self.unresolved_link_count,
            self.pagerank_iterations,
            self.damping,
            self.pagerank_sum
        ));

        if !self.top_pagerank.is_empty() {
            out.push_str("## Top Authority Notes (PageRank)\n\n");
            out.push_str("| Rank | Note | Score | In | Out |\n| --- | --- | --- | --- | --- |\n");
            for (i, entry) in self.top_pagerank.iter().enumerate() {
                out.push_str(&format!(
                    "| {} | {} | {:.6} | {} | {} |\n",
                    i + 1,
                    entry.path,
                    entry.score,
                    entry.in_degree,
                    entry.out_degree
                ));
            }
            out.push('\n');
        }

        if !self.clusters.is_empty() {
            out.push_str("## Connected Components / Topic Clusters\n\n");
            for cl in self.clusters.iter().take(20) {
                let tags_str = if cl.top_tags.is_empty() {
                    "(untagged)".to_string()
                } else {
                    cl.top_tags
                        .iter()
                        .map(|t| format!("#{} ({})", t.tag, t.count))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                out.push_str(&format!(
                    "- **Cluster {}** ({} notes) — Hub: `{}` — Topics: {}\n",
                    cl.id, cl.size, cl.hub, tags_str
                ));
            }
            out.push('\n');
        }

        if !self.bridges.is_empty() {
            out.push_str("## Bridges\n\n");
            for b in self.bridges.iter().take(50) {
                out.push_str(&format!("- `{}` <-> `{}`\n", b.from, b.to));
            }
            out.push('\n');
        }

        if !self.unresolved_links.is_empty() {
            out.push_str("## Top Unresolved Links\n\n");
            for u in self.unresolved_links.iter().take(25) {
                out.push_str(&format!(
                    "- `[[{}]]` ({} reference(s): {})\n",
                    u.target,
                    u.count,
                    u.sources.join(", ")
                ));
            }
        }

        out
    }
}

/// Compact integer-indexed graph view built deterministically from a `VaultIndex`.
struct IndexedGraph {
    nodes: Vec<String>,
    index_by_path: HashMap<String, usize>,
    out_adj: Vec<Vec<usize>>,
    in_adj: Vec<Vec<usize>>,
    undir_adj: Vec<Vec<usize>>,
    directed_edge_count: usize,
    undirected_edge_count: usize,
}

impl IndexedGraph {
    fn from_vault(idx: &VaultIndex) -> Self {
        // Deterministic sorted node list (all notes + any canvases present in graph)
        let mut node_set: BTreeSet<String> = BTreeSet::new();
        for p in idx.notes.keys() {
            node_set.insert(p.clone());
        }
        for p in idx.canvases.keys() {
            node_set.insert(p.clone());
        }

        let nodes: Vec<String> = node_set.into_iter().collect();
        let n = nodes.len();
        let mut index_by_path: HashMap<String, usize> = HashMap::with_capacity(n);
        for (i, p) in nodes.iter().enumerate() {
            index_by_path.insert(p.clone(), i);
        }

        let mut out_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut in_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut undir_adj: Vec<Vec<usize>> = vec![Vec::new(); n];

        // 1. Add all resolved wikilinks / markdown links / canvas edges
        for (src, targets) in &idx.graph.outgoing_links {
            let Some(&u) = index_by_path.get(src) else {
                continue;
            };
            for dst in targets {
                let Some(&v) = index_by_path.get(dst) else {
                    continue;
                };
                if let Some(list) = out_adj.get_mut(u) {
                    list.push(v);
                }
                if let Some(list) = in_adj.get_mut(v) {
                    list.push(u);
                }
                if u != v {
                    if let Some(list) = undir_adj.get_mut(u) {
                        list.push(v);
                    }
                    if let Some(list) = undir_adj.get_mut(v) {
                        list.push(u);
                    }
                }
            }
        }

        // 2. Also include resolved note-to-note / note-to-canvas embeds
        for note in idx.notes.values() {
            let Some(&u) = index_by_path.get(&note.path) else {
                continue;
            };
            for embed in &note.embeds {
                let Some(target) = &embed.resolved_path else {
                    continue;
                };
                let Some(&v) = index_by_path.get(target) else {
                    continue;
                };
                if let Some(list) = out_adj.get_mut(u) {
                    list.push(v);
                }
                if let Some(list) = in_adj.get_mut(v) {
                    list.push(u);
                }
                if u != v {
                    if let Some(list) = undir_adj.get_mut(u) {
                        list.push(v);
                    }
                    if let Some(list) = undir_adj.get_mut(v) {
                        list.push(u);
                    }
                }
            }
        }

        let mut directed_edge_count = 0usize;
        for list in &mut out_adj {
            if list.len() > 1 {
                list.sort_unstable();
                list.dedup();
            }
            directed_edge_count += list.len();
        }
        for list in &mut in_adj {
            if list.len() > 1 {
                list.sort_unstable();
                list.dedup();
            }
        }
        let mut undir_double = 0usize;
        for list in &mut undir_adj {
            if list.len() > 1 {
                list.sort_unstable();
                list.dedup();
            }
            undir_double += list.len();
        }

        Self {
            nodes,
            index_by_path,
            out_adj,
            in_adj,
            undir_adj,
            directed_edge_count,
            undirected_edge_count: undir_double / 2,
        }
    }
}

/// Compute full deterministic Knowledge Graph analytics (PageRank, connected-component
/// topic clusters, hubs, Tarjan bridges & articulation points, orphans, unresolved links).
pub fn compute_graph_analytics(
    idx: &VaultIndex,
    config: &GraphAnalyticsConfig,
) -> GraphAnalyticsReport {
    let g = IndexedGraph::from_vault(idx);
    let n = g.nodes.len();
    let damping = if config.damping.is_finite() {
        config.damping.clamp(0.01, 0.99)
    } else {
        0.85
    };
    let max_iter = config.max_iterations.clamp(1, 500);
    let tol = if config.tolerance.is_finite() && config.tolerance > 0.0 {
        config.tolerance
    } else {
        1e-9
    };

    // 1. Power-iteration PageRank
    let (ranks, pagerank_iterations) = power_iteration_pagerank(&g.out_adj, damping, max_iter, tol);
    let pagerank_sum: f64 = ranks.iter().sum();

    let mut pr_indices: Vec<usize> = (0..n).collect();
    pr_indices.sort_by(|&a, &b| {
        let ra = ranks.get(a).copied().unwrap_or(0.0);
        let rb = ranks.get(b).copied().unwrap_or(0.0);
        rb.total_cmp(&ra).then_with(|| a.cmp(&b))
    });

    let top_n = config.top_n.min(n);
    let top_pagerank: Vec<PageRankEntry> = pr_indices
        .iter()
        .take(top_n)
        .filter_map(|&i| {
            let path = g.nodes.get(i)?.clone();
            Some(PageRankEntry {
                path,
                score: ranks.get(i).copied().unwrap_or(0.0),
                in_degree: g.in_adj.get(i).map(Vec::len).unwrap_or(0),
                out_degree: g.out_adj.get(i).map(Vec::len).unwrap_or(0),
            })
        })
        .collect();

    // 2. Top hubs by total degree
    let mut hub_indices: Vec<usize> = (0..n).collect();
    hub_indices.sort_by(|&a, &b| {
        let deg_a = g.out_adj.get(a).map(Vec::len).unwrap_or(0)
            + g.in_adj.get(a).map(Vec::len).unwrap_or(0);
        let deg_b = g.out_adj.get(b).map(Vec::len).unwrap_or(0)
            + g.in_adj.get(b).map(Vec::len).unwrap_or(0);
        let ra = ranks.get(a).copied().unwrap_or(0.0);
        let rb = ranks.get(b).copied().unwrap_or(0.0);
        deg_b
            .cmp(&deg_a)
            .then_with(|| rb.total_cmp(&ra))
            .then_with(|| a.cmp(&b))
    });
    let top_hubs: Vec<HubNode> = hub_indices
        .iter()
        .take(top_n)
        .filter_map(|&i| {
            let out_degree = g.out_adj.get(i).map(Vec::len).unwrap_or(0);
            let in_degree = g.in_adj.get(i).map(Vec::len).unwrap_or(0);
            let total_degree = out_degree + in_degree;
            if total_degree == 0 {
                return None;
            }
            Some(HubNode {
                path: g.nodes.get(i)?.clone(),
                out_degree,
                in_degree,
                total_degree,
                pagerank: ranks.get(i).copied().unwrap_or(0.0),
            })
        })
        .collect();

    // 3. Connected Components / Topic Clusters
    let raw_components = connected_components(&g.undir_adj);
    let mut clusters: Vec<TopicCluster> = Vec::with_capacity(raw_components.len());
    for mut comp in raw_components {
        comp.sort_unstable();
        let size = comp.len();

        let mut best_hub_idx = comp.first().copied().unwrap_or(0);
        let mut best_hub_rank = ranks.get(best_hub_idx).copied().unwrap_or(0.0);
        let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();

        for &u in &comp {
            let r = ranks.get(u).copied().unwrap_or(0.0);
            if r > best_hub_rank {
                best_hub_rank = r;
                best_hub_idx = u;
            }
            if let Some(path) = g.nodes.get(u) {
                if let Some(note) = idx.notes.get(path) {
                    for tag in &note.tags {
                        *tag_counts.entry(tag.clone()).or_insert(0) += 1;
                    }
                }
            }
        }

        let mut top_tags: Vec<TagFrequency> = tag_counts
            .into_iter()
            .map(|(tag, count)| TagFrequency { tag, count })
            .collect();
        top_tags.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
        top_tags.truncate(config.max_cluster_tags);

        let nodes = if config.include_cluster_nodes {
            comp.iter()
                .filter_map(|&u| g.nodes.get(u).cloned())
                .collect()
        } else {
            Vec::new()
        };

        let hub = g.nodes.get(best_hub_idx).cloned().unwrap_or_default();
        clusters.push(TopicCluster {
            id: 0,
            size,
            hub,
            hub_pagerank: best_hub_rank,
            top_tags,
            nodes,
        });
    }

    clusters.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.hub.cmp(&b.hub))
            .then_with(|| a.nodes.first().cmp(&b.nodes.first()))
    });
    for (i, cl) in clusters.iter_mut().enumerate() {
        cl.id = i + 1;
    }
    let cluster_count = clusters.len();
    let largest_cluster_size = clusters.first().map(|c| c.size).unwrap_or(0);

    // 4. Bridges & Articulation Points (iterative Tarjan $O(V + E)$)
    let (bridge_pairs, cut_indices) = tarjan_bridges_and_articulation(&g.undir_adj);
    let bridges: Vec<BridgeEdge> = bridge_pairs
        .into_iter()
        .filter_map(|(u, v)| {
            Some(BridgeEdge {
                from: g.nodes.get(u)?.clone(),
                to: g.nodes.get(v)?.clone(),
            })
        })
        .collect();
    let articulation_points: Vec<String> = cut_indices
        .into_iter()
        .filter_map(|u| g.nodes.get(u).cloned())
        .collect();

    // 5. Orphans (excluding self-loops)
    let mut orphans = Vec::new();
    for i in 0..n {
        let has_other_out = g
            .out_adj
            .get(i)
            .is_some_and(|list| list.iter().any(|&dst| dst != i));
        let has_other_in = g
            .in_adj
            .get(i)
            .is_some_and(|list| list.iter().any(|&src| src != i));
        if !has_other_out && !has_other_in {
            if let Some(path) = g.nodes.get(i) {
                if idx.notes.contains_key(path) {
                    orphans.push(path.clone());
                }
            }
        }
    }

    // 6. Unresolved links grouped by target
    let mut unresolved_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for dl in &idx.graph.dead_links {
        unresolved_map
            .entry(dl.target.clone())
            .or_default()
            .insert(dl.source.clone());
    }
    let mut unresolved_links: Vec<UnresolvedLinkReport> = unresolved_map
        .into_iter()
        .map(|(target, sources)| {
            let count = sources.len();
            UnresolvedLinkReport {
                target,
                count,
                sources: sources.into_iter().collect(),
            }
        })
        .collect();
    unresolved_links.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.target.cmp(&b.target)));

    GraphAnalyticsReport {
        node_count: n,
        directed_edge_count: g.directed_edge_count,
        undirected_edge_count: g.undirected_edge_count,
        damping,
        pagerank_iterations,
        pagerank_sum,
        top_pagerank,
        cluster_count,
        largest_cluster_size,
        clusters,
        top_hubs,
        bridge_count: bridges.len(),
        bridges,
        articulation_points,
        orphan_count: orphans.len(),
        orphans,
        unresolved_link_count: unresolved_links.len(),
        unresolved_links,
    }
}

/// Compute full deterministic PageRank scores (`path -> score`) for all nodes in the vault.
pub fn compute_pagerank_scores(
    idx: &VaultIndex,
    damping: f64,
    max_iterations: usize,
    tolerance: f64,
) -> BTreeMap<String, f64> {
    let g = IndexedGraph::from_vault(idx);
    let d = if damping.is_finite() {
        damping.clamp(0.01, 0.99)
    } else {
        0.85
    };
    let (ranks, _) =
        power_iteration_pagerank(&g.out_adj, d, max_iterations.clamp(1, 500), tolerance);
    g.nodes.into_iter().zip(ranks).collect()
}

/// Find the deterministic shortest path between `from` and `to` (directed by default, or
/// undirected when `undirected = true`). Flexible note lookup accepts vault-relative paths
/// or note stems / aliases.
pub fn find_shortest_path(
    idx: &VaultIndex,
    from: &str,
    to: &str,
    undirected: bool,
) -> ShortestPathResult {
    let g = IndexedGraph::from_vault(idx);
    let mut attachments = BTreeSet::new();
    for c in idx.canvases.keys() {
        attachments.insert(c.clone());
    }
    let resolver = LinkResolver::new(&idx.notes, &attachments);

    let resolved_from = resolve_node_arg(&g, &resolver, from);
    let resolved_to = resolve_node_arg(&g, &resolver, to);

    let (Some(src_idx), Some(dst_idx)) = (resolved_from, resolved_to) else {
        return ShortestPathResult {
            from: from.to_string(),
            to: to.to_string(),
            undirected,
            found: false,
            hops: 0,
            path: Vec::new(),
        };
    };

    let from_canon = g
        .nodes
        .get(src_idx)
        .cloned()
        .unwrap_or_else(|| from.to_string());
    let to_canon = g
        .nodes
        .get(dst_idx)
        .cloned()
        .unwrap_or_else(|| to.to_string());

    if src_idx == dst_idx {
        return ShortestPathResult {
            from: from_canon.clone(),
            to: to_canon,
            undirected,
            found: true,
            hops: 0,
            path: vec![from_canon],
        };
    }

    let adj = if undirected { &g.undir_adj } else { &g.out_adj };
    let n = g.nodes.len();
    let mut parent = vec![usize::MAX; n];
    let mut visited = vec![false; n];
    let mut queue = VecDeque::new();

    if let Some(slot) = visited.get_mut(src_idx) {
        *slot = true;
    }
    queue.push_back(src_idx);

    let mut found = false;
    while let Some(u) = queue.pop_front() {
        if let Some(neighbors) = adj.get(u) {
            for &v in neighbors {
                if !visited.get(v).copied().unwrap_or(true) {
                    if let Some(vis) = visited.get_mut(v) {
                        *vis = true;
                    }
                    if let Some(p) = parent.get_mut(v) {
                        *p = u;
                    }
                    if v == dst_idx {
                        found = true;
                        break;
                    }
                    queue.push_back(v);
                }
            }
        }
        if found {
            break;
        }
    }

    if !found {
        return ShortestPathResult {
            from: from_canon,
            to: to_canon,
            undirected,
            found: false,
            hops: 0,
            path: Vec::new(),
        };
    }

    let mut rev_ids = Vec::new();
    let mut cur = dst_idx;
    rev_ids.push(cur);
    let mut guard = 0usize;
    while cur != src_idx && guard <= n {
        guard += 1;
        let p = parent.get(cur).copied().unwrap_or(usize::MAX);
        if p == usize::MAX {
            break;
        }
        rev_ids.push(p);
        cur = p;
    }
    rev_ids.reverse();

    let path: Vec<String> = rev_ids
        .into_iter()
        .filter_map(|i| g.nodes.get(i).cloned())
        .collect();
    let hops = path.len().saturating_sub(1);

    ShortestPathResult {
        from: from_canon,
        to: to_canon,
        undirected,
        found: true,
        hops,
        path,
    }
}

fn resolve_node_arg(g: &IndexedGraph, resolver: &LinkResolver, raw: &str) -> Option<usize> {
    let norm = normalize_vault_path(raw.trim());
    if norm.is_empty() {
        return None;
    }
    if let Some(&i) = g.index_by_path.get(&norm) {
        return Some(i);
    }
    if let Some(resolved) = resolver.resolve("", &norm) {
        if let Some(&i) = g.index_by_path.get(&resolved) {
            return Some(i);
        }
    }
    None
}

/// Deterministic power-iteration PageRank over integer adjacency lists with dangling-node mass redistribution.
pub(crate) fn power_iteration_pagerank(
    out_adj: &[Vec<usize>],
    damping: f64,
    max_iterations: usize,
    tolerance: f64,
) -> (Vec<f64>, usize) {
    let n = out_adj.len();
    if n == 0 {
        return (Vec::new(), 0);
    }

    let inv_n = 1.0 / (n as f64);
    let mut rank = vec![inv_n; n];
    let mut next = vec![0.0_f64; n];
    let teleport = (1.0 - damping) * inv_n;

    let mut iterations = 0usize;
    for iter in 1..=max_iterations {
        iterations = iter;
        let mut dangling_sum = 0.0_f64;
        for (u, neighbors) in out_adj.iter().enumerate() {
            if neighbors.is_empty() {
                dangling_sum += rank.get(u).copied().unwrap_or(0.0);
            }
        }

        let base = teleport + damping * dangling_sum * inv_n;
        next.fill(base);

        for (u, neighbors) in out_adj.iter().enumerate() {
            if !neighbors.is_empty() {
                let contrib =
                    damping * rank.get(u).copied().unwrap_or(0.0) / (neighbors.len() as f64);
                for &v in neighbors {
                    if let Some(slot) = next.get_mut(v) {
                        *slot += contrib;
                    }
                }
            }
        }

        let mut diff = 0.0_f64;
        for (old, new_v) in rank.iter().zip(next.iter()) {
            diff += (new_v - old).abs();
        }
        std::mem::swap(&mut rank, &mut next);

        if diff < tolerance {
            break;
        }
    }

    let total: f64 = rank.iter().sum();
    if total > 0.0 && total.is_finite() {
        let scale = 1.0 / total;
        for r in &mut rank {
            *r *= scale;
        }
    }

    (rank, iterations)
}

/// Iterative BFS weakly-connected components over undirected integer adjacency lists.
pub(crate) fn connected_components(undir_adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = undir_adj.len();
    let mut visited = vec![false; n];
    let mut components = Vec::new();
    let mut queue = VecDeque::new();

    for start in 0..n {
        if visited.get(start).copied().unwrap_or(true) {
            continue;
        }
        if let Some(v) = visited.get_mut(start) {
            *v = true;
        }
        queue.push_back(start);
        let mut comp = Vec::new();
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            if let Some(neighbors) = undir_adj.get(u) {
                for &w in neighbors {
                    if !visited.get(w).copied().unwrap_or(true) {
                        if let Some(v) = visited.get_mut(w) {
                            *v = true;
                        }
                        queue.push_back(w);
                    }
                }
            }
        }
        components.push(comp);
    }

    components
}

/// Iterative $O(V + E)$ Tarjan's algorithm finding all bridge edges and articulation points
/// on an undirected simple graph (no recursion overflow even on 100k-node path graphs).
pub(crate) fn tarjan_bridges_and_articulation(
    undir_adj: &[Vec<usize>],
) -> (Vec<(usize, usize)>, Vec<usize>) {
    let n = undir_adj.len();
    if n == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut disc = vec![usize::MAX; n];
    let mut low = vec![usize::MAX; n];
    let mut parent = vec![usize::MAX; n];
    let mut root_children = vec![0usize; n];
    let mut is_cut = vec![false; n];
    let mut bridges: Vec<(usize, usize)> = Vec::new();
    let mut timer = 0usize;

    // Explicit stack frames: (node, next_neighbor_index)
    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(n.min(4096));

    for start in 0..n {
        if disc.get(start).copied().unwrap_or(usize::MAX) != usize::MAX {
            continue;
        }

        if let Some(d) = disc.get_mut(start) {
            *d = timer;
        }
        if let Some(l) = low.get_mut(start) {
            *l = timer;
        }
        timer += 1;
        stack.push((start, 0));

        while let Some((u, edge_idx)) = stack.last_mut() {
            let u_val = *u;
            let next_v = undir_adj
                .get(u_val)
                .and_then(|list| list.get(*edge_idx))
                .copied();

            if let Some(v) = next_v {
                *edge_idx += 1;
                if disc.get(v).copied().unwrap_or(usize::MAX) == usize::MAX {
                    if let Some(p) = parent.get_mut(v) {
                        *p = u_val;
                    }
                    if u_val == start {
                        if let Some(rc) = root_children.get_mut(start) {
                            *rc += 1;
                        }
                    }
                    if let Some(d) = disc.get_mut(v) {
                        *d = timer;
                    }
                    if let Some(l) = low.get_mut(v) {
                        *l = timer;
                    }
                    timer += 1;
                    stack.push((v, 0));
                } else if parent.get(u_val).copied().unwrap_or(usize::MAX) != v {
                    let dv = disc.get(v).copied().unwrap_or(usize::MAX);
                    if let Some(lu) = low.get_mut(u_val) {
                        *lu = (*lu).min(dv);
                    }
                }
            } else {
                stack.pop();
                let u_low = low.get(u_val).copied().unwrap_or(usize::MAX);
                let p = parent.get(u_val).copied().unwrap_or(usize::MAX);
                if p != usize::MAX {
                    let p_disc = disc.get(p).copied().unwrap_or(usize::MAX);
                    if let Some(lp) = low.get_mut(p) {
                        *lp = (*lp).min(u_low);
                    }
                    if u_low > p_disc {
                        bridges.push((p.min(u_val), p.max(u_val)));
                    }
                    if p != start && u_low >= p_disc {
                        if let Some(c) = is_cut.get_mut(p) {
                            *c = true;
                        }
                    }
                } else if root_children.get(u_val).copied().unwrap_or(0) > 1 {
                    if let Some(c) = is_cut.get_mut(u_val) {
                        *c = true;
                    }
                }
            }
        }
    }

    bridges.sort_unstable();
    bridges.dedup();

    let cuts: Vec<usize> = is_cut
        .into_iter()
        .enumerate()
        .filter_map(|(i, cut)| if cut { Some(i) } else { None })
        .collect();

    (bridges, cuts)
}
