use crate::error::VaultError;
use crate::parser::{normalize_vault_path, parse_note};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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
