use crate::error::VaultError;
use crate::parser::{normalize_vault_path, parse_note};
use crate::templates::{atomic_write_file, resolve_confined_vault_path};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

/// Side of a Canvas node where an edge attaches (JSON Canvas 1.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasSide {
    Top,
    Right,
    Bottom,
    Left,
}

/// Endpoint decoration of a Canvas edge (JSON Canvas 1.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasEnd {
    None,
    Arrow,
}

/// Background rendering mode for Canvas `group` nodes (JSON Canvas 1.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasBackgroundStyle {
    Cover,
    Ratio,
    Repeat,
}

/// Type-specific payload of a JSON Canvas 1.0 node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum CanvasNodeKind {
    Text {
        text: String,
    },
    File {
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subpath: Option<String>,
    },
    Link {
        url: String,
    },
    Group {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<String>,
        #[serde(
            default,
            rename = "backgroundStyle",
            skip_serializing_if = "Option::is_none"
        )]
        background_style: Option<CanvasBackgroundStyle>,
    },
}

/// A single node in a JSON Canvas 1.0 `.canvas` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasNode {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(flatten)]
    pub kind: CanvasNodeKind,
}

impl CanvasNode {
    pub fn type_name(&self) -> &'static str {
        match &self.kind {
            CanvasNodeKind::Text { .. } => "text",
            CanvasNodeKind::File { .. } => "file",
            CanvasNodeKind::Link { .. } => "link",
            CanvasNodeKind::Group { .. } => "group",
        }
    }
}

/// A directed edge connecting two nodes in a JSON Canvas 1.0 `.canvas` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasEdge {
    pub id: String,
    #[serde(rename = "fromNode")]
    pub from_node: String,
    #[serde(default, rename = "fromSide", skip_serializing_if = "Option::is_none")]
    pub from_side: Option<CanvasSide>,
    #[serde(default, rename = "fromEnd", skip_serializing_if = "Option::is_none")]
    pub from_end: Option<CanvasEnd>,
    #[serde(rename = "toNode")]
    pub to_node: String,
    #[serde(default, rename = "toSide", skip_serializing_if = "Option::is_none")]
    pub to_side: Option<CanvasSide>,
    #[serde(default, rename = "toEnd", skip_serializing_if = "Option::is_none")]
    pub to_end: Option<CanvasEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A resolved or unresolved reference from a Canvas node to a vault file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasFileRef {
    pub node_id: String,
    pub raw_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
}

/// Complete parsed and validated JSON Canvas 1.0 document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasDocument {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default)]
    pub nodes: Vec<CanvasNode>,
    #[serde(default)]
    pub edges: Vec<CanvasEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_refs: Vec<CanvasFileRef>,
}

#[derive(Debug, Deserialize)]
struct RawCanvas {
    #[serde(default)]
    nodes: Vec<CanvasNode>,
    #[serde(default)]
    edges: Vec<CanvasEdge>,
}

/// Parse and validate a JSON Canvas 1.0 `.canvas` file.
pub fn parse_canvas(raw_path: &str, json_str: &str) -> Result<CanvasDocument, VaultError> {
    let trimmed = json_str.strip_prefix('\u{feff}').unwrap_or(json_str);
    let raw: RawCanvas = serde_json::from_str(trimmed)
        .map_err(|e| VaultError::CanvasParse(format!("{raw_path}: {e}")))?;

    let path = normalize_vault_path(raw_path);
    let mut doc = CanvasDocument {
        path,
        nodes: raw.nodes,
        edges: raw.edges,
        file_refs: Vec::new(),
    };
    validate_canvas(&doc)?;
    doc.file_refs = extract_canvas_file_refs(&doc);
    Ok(doc)
}

/// Validate JSON Canvas 1.0 structural invariants.
pub fn validate_canvas(doc: &CanvasDocument) -> Result<(), VaultError> {
    let mut node_ids: BTreeSet<&str> = BTreeSet::new();
    for node in &doc.nodes {
        if node.id.trim().is_empty() {
            return Err(VaultError::CanvasValidation(
                "canvas node has empty id".into(),
            ));
        }
        if !node_ids.insert(node.id.as_str()) {
            return Err(VaultError::CanvasValidation(format!(
                "duplicate canvas node id '{}'",
                node.id
            )));
        }
        if !node.x.is_finite() || !node.y.is_finite() {
            return Err(VaultError::CanvasValidation(format!(
                "canvas node '{}' has non-finite coordinates",
                node.id
            )));
        }
        if !node.width.is_finite()
            || !node.height.is_finite()
            || node.width < 0.0
            || node.height < 0.0
        {
            return Err(VaultError::CanvasValidation(format!(
                "canvas node '{}' has invalid dimensions ({}x{})",
                node.id, node.width, node.height
            )));
        }
        match &node.kind {
            CanvasNodeKind::File { file, .. } => {
                if file.trim().is_empty() {
                    return Err(VaultError::CanvasValidation(format!(
                        "canvas file node '{}' has empty file path",
                        node.id
                    )));
                }
            }
            CanvasNodeKind::Link { url } => {
                if url.trim().is_empty() {
                    return Err(VaultError::CanvasValidation(format!(
                        "canvas link node '{}' has empty url",
                        node.id
                    )));
                }
            }
            CanvasNodeKind::Text { .. } | CanvasNodeKind::Group { .. } => {}
        }
    }

    let mut edge_ids: BTreeSet<&str> = BTreeSet::new();
    for edge in &doc.edges {
        if edge.id.trim().is_empty() {
            return Err(VaultError::CanvasValidation(
                "canvas edge has empty id".into(),
            ));
        }
        if !edge_ids.insert(edge.id.as_str()) {
            return Err(VaultError::CanvasValidation(format!(
                "duplicate canvas edge id '{}'",
                edge.id
            )));
        }
        if !node_ids.contains(edge.from_node.as_str()) {
            return Err(VaultError::CanvasValidation(format!(
                "canvas edge '{}' references unknown fromNode '{}'",
                edge.id, edge.from_node
            )));
        }
        if !node_ids.contains(edge.to_node.as_str()) {
            return Err(VaultError::CanvasValidation(format!(
                "canvas edge '{}' references unknown toNode '{}'",
                edge.id, edge.to_node
            )));
        }
    }

    Ok(())
}

/// Extract all note/file references from a Canvas document (both `file` nodes and wikilinks/embeds
/// embedded inside `text` nodes).
pub fn extract_canvas_file_refs(doc: &CanvasDocument) -> Vec<CanvasFileRef> {
    let mut refs = Vec::new();
    for node in &doc.nodes {
        match &node.kind {
            CanvasNodeKind::File { file, subpath } => {
                refs.push(CanvasFileRef {
                    node_id: node.id.clone(),
                    raw_target: normalize_vault_path(file),
                    subpath: subpath.clone(),
                    resolved_path: None,
                });
            }
            CanvasNodeKind::Text { text } => {
                // Parse embedded Markdown inside text nodes to catch wikilinks & embeds
                let virtual_note = parse_note(&doc.path, text);
                for link in virtual_note.links {
                    if !link.target.is_empty() {
                        refs.push(CanvasFileRef {
                            node_id: node.id.clone(),
                            raw_target: link.target,
                            subpath: link
                                .heading
                                .map(|h| format!("#{h}"))
                                .or_else(|| link.block_id.map(|b| format!("#^{b}"))),
                            resolved_path: None,
                        });
                    }
                }
                for embed in virtual_note.embeds {
                    if !embed.target.is_empty() {
                        refs.push(CanvasFileRef {
                            node_id: node.id.clone(),
                            raw_target: embed.target,
                            subpath: embed
                                .heading
                                .map(|h| format!("#{h}"))
                                .or_else(|| embed.block_id.map(|b| format!("#^{b}"))),
                            resolved_path: None,
                        });
                    }
                }
            }
            CanvasNodeKind::Link { .. } | CanvasNodeKind::Group { .. } => {}
        }
    }
    refs
}

/// Summary statistics for a Canvas document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasSummary {
    pub path: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub counts_by_type: BTreeMap<String, usize>,
}

impl CanvasDocument {
    pub fn summary(&self) -> CanvasSummary {
        let mut counts_by_type: BTreeMap<String, usize> = BTreeMap::new();
        for node in &self.nodes {
            *counts_by_type
                .entry(node.type_name().to_string())
                .or_insert(0) += 1;
        }
        CanvasSummary {
            path: self.path.clone(),
            node_count: self.nodes.len(),
            edge_count: self.edges.len(),
            counts_by_type,
        }
    }

    /// Serialize to deterministic JSON Canvas 1.0 payload (without internal `path` / `file_refs`).
    pub fn to_canvas_json(&self) -> Result<String, VaultError> {
        #[derive(Serialize)]
        struct OutCanvas<'a> {
            nodes: &'a [CanvasNode],
            edges: &'a [CanvasEdge],
        }
        let out = OutCanvas {
            nodes: &self.nodes,
            edges: &self.edges,
        };
        serde_json::to_string_pretty(&out)
            .map_err(|e| VaultError::CanvasParse(format!("failed to serialize canvas: {e}")))
    }
}

pub fn is_canvas_path(path: &str) -> bool {
    path.len() >= 7
        && path
            .get(path.len() - 7..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".canvas"))
}

/// Deterministic Canvas auto-layout algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanvasLayoutAlgorithm {
    /// Layered hierarchical Sugiyama-style DAG layout (cycle-safe, barycenter crossing reduction).
    Hierarchical,
    /// Uniform deterministic grid layout respecting each node's actual width & height.
    Grid,
}

/// Primary flow axis for hierarchical Canvas auto-layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanvasLayoutDirection {
    TopDown,
    LeftRight,
}

/// Configuration for deterministic Obsidian Canvas auto-layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasLayoutConfig {
    pub algorithm: CanvasLayoutAlgorithm,
    pub direction: CanvasLayoutDirection,
    /// Minimum horizontal spacing between adjacent nodes (default: 80.0).
    pub horizontal_gap: f64,
    /// Minimum vertical spacing between adjacent layers/rows (default: 100.0).
    pub vertical_gap: f64,
    /// Padding added around member nodes when fitting a `group` bounding box (default: 40.0).
    pub group_padding: f64,
    /// Optional explicit column count for `Grid` layout (defaults to `ceil(sqrt(n))`).
    pub grid_columns: Option<usize>,
    /// Starting top-left X coordinate (default: 0.0).
    pub origin_x: f64,
    /// Starting top-left Y coordinate (default: 0.0).
    pub origin_y: f64,
    /// Whether to update edge `fromSide`/`toSide` attachment sides to match the new geometry.
    pub update_edge_sides: bool,
}

impl Default for CanvasLayoutConfig {
    fn default() -> Self {
        Self {
            algorithm: CanvasLayoutAlgorithm::Hierarchical,
            direction: CanvasLayoutDirection::TopDown,
            horizontal_gap: 80.0,
            vertical_gap: 100.0,
            group_padding: 40.0,
            grid_columns: None,
            origin_x: 0.0,
            origin_y: 0.0,
            update_edge_sides: true,
        }
    }
}

/// Outcome of `auto_layout_canvas` including before/after overlap verification metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasLayoutResult {
    pub canvas: CanvasDocument,
    pub algorithm: CanvasLayoutAlgorithm,
    pub direction: CanvasLayoutDirection,
    pub layers_count: usize,
    pub nodes_repositioned: usize,
    pub groups_resized: usize,
    pub edges_preserved: usize,
    pub overlap_pairs_before: usize,
    pub overlap_pairs_after: usize,
    pub json: String,
}

/// A dangling (unresolved) file or note reference inside a `.canvas` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasDanglingRef {
    pub canvas_path: String,
    pub node_id: String,
    pub raw_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// `true` when originating from a `type: "file"` node; `false` for a wikilink inside a `text` node.
    pub is_file_node: bool,
}

/// Bidirectional graph synchronization & integrity report for a single `.canvas` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasGraphSyncReport {
    pub canvas_path: String,
    pub total_nodes: usize,
    pub file_node_count: usize,
    pub edge_count: usize,
    pub resolved_refs: Vec<CanvasFileRef>,
    pub dangling_refs: Vec<CanvasDanglingRef>,
    /// Notes referenced by this canvas (canvas -> note edges in `VaultGraph`).
    pub outgoing_notes: Vec<String>,
    /// Notes that link to or embed this canvas (note -> canvas backlinks in `VaultGraph`).
    pub incoming_notes: Vec<String>,
    /// Directed `(from_note, to_note)` pairs implied by canvas edges connecting two resolved `file` nodes.
    pub implied_note_edges: Vec<(String, String)>,
}

/// Return all strictly overlapping node ID pairs among non-group nodes in a Canvas document.
/// Two nodes overlap when their open interior rectangles intersect (`a.x < b.x + b.width`, etc.).
pub fn canvas_overlapping_pairs(doc: &CanvasDocument) -> Vec<(String, String)> {
    let mut non_groups: Vec<&CanvasNode> = doc
        .nodes
        .iter()
        .filter(|n| !matches!(n.kind, CanvasNodeKind::Group { .. }))
        .collect();
    non_groups.sort_by(|a, b| a.id.cmp(&b.id));

    let mut pairs = Vec::new();
    const EPS: f64 = 1e-6;
    for i in 0..non_groups.len() {
        let Some(a) = non_groups.get(i) else {
            continue;
        };
        for b in non_groups.iter().skip(i + 1) {
            let overlap_x = a.x + EPS < b.x + b.width && b.x + EPS < a.x + a.width;
            let overlap_y = a.y + EPS < b.y + b.height && b.y + EPS < a.y + a.height;
            if overlap_x && overlap_y {
                pairs.push((a.id.clone(), b.id.clone()));
            }
        }
    }
    pairs
}

/// Check whether every member node contained inside each `Group` before layout remains strictly
/// enclosed inside that group's bounding box after layout.
pub fn canvas_group_contains_node(group: &CanvasNode, node: &CanvasNode) -> bool {
    const EPS: f64 = 1e-6;
    node.x + EPS >= group.x
        && node.y + EPS >= group.y
        && node.x + node.width <= group.x + group.width + EPS
        && node.y + node.height <= group.y + group.height + EPS
}

/// Deterministically auto-layout a JSON Canvas 1.0 document using either hierarchical Sugiyama DAG
/// layering or a uniform non-overlapping grid while preserving all edges and group containment.
pub fn auto_layout_canvas(
    doc: &CanvasDocument,
    config: &CanvasLayoutConfig,
) -> Result<CanvasLayoutResult, VaultError> {
    validate_canvas(doc)?;

    let h_gap = if config.horizontal_gap.is_finite() && config.horizontal_gap >= 0.0 {
        config.horizontal_gap
    } else {
        80.0
    };
    let v_gap = if config.vertical_gap.is_finite() && config.vertical_gap >= 0.0 {
        config.vertical_gap
    } else {
        100.0
    };
    let pad = if config.group_padding.is_finite() && config.group_padding >= 0.0 {
        config.group_padding
    } else {
        40.0
    };

    let overlap_pairs_before = canvas_overlapping_pairs(doc).len();
    let mut out = doc.clone();
    let n = out.nodes.len();

    if n == 0 {
        let json = out.to_canvas_json()?;
        return Ok(CanvasLayoutResult {
            canvas: out,
            algorithm: config.algorithm,
            direction: config.direction,
            layers_count: 0,
            nodes_repositioned: 0,
            groups_resized: 0,
            edges_preserved: doc.edges.len(),
            overlap_pairs_before,
            overlap_pairs_after: 0,
            json,
        });
    }

    // Build deterministic ID -> index map
    let mut id_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, node) in out.nodes.iter().enumerate() {
        id_to_idx.insert(node.id.clone(), idx);
    }

    // Determine initial parent group for every node by center-point containment (smallest area wins).
    let group_indices: Vec<usize> = out
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| matches!(node.kind, CanvasNodeKind::Group { .. }))
        .map(|(i, _)| i)
        .collect();

    let mut parent_group: Vec<Option<usize>> = vec![None; n];
    for (idx, node) in out.nodes.iter().enumerate() {
        let cx = node.x + node.width * 0.5;
        let cy = node.y + node.height * 0.5;
        let node_area = node.width * node.height;
        let is_group = matches!(node.kind, CanvasNodeKind::Group { .. });

        let mut best_parent: Option<(f64, &str, usize)> = None;
        for &g_idx in &group_indices {
            if g_idx == idx {
                continue;
            }
            let Some(g) = out.nodes.get(g_idx) else {
                continue;
            };
            let g_area = g.width * g.height;
            // Prevent group self-cycles: a parent group must have strictly larger area (or equal area + smaller ID)
            if is_group && (g_area < node_area || (g_area == node_area && g.id >= node.id)) {
                continue;
            }
            if cx >= g.x && cx <= g.x + g.width && cy >= g.y && cy <= g.y + g.height {
                let replace = match best_parent {
                    None => true,
                    Some((best_area, best_id, _)) => {
                        g_area < best_area
                            || ((g_area - best_area).abs() < 1e-9 && g.id.as_str() < best_id)
                    }
                };
                if replace {
                    best_parent = Some((g_area, g.id.as_str(), g_idx));
                }
            }
        }
        if let Some(slot) = parent_group.get_mut(idx) {
            *slot = best_parent.map(|(_, _, gi)| gi);
        }
    }

    // Build children list per container (`None` = root canvas, `Some(g_idx)` = group container)
    let mut children_of: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
    for (idx, &pg) in parent_group.iter().enumerate() {
        children_of.entry(pg).or_default().push(idx);
    }
    for kids in children_of.values_mut() {
        kids.sort_by(|&a, &b| {
            let ida = out.nodes.get(a).map(|x| x.id.as_str()).unwrap_or("");
            let idb = out.nodes.get(b).map(|x| x.id.as_str()).unwrap_or("");
            ida.cmp(idb)
        });
    }

    // Compute group nesting depths so we lay out deepest groups first (bottom-up)
    let mut group_depths: Vec<(usize, usize)> = group_indices
        .iter()
        .map(|&g_idx| {
            let mut depth = 0usize;
            let mut cur = parent_group.get(g_idx).copied().flatten();
            let mut guard = 0usize;
            while let Some(p) = cur {
                depth += 1;
                guard += 1;
                if guard > n {
                    break;
                }
                cur = parent_group.get(p).copied().flatten();
            }
            (depth, g_idx)
        })
        .collect();
    group_depths.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| {
            let ida = out.nodes.get(a.1).map(|x| x.id.as_str()).unwrap_or("");
            let idb = out.nodes.get(b.1).map(|x| x.id.as_str()).unwrap_or("");
            ida.cmp(idb)
        })
    });

    // Store local offsets of descendants relative to their enclosing group's top-left corner
    let mut local_pos: Vec<(f64, f64)> = vec![(0.0, 0.0); n];
    let mut groups_resized = 0usize;
    let mut max_layers = 0usize;

    // Helper: collect ancestor chain up to container `container`
    let lift_to_container = |mut node_idx: usize, container: Option<usize>| -> Option<usize> {
        let mut guard = 0usize;
        while guard <= n {
            let pg = parent_group.get(node_idx).copied().flatten();
            if pg == container {
                return Some(node_idx);
            }
            let p = pg?;
            node_idx = p;
            guard += 1;
        }
        None
    };

    // Lay out every group bottom-up
    for &(_, g_idx) in &group_depths {
        let kids = children_of.get(&Some(g_idx)).cloned().unwrap_or_default();
        if kids.is_empty() {
            continue;
        }

        let sibling_edges = collect_sibling_edges(&out.edges, &id_to_idx, &kids, |ni| {
            lift_to_container(ni, Some(g_idx))
        });

        let (positions, bbox_w, bbox_h, layers) = layout_sibling_items(
            &out.nodes,
            &kids,
            &sibling_edges,
            config.algorithm,
            config.direction,
            h_gap,
            v_gap,
            config.grid_columns,
        );
        max_layers = max_layers.max(layers);

        for (&kid, &(lx, ly)) in kids.iter().zip(positions.iter()) {
            if let Some(slot) = local_pos.get_mut(kid) {
                *slot = (round2(lx + pad), round2(ly + pad));
            }
        }

        if let Some(g_node) = out.nodes.get_mut(g_idx) {
            g_node.width = round2((bbox_w + 2.0 * pad).max(120.0));
            g_node.height = round2((bbox_h + 2.0 * pad).max(80.0));
            groups_resized += 1;
        }
    }

    // Lay out top-level items (`parent_group == None`)
    let root_kids = children_of.get(&None).cloned().unwrap_or_default();
    let root_edges = collect_sibling_edges(&out.edges, &id_to_idx, &root_kids, |ni| {
        lift_to_container(ni, None)
    });
    let (root_positions, _, _, root_layers) = layout_sibling_items(
        &out.nodes,
        &root_kids,
        &root_edges,
        config.algorithm,
        config.direction,
        h_gap,
        v_gap,
        config.grid_columns,
    );
    max_layers = max_layers.max(root_layers);

    for (&kid, &(rx, ry)) in root_kids.iter().zip(root_positions.iter()) {
        if let Some(slot) = local_pos.get_mut(kid) {
            *slot = (round2(config.origin_x + rx), round2(config.origin_y + ry));
        }
    }

    // Resolve final absolute coordinates top-down from root -> groups -> descendants
    let mut abs_pos: Vec<Option<(f64, f64)>> = vec![None; n];
    for i in 0..n {
        compute_abs_pos(i, &parent_group, &local_pos, &mut abs_pos, 0, n);
    }

    let mut nodes_repositioned = 0usize;
    for (i, node) in out.nodes.iter_mut().enumerate() {
        if let Some((nx, ny)) = abs_pos.get(i).copied().flatten() {
            if (node.x - nx).abs() > 1e-6 || (node.y - ny).abs() > 1e-6 {
                nodes_repositioned += 1;
            }
            node.x = round2(nx);
            node.y = round2(ny);
        }
    }

    // Optionally align edge attachment sides with the new relative positions while preserving all edges
    if config.update_edge_sides {
        let mut centers: BTreeMap<String, (f64, f64)> = BTreeMap::new();
        for node in &out.nodes {
            centers.insert(
                node.id.clone(),
                (node.x + node.width * 0.5, node.y + node.height * 0.5),
            );
        }
        for edge in &mut out.edges {
            if let (Some(&(fx, fy)), Some(&(tx, ty))) =
                (centers.get(&edge.from_node), centers.get(&edge.to_node))
            {
                let dx = tx - fx;
                let dy = ty - fy;
                if dy.abs() >= dx.abs() {
                    if dy >= 0.0 {
                        edge.from_side = Some(CanvasSide::Bottom);
                        edge.to_side = Some(CanvasSide::Top);
                    } else {
                        edge.from_side = Some(CanvasSide::Top);
                        edge.to_side = Some(CanvasSide::Bottom);
                    }
                } else if dx >= 0.0 {
                    edge.from_side = Some(CanvasSide::Right);
                    edge.to_side = Some(CanvasSide::Left);
                } else {
                    edge.from_side = Some(CanvasSide::Left);
                    edge.to_side = Some(CanvasSide::Right);
                }
            }
        }
    }

    validate_canvas(&out)?;
    let overlap_pairs_after = canvas_overlapping_pairs(&out).len();
    let json = out.to_canvas_json()?;

    Ok(CanvasLayoutResult {
        canvas: out,
        algorithm: config.algorithm,
        direction: config.direction,
        layers_count: max_layers,
        nodes_repositioned,
        groups_resized,
        edges_preserved: doc.edges.len(),
        overlap_pairs_before,
        overlap_pairs_after,
        json,
    })
}

/// Auto-layout a `.canvas` file inside a vault directory on disk with strict path confinement
/// and atomic write (unless `dry_run == true`).
pub fn auto_layout_canvas_in_vault(
    vault_root: &Path,
    canvas_rel_path: &str,
    config: &CanvasLayoutConfig,
    dry_run: bool,
) -> Result<CanvasLayoutResult, VaultError> {
    let (norm_rel, abs_path) = resolve_confined_vault_path(vault_root, canvas_rel_path)?;
    if !is_canvas_path(&norm_rel) {
        return Err(VaultError::InvalidPath(format!(
            "expected a .canvas file path, got '{norm_rel}'"
        )));
    }
    let raw = fs::read_to_string(&abs_path).map_err(|source| VaultError::Io {
        path: abs_path.clone(),
        source,
    })?;
    let doc = parse_canvas(&norm_rel, &raw)?;
    let result = auto_layout_canvas(&doc, config)?;
    if !dry_run {
        let mut with_newline = result.json.clone();
        if !with_newline.ends_with('\n') {
            with_newline.push('\n');
        }
        atomic_write_file(&abs_path, with_newline.as_bytes())?;
    }
    Ok(result)
}

fn compute_abs_pos(
    idx: usize,
    parent_group: &[Option<usize>],
    local_pos: &[(f64, f64)],
    memo: &mut [Option<(f64, f64)>],
    depth: usize,
    limit: usize,
) -> (f64, f64) {
    if let Some(Some(cached)) = memo.get(idx) {
        return *cached;
    }
    let (lx, ly) = local_pos.get(idx).copied().unwrap_or((0.0, 0.0));
    let pos = if depth >= limit {
        (lx, ly)
    } else if let Some(Some(pg)) = parent_group.get(idx) {
        let (px, py) = compute_abs_pos(*pg, parent_group, local_pos, memo, depth + 1, limit);
        (px + lx, py + ly)
    } else {
        (lx, ly)
    };
    if let Some(slot) = memo.get_mut(idx) {
        *slot = Some(pos);
    }
    pos
}

fn collect_sibling_edges<F>(
    edges: &[CanvasEdge],
    id_to_idx: &BTreeMap<String, usize>,
    siblings: &[usize],
    lift: F,
) -> Vec<(usize, usize)>
where
    F: Fn(usize) -> Option<usize>,
{
    let mut pos_in_sib: BTreeMap<usize, usize> = BTreeMap::new();
    for (local_i, &node_idx) in siblings.iter().enumerate() {
        pos_in_sib.insert(node_idx, local_i);
    }

    let mut dedup: BTreeSet<(usize, usize)> = BTreeSet::new();
    for e in edges {
        let (Some(&u_raw), Some(&v_raw)) = (id_to_idx.get(&e.from_node), id_to_idx.get(&e.to_node))
        else {
            continue;
        };
        let (Some(u_lift), Some(v_lift)) = (lift(u_raw), lift(v_raw)) else {
            continue;
        };
        if u_lift == v_lift {
            continue;
        }
        if let (Some(&u_loc), Some(&v_loc)) = (pos_in_sib.get(&u_lift), pos_in_sib.get(&v_lift)) {
            dedup.insert((u_loc, v_loc));
        }
    }
    dedup.into_iter().collect()
}

#[allow(clippy::too_many_arguments)]
fn layout_sibling_items(
    nodes: &[CanvasNode],
    items: &[usize],
    edges: &[(usize, usize)],
    algorithm: CanvasLayoutAlgorithm,
    direction: CanvasLayoutDirection,
    h_gap: f64,
    v_gap: f64,
    grid_columns: Option<usize>,
) -> (Vec<(f64, f64)>, f64, f64, usize) {
    let m = items.len();
    if m == 0 {
        return (Vec::new(), 0.0, 0.0, 0);
    }

    let dims: Vec<(f64, f64)> = items
        .iter()
        .map(|&idx| {
            nodes
                .get(idx)
                .map(|n| (n.width.max(1.0), n.height.max(1.0)))
                .unwrap_or((200.0, 100.0))
        })
        .collect();

    match algorithm {
        CanvasLayoutAlgorithm::Grid => {
            let cols = grid_columns
                .filter(|&c| c > 0)
                .unwrap_or_else(|| (m as f64).sqrt().ceil().max(1.0) as usize)
                .min(m);
            let rows = m.div_ceil(cols);

            let mut col_widths = vec![0.0f64; cols];
            let mut row_heights = vec![0.0f64; rows];
            for (i, &(w, h)) in dims.iter().enumerate() {
                let c = i % cols;
                let r = i / cols;
                if let Some(cw) = col_widths.get_mut(c) {
                    *cw = cw.max(w);
                }
                if let Some(rh) = row_heights.get_mut(r) {
                    *rh = rh.max(h);
                }
            }

            let mut col_x = vec![0.0f64; cols];
            let mut cur_x = 0.0f64;
            for c in 0..cols {
                if let Some(slot) = col_x.get_mut(c) {
                    *slot = cur_x;
                }
                cur_x += col_widths.get(c).copied().unwrap_or(0.0) + h_gap;
            }

            let mut row_y = vec![0.0f64; rows];
            let mut cur_y = 0.0f64;
            for r in 0..rows {
                if let Some(slot) = row_y.get_mut(r) {
                    *slot = cur_y;
                }
                cur_y += row_heights.get(r).copied().unwrap_or(0.0) + v_gap;
            }

            let mut positions = vec![(0.0, 0.0); m];
            for i in 0..m {
                let c = i % cols;
                let r = i / cols;
                let x = col_x.get(c).copied().unwrap_or(0.0);
                let y = row_y.get(r).copied().unwrap_or(0.0);
                if let Some(slot) = positions.get_mut(i) {
                    *slot = (round2(x), round2(y));
                }
            }

            let total_w = (cur_x - h_gap).max(0.0);
            let total_h = (cur_y - v_gap).max(0.0);
            (positions, round2(total_w), round2(total_h), rows)
        }
        CanvasLayoutAlgorithm::Hierarchical => {
            // 1. Break cycles deterministically via DFS back-edge filtering (items are already sorted by ID)
            let mut adj: Vec<Vec<usize>> = vec![Vec::new(); m];
            for &(u, v) in edges {
                if u < m && v < m && u != v {
                    if let Some(list) = adj.get_mut(u) {
                        list.push(v);
                    }
                }
            }
            for list in &mut adj {
                list.sort_unstable();
                list.dedup();
            }

            let dag_edges = break_cycles_deterministic(m, &adj);
            let mut dag_out: Vec<Vec<usize>> = vec![Vec::new(); m];
            let mut dag_in: Vec<Vec<usize>> = vec![Vec::new(); m];
            let mut in_deg = vec![0usize; m];
            for &(u, v) in &dag_edges {
                if let Some(list) = dag_out.get_mut(u) {
                    list.push(v);
                }
                if let Some(list) = dag_in.get_mut(v) {
                    list.push(u);
                }
                if let Some(d) = in_deg.get_mut(v) {
                    *d += 1;
                }
            }

            // 2. Longest-path layering via deterministic Kahn's topological sort
            let mut layer = vec![0usize; m];
            let mut queue: VecDeque<usize> = VecDeque::new();
            for (i, &deg) in in_deg.iter().enumerate() {
                if deg == 0 {
                    queue.push_back(i);
                }
            }
            while let Some(u) = queue.pop_front() {
                let u_layer = layer.get(u).copied().unwrap_or(0);
                if let Some(outs) = dag_out.get(u) {
                    for &v in outs {
                        if let Some(vl) = layer.get_mut(v) {
                            *vl = (*vl).max(u_layer + 1);
                        }
                        if let Some(d) = in_deg.get_mut(v) {
                            *d = d.saturating_sub(1);
                            if *d == 0 {
                                queue.push_back(v);
                            }
                        }
                    }
                }
            }

            let max_layer = layer.iter().copied().max().unwrap_or(0);
            let num_layers = max_layer + 1;
            let mut layers: Vec<Vec<usize>> = vec![Vec::new(); num_layers];
            for (i, &l) in layer.iter().enumerate() {
                if let Some(bucket) = layers.get_mut(l) {
                    bucket.push(i);
                }
            }

            // 3. Barycenter crossing reduction (2 top-down + bottom-up passes, deterministic tie-breaking)
            for _ in 0..2 {
                // Top-down pass
                for l in 1..num_layers {
                    let prev_order = order_map(layers.get(l - 1).map(Vec::as_slice).unwrap_or(&[]));
                    if let Some(cur_layer) = layers.get_mut(l) {
                        sort_layer_by_barycenter(cur_layer, &dag_in, &prev_order);
                    }
                }
                // Bottom-up pass
                for l in (0..num_layers.saturating_sub(1)).rev() {
                    let next_order = order_map(layers.get(l + 1).map(Vec::as_slice).unwrap_or(&[]));
                    if let Some(cur_layer) = layers.get_mut(l) {
                        sort_layer_by_barycenter(cur_layer, &dag_out, &next_order);
                    }
                }
            }

            // 4. Coordinate assignment respecting actual node dimensions with zero overlap
            let mut positions = vec![(0.0, 0.0); m];
            match direction {
                CanvasLayoutDirection::TopDown => {
                    let mut layer_widths = vec![0.0f64; num_layers];
                    let mut layer_heights = vec![0.0f64; num_layers];
                    for (l, bucket) in layers.iter().enumerate() {
                        let mut w_sum = 0.0f64;
                        let mut h_max = 0.0f64;
                        for (pos_i, &idx) in bucket.iter().enumerate() {
                            let (w, h) = dims.get(idx).copied().unwrap_or((200.0, 100.0));
                            if pos_i > 0 {
                                w_sum += h_gap;
                            }
                            w_sum += w;
                            h_max = h_max.max(h);
                        }
                        if let Some(lw) = layer_widths.get_mut(l) {
                            *lw = w_sum;
                        }
                        if let Some(lh) = layer_heights.get_mut(l) {
                            *lh = h_max;
                        }
                    }

                    let max_w = layer_widths.iter().copied().fold(0.0f64, f64::max);
                    let mut cur_y = 0.0f64;
                    for (l, bucket) in layers.iter().enumerate() {
                        let lw = layer_widths.get(l).copied().unwrap_or(0.0);
                        let lh = layer_heights.get(l).copied().unwrap_or(0.0);
                        let mut cur_x = (max_w - lw) * 0.5;
                        for &idx in bucket {
                            let (w, _h) = dims.get(idx).copied().unwrap_or((200.0, 100.0));
                            if let Some(slot) = positions.get_mut(idx) {
                                *slot = (round2(cur_x), round2(cur_y));
                            }
                            cur_x += w + h_gap;
                        }
                        cur_y += lh + v_gap;
                    }
                    let total_h = (cur_y - v_gap).max(0.0);
                    (positions, round2(max_w), round2(total_h), num_layers)
                }
                CanvasLayoutDirection::LeftRight => {
                    let mut layer_widths = vec![0.0f64; num_layers];
                    let mut layer_heights = vec![0.0f64; num_layers];
                    for (l, bucket) in layers.iter().enumerate() {
                        let mut w_max = 0.0f64;
                        let mut h_sum = 0.0f64;
                        for (pos_i, &idx) in bucket.iter().enumerate() {
                            let (w, h) = dims.get(idx).copied().unwrap_or((200.0, 100.0));
                            if pos_i > 0 {
                                h_sum += v_gap;
                            }
                            h_sum += h;
                            w_max = w_max.max(w);
                        }
                        if let Some(lw) = layer_widths.get_mut(l) {
                            *lw = w_max;
                        }
                        if let Some(lh) = layer_heights.get_mut(l) {
                            *lh = h_sum;
                        }
                    }

                    let max_h = layer_heights.iter().copied().fold(0.0f64, f64::max);
                    let mut cur_x = 0.0f64;
                    for (l, bucket) in layers.iter().enumerate() {
                        let lw = layer_widths.get(l).copied().unwrap_or(0.0);
                        let lh = layer_heights.get(l).copied().unwrap_or(0.0);
                        let mut cur_y = (max_h - lh) * 0.5;
                        for &idx in bucket {
                            let (_w, h) = dims.get(idx).copied().unwrap_or((200.0, 100.0));
                            if let Some(slot) = positions.get_mut(idx) {
                                *slot = (round2(cur_x), round2(cur_y));
                            }
                            cur_y += h + v_gap;
                        }
                        cur_x += lw + h_gap;
                    }
                    let total_w = (cur_x - h_gap).max(0.0);
                    (positions, round2(total_w), round2(max_h), num_layers)
                }
            }
        }
    }
}

/// Iterative deterministic DFS back-edge filter that converts any directed graph into a DAG
/// without stack overflow.
fn break_cycles_deterministic(n: usize, adj: &[Vec<usize>]) -> Vec<(usize, usize)> {
    // 0 = unvisited, 1 = on current DFS stack, 2 = completely explored
    let mut color = vec![0u8; n];
    let mut dag_edges: Vec<(usize, usize)> = Vec::new();

    for start in 0..n {
        if color.get(start).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        if let Some(c) = color.get_mut(start) {
            *c = 1;
        }

        while let Some((u, edge_idx)) = stack.pop() {
            let neighbors = adj.get(u).map(Vec::as_slice).unwrap_or(&[]);
            if edge_idx < neighbors.len() {
                stack.push((u, edge_idx + 1));
                let Some(&v) = neighbors.get(edge_idx) else {
                    continue;
                };
                match color.get(v).copied().unwrap_or(0) {
                    0 => {
                        dag_edges.push((u, v));
                        if let Some(c) = color.get_mut(v) {
                            *c = 1;
                        }
                        stack.push((v, 0));
                    }
                    1 => {
                        // Back-edge creates a cycle -> omit from DAG layering
                    }
                    _ => {
                        // Forward/cross edge to already completed vertex -> safe in DAG
                        dag_edges.push((u, v));
                    }
                }
            } else if let Some(c) = color.get_mut(u) {
                *c = 2;
            }
        }
    }
    dag_edges
}

fn order_map(layer: &[usize]) -> BTreeMap<usize, usize> {
    let mut map = BTreeMap::new();
    for (pos, &idx) in layer.iter().enumerate() {
        map.insert(idx, pos);
    }
    map
}

fn sort_layer_by_barycenter(
    layer: &mut [usize],
    neighbors: &[Vec<usize>],
    adj_order: &BTreeMap<usize, usize>,
) {
    let mut keyed: Vec<(usize, f64, usize)> = layer
        .iter()
        .enumerate()
        .map(|(orig_pos, &u)| {
            let mut sum = 0.0f64;
            let mut cnt = 0usize;
            if let Some(nb) = neighbors.get(u) {
                for &v in nb {
                    if let Some(&pos) = adj_order.get(&v) {
                        sum += pos as f64;
                        cnt += 1;
                    }
                }
            }
            let bc = if cnt > 0 {
                sum / cnt as f64
            } else {
                orig_pos as f64
            };
            (u, bc, orig_pos)
        })
        .collect();

    keyed.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.2.cmp(&b.2))
    });

    for (slot, (u, _, _)) in layer.iter_mut().zip(keyed) {
        *slot = u;
    }
}

/// Inspect a single `.canvas` file's bidirectional graph sync status, resolved file references,
/// implied file-to-file edges, and dangling file nodes against the vault index.
pub fn inspect_canvas_graph_sync(
    index: &VaultIndex,
    canvas_path: &str,
) -> Result<CanvasGraphSyncReport, VaultError> {
    let norm = normalize_vault_path(canvas_path);
    let doc = index
        .canvases
        .get(&norm)
        .or_else(|| {
            let with_ext = format!("{norm}.canvas");
            index.canvases.get(&with_ext)
        })
        .ok_or_else(|| VaultError::InvalidPath(format!("canvas not found in vault: '{norm}'")))?;

    let mut file_node_ids: BTreeSet<&str> = BTreeSet::new();
    let mut node_resolved_note: BTreeMap<&str, String> = BTreeMap::new();
    for node in &doc.nodes {
        if matches!(node.kind, CanvasNodeKind::File { .. }) {
            file_node_ids.insert(node.id.as_str());
        }
    }

    let mut resolved_refs = Vec::new();
    let mut dangling_refs = Vec::new();
    for fref in &doc.file_refs {
        let is_file_node = file_node_ids.contains(fref.node_id.as_str());
        if let Some(ref resolved) = fref.resolved_path {
            resolved_refs.push(fref.clone());
            if is_file_node && index.notes.contains_key(resolved) {
                node_resolved_note.insert(fref.node_id.as_str(), resolved.clone());
            }
        } else {
            dangling_refs.push(CanvasDanglingRef {
                canvas_path: doc.path.clone(),
                node_id: fref.node_id.clone(),
                raw_target: fref.raw_target.clone(),
                subpath: fref.subpath.clone(),
                is_file_node,
            });
        }
    }

    let outgoing_notes: Vec<String> = index
        .graph
        .outgoing_links
        .get(&doc.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let incoming_notes: Vec<String> = index
        .graph
        .backlinks
        .get(&doc.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();

    let mut implied_set: BTreeSet<(String, String)> = BTreeSet::new();
    for edge in &doc.edges {
        if let (Some(from_note), Some(to_note)) = (
            node_resolved_note.get(edge.from_node.as_str()),
            node_resolved_note.get(edge.to_node.as_str()),
        ) {
            if from_note != to_note {
                implied_set.insert((from_note.clone(), to_note.clone()));
            }
        }
    }

    Ok(CanvasGraphSyncReport {
        canvas_path: doc.path.clone(),
        total_nodes: doc.nodes.len(),
        file_node_count: file_node_ids.len(),
        edge_count: doc.edges.len(),
        resolved_refs,
        dangling_refs,
        outgoing_notes,
        incoming_notes,
        implied_note_edges: implied_set.into_iter().collect(),
    })
}

/// Detect all dangling (unresolved) file/wikilink references across every `.canvas` in the vault.
pub fn detect_dangling_canvas_refs(index: &VaultIndex) -> Vec<CanvasDanglingRef> {
    let mut all = Vec::new();
    for path in index.canvases.keys() {
        if let Ok(rep) = inspect_canvas_graph_sync(index, path) {
            all.extend(rep.dangling_refs);
        }
    }
    all.sort_by(|a, b| {
        a.canvas_path
            .cmp(&b.canvas_path)
            .then_with(|| a.node_id.cmp(&b.node_id))
            .then_with(|| a.raw_target.cmp(&b.raw_target))
    });
    all
}

/// Produce bidirectional graph sync reports for every `.canvas` document indexed in the vault.
pub fn sync_all_canvases_graph(index: &VaultIndex) -> Vec<CanvasGraphSyncReport> {
    let mut reports = Vec::with_capacity(index.canvases.len());
    for path in index.canvases.keys() {
        if let Ok(rep) = inspect_canvas_graph_sync(index, path) {
            reports.push(rep);
        }
    }
    reports
}

/// Render a JSON Canvas 1.0 document into a self-contained, strictly XSS-escaped inline SVG.
///
/// Renders groups in the background, directed edges with optional arrow markers and labels in the
/// middle layer, and text/file/link nodes in the foreground with word-wrapped labels.
pub fn render_canvas_to_svg(doc: &CanvasDocument) -> String {
    use crate::render::{escape_html, is_safe_url};

    if doc.nodes.is_empty() {
        return concat!(
            "<svg class=\"obsidian-canvas-svg\" xmlns=\"http://www.w3.org/2000/svg\" ",
            "viewBox=\"0 0 320 120\" role=\"img\" aria-label=\"Empty canvas\">",
            "<rect x=\"4\" y=\"4\" width=\"312\" height=\"112\" rx=\"8\" ",
            "fill=\"#f8fafc\" stroke=\"#cbd5e1\" stroke-dasharray=\"6 4\" />",
            "<text x=\"160\" y=\"65\" text-anchor=\"middle\" font-family=\"sans-serif\" ",
            "font-size=\"13\" fill=\"#64748b\">Empty canvas</text></svg>"
        )
        .to_string();
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let mut node_map: BTreeMap<&str, &CanvasNode> = BTreeMap::new();
    for node in &doc.nodes {
        node_map.insert(node.id.as_str(), node);
        if node.x.is_finite()
            && node.y.is_finite()
            && node.width.is_finite()
            && node.height.is_finite()
        {
            min_x = min_x.min(node.x);
            min_y = min_y.min(node.y);
            max_x = max_x.max(node.x + node.width.max(1.0));
            max_y = max_y.max(node.y + node.height.max(1.0));
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 400.0;
        max_y = 200.0;
    }

    let pad = 40.0;
    let vb_x = round2(min_x - pad);
    let vb_y = round2(min_y - pad);
    let vb_w = round2((max_x - min_x + pad * 2.0).max(160.0));
    let vb_h = round2((max_y - min_y + pad * 2.0).max(100.0));

    let marker_suffix = svg_id_slug(&doc.path);
    let arrow_end_id = format!("canvas-arrow-end-{marker_suffix}");
    let arrow_start_id = format!("canvas-arrow-start-{marker_suffix}");
    let aria_label = if doc.path.is_empty() {
        "Obsidian Canvas".to_string()
    } else {
        format!("Canvas: {}", doc.path)
    };

    let mut out = String::with_capacity(doc.nodes.len() * 256 + doc.edges.len() * 192 + 512);
    out.push_str(&format!(
        "<svg class=\"obsidian-canvas-svg\" xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb_x} {vb_y} {vb_w} {vb_h}\" preserveAspectRatio=\"xMidYMid meet\" role=\"img\" aria-label=\"{}\">",
        escape_html(&aria_label)
    ));
    out.push_str(&format!(
        "<defs>\
         <marker id=\"{arrow_end_id}\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\">\
           <path d=\"M 0 1 L 10 5 L 0 9 z\" fill=\"#475569\" />\
         </marker>\
         <marker id=\"{arrow_start_id}\" viewBox=\"0 0 10 10\" refX=\"1\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\">\
           <path d=\"M 10 1 L 0 5 L 10 9 z\" fill=\"#475569\" />\
         </marker>\
         </defs>"
    ));

    // Layer 1: Groups
    out.push_str("<g class=\"canvas-groups\">");
    for node in &doc.nodes {
        if let CanvasNodeKind::Group { label, .. } = &node.kind {
            let stroke = resolve_canvas_color(node.color.as_deref(), "#94a3b8");
            let x = round2(node.x);
            let y = round2(node.y);
            let w = round2(node.width.max(1.0));
            let h = round2(node.height.max(1.0));
            out.push_str(&format!(
                "<g class=\"canvas-node canvas-node-group\" data-node-id=\"{}\">\
                 <rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"10\" fill=\"#f8fafc\" fill-opacity=\"0.65\" stroke=\"{stroke}\" stroke-width=\"1.5\" stroke-dasharray=\"6 4\" />",
                escape_html(&node.id)
            ));
            if let Some(lbl) = label.as_deref().filter(|s| !s.trim().is_empty()) {
                let tx = round2(x + 12.0);
                let ty = round2(y + 20.0);
                out.push_str(&format!(
                    "<text x=\"{tx}\" y=\"{ty}\" font-family=\"sans-serif\" font-size=\"13\" font-weight=\"600\" fill=\"#334155\">{}</text>",
                    escape_html(lbl)
                ));
            }
            out.push_str("</g>");
        }
    }
    out.push_str("</g>");

    // Layer 2: Edges
    out.push_str("<g class=\"canvas-edges\">");
    for edge in &doc.edges {
        let (Some(from_node), Some(to_node)) = (
            node_map.get(edge.from_node.as_str()),
            node_map.get(edge.to_node.as_str()),
        ) else {
            continue;
        };
        let (from_side, to_side) =
            resolve_edge_sides(from_node, to_node, edge.from_side, edge.to_side);
        let (x1, y1) = node_side_anchor(from_node, from_side);
        let (x2, y2) = node_side_anchor(to_node, to_side);
        let stroke = resolve_canvas_color(edge.color.as_deref(), "#475569");

        let end_attr = if edge.to_end != Some(CanvasEnd::None) {
            format!(" marker-end=\"url(#{arrow_end_id})\"")
        } else {
            String::new()
        };
        let start_attr = if edge.from_end == Some(CanvasEnd::Arrow) {
            format!(" marker-start=\"url(#{arrow_start_id})\"")
        } else {
            String::new()
        };

        let (cx1, cy1) = edge_control_point(x1, y1, from_side, x1, y1, x2, y2);
        let (cx2, cy2) = edge_control_point(x2, y2, to_side, x1, y1, x2, y2);

        out.push_str(&format!(
            "<g class=\"canvas-edge\" data-edge-id=\"{}\">\
             <path d=\"M {x1} {y1} C {cx1} {cy1}, {cx2} {cy2}, {x2} {y2}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"1.75\"{start_attr}{end_attr} />",
            escape_html(&edge.id)
        ));
        if let Some(lbl) = edge.label.as_deref().filter(|s| !s.trim().is_empty()) {
            let mx = round2((x1 + x2) / 2.0);
            let my = round2((y1 + y2) / 2.0);
            let pill_w = round2(((lbl.chars().count() as f64) * 7.0 + 16.0).clamp(36.0, 220.0));
            let pill_x = round2(mx - pill_w / 2.0);
            let pill_y = round2(my - 11.0);
            out.push_str(&format!(
                "<rect x=\"{pill_x}\" y=\"{pill_y}\" width=\"{pill_w}\" height=\"20\" rx=\"4\" fill=\"#ffffff\" stroke=\"#cbd5e1\" stroke-width=\"1\" />\
                 <text x=\"{mx}\" y=\"{}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#334155\">{}</text>",
                round2(my + 3.0),
                escape_html(lbl)
            ));
        }
        out.push_str("</g>");
    }
    out.push_str("</g>");

    // Layer 3: Non-group nodes
    out.push_str("<g class=\"canvas-nodes\">");
    for node in &doc.nodes {
        if matches!(node.kind, CanvasNodeKind::Group { .. }) {
            continue;
        }
        let stroke = resolve_canvas_color(node.color.as_deref(), "#3b82f6");
        let fill = match &node.kind {
            CanvasNodeKind::Text { .. } => "#ffffff",
            CanvasNodeKind::File { .. } => "#eff6ff",
            CanvasNodeKind::Link { .. } => "#f0fdf4",
            CanvasNodeKind::Group { .. } => "#f8fafc",
        };
        let x = round2(node.x);
        let y = round2(node.y);
        let w = round2(node.width.max(40.0));
        let h = round2(node.height.max(28.0));

        let (badge, body_text) = match &node.kind {
            CanvasNodeKind::Text { text } => (None, text.clone()),
            CanvasNodeKind::File { file, subpath } => {
                let display = match subpath {
                    Some(sub) if !sub.is_empty() => format!("{file}{sub}"),
                    _ => file.clone(),
                };
                (Some("FILE"), display)
            }
            CanvasNodeKind::Link { url } => {
                let safe_display = if is_safe_url(url) {
                    url.clone()
                } else {
                    "[unsafe url]".to_string()
                };
                (Some("LINK"), safe_display)
            }
            CanvasNodeKind::Group { .. } => (None, String::new()),
        };

        out.push_str(&format!(
            "<g class=\"canvas-node canvas-node-{}\" data-node-id=\"{}\">\
             <rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"8\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.75\" />",
            node.type_name(),
            escape_html(&node.id)
        ));

        let mut text_y = y + 20.0;
        let text_x = round2(x + 12.0);
        if let Some(tag) = badge {
            out.push_str(&format!(
                "<text x=\"{text_x}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"9\" font-weight=\"700\" fill=\"{stroke}\">{tag}</text>",
                round2(text_y - 4.0)
            ));
            text_y += 14.0;
        }

        let max_chars = ((w - 24.0) / 7.2).floor().max(8.0) as usize;
        let max_lines = (((y + h - text_y) / 16.0).floor().max(1.0) as usize).min(12);
        let wrapped = wrap_svg_text(&body_text, max_chars, max_lines);
        if !wrapped.is_empty() {
            out.push_str(&format!(
                "<text x=\"{text_x}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"12\" fill=\"#0f172a\">",
                round2(text_y)
            ));
            for (idx, line) in wrapped.iter().enumerate() {
                if idx == 0 {
                    out.push_str(&format!(
                        "<tspan x=\"{text_x}\" dy=\"0\">{}</tspan>",
                        escape_html(line)
                    ));
                } else {
                    out.push_str(&format!(
                        "<tspan x=\"{text_x}\" dy=\"16\">{}</tspan>",
                        escape_html(line)
                    ));
                }
            }
            out.push_str("</text>");
        }
        out.push_str("</g>");
    }
    out.push_str("</g></svg>");

    out
}

fn svg_id_slug(path: &str) -> String {
    let mut out = String::new();
    for ch in path.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed
    }
}

fn resolve_canvas_color(raw: Option<&str>, fallback: &'static str) -> String {
    let Some(c) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_string();
    };
    match c {
        "1" => "#e93147".to_string(),
        "2" => "#ec7500".to_string(),
        "3" => "#e0ac00".to_string(),
        "4" => "#08b94e".to_string(),
        "5" => "#00bfbc".to_string(),
        "6" => "#7852ee".to_string(),
        other => {
            if is_valid_hex_color(other) {
                other.to_string()
            } else {
                fallback.to_string()
            }
        }
    }
}

fn is_valid_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_edge_sides(
    from: &CanvasNode,
    to: &CanvasNode,
    from_side: Option<CanvasSide>,
    to_side: Option<CanvasSide>,
) -> (CanvasSide, CanvasSide) {
    let fcx = from.x + from.width / 2.0;
    let fcy = from.y + from.height / 2.0;
    let tcx = to.x + to.width / 2.0;
    let tcy = to.y + to.height / 2.0;
    let dx = tcx - fcx;
    let dy = tcy - fcy;

    let (auto_from, auto_to) = if dx.abs() >= dy.abs() {
        if dx >= 0.0 {
            (CanvasSide::Right, CanvasSide::Left)
        } else {
            (CanvasSide::Left, CanvasSide::Right)
        }
    } else if dy >= 0.0 {
        (CanvasSide::Bottom, CanvasSide::Top)
    } else {
        (CanvasSide::Top, CanvasSide::Bottom)
    };
    (from_side.unwrap_or(auto_from), to_side.unwrap_or(auto_to))
}

fn node_side_anchor(node: &CanvasNode, side: CanvasSide) -> (f64, f64) {
    let w = node.width.max(1.0);
    let h = node.height.max(1.0);
    match side {
        CanvasSide::Top => (round2(node.x + w / 2.0), round2(node.y)),
        CanvasSide::Right => (round2(node.x + w), round2(node.y + h / 2.0)),
        CanvasSide::Bottom => (round2(node.x + w / 2.0), round2(node.y + h)),
        CanvasSide::Left => (round2(node.x), round2(node.y + h / 2.0)),
    }
}

fn edge_control_point(
    x: f64,
    y: f64,
    side: CanvasSide,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> (f64, f64) {
    let dist = ((x2 - x1).hypot(y2 - y1) * 0.35).clamp(24.0, 120.0);
    match side {
        CanvasSide::Top => (round2(x), round2(y - dist)),
        CanvasSide::Right => (round2(x + dist), round2(y)),
        CanvasSide::Bottom => (round2(x), round2(y + dist)),
        CanvasSide::Left => (round2(x - dist), round2(y)),
    }
}

fn wrap_svg_text(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            let word_len = word.chars().count();
            let cur_len = current.chars().count();
            if cur_len == 0 {
                if word_len <= max_chars {
                    current.push_str(word);
                } else {
                    let truncated: String =
                        word.chars().take(max_chars.saturating_sub(1)).collect();
                    current.push_str(&truncated);
                    current.push('…');
                }
            } else if cur_len + 1 + word_len <= max_chars {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(current);
                if lines.len() >= max_lines {
                    return lines;
                }
                current = if word_len <= max_chars {
                    word.to_string()
                } else {
                    let mut truncated: String =
                        word.chars().take(max_chars.saturating_sub(1)).collect();
                    truncated.push('…');
                    truncated
                };
            }
        }
        if !current.is_empty() {
            lines.push(current);
            if lines.len() >= max_lines {
                return lines;
            }
        }
    }
    lines
}

#[inline]
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_vault;
    use proptest::prelude::*;

    #[test]
    fn hierarchical_dag_auto_layout_eliminates_overlaps_and_preserves_groups() {
        let raw = r#"{
            "nodes": [
                { "id": "grp", "type": "group", "x": -10, "y": -10, "width": 200, "height": 200, "label": "Cluster A" },
                { "id": "a", "type": "text", "x": 10, "y": 10, "width": 220, "height": 100, "text": "Root" },
                { "id": "b", "type": "text", "x": 20, "y": 20, "width": 220, "height": 100, "text": "Child 1" },
                { "id": "c", "type": "text", "x": 25, "y": 25, "width": 220, "height": 100, "text": "Child 2" },
                { "id": "ext", "type": "text", "x": 15, "y": 15, "width": 240, "height": 120, "text": "Outside" }
            ],
            "edges": [
                { "id": "e1", "fromNode": "a", "toNode": "b", "label": "flow" },
                { "id": "e2", "fromNode": "a", "toNode": "c" },
                { "id": "e3", "fromNode": "b", "toNode": "ext" }
            ]
        }"#;
        let doc = parse_canvas("Arch.canvas", raw).ok();
        let doc = doc.unwrap_or(CanvasDocument {
            path: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            file_refs: Vec::new(),
        });
        assert!(canvas_overlapping_pairs(&doc).len() >= 3);

        let res = auto_layout_canvas(&doc, &CanvasLayoutConfig::default()).ok();
        let res = res.unwrap_or(CanvasLayoutResult {
            canvas: doc.clone(),
            algorithm: CanvasLayoutAlgorithm::Hierarchical,
            direction: CanvasLayoutDirection::TopDown,
            layers_count: 0,
            nodes_repositioned: 0,
            groups_resized: 0,
            edges_preserved: 0,
            overlap_pairs_before: 0,
            overlap_pairs_after: 99,
            json: String::new(),
        });
        assert_eq!(res.overlap_pairs_after, 0);
        assert_eq!(res.edges_preserved, 3);
        assert_eq!(res.canvas.edges.len(), 3);
        let grp = res.canvas.nodes.iter().find(|n| n.id == "grp");
        let a = res.canvas.nodes.iter().find(|n| n.id == "a");
        let b = res.canvas.nodes.iter().find(|n| n.id == "b");
        if let (Some(g), Some(na), Some(nb)) = (grp, a, b) {
            assert!(canvas_group_contains_node(g, na));
            assert!(canvas_group_contains_node(g, nb));
        }
    }

    #[test]
    fn grid_layout_and_dangling_canvas_file_node_detection() {
        let mut files = BTreeMap::new();
        files.insert("Notes/Valid.md".into(), "# Valid\n".into());
        files.insert("Notes/Target.md".into(), "# Target\n".into());
        files.insert(
            "Board.canvas".into(),
            r#"{
                "nodes": [
                    { "id": "f1", "type": "file", "x": 0, "y": 0, "width": 200, "height": 100, "file": "Notes/Valid.md" },
                    { "id": "f2", "type": "file", "x": 10, "y": 10, "width": 260, "height": 140, "file": "Notes/Target.md" },
                    { "id": "f3", "type": "file", "x": 20, "y": 20, "width": 200, "height": 100, "file": "Notes/Missing.md" }
                ],
                "edges": [
                    { "id": "e1", "fromNode": "f1", "toNode": "f2" }
                ]
            }"#
            .into(),
        );
        let idx = index_vault(&files);
        let sync = inspect_canvas_graph_sync(&idx, "Board.canvas").ok();
        let sync = sync.unwrap_or(CanvasGraphSyncReport {
            canvas_path: String::new(),
            total_nodes: 0,
            file_node_count: 0,
            edge_count: 0,
            resolved_refs: Vec::new(),
            dangling_refs: Vec::new(),
            outgoing_notes: Vec::new(),
            incoming_notes: Vec::new(),
            implied_note_edges: Vec::new(),
        });
        assert_eq!(sync.dangling_refs.len(), 1);
        assert_eq!(
            sync.dangling_refs.first().map(|d| d.raw_target.as_str()),
            Some("Notes/Missing.md")
        );
        assert_eq!(
            sync.implied_note_edges,
            vec![("Notes/Valid.md".to_string(), "Notes/Target.md".to_string())]
        );

        let cfg = CanvasLayoutConfig {
            algorithm: CanvasLayoutAlgorithm::Grid,
            grid_columns: Some(2),
            ..CanvasLayoutConfig::default()
        };
        if let Some(doc) = idx.canvases.get("Board.canvas") {
            let laid = auto_layout_canvas(doc, &cfg).ok();
            assert_eq!(laid.map(|r| r.overlap_pairs_after), Some(0));
        }
    }

    proptest! {
        #[test]
        fn proptest_canvas_auto_layout_never_overlaps_and_is_deterministic(
            node_count in 1usize..16,
            edges_raw in proptest::collection::vec((0usize..16, 0usize..16), 0..24),
            use_grid in any::<bool>(),
            left_right in any::<bool>(),
        ) {
            let mut nodes = Vec::with_capacity(node_count);
            for i in 0..node_count {
                nodes.push(CanvasNode {
                    id: format!("n{i:02}"),
                    x: 0.0,
                    y: 0.0,
                    width: 120.0 + ((i * 37) % 180) as f64,
                    height: 60.0 + ((i * 29) % 140) as f64,
                    color: None,
                    kind: CanvasNodeKind::Text { text: format!("Node {i}") },
                });
            }
            let mut edges = Vec::new();
            let mut seen = BTreeSet::new();
            for (ei, (u, v)) in edges_raw.into_iter().enumerate() {
                let u = u % node_count;
                let v = v % node_count;
                if u != v && seen.insert((u, v)) {
                    edges.push(CanvasEdge {
                        id: format!("e{ei:02}"),
                        from_node: format!("n{u:02}"),
                        from_side: None,
                        from_end: None,
                        to_node: format!("n{v:02}"),
                        to_side: None,
                        to_end: None,
                        color: None,
                        label: None,
                    });
                }
            }
            let doc = CanvasDocument {
                path: "Prop.canvas".into(),
                nodes,
                edges,
                file_refs: Vec::new(),
            };
            let cfg = CanvasLayoutConfig {
                algorithm: if use_grid { CanvasLayoutAlgorithm::Grid } else { CanvasLayoutAlgorithm::Hierarchical },
                direction: if left_right { CanvasLayoutDirection::LeftRight } else { CanvasLayoutDirection::TopDown },
                ..CanvasLayoutConfig::default()
            };
            let r1 = auto_layout_canvas(&doc, &cfg);
            let r2 = auto_layout_canvas(&doc, &cfg);
            prop_assert!(r1.is_ok() && r2.is_ok());
            if let (Ok(res1), Ok(res2)) = (r1, r2) {
                prop_assert_eq!(res1.overlap_pairs_after, 0);
                prop_assert_eq!(res1.edges_preserved, doc.edges.len());
                prop_assert_eq!(res1.json, res2.json);
            }
        }
    }

    #[test]
    fn canvas_svg_escapes_xss_and_validates_colors() {
        let raw = r##"{
            "nodes": [
                { "id": "g1", "type": "group", "x": -20, "y": -20, "width": 400, "height": 220, "label": "Core <script>alert(1)</script>", "color": "6" },
                { "id": "t1", "type": "text", "x": 0, "y": 20, "width": 160, "height": 80, "text": "Hello & <img onerror=x>", "color": "javascript:alert(1)" },
                { "id": "l1", "type": "link", "x": 200, "y": 20, "width": 160, "height": 80, "url": "javascript:alert(2)", "color": "#059669" }
            ],
            "edges": [
                { "id": "e1", "fromNode": "t1", "toNode": "l1", "label": "a -> b" }
            ]
        }"##;
        let doc = parse_canvas("Diag.canvas", raw).expect("parse");
        let svg = render_canvas_to_svg(&doc);
        assert!(svg.contains("<svg class=\"obsidian-canvas-svg\""));
        assert!(svg.contains("viewBox="));
        assert!(svg.contains("#7852ee"));
        assert!(svg.contains("#059669"));
        assert!(svg.contains("[unsafe url]"));
        assert!(!svg.contains("<script>"));
        assert!(!svg.contains("javascript:"));
        let sanitized = crate::render::sanitize_html(&svg);
        assert!(sanitized.contains("viewBox="));
        assert!(!sanitized.contains("<script"));
    }
}
