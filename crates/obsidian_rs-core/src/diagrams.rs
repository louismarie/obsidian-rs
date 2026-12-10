use crate::error::VaultError;
use crate::parser::Note;
use crate::render::{escape_html, is_safe_url};
use crate::store::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum decompressed payload size allowed for `compressed-json` Excalidraw blocks (16 MiB).
const MAX_DECOMPRESSED_EXCALIDRAW_BYTES: usize = 16 * 1024 * 1024;

/// Maximum coordinate magnitude allowed in SVG output to avoid overflow/NaN in viewers.
const MAX_COORD_ABS: f64 = 1_000_000.0;

// ============================================================================
// Excalidraw (.excalidraw.md / .excalidraw) Data Model, Parser & SVG Renderer
// ============================================================================

/// Returns `true` if a vault path refers to an Excalidraw drawing file (`.excalidraw.md` or `.excalidraw`).
pub fn is_excalidraw_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".excalidraw.md") || lower.ends_with(".excalidraw")
}

/// Returns `true` if a parsed note represents an Obsidian Excalidraw drawing.
pub fn is_excalidraw_note(note: &Note) -> bool {
    is_excalidraw_path(&note.path) || note.frontmatter.contains_key("excalidraw-plugin")
}

/// Geometry & style variant of an Excalidraw drawing element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ExcalidrawElementKind {
    Rectangle {
        #[serde(default)]
        roundness: Option<f64>,
    },
    Ellipse,
    Diamond,
    Line {
        points: Vec<(f64, f64)>,
        closed: bool,
        start_arrowhead: Option<String>,
        end_arrowhead: Option<String>,
    },
    Arrow {
        points: Vec<(f64, f64)>,
        start_arrowhead: Option<String>,
        end_arrowhead: Option<String>,
    },
    Text {
        text: String,
        font_size: f64,
        font_family: u8,
        text_align: String,
        vertical_align: String,
        line_height: f64,
        container_id: Option<String>,
    },
    Freedraw {
        points: Vec<(f64, f64)>,
    },
}

/// Single parsed Excalidraw element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcalidrawElement {
    pub id: String,
    pub kind: ExcalidrawElementKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub angle: f64,
    pub stroke_color: String,
    pub background_color: String,
    pub fill_style: String,
    pub stroke_width: f64,
    pub stroke_style: String,
    pub opacity: f64,
    pub is_deleted: bool,
    pub link: Option<String>,
    pub group_ids: Vec<String>,
}

/// Parsed Obsidian Excalidraw scene ready for standalone SVG rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcalidrawDocument {
    pub source_path: String,
    pub version: u32,
    pub background_color: String,
    pub elements: Vec<ExcalidrawElement>,
    pub text_elements_section: BTreeMap<String, String>,
}

/// Extract the raw Excalidraw JSON payload from either a `.excalidraw.md` Markdown wrapper
/// (supporting both ` ```json ` and LZ-String ` ```compressed-json ` blocks) or raw JSON.
pub fn extract_excalidraw_json_block(markdown: &str) -> Result<String, VaultError> {
    let stripped = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let trimmed_all = stripped.trim();
    if trimmed_all.starts_with('{') {
        return Ok(trimmed_all.to_string());
    }

    let lines: Vec<&str> = stripped.lines().collect();
    let n = lines.len();
    let mut in_drawing_section = false;
    let mut first_json_block: Option<String> = None;
    let mut drawing_json_block: Option<String> = None;
    let mut compressed_block: Option<String> = None;

    let mut i = 0usize;
    while i < n {
        let line = lines.get(i).copied().unwrap_or("");
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            let heading = rest.trim_start_matches('#').trim();
            if heading.eq_ignore_ascii_case("drawing") {
                in_drawing_section = true;
            } else if heading.eq_ignore_ascii_case("text elements")
                || heading.eq_ignore_ascii_case("embedded files")
            {
                in_drawing_section = false;
            }
        }

        if let Some((fc, flen, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut body_lines: Vec<&str> = Vec::new();
            while i < n {
                let cur = lines.get(i).copied().unwrap_or("");
                let ct = cur.trim();
                if is_fence_close(ct, fc, flen) {
                    i += 1;
                    break;
                }
                body_lines.push(cur);
                i += 1;
            }
            let body = body_lines.join("\n");
            let lang_low = lang.to_ascii_lowercase();
            if lang_low == "json" || lang_low == "excalidraw" {
                if in_drawing_section && drawing_json_block.is_none() {
                    drawing_json_block = Some(body);
                } else if first_json_block.is_none() {
                    first_json_block = Some(body);
                }
            } else if lang_low == "compressed-json" && compressed_block.is_none() {
                compressed_block = Some(body);
            }
            continue;
        }
        i += 1;
    }

    if let Some(json_str) = drawing_json_block.or(first_json_block) {
        return Ok(json_str);
    }
    if let Some(comp) = compressed_block {
        let cleaned: String = comp.chars().filter(|c| !c.is_whitespace()).collect();
        return decompress_lz_base64(&cleaned, MAX_DECOMPRESSED_EXCALIDRAW_BYTES);
    }

    Err(VaultError::Diagram(
        "no Excalidraw JSON drawing block found".to_string(),
    ))
}

/// Parse an Obsidian `.excalidraw.md` Markdown note (or raw `.excalidraw` JSON) into an
/// `ExcalidrawDocument`.
pub fn parse_excalidraw_from_markdown(
    source_path: &str,
    markdown: &str,
) -> Result<ExcalidrawDocument, VaultError> {
    let text_section = parse_excalidraw_text_elements_section(markdown);
    let json_str = extract_excalidraw_json_block(markdown)?;
    let mut doc = parse_excalidraw_json(source_path, &json_str)?;
    doc.text_elements_section = text_section;
    // If a text element has an empty text field but a matching `## Text Elements` block entry, hydrate it
    for el in &mut doc.elements {
        if let ExcalidrawElementKind::Text { ref mut text, .. } = el.kind {
            if text.is_empty() {
                if let Some(fallback) = doc.text_elements_section.get(&el.id) {
                    *text = fallback.clone();
                }
            }
        }
    }
    Ok(doc)
}

/// Parse raw Excalidraw JSON (`{"type":"excalidraw","elements":[...],"appState":{...}}`).
pub fn parse_excalidraw_json(
    source_path: &str,
    json_str: &str,
) -> Result<ExcalidrawDocument, VaultError> {
    let root: serde_json::Value = serde_json::from_str(json_str)
        .map_err(|e| VaultError::Diagram(format!("invalid Excalidraw JSON: {e}")))?;
    let obj = root
        .as_object()
        .ok_or_else(|| VaultError::Diagram("Excalidraw JSON root must be an object".to_string()))?;

    if let Some(t) = obj.get("type").and_then(|v| v.as_str()) {
        if !t.eq_ignore_ascii_case("excalidraw") {
            return Err(VaultError::Diagram(format!(
                "unexpected Excalidraw type '{t}'"
            )));
        }
    }

    let version = obj
        .get("version")
        .and_then(|v| v.as_u64())
        .unwrap_or(2)
        .min(u64::from(u32::MAX)) as u32;

    let bg_raw = obj
        .get("appState")
        .and_then(|s| s.get("viewBackgroundColor"))
        .and_then(|v| v.as_str())
        .unwrap_or("#ffffff");
    let background_color = sanitize_svg_color(bg_raw, "#ffffff");

    let raw_elements = obj
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            VaultError::Diagram("Excalidraw JSON missing 'elements' array".to_string())
        })?;

    let mut elements = Vec::with_capacity(raw_elements.len());
    for (idx, item) in raw_elements.iter().enumerate() {
        let Some(eo) = item.as_object() else {
            continue;
        };
        let is_deleted = eo
            .get("isDeleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let elem_type = eo
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let id = eo
            .get("id")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("el-{idx}"));

        let x = finite_coord(eo.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0));
        let y = finite_coord(eo.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0));
        let width = finite_coord(eo.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0));
        let height = finite_coord(eo.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0));
        let angle = {
            let a = eo.get("angle").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if a.is_finite() {
                a
            } else {
                0.0
            }
        };

        let stroke_color = sanitize_svg_color(
            eo.get("strokeColor")
                .and_then(|v| v.as_str())
                .unwrap_or("#1e1e1e"),
            "#1e1e1e",
        );
        let background_color = sanitize_svg_color(
            eo.get("backgroundColor")
                .and_then(|v| v.as_str())
                .unwrap_or("transparent"),
            "transparent",
        );
        let fill_style = eo
            .get("fillStyle")
            .and_then(|v| v.as_str())
            .unwrap_or("solid")
            .to_ascii_lowercase();
        let stroke_width = {
            let sw = eo
                .get("strokeWidth")
                .and_then(|v| v.as_f64())
                .unwrap_or(2.0);
            if sw.is_finite() {
                sw.clamp(0.5, 32.0)
            } else {
                2.0
            }
        };
        let stroke_style = eo
            .get("strokeStyle")
            .and_then(|v| v.as_str())
            .unwrap_or("solid")
            .to_ascii_lowercase();
        let opacity = {
            let op = eo.get("opacity").and_then(|v| v.as_f64()).unwrap_or(100.0);
            if op.is_finite() {
                op.clamp(0.0, 100.0)
            } else {
                100.0
            }
        };
        let link = eo
            .get("link")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let group_ids: Vec<String> = eo
            .get("groupIds")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|g| g.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let kind = match elem_type.as_str() {
            "rectangle" => {
                let roundness = eo.get("roundness").and_then(|r| {
                    if r.is_null() {
                        None
                    } else if let Some(val) = r.get("value").and_then(|v| v.as_f64()) {
                        Some(val.clamp(0.0, 64.0))
                    } else {
                        Some(8.0)
                    }
                });
                ExcalidrawElementKind::Rectangle { roundness }
            }
            "ellipse" => ExcalidrawElementKind::Ellipse,
            "diamond" => ExcalidrawElementKind::Diamond,
            "line" => {
                let points = parse_point_array(eo.get("points"));
                let closed = points.len() >= 3
                    && points
                        .first()
                        .zip(points.last())
                        .is_some_and(|(a, b)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3);
                let start_arrowhead = eo
                    .get("startArrowhead")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_ascii_lowercase());
                let end_arrowhead = eo
                    .get("endArrowhead")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_ascii_lowercase());
                ExcalidrawElementKind::Line {
                    points,
                    closed,
                    start_arrowhead,
                    end_arrowhead,
                }
            }
            "arrow" => {
                let points = parse_point_array(eo.get("points"));
                let start_arrowhead = eo
                    .get("startArrowhead")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_ascii_lowercase());
                let end_arrowhead = match eo.get("endArrowhead") {
                    Some(serde_json::Value::Null) => None,
                    Some(v) => v.as_str().map(|s| s.to_ascii_lowercase()),
                    None => Some("arrow".to_string()),
                };
                ExcalidrawElementKind::Arrow {
                    points,
                    start_arrowhead,
                    end_arrowhead,
                }
            }
            "text" => {
                let text = eo
                    .get("text")
                    .and_then(|v| v.as_str())
                    .or_else(|| eo.get("originalText").and_then(|v| v.as_str()))
                    .unwrap_or("")
                    .to_string();
                let font_size = {
                    let fs = eo.get("fontSize").and_then(|v| v.as_f64()).unwrap_or(20.0);
                    if fs.is_finite() {
                        fs.clamp(6.0, 200.0)
                    } else {
                        20.0
                    }
                };
                let font_family = eo
                    .get("fontFamily")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1)
                    .min(255) as u8;
                let text_align = eo
                    .get("textAlign")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left")
                    .to_ascii_lowercase();
                let vertical_align = eo
                    .get("verticalAlign")
                    .and_then(|v| v.as_str())
                    .unwrap_or("top")
                    .to_ascii_lowercase();
                let line_height = {
                    let lh = eo
                        .get("lineHeight")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(1.25);
                    if lh.is_finite() {
                        lh.clamp(0.8, 3.0)
                    } else {
                        1.25
                    }
                };
                let container_id = eo
                    .get("containerId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                ExcalidrawElementKind::Text {
                    text,
                    font_size,
                    font_family,
                    text_align,
                    vertical_align,
                    line_height,
                    container_id,
                }
            }
            "freedraw" => {
                let points = parse_point_array(eo.get("points"));
                ExcalidrawElementKind::Freedraw { points }
            }
            _ => continue,
        };

        elements.push(ExcalidrawElement {
            id,
            kind,
            x,
            y,
            width,
            height,
            angle,
            stroke_color,
            background_color,
            fill_style,
            stroke_width,
            stroke_style,
            opacity,
            is_deleted,
            link,
            group_ids,
        });
    }

    Ok(ExcalidrawDocument {
        source_path: source_path.to_string(),
        version,
        background_color,
        elements,
        text_elements_section: BTreeMap::new(),
    })
}

/// Extract plain readable text from an Excalidraw document (useful for search indexing & excerpts).
pub fn extract_excalidraw_plain_text(doc: &ExcalidrawDocument) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for el in &doc.elements {
        if el.is_deleted {
            continue;
        }
        if let ExcalidrawElementKind::Text { text, .. } = &el.kind {
            let t = text.trim();
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    parts.join(" ")
}

/// Parse an Excalidraw `.excalidraw.md` or `.excalidraw` document and render it directly to a
/// clean, XSS-safe standalone SVG.
pub fn render_excalidraw_markdown_to_svg(
    source_path: &str,
    markdown: &str,
) -> Result<String, VaultError> {
    let doc = parse_excalidraw_from_markdown(source_path, markdown)?;
    Ok(render_excalidraw_to_svg(&doc))
}

/// Render a parsed `ExcalidrawDocument` into a clean, self-contained, XSS-safe SVG.
pub fn render_excalidraw_to_svg(doc: &ExcalidrawDocument) -> String {
    let active: Vec<&ExcalidrawElement> = doc.elements.iter().filter(|e| !e.is_deleted).collect();

    let aria_label = if doc.source_path.is_empty() {
        "Excalidraw diagram".to_string()
    } else {
        format!("Excalidraw: {}", doc.source_path)
    };

    if active.is_empty() {
        return format!(
            "<svg class=\"obsidian-excalidraw-svg\" xmlns=\"http://www.w3.org/2000/svg\" \
             viewBox=\"0 0 320 120\" width=\"320\" height=\"120\" role=\"img\" aria-label=\"{}\">\
             <rect x=\"4\" y=\"4\" width=\"312\" height=\"112\" rx=\"8\" \
             fill=\"{}\" stroke=\"#cbd5e1\" stroke-dasharray=\"6 4\" />\
             <text x=\"160\" y=\"65\" text-anchor=\"middle\" font-family=\"sans-serif\" \
             font-size=\"13\" fill=\"#64748b\">Empty Excalidraw drawing</text></svg>",
            escape_html(&aria_label),
            sanitize_svg_color(&doc.background_color, "#ffffff")
        );
    }

    // Index non-text containers by ID for bound text fallback centering
    let mut containers: BTreeMap<&str, &ExcalidrawElement> = BTreeMap::new();
    for el in &active {
        containers.insert(el.id.as_str(), el);
    }

    // Compute exact bounding box across all active elements
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for el in &active {
        let (x0, y0, x1, y1) = element_bounds(el, &containers);
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
    }

    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 400.0;
        max_y = 240.0;
    }

    let pad = 28.0;
    let vb_x = round2(min_x - pad);
    let vb_y = round2(min_y - pad);
    let vb_w = round2((max_x - min_x + pad * 2.0).max(120.0));
    let vb_h = round2((max_y - min_y + pad * 2.0).max(80.0));

    let hash_seed = format!(
        "{}:{}:{}",
        doc.source_path,
        active.len(),
        active.first().map(|e| e.id.as_str()).unwrap_or("")
    );
    let uid = short_hash(&hash_seed);

    // Collect distinct stroke colors needed for arrowhead markers so arrowheads match arrow stroke
    let mut arrow_colors: BTreeSet<String> = BTreeSet::new();
    for el in &active {
        if matches!(
            el.kind,
            ExcalidrawElementKind::Arrow { .. } | ExcalidrawElementKind::Line { .. }
        ) {
            arrow_colors.insert(el.stroke_color.clone());
        }
    }

    let mut out = String::with_capacity(active.len() * 256 + 768);
    out.push_str(&format!(
        "<svg class=\"obsidian-excalidraw-svg\" xmlns=\"http://www.w3.org/2000/svg\" \
         viewBox=\"{vb_x} {vb_y} {vb_w} {vb_h}\" width=\"{vb_w}\" height=\"{vb_h}\" \
         preserveAspectRatio=\"xMidYMid meet\" role=\"img\" aria-label=\"{}\">",
        escape_html(&aria_label)
    ));

    // <defs>: deterministic color-matched markers & hachure/cross-hatch fill patterns
    out.push_str("<defs>");
    for color in &arrow_colors {
        let cid = color_id_slug(color);
        let safe_c = sanitize_svg_color(color, "#1e1e1e");
        out.push_str(&format!(
            "<marker id=\"exc-{uid}-arrow-{cid}\" viewBox=\"0 0 12 12\" refX=\"10\" refY=\"6\" \
             markerWidth=\"8\" markerHeight=\"8\" orient=\"auto-start-reverse\">\
             <path d=\"M 1 2 L 10 6 L 1 10\" fill=\"none\" stroke=\"{safe_c}\" stroke-width=\"1.8\" \
             stroke-linecap=\"round\" stroke-linejoin=\"round\" /></marker>\
             <marker id=\"exc-{uid}-triangle-{cid}\" viewBox=\"0 0 12 12\" refX=\"10\" refY=\"6\" \
             markerWidth=\"8\" markerHeight=\"8\" orient=\"auto-start-reverse\">\
             <path d=\"M 1 2 L 10 6 L 1 10 Z\" fill=\"{safe_c}\" /></marker>\
             <marker id=\"exc-{uid}-dot-{cid}\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" \
             markerWidth=\"6\" markerHeight=\"6\">\
             <circle cx=\"5\" cy=\"5\" r=\"3.5\" fill=\"{safe_c}\" /></marker>\
             <marker id=\"exc-{uid}-bar-{cid}\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" \
             markerWidth=\"7\" markerHeight=\"7\" orient=\"auto\">\
             <line x1=\"5\" y1=\"1\" x2=\"5\" y2=\"9\" stroke=\"{safe_c}\" stroke-width=\"2\" /></marker>"
        ));
    }
    out.push_str("</defs>");

    // Canvas background
    let bg = sanitize_svg_color(&doc.background_color, "#ffffff");
    if bg != "transparent" && bg != "none" {
        out.push_str(&format!(
            "<rect x=\"{vb_x}\" y=\"{vb_y}\" width=\"{vb_w}\" height=\"{vb_h}\" fill=\"{bg}\" />"
        ));
    }

    // Render elements in authored z-order
    out.push_str("<g class=\"excalidraw-elements\">");
    for el in &active {
        render_excalidraw_element(el, &containers, &uid, &mut out);
    }
    out.push_str("</g></svg>");
    out
}

fn render_excalidraw_element(
    el: &ExcalidrawElement,
    containers: &BTreeMap<&str, &ExcalidrawElement>,
    uid: &str,
    out: &mut String,
) {
    let safe_link = el
        .link
        .as_deref()
        .filter(|u| is_safe_url(u))
        .map(escape_html);
    if let Some(href) = &safe_link {
        out.push_str(&format!(
            "<a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\">"
        ));
    }

    let opacity_attr = if (el.opacity - 100.0).abs() > 0.1 {
        format!(
            " opacity=\"{}\"",
            round2((el.opacity / 100.0).clamp(0.0, 1.0))
        )
    } else {
        String::new()
    };

    let cx = round2(el.x + el.width / 2.0);
    let cy = round2(el.y + el.height / 2.0);
    let rotate_attr = if el.angle.abs() > 1e-4 {
        let deg = round2(el.angle.to_degrees());
        format!(" transform=\"rotate({deg} {cx} {cy})\"")
    } else {
        String::new()
    };

    let stroke = sanitize_svg_color(&el.stroke_color, "#1e1e1e");
    let fill = resolve_excalidraw_fill(&el.background_color, &el.fill_style);
    let fill_opacity_attr =
        if fill != "none" && (el.fill_style == "hachure" || el.fill_style == "cross-hatch") {
            " fill-opacity=\"0.35\""
        } else {
            ""
        };
    let sw = round2(el.stroke_width);
    let dash_attr = match el.stroke_style.as_str() {
        "dashed" => format!(
            " stroke-dasharray=\"{} {}\"",
            round2(sw * 4.0),
            round2(sw * 3.0)
        ),
        "dotted" => format!(" stroke-dasharray=\"{} {}\"", round2(sw), round2(sw * 2.5)),
        _ => String::new(),
    };

    let elem_id_esc = escape_html(&el.id);

    match &el.kind {
        ExcalidrawElementKind::Rectangle { roundness } => {
            let (rx_x, rx_y, w, h) = normalize_box(el.x, el.y, el.width, el.height);
            let corner_r = roundness
                .map(|r| round2(r.min(w.min(h) * 0.25)))
                .unwrap_or(0.0);
            let rx_attr = if corner_r > 0.0 {
                format!(" rx=\"{corner_r}\" ry=\"{corner_r}\"")
            } else {
                String::new()
            };
            out.push_str(&format!(
                "<rect class=\"excalidraw-rectangle\" data-element-id=\"{elem_id_esc}\" \
                 x=\"{rx_x}\" y=\"{rx_y}\" width=\"{w}\" height=\"{h}\"{rx_attr} \
                 fill=\"{fill}\"{fill_opacity_attr} stroke=\"{stroke}\" stroke-width=\"{sw}\"\
                 {dash_attr}{opacity_attr}{rotate_attr} />"
            ));
        }
        ExcalidrawElementKind::Ellipse => {
            let (rx_x, rx_y, w, h) = normalize_box(el.x, el.y, el.width, el.height);
            let ecx = round2(rx_x + w / 2.0);
            let ecy = round2(rx_y + h / 2.0);
            let erx = round2((w / 2.0).max(0.5));
            let ery = round2((h / 2.0).max(0.5));
            out.push_str(&format!(
                "<ellipse class=\"excalidraw-ellipse\" data-element-id=\"{elem_id_esc}\" \
                 cx=\"{ecx}\" cy=\"{ecy}\" rx=\"{erx}\" ry=\"{ery}\" \
                 fill=\"{fill}\"{fill_opacity_attr} stroke=\"{stroke}\" stroke-width=\"{sw}\"\
                 {dash_attr}{opacity_attr}{rotate_attr} />"
            ));
        }
        ExcalidrawElementKind::Diamond => {
            let (rx_x, rx_y, w, h) = normalize_box(el.x, el.y, el.width, el.height);
            let top_x = round2(rx_x + w / 2.0);
            let top_y = round2(rx_y);
            let right_x = round2(rx_x + w);
            let right_y = round2(rx_y + h / 2.0);
            let bot_x = top_x;
            let bot_y = round2(rx_y + h);
            let left_x = round2(rx_x);
            let left_y = right_y;
            out.push_str(&format!(
                "<polygon class=\"excalidraw-diamond\" data-element-id=\"{elem_id_esc}\" \
                 points=\"{top_x},{top_y} {right_x},{right_y} {bot_x},{bot_y} {left_x},{left_y}\" \
                 fill=\"{fill}\"{fill_opacity_attr} stroke=\"{stroke}\" stroke-width=\"{sw}\" \
                 stroke-linejoin=\"round\"{dash_attr}{opacity_attr}{rotate_attr} />"
            ));
        }
        ExcalidrawElementKind::Line {
            points,
            closed,
            start_arrowhead,
            end_arrowhead,
        } => {
            let pts = resolve_polyline_points(el.x, el.y, el.width, el.height, points);
            let d = build_polyline_path(&pts, *closed);
            let line_fill = if *closed { fill } else { "none" };
            let cid = color_id_slug(&stroke);
            let start_m =
                arrowhead_marker_attr("marker-start", start_arrowhead.as_deref(), uid, &cid);
            let end_m = arrowhead_marker_attr("marker-end", end_arrowhead.as_deref(), uid, &cid);
            out.push_str(&format!(
                "<path class=\"excalidraw-line\" data-element-id=\"{elem_id_esc}\" d=\"{d}\" \
                 fill=\"{line_fill}\"{fill_opacity_attr} stroke=\"{stroke}\" stroke-width=\"{sw}\" \
                 stroke-linecap=\"round\" stroke-linejoin=\"round\"\
                 {dash_attr}{start_m}{end_m}{opacity_attr}{rotate_attr} />"
            ));
        }
        ExcalidrawElementKind::Arrow {
            points,
            start_arrowhead,
            end_arrowhead,
        } => {
            let pts = resolve_polyline_points(el.x, el.y, el.width, el.height, points);
            let d = build_polyline_path(&pts, false);
            let cid = color_id_slug(&stroke);
            let start_m =
                arrowhead_marker_attr("marker-start", start_arrowhead.as_deref(), uid, &cid);
            let end_m = arrowhead_marker_attr("marker-end", end_arrowhead.as_deref(), uid, &cid);
            out.push_str(&format!(
                "<path class=\"excalidraw-arrow\" data-element-id=\"{elem_id_esc}\" d=\"{d}\" \
                 fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\" \
                 stroke-linecap=\"round\" stroke-linejoin=\"round\"\
                 {dash_attr}{start_m}{end_m}{opacity_attr}{rotate_attr} />"
            ));
        }
        ExcalidrawElementKind::Freedraw { points } => {
            let pts = resolve_polyline_points(el.x, el.y, el.width, el.height, points);
            let d = build_smooth_freedraw_path(&pts);
            if !d.is_empty() {
                out.push_str(&format!(
                    "<path class=\"excalidraw-freedraw\" data-element-id=\"{elem_id_esc}\" d=\"{d}\" \
                     fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\" \
                     stroke-linecap=\"round\" stroke-linejoin=\"round\"\
                     {opacity_attr}{rotate_attr} />"
                ));
            }
        }
        ExcalidrawElementKind::Text {
            text,
            font_size,
            font_family,
            text_align,
            vertical_align,
            line_height,
            container_id,
        } => {
            let lines: Vec<&str> = text.split('\n').collect();
            let line_step = round2(font_size * line_height);
            let total_text_h = line_step * (lines.len().max(1) as f64);

            let (box_x, box_y, box_w, box_h) = if let Some(cid) = container_id.as_deref() {
                if el.width.abs() < 1.0 && el.height.abs() < 1.0 {
                    if let Some(container) = containers.get(cid) {
                        normalize_box(container.x, container.y, container.width, container.height)
                    } else {
                        normalize_box(el.x, el.y, el.width, el.height)
                    }
                } else {
                    normalize_box(el.x, el.y, el.width, el.height)
                }
            } else {
                normalize_box(el.x, el.y, el.width, el.height)
            };

            let (anchor, anchor_x) = match text_align.as_str() {
                "center" => ("middle", round2(box_x + box_w / 2.0)),
                "right" => ("end", round2(box_x + box_w)),
                _ => ("start", round2(box_x)),
            };

            let start_y = match vertical_align.as_str() {
                "middle" => round2(box_y + (box_h - total_text_h) / 2.0 + font_size * 0.85),
                "bottom" => round2(box_y + box_h - total_text_h + font_size * 0.85),
                _ => round2(box_y + font_size * 0.85),
            };

            let font_stack = match font_family {
                3 => "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
                2 => {
                    "-apple-system, BlinkMacSystemFont, \"Segoe UI\", Helvetica, Arial, sans-serif"
                }
                _ => "\"Segoe Print\", \"Bradley Hand\", \"Comic Neue\", -apple-system, sans-serif",
            };

            out.push_str(&format!(
                "<text class=\"excalidraw-text\" data-element-id=\"{elem_id_esc}\" \
                 x=\"{anchor_x}\" y=\"{start_y}\" text-anchor=\"{anchor}\" \
                 font-family=\"{}\" font-size=\"{}\" fill=\"{stroke}\"{opacity_attr}{rotate_attr}>",
                escape_html(font_stack),
                round2(*font_size)
            ));
            for (line_idx, ln) in lines.iter().enumerate() {
                let ly = round2(start_y + (line_idx as f64) * line_step);
                out.push_str(&format!(
                    "<tspan x=\"{anchor_x}\" y=\"{ly}\">{}</tspan>",
                    escape_html(ln)
                ));
            }
            out.push_str("</text>");
        }
    }

    if safe_link.is_some() {
        out.push_str("</a>");
    }
}

fn element_bounds(
    el: &ExcalidrawElement,
    containers: &BTreeMap<&str, &ExcalidrawElement>,
) -> (f64, f64, f64, f64) {
    match &el.kind {
        ExcalidrawElementKind::Line { points, .. }
        | ExcalidrawElementKind::Arrow { points, .. }
        | ExcalidrawElementKind::Freedraw { points } => {
            let pts = resolve_polyline_points(el.x, el.y, el.width, el.height, points);
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for (px, py) in pts {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
            }
            if min_x.is_finite() {
                (
                    min_x - el.stroke_width,
                    min_y - el.stroke_width,
                    max_x + el.stroke_width,
                    max_y + el.stroke_width,
                )
            } else {
                (el.x, el.y, el.x + el.width.abs(), el.y + el.height.abs())
            }
        }
        ExcalidrawElementKind::Text {
            text,
            font_size,
            line_height,
            container_id,
            ..
        } => {
            if let Some(cid) = container_id.as_deref() {
                if el.width.abs() < 1.0 && el.height.abs() < 1.0 {
                    if let Some(c) = containers.get(cid) {
                        let (bx, by, bw, bh) = normalize_box(c.x, c.y, c.width, c.height);
                        return (bx, by, bx + bw, by + bh);
                    }
                }
            }
            let max_chars = text
                .split('\n')
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(1) as f64;
            let line_cnt = text.split('\n').count().max(1) as f64;
            let est_w = (max_chars * font_size * 0.6).max(el.width.abs());
            let est_h = (line_cnt * font_size * line_height).max(el.height.abs());
            let (bx, by, bw, bh) = normalize_box(el.x, el.y, est_w, est_h);
            (bx, by, bx + bw, by + bh)
        }
        _ => {
            let (bx, by, bw, bh) = normalize_box(el.x, el.y, el.width, el.height);
            (
                bx - el.stroke_width,
                by - el.stroke_width,
                bx + bw + el.stroke_width,
                by + bh + el.stroke_width,
            )
        }
    }
}

fn resolve_polyline_points(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    points: &[(f64, f64)],
) -> Vec<(f64, f64)> {
    if points.is_empty() {
        return vec![(x, y), (x + width, y + height)];
    }
    points.iter().map(|(dx, dy)| (x + dx, y + dy)).collect()
}

fn build_polyline_path(pts: &[(f64, f64)], closed: bool) -> String {
    let Some((first_x, first_y)) = pts.first().copied() else {
        return String::new();
    };
    let mut d = format!("M {} {}", round2(first_x), round2(first_y));
    for &(px, py) in pts.get(1..).unwrap_or(&[]) {
        d.push_str(&format!(" L {} {}", round2(px), round2(py)));
    }
    if closed {
        d.push_str(" Z");
    }
    d
}

fn build_smooth_freedraw_path(pts: &[(f64, f64)]) -> String {
    let Some((x0, y0)) = pts.first().copied() else {
        return String::new();
    };
    if pts.len() == 1 {
        let rx = round2(x0);
        let ry = round2(y0);
        return format!("M {rx} {ry} L {} {ry}", round2(x0 + 0.5));
    }
    if pts.len() == 2 {
        let (x1, y1) = pts.get(1).copied().unwrap_or((x0, y0));
        return format!(
            "M {} {} L {} {}",
            round2(x0),
            round2(y0),
            round2(x1),
            round2(y1)
        );
    }
    let mut d = format!("M {} {}", round2(x0), round2(y0));
    for idx in 1..pts.len().saturating_sub(1) {
        let (cx, cy) = pts.get(idx).copied().unwrap_or((x0, y0));
        let (nx, ny) = pts.get(idx + 1).copied().unwrap_or((cx, cy));
        let mx = round2((cx + nx) / 2.0);
        let my = round2((cy + ny) / 2.0);
        d.push_str(&format!(" Q {} {} {mx} {my}", round2(cx), round2(cy)));
    }
    if let Some((lx, ly)) = pts.last().copied() {
        d.push_str(&format!(" L {} {}", round2(lx), round2(ly)));
    }
    d
}

fn arrowhead_marker_attr(
    attr_name: &str,
    head: Option<&str>,
    uid: &str,
    color_slug: &str,
) -> String {
    match head {
        Some("arrow") => format!(" {attr_name}=\"url(#exc-{uid}-arrow-{color_slug})\""),
        Some("triangle") => format!(" {attr_name}=\"url(#exc-{uid}-triangle-{color_slug})\""),
        Some("dot") => format!(" {attr_name}=\"url(#exc-{uid}-dot-{color_slug})\""),
        Some("bar") => format!(" {attr_name}=\"url(#exc-{uid}-bar-{color_slug})\""),
        _ => String::new(),
    }
}

fn resolve_excalidraw_fill<'a>(bg: &'a str, _fill_style: &str) -> &'a str {
    if bg.eq_ignore_ascii_case("transparent") || bg.eq_ignore_ascii_case("none") || bg.is_empty() {
        "none"
    } else {
        bg
    }
}

fn parse_point_array(val: Option<&serde_json::Value>) -> Vec<(f64, f64)> {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        if let Some(coords) = pair.as_array() {
            let dx = coords
                .first()
                .and_then(|v| v.as_f64())
                .map(finite_coord)
                .unwrap_or(0.0);
            let dy = coords
                .get(1)
                .and_then(|v| v.as_f64())
                .map(finite_coord)
                .unwrap_or(0.0);
            out.push((dx, dy));
        }
    }
    out
}

fn parse_excalidraw_text_elements_section(markdown: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut in_text_section = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            let heading = rest.trim_start_matches('#').trim();
            if heading.eq_ignore_ascii_case("text elements") {
                in_text_section = true;
                continue;
            } else if in_text_section {
                break;
            }
        }
        if !in_text_section || trimmed.is_empty() || trimmed.starts_with("%%") {
            continue;
        }
        // Format: `Some label text ^elementId`
        if let Some((text_part, id_part)) = trimmed.rsplit_once('^') {
            let id = id_part.trim();
            let text = text_part.trim();
            if !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                map.insert(id.to_string(), text.to_string());
            }
        }
    }
    map
}

/// Pure safe Rust LZ-String `compressToBase64` encoder (bit-identical to pieroxy's `lz-string`
/// used by Obsidian Excalidraw's ` ```compressed-json ` blocks).
pub fn compress_excalidraw_lz_base64(input: &str) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if input.is_empty() {
        return String::new();
    }

    let units: Vec<u16> = input.encode_utf16().collect();
    let mut dict: BTreeMap<Vec<u16>, u32> = BTreeMap::new();
    let mut dict_to_create: BTreeSet<Vec<u16>> = BTreeSet::new();
    let mut enlarge_in: u32 = 2;
    let mut dict_size: u32 = 3;
    let mut num_bits: u32 = 2;

    let mut out = String::new();
    let mut data_val: u32 = 0;
    let mut data_pos: u32 = 0;

    let write_bits =
        |n_bits: u32, mut value: u32, out: &mut String, data_val: &mut u32, data_pos: &mut u32| {
            for _ in 0..n_bits {
                *data_val = (*data_val << 1) | (value & 1);
                if *data_pos == 5 {
                    *data_pos = 0;
                    if let Some(&ch) = B64.get((*data_val as usize) & 63) {
                        out.push(char::from(ch));
                    }
                    *data_val = 0;
                } else {
                    *data_pos += 1;
                }
                value >>= 1;
            }
        };

    let mut w: Vec<u16> = Vec::new();

    for &c in &units {
        let c_vec = vec![c];
        if !dict.contains_key(&c_vec) {
            dict.insert(c_vec.clone(), dict_size);
            dict_size += 1;
            dict_to_create.insert(c_vec.clone());
        }
        let mut wc = w.clone();
        wc.push(c);
        if dict.contains_key(&wc) {
            w = wc;
        } else {
            if dict_to_create.remove(&w) {
                let first = w.first().copied().unwrap_or(0);
                if first < 256 {
                    write_bits(num_bits, 0, &mut out, &mut data_val, &mut data_pos);
                    write_bits(8, u32::from(first), &mut out, &mut data_val, &mut data_pos);
                } else {
                    write_bits(num_bits, 1, &mut out, &mut data_val, &mut data_pos);
                    write_bits(16, u32::from(first), &mut out, &mut data_val, &mut data_pos);
                }
                enlarge_in = enlarge_in.saturating_sub(1);
                if enlarge_in == 0 {
                    enlarge_in = 1u32.checked_shl(num_bits).unwrap_or(u32::MAX);
                    num_bits += 1;
                }
            } else if let Some(&code) = dict.get(&w) {
                write_bits(num_bits, code, &mut out, &mut data_val, &mut data_pos);
            }
            enlarge_in = enlarge_in.saturating_sub(1);
            if enlarge_in == 0 {
                enlarge_in = 1u32.checked_shl(num_bits).unwrap_or(u32::MAX);
                num_bits += 1;
            }
            dict.insert(wc, dict_size);
            dict_size += 1;
            w = c_vec;
        }
    }

    if !w.is_empty() {
        if dict_to_create.remove(&w) {
            let first = w.first().copied().unwrap_or(0);
            if first < 256 {
                write_bits(num_bits, 0, &mut out, &mut data_val, &mut data_pos);
                write_bits(8, u32::from(first), &mut out, &mut data_val, &mut data_pos);
            } else {
                write_bits(num_bits, 1, &mut out, &mut data_val, &mut data_pos);
                write_bits(16, u32::from(first), &mut out, &mut data_val, &mut data_pos);
            }
            enlarge_in = enlarge_in.saturating_sub(1);
            if enlarge_in == 0 {
                enlarge_in = 1u32.checked_shl(num_bits).unwrap_or(u32::MAX);
                num_bits += 1;
            }
        } else if let Some(&code) = dict.get(&w) {
            write_bits(num_bits, code, &mut out, &mut data_val, &mut data_pos);
        }
        enlarge_in = enlarge_in.saturating_sub(1);
        if enlarge_in == 0 {
            num_bits += 1;
        }
    }

    // End-of-stream marker `2`
    write_bits(num_bits, 2, &mut out, &mut data_val, &mut data_pos);
    // Flush trailing bits
    loop {
        data_val <<= 1;
        if data_pos == 5 {
            if let Some(&ch) = B64.get((data_val as usize) & 63) {
                out.push(char::from(ch));
            }
            break;
        }
        data_pos += 1;
    }
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

/// Pure safe Rust LZ-String `decompressFromBase64` decoder for Obsidian Excalidraw
/// ` ```compressed-json ` blocks, strictly bounded by `max_output_bytes`.
fn decompress_lz_base64(input: &str, max_output_bytes: usize) -> Result<String, VaultError> {
    if input.is_empty() {
        return Err(VaultError::Diagram(
            "empty compressed-json Excalidraw block".to_string(),
        ));
    }
    let bytes = input.as_bytes();
    let mut vals: Vec<u32> = Vec::with_capacity(bytes.len());
    for &b in bytes {
        let v = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' => 62,
            b'/' => 63,
            b'=' => 0,
            _ => {
                return Err(VaultError::Diagram(
                    "invalid Base64 character in compressed-json Excalidraw block".to_string(),
                ));
            }
        };
        vals.push(v);
    }

    let mut data_val = vals.first().copied().unwrap_or(0);
    let mut data_pos: u32 = 32;
    let mut data_idx: usize = 1;

    let read_bits =
        |n_bits: u32, data_val: &mut u32, data_pos: &mut u32, data_idx: &mut usize| -> u32 {
            let mut bits = 0u32;
            let mut power = 1u32;
            let max_power = 1u32.checked_shl(n_bits).unwrap_or(0);
            while power != max_power {
                let resb = *data_val & *data_pos;
                *data_pos >>= 1;
                if *data_pos == 0 {
                    *data_pos = 32;
                    *data_val = vals.get(*data_idx).copied().unwrap_or(0);
                    *data_idx = data_idx.saturating_add(1);
                }
                if resb > 0 {
                    bits |= power;
                }
                power <<= 1;
            }
            bits
        };

    let mut dict: Vec<Vec<u16>> = vec![vec![0], vec![1], vec![2]];
    let mut enlarge_in: u32 = 4;
    let mut num_bits: u32 = 3;

    let first_tag = read_bits(2, &mut data_val, &mut data_pos, &mut data_idx);
    let first_code: u16 = match first_tag {
        0 => read_bits(8, &mut data_val, &mut data_pos, &mut data_idx) as u16,
        1 => read_bits(16, &mut data_val, &mut data_pos, &mut data_idx) as u16,
        2 => return Ok(String::new()),
        _ => {
            return Err(VaultError::Diagram(
                "corrupted LZ-String stream header".to_string(),
            ));
        }
    };

    let mut w = vec![first_code];
    dict.push(w.clone());
    let mut result_u16: Vec<u16> = vec![first_code];

    loop {
        if data_idx > vals.len() + 2 {
            return Err(VaultError::Diagram(
                "truncated LZ-String Excalidraw payload".to_string(),
            ));
        }
        let mut c = read_bits(num_bits, &mut data_val, &mut data_pos, &mut data_idx) as usize;
        match c {
            0 => {
                let ch = read_bits(8, &mut data_val, &mut data_pos, &mut data_idx) as u16;
                c = dict.len();
                dict.push(vec![ch]);
                enlarge_in = enlarge_in.saturating_sub(1);
            }
            1 => {
                let ch = read_bits(16, &mut data_val, &mut data_pos, &mut data_idx) as u16;
                c = dict.len();
                dict.push(vec![ch]);
                enlarge_in = enlarge_in.saturating_sub(1);
            }
            2 => break,
            _ => {}
        }

        if enlarge_in == 0 {
            enlarge_in = 1u32.checked_shl(num_bits).unwrap_or(u32::MAX);
            num_bits = num_bits.saturating_add(1);
            if num_bits > 20 {
                return Err(VaultError::Diagram(
                    "LZ-String dictionary bit-width exceeded safety limit".to_string(),
                ));
            }
        }

        let entry = if let Some(existing) = dict.get(c) {
            existing.clone()
        } else if c == dict.len() {
            let mut next = w.clone();
            if let Some(&first_w) = w.first() {
                next.push(first_w);
            }
            next
        } else {
            return Err(VaultError::Diagram(
                "corrupted LZ-String code index in Excalidraw block".to_string(),
            ));
        };

        if result_u16
            .len()
            .saturating_add(entry.len())
            .saturating_mul(2)
            > max_output_bytes
        {
            return Err(VaultError::Diagram(
                "decompressed Excalidraw payload exceeds 16 MiB safety limit".to_string(),
            ));
        }
        result_u16.extend_from_slice(&entry);

        let mut new_entry = w.clone();
        if let Some(&first_e) = entry.first() {
            new_entry.push(first_e);
        }
        dict.push(new_entry);
        enlarge_in = enlarge_in.saturating_sub(1);
        w = entry;

        if enlarge_in == 0 {
            enlarge_in = 1u32.checked_shl(num_bits).unwrap_or(u32::MAX);
            num_bits = num_bits.saturating_add(1);
            if num_bits > 20 {
                return Err(VaultError::Diagram(
                    "LZ-String dictionary bit-width exceeded safety limit".to_string(),
                ));
            }
        }
    }

    String::from_utf16(&result_u16).map_err(|_| {
        VaultError::Diagram("invalid UTF-16 sequence in decompressed Excalidraw payload".into())
    })
}

// ============================================================================
// Mermaid Flowchart (`graph TD|LR`) & `sequenceDiagram` Parser & SVG Renderer
// ============================================================================

/// Flowchart layout orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowDirection {
    Td,
    Tb,
    Lr,
    Rl,
    Bt,
}

impl FlowDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            FlowDirection::Td => "TD",
            FlowDirection::Tb => "TB",
            FlowDirection::Lr => "LR",
            FlowDirection::Rl => "RL",
            FlowDirection::Bt => "BT",
        }
    }

    fn is_horizontal(self) -> bool {
        matches!(self, FlowDirection::Lr | FlowDirection::Rl)
    }

    fn is_reversed(self) -> bool {
        matches!(self, FlowDirection::Rl | FlowDirection::Bt)
    }
}

/// Mermaid flowchart node shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowNodeShape {
    Rectangle,
    Rounded,
    Stadium,
    Circle,
    Diamond,
    Hexagon,
    Cylinder,
    Subroutine,
}

/// Mermaid flowchart edge line style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowEdgeStyle {
    Solid,
    Dotted,
    Thick,
}

/// Single node in a parsed Mermaid flowchart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: FlowNodeShape,
    pub subgraph: Option<String>,
}

/// Single directed or undirected edge in a parsed Mermaid flowchart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub style: FlowEdgeStyle,
    pub arrow_end: bool,
    pub arrow_start: bool,
}

/// Subgraph cluster inside a Mermaid flowchart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowSubgraph {
    pub id: String,
    pub title: String,
    pub nodes: Vec<String>,
}

/// Parsed Mermaid flowchart (`graph TD|TB|LR|RL|BT` or `flowchart ...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MermaidFlowchart {
    pub direction: FlowDirection,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub subgraphs: Vec<FlowSubgraph>,
}

/// Mermaid sequence diagram participant visual kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeqParticipantKind {
    Participant,
    Actor,
}

/// Participant or actor column in a Mermaid `sequenceDiagram`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeqParticipant {
    pub id: String,
    pub label: String,
    pub kind: SeqParticipantKind,
}

/// Message arrow style in a Mermaid `sequenceDiagram`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SeqArrowStyle {
    SolidArrow,
    DashedArrow,
    SolidLine,
    DashedLine,
    SolidCross,
    DashedCross,
    SolidAsync,
    DashedAsync,
}

/// Note placement relative to sequence lifelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SeqNotePosition {
    LeftOf,
    RightOf,
    Over,
}

/// Chronological event inside a Mermaid `sequenceDiagram`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SeqItem {
    Message {
        from: String,
        to: String,
        text: String,
        style: SeqArrowStyle,
        activate_target: bool,
        deactivate_source: bool,
    },
    Note {
        position: SeqNotePosition,
        participants: Vec<String>,
        text: String,
    },
    Activate {
        participant: String,
    },
    Deactivate {
        participant: String,
    },
    BlockStart {
        block_kind: String,
        label: String,
    },
    BlockDivider {
        block_kind: String,
        label: String,
    },
    BlockEnd,
}

/// Parsed Mermaid `sequenceDiagram`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MermaidSequence {
    pub title: Option<String>,
    pub autonumber: bool,
    pub participants: Vec<SeqParticipant>,
    pub items: Vec<SeqItem>,
}

/// Top-level parsed Mermaid diagram supported by the native SVG renderer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "diagram_type", rename_all = "lowercase")]
pub enum MermaidDiagram {
    Flowchart(MermaidFlowchart),
    Sequence(MermaidSequence),
}

/// Parse a Mermaid fenced-block body into a structured `MermaidDiagram` (`Flowchart` or `Sequence`).
pub fn parse_mermaid(source: &str) -> Result<MermaidDiagram, VaultError> {
    let stripped = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut non_empty_lines: Vec<&str> = Vec::new();
    for line in stripped.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        non_empty_lines.push(t);
    }

    let first = non_empty_lines
        .first()
        .copied()
        .ok_or_else(|| VaultError::Diagram("empty mermaid diagram".to_string()))?;

    let first_low = first.to_ascii_lowercase();
    if first_low == "sequencediagram" || first_low.starts_with("sequencediagram ") {
        let seq = parse_mermaid_sequence(non_empty_lines.get(1..).unwrap_or(&[]))?;
        return Ok(MermaidDiagram::Sequence(seq));
    }

    if first_low == "graph"
        || first_low.starts_with("graph ")
        || first_low == "flowchart"
        || first_low.starts_with("flowchart ")
    {
        let dir_tok = first
            .split_whitespace()
            .nth(1)
            .unwrap_or("TD")
            .trim_end_matches(';');
        let direction = match dir_tok.to_ascii_uppercase().as_str() {
            "LR" => FlowDirection::Lr,
            "RL" => FlowDirection::Rl,
            "BT" => FlowDirection::Bt,
            "TB" => FlowDirection::Tb,
            _ => FlowDirection::Td,
        };
        let fc = parse_mermaid_flowchart(direction, non_empty_lines.get(1..).unwrap_or(&[]))?;
        return Ok(MermaidDiagram::Flowchart(fc));
    }

    Err(VaultError::Diagram(format!(
        "unsupported mermaid diagram directive: '{first}'"
    )))
}

/// Parse Mermaid source and render directly to a clean, XSS-safe standalone SVG.
pub fn render_mermaid_to_svg(source: &str) -> Result<String, VaultError> {
    let diagram = parse_mermaid(source)?;
    Ok(render_mermaid_diagram_to_svg(&diagram))
}

/// Render a parsed `MermaidDiagram` into a deterministic, XSS-safe standalone SVG.
pub fn render_mermaid_diagram_to_svg(diagram: &MermaidDiagram) -> String {
    match diagram {
        MermaidDiagram::Flowchart(fc) => render_flowchart_svg(fc),
        MermaidDiagram::Sequence(seq) => render_sequence_svg(seq),
    }
}

// ----------------------------------------------------------------------------
// Mermaid Flowchart Parser
// ----------------------------------------------------------------------------

fn parse_mermaid_flowchart(
    direction: FlowDirection,
    lines: &[&str],
) -> Result<MermaidFlowchart, VaultError> {
    let mut node_order: Vec<String> = Vec::new();
    let mut node_map: BTreeMap<String, FlowNode> = BTreeMap::new();
    let mut edges: Vec<FlowEdge> = Vec::new();
    let mut subgraphs: Vec<FlowSubgraph> = Vec::new();
    let mut sg_stack: Vec<usize> = Vec::new();

    for &raw_line in lines {
        let no_comment = strip_mermaid_inline_comment(raw_line);
        for stmt_raw in split_mermaid_statements(no_comment) {
            let stmt = stmt_raw.trim();
            if stmt.is_empty() {
                continue;
            }
            let low = stmt.to_ascii_lowercase();
            // Skip styling / click directives (never emit JS handlers!)
            if low.starts_with("classdef ")
                || low.starts_with("class ")
                || low.starts_with("style ")
                || low.starts_with("linkstyle ")
                || low.starts_with("click ")
                || low.starts_with("direction ")
            {
                continue;
            }

            if low == "end" {
                sg_stack.pop();
                continue;
            }
            if low.starts_with("subgraph ") || low == "subgraph" {
                let rest = stmt.get(8..).unwrap_or("").trim();
                let (sg_id, sg_title) = parse_subgraph_header(rest, subgraphs.len());
                let idx = subgraphs.len();
                subgraphs.push(FlowSubgraph {
                    id: sg_id,
                    title: sg_title,
                    nodes: Vec::new(),
                });
                sg_stack.push(idx);
                continue;
            }

            let cur_sg_id = sg_stack
                .last()
                .and_then(|&idx| subgraphs.get(idx))
                .map(|sg| sg.id.clone());

            parse_flowchart_statement(
                stmt,
                cur_sg_id.as_deref(),
                &mut node_order,
                &mut node_map,
                &mut edges,
                &mut subgraphs,
                &sg_stack,
            );
        }
    }

    let nodes: Vec<FlowNode> = node_order
        .into_iter()
        .filter_map(|id| node_map.remove(&id))
        .collect();

    Ok(MermaidFlowchart {
        direction,
        nodes,
        edges,
        subgraphs,
    })
}

fn parse_subgraph_header(rest: &str, idx: usize) -> (String, String) {
    if rest.is_empty() {
        let id = format!("subgraph_{idx}");
        return (id.clone(), id);
    }
    if let Some(open) = rest.find('[') {
        if rest.ends_with(']') && open > 0 {
            let id = rest.get(..open).unwrap_or("").trim();
            let title = unquote_mermaid_label(
                rest.get(open + 1..rest.len().saturating_sub(1))
                    .unwrap_or("")
                    .trim(),
            );
            if !id.is_empty() {
                return (id.to_string(), title);
            }
        }
    }
    let clean = unquote_mermaid_label(rest);
    let slug = sanitize_id_slug(&clean, idx);
    (slug, clean)
}

#[derive(Debug, Clone)]
struct ParsedEdgeOp {
    style: FlowEdgeStyle,
    arrow_start: bool,
    arrow_end: bool,
    label: Option<String>,
}

fn parse_flowchart_statement(
    stmt: &str,
    cur_sg_id: Option<&str>,
    node_order: &mut Vec<String>,
    node_map: &mut BTreeMap<String, FlowNode>,
    edges: &mut Vec<FlowEdge>,
    subgraphs: &mut [FlowSubgraph],
    sg_stack: &[usize],
) {
    // Tokenize statement into alternating [NodeGroup, EdgeOp, NodeGroup, EdgeOp, ...]
    let mut node_groups: Vec<Vec<String>> = Vec::new();
    let mut ops: Vec<ParsedEdgeOp> = Vec::new();

    let mut pos = 0usize;
    let bytes = stmt.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        // Parse one or more `&`-separated node specs before the next edge operator
        let mut group_ids: Vec<String> = Vec::new();
        loop {
            while pos < bytes.len() && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            if let Some((node, next_pos)) = parse_node_spec_at(stmt, pos) {
                let nid =
                    upsert_flow_node(node, cur_sg_id, node_order, node_map, subgraphs, sg_stack);
                group_ids.push(nid);
                pos = next_pos;
            } else {
                break;
            }
            while pos < bytes.len() && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
                pos += 1;
            }
            if bytes.get(pos) == Some(&b'&') {
                pos += 1;
                continue;
            }
            break;
        }

        if group_ids.is_empty() {
            break;
        }
        node_groups.push(group_ids);

        while pos < bytes.len() && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        if let Some((op, next_pos)) = parse_edge_op_at(stmt, pos) {
            ops.push(op);
            pos = next_pos;
        } else {
            break;
        }
    }

    for (idx, op) in ops.iter().enumerate() {
        let Some(from_group) = node_groups.get(idx) else {
            break;
        };
        let Some(to_group) = node_groups.get(idx + 1) else {
            break;
        };
        for from in from_group {
            for to in to_group {
                edges.push(FlowEdge {
                    from: from.clone(),
                    to: to.clone(),
                    label: op.label.clone(),
                    style: op.style,
                    arrow_end: op.arrow_end,
                    arrow_start: op.arrow_start,
                });
            }
        }
    }
}

fn upsert_flow_node(
    parsed: (String, Option<(String, FlowNodeShape)>),
    cur_sg_id: Option<&str>,
    node_order: &mut Vec<String>,
    node_map: &mut BTreeMap<String, FlowNode>,
    subgraphs: &mut [FlowSubgraph],
    sg_stack: &[usize],
) -> String {
    let (id, explicit) = parsed;
    if let Some(existing) = node_map.get_mut(&id) {
        if let Some((lbl, shape)) = explicit {
            existing.label = lbl;
            existing.shape = shape;
        }
        if existing.subgraph.is_none() {
            if let Some(sg) = cur_sg_id {
                existing.subgraph = Some(sg.to_string());
            }
        }
    } else {
        let (label, shape) = explicit.unwrap_or_else(|| (id.clone(), FlowNodeShape::Rectangle));
        node_order.push(id.clone());
        node_map.insert(
            id.clone(),
            FlowNode {
                id: id.clone(),
                label,
                shape,
                subgraph: cur_sg_id.map(ToString::to_string),
            },
        );
    }
    if let Some(&sg_idx) = sg_stack.last() {
        if let Some(sg) = subgraphs.get_mut(sg_idx) {
            if !sg.nodes.iter().any(|n| n == &id) {
                sg.nodes.push(id.clone());
            }
        }
    }
    id
}

#[allow(clippy::type_complexity)]
fn parse_node_spec_at(
    s: &str,
    start: usize,
) -> Option<((String, Option<(String, FlowNodeShape)>), usize)> {
    let bytes = s.as_bytes();
    let mut i = start;
    // Read node identifier: ASCII alphanumeric, `_`, `-` (stop before `--`, `-.`, `==>`, `:::`)
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b.is_ascii_alphanumeric() || b == b'_' {
            i += 1;
        } else if b == b'-' {
            // Stop if this begins an edge operator (`--`, `-.`, `->`)
            let next = bytes.get(i + 1).copied().unwrap_or(0);
            if next == b'-' || next == b'.' || next == b'>' || next == b' ' {
                break;
            }
            i += 1;
        } else {
            break;
        }
    }
    if i == start {
        return None;
    }
    let id = s.get(start..i)?.to_string();

    // Check for shape delimiter right after node ID
    let rest = s.get(i..)?;
    let shape_patterns: &[(&str, &str, FlowNodeShape)] = &[
        ("([", "])", FlowNodeShape::Stadium),
        ("[[", "]]", FlowNodeShape::Subroutine),
        ("[(", ")]", FlowNodeShape::Cylinder),
        ("((", "))", FlowNodeShape::Circle),
        ("{{", "}}", FlowNodeShape::Hexagon),
        ("[", "]", FlowNodeShape::Rectangle),
        ("(", ")", FlowNodeShape::Rounded),
        ("{", "}", FlowNodeShape::Diamond),
    ];

    for &(open, close, shape) in shape_patterns {
        if rest.starts_with(open) {
            if let Some((raw_label, consumed_after_open)) =
                find_delimited_label(rest.get(open.len()..)?, close)
            {
                let clean = unquote_mermaid_label(raw_label.trim());
                let mut end_pos = i + open.len() + consumed_after_open;
                // Skip optional `:::className` suffix cleanly
                if let Some(after_cls) = skip_triple_colon_class(s, end_pos) {
                    end_pos = after_cls;
                }
                return Some(((id, Some((clean, shape))), end_pos));
            }
        }
    }

    let mut end_pos = i;
    if let Some(after_cls) = skip_triple_colon_class(s, end_pos) {
        end_pos = after_cls;
    }
    Some(((id, None), end_pos))
}

fn skip_triple_colon_class(s: &str, pos: usize) -> Option<usize> {
    let rest = s.get(pos..)?;
    if !rest.starts_with(":::") {
        return None;
    }
    let mut end = pos + 3;
    let bytes = s.as_bytes();
    while end < bytes.len() {
        let b = bytes.get(end).copied().unwrap_or(0);
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') {
            end += 1;
        } else {
            break;
        }
    }
    Some(end)
}

fn find_delimited_label<'a>(s: &'a str, close: &str) -> Option<(&'a str, usize)> {
    let bytes = s.as_bytes();
    let close_bytes = close.as_bytes();
    let mut in_quotes = false;
    let mut i = 0usize;
    while i + close_bytes.len() <= bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && bytes.get(i..i + close_bytes.len()) == Some(close_bytes) {
            return Some((s.get(..i)?, i + close_bytes.len()));
        }
        i += 1;
    }
    None
}

fn parse_edge_op_at(s: &str, start: usize) -> Option<(ParsedEdgeOp, usize)> {
    let rest = s.get(start..)?;

    // 1. Inline-text forms: `-- text -->`, `-- text ---`, `-. text .->`, `== text ==>`
    if let Some(after) = rest.strip_prefix("-. ") {
        if let Some(end_idx) = after.find(" .->") {
            let lbl = unquote_mermaid_label(after.get(..end_idx)?.trim());
            return Some((
                ParsedEdgeOp {
                    style: FlowEdgeStyle::Dotted,
                    arrow_start: false,
                    arrow_end: true,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                start + 3 + end_idx + 4,
            ));
        }
    }
    if let Some(after) = rest.strip_prefix("== ") {
        if let Some(end_idx) = after.find(" ==>") {
            let lbl = unquote_mermaid_label(after.get(..end_idx)?.trim());
            return Some((
                ParsedEdgeOp {
                    style: FlowEdgeStyle::Thick,
                    arrow_start: false,
                    arrow_end: true,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                start + 3 + end_idx + 4,
            ));
        }
    }
    if let Some(after) = rest.strip_prefix("-- ") {
        if let Some(end_idx) = after.find(" -->") {
            let lbl = unquote_mermaid_label(after.get(..end_idx)?.trim());
            return Some((
                ParsedEdgeOp {
                    style: FlowEdgeStyle::Solid,
                    arrow_start: false,
                    arrow_end: true,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                start + 3 + end_idx + 4,
            ));
        }
        if let Some(end_idx) = after.find(" ---") {
            let lbl = unquote_mermaid_label(after.get(..end_idx)?.trim());
            return Some((
                ParsedEdgeOp {
                    style: FlowEdgeStyle::Solid,
                    arrow_start: false,
                    arrow_end: false,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                start + 3 + end_idx + 4,
            ));
        }
    }

    // 2. Direct arrow operators (longest match first)
    let ops: &[(&str, FlowEdgeStyle, bool, bool)] = &[
        ("<-->", FlowEdgeStyle::Solid, true, true),
        ("<==>", FlowEdgeStyle::Thick, true, true),
        ("-.->", FlowEdgeStyle::Dotted, false, true),
        ("-..->", FlowEdgeStyle::Dotted, false, true),
        ("===>", FlowEdgeStyle::Thick, false, true),
        ("--->", FlowEdgeStyle::Solid, false, true),
        ("==>", FlowEdgeStyle::Thick, false, true),
        ("-->", FlowEdgeStyle::Solid, false, true),
        ("===", FlowEdgeStyle::Thick, false, false),
        ("---", FlowEdgeStyle::Solid, false, false),
        ("-.-", FlowEdgeStyle::Dotted, false, false),
        ("->", FlowEdgeStyle::Solid, false, true),
    ];

    for &(tok, style, arrow_start, arrow_end) in ops {
        if rest.starts_with(tok) {
            let mut next = start + tok.len();
            // Check optional `|label|` immediately after operator
            let after_op = s.get(next..).unwrap_or("");
            let ws_len = after_op.len() - after_op.trim_start().len();
            let trimmed_after = after_op.trim_start();
            let mut label = None;
            if let Some(pipe_rest) = trimmed_after.strip_prefix('|') {
                if let Some(close_pipe) = pipe_rest.find('|') {
                    let raw = unquote_mermaid_label(pipe_rest.get(..close_pipe)?.trim());
                    if !raw.is_empty() {
                        label = Some(raw);
                    }
                    next += ws_len + 1 + close_pipe + 1;
                }
            }
            return Some((
                ParsedEdgeOp {
                    style,
                    arrow_start,
                    arrow_end,
                    label,
                },
                next,
            ));
        }
    }
    None
}

// ----------------------------------------------------------------------------
// Mermaid Flowchart Deterministic Layered Layout & SVG Renderer
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct BoxRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl BoxRect {
    fn cx(self) -> f64 {
        self.x + self.w / 2.0
    }
    fn cy(self) -> f64 {
        self.y + self.h / 2.0
    }
}

fn render_flowchart_svg(fc: &MermaidFlowchart) -> String {
    if fc.nodes.is_empty() {
        return concat!(
            "<svg class=\"obsidian-mermaid-svg obsidian-mermaid-flowchart\" ",
            "xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 300 100\" width=\"300\" height=\"100\" ",
            "role=\"img\" aria-label=\"Empty Mermaid flowchart\">",
            "<rect x=\"4\" y=\"4\" width=\"292\" height=\"92\" rx=\"8\" fill=\"#f8fafc\" ",
            "stroke=\"#cbd5e1\" stroke-dasharray=\"6 4\" />",
            "<text x=\"150\" y=\"54\" text-anchor=\"middle\" font-family=\"sans-serif\" ",
            "font-size=\"13\" fill=\"#64748b\">Empty flowchart</text></svg>"
        )
        .to_string();
    }

    let n = fc.nodes.len();
    let mut id_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, node) in fc.nodes.iter().enumerate() {
        id_to_idx.insert(node.id.as_str(), i);
    }

    // Build adjacency list & identify cycle back-edges via deterministic DFS
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in &fc.edges {
        if let (Some(&u), Some(&v)) = (id_to_idx.get(e.from.as_str()), id_to_idx.get(e.to.as_str()))
        {
            if let Some(list) = adj.get_mut(u) {
                list.push(v);
            }
        }
    }

    let mut color = vec![0u8; n]; // 0 = white, 1 = gray, 2 = black
    let mut back_edges: BTreeSet<(usize, usize)> = BTreeSet::new();
    for start in 0..n {
        if color.get(start).copied().unwrap_or(0) != 0 {
            continue;
        }
        // Iterative DFS stack: (node, next_child_idx)
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        if let Some(c) = color.get_mut(start) {
            *c = 1;
        }
        while let Some((u, child_i)) = stack.pop() {
            let neighbors = adj.get(u).map(Vec::as_slice).unwrap_or(&[]);
            if child_i < neighbors.len() {
                stack.push((u, child_i + 1));
                let v = neighbors.get(child_i).copied().unwrap_or(u);
                let vc = color.get(v).copied().unwrap_or(2);
                if vc == 1 {
                    back_edges.insert((u, v));
                } else if vc == 0 {
                    if let Some(c) = color.get_mut(v) {
                        *c = 1;
                    }
                    stack.push((v, 0));
                }
            } else if let Some(c) = color.get_mut(u) {
                *c = 2;
            }
        }
    }

    // Assign topological layers on DAG edges (back-edges ignored during layering)
    let mut layer = vec![0usize; n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in &fc.edges {
        if let (Some(&u), Some(&v)) = (id_to_idx.get(e.from.as_str()), id_to_idx.get(e.to.as_str()))
        {
            if u != v && !back_edges.contains(&(u, v)) {
                if let Some(p) = preds.get_mut(v) {
                    p.push(u);
                }
            }
        }
    }
    for _ in 0..n {
        let mut changed = false;
        for v in 0..n {
            let mut max_p = 0usize;
            for &u in preds.get(v).map(Vec::as_slice).unwrap_or(&[]) {
                let lu = layer.get(u).copied().unwrap_or(0);
                max_p = max_p.max(lu + 1);
            }
            if let Some(lv) = layer.get_mut(v) {
                if max_p > *lv {
                    *lv = max_p;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (idx, &lv) in layer.iter().enumerate() {
        if let Some(bucket) = layers.get_mut(lv) {
            bucket.push(idx);
        }
    }

    // Barycenter ordering pass within each layer (ties broken by authored index)
    let mut order_in_layer: Vec<f64> = vec![0.0; n];
    for lv in 0..layers.len() {
        if lv > 0 {
            if let Some(bucket) = layers.get_mut(lv) {
                bucket.sort_by(|&a, &b| {
                    let ba = barycenter(a, &preds, &order_in_layer);
                    let bb = barycenter(b, &preds, &order_in_layer);
                    ba.total_cmp(&bb).then_with(|| a.cmp(&b))
                });
            }
        }
        if let Some(bucket) = layers.get(lv) {
            for (pos, &node_i) in bucket.iter().enumerate() {
                if let Some(slot) = order_in_layer.get_mut(node_i) {
                    *slot = pos as f64;
                }
            }
        }
    }

    // Compute per-node box dimensions
    let mut sizes: Vec<(f64, f64)> = Vec::with_capacity(n);
    for node in &fc.nodes {
        let lines = split_mermaid_label_lines(&node.label);
        let max_len = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        let line_cnt = lines.len().max(1);
        let mut w = ((max_len as f64) * 8.2 + 34.0).clamp(84.0, 260.0);
        let mut h = ((line_cnt as f64) * 18.0 + 24.0).clamp(42.0, 160.0);
        match node.shape {
            FlowNodeShape::Diamond => {
                w = (w * 1.25).clamp(96.0, 270.0);
                h = (h * 1.35).clamp(58.0, 170.0);
            }
            FlowNodeShape::Circle => {
                let diam = w.max(h).clamp(56.0, 140.0);
                w = diam;
                h = diam;
            }
            FlowNodeShape::Cylinder => {
                h += 12.0;
            }
            FlowNodeShape::Hexagon => {
                w += 18.0;
            }
            _ => {}
        }
        sizes.push((round2(w), round2(h)));
    }

    // Assign coordinates based on orientation (TD/TB, BT, LR, RL)
    let horiz = fc.direction.is_horizontal();
    let rev = fc.direction.is_reversed();
    let layer_gap = if horiz { 76.0 } else { 64.0 };
    let sibling_gap = 36.0;

    let mut rects: Vec<BoxRect> = vec![
        BoxRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 44.0,
        };
        n
    ];

    let layer_order: Vec<usize> = if rev {
        (0..layers.len()).rev().collect()
    } else {
        (0..layers.len()).collect()
    };

    // Precompute cross-axis extent of each layer so layers center symmetrically
    let mut layer_cross_extents: Vec<f64> = Vec::with_capacity(layer_order.len());
    let mut layer_main_extents: Vec<f64> = Vec::with_capacity(layer_order.len());
    for &lv in &layer_order {
        let bucket = layers.get(lv).map(Vec::as_slice).unwrap_or(&[]);
        let mut cross_sum = 0.0;
        let mut main_max = 0.0f64;
        for (i, &ni) in bucket.iter().enumerate() {
            let (w, h) = sizes.get(ni).copied().unwrap_or((100.0, 44.0));
            if i > 0 {
                cross_sum += sibling_gap;
            }
            if horiz {
                cross_sum += h;
                main_max = main_max.max(w);
            } else {
                cross_sum += w;
                main_max = main_max.max(h);
            }
        }
        layer_cross_extents.push(cross_sum);
        layer_main_extents.push(main_max);
    }

    let max_cross = layer_cross_extents.iter().copied().fold(0.0f64, f64::max);
    let mut main_cursor = 40.0;
    for (step, &lv) in layer_order.iter().enumerate() {
        let bucket = layers.get(lv).map(Vec::as_slice).unwrap_or(&[]);
        let cross_total = layer_cross_extents.get(step).copied().unwrap_or(0.0);
        let main_size = layer_main_extents.get(step).copied().unwrap_or(44.0);
        let mut cross_cursor = 40.0 + (max_cross - cross_total) / 2.0;

        for &ni in bucket {
            let (w, h) = sizes.get(ni).copied().unwrap_or((100.0, 44.0));
            let (x, y) = if horiz {
                let nx = main_cursor + (main_size - w) / 2.0;
                let ny = cross_cursor;
                cross_cursor += h + sibling_gap;
                (round2(nx), round2(ny))
            } else {
                let nx = cross_cursor;
                let ny = main_cursor + (main_size - h) / 2.0;
                cross_cursor += w + sibling_gap;
                (round2(nx), round2(ny))
            };
            if let Some(slot) = rects.get_mut(ni) {
                *slot = BoxRect { x, y, w, h };
            }
        }
        main_cursor += main_size + layer_gap;
    }

    // Compute overall bounds including subgraph frames & back-edge arcs
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in &rects {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.x + r.w);
        max_y = max_y.max(r.y + r.h);
    }
    let extra_pad = if !fc.subgraphs.is_empty() || !back_edges.is_empty() {
        56.0
    } else {
        32.0
    };
    let vb_x = round2(min_x - extra_pad);
    let vb_y = round2(min_y - extra_pad);
    let vb_w = round2((max_x - min_x + extra_pad * 2.0).max(180.0));
    let vb_h = round2((max_y - min_y + extra_pad * 2.0).max(110.0));

    let hash_seed = format!(
        "fc:{}:{}:{}:{}",
        fc.direction.as_str(),
        fc.nodes.len(),
        fc.edges.len(),
        fc.nodes.first().map(|nd| nd.id.as_str()).unwrap_or("")
    );
    let uid = short_hash(&hash_seed);

    let mut out = String::with_capacity(n * 280 + fc.edges.len() * 220 + 640);
    out.push_str(&format!(
        "<svg class=\"obsidian-mermaid-svg obsidian-mermaid-flowchart\" \
         xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb_x} {vb_y} {vb_w} {vb_h}\" \
         width=\"{vb_w}\" height=\"{vb_h}\" preserveAspectRatio=\"xMidYMid meet\" \
         role=\"img\" aria-label=\"Mermaid flowchart ({})\" data-diagram=\"mermaid\" \
         data-mermaid-kind=\"flowchart\" data-direction=\"{}\">",
        fc.direction.as_str(),
        fc.direction.as_str()
    ));
    out.push_str(&format!(
        "<defs>\
         <marker id=\"mmd-{uid}-arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" \
         markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\">\
         <path d=\"M 0 1 L 10 5 L 0 9 z\" fill=\"#475569\" /></marker>\
         </defs>"
    ));
    out.push_str(&format!(
        "<rect x=\"{vb_x}\" y=\"{vb_y}\" width=\"{vb_w}\" height=\"{vb_h}\" fill=\"#ffffff\" />"
    ));

    // Layer 1: Subgraphs
    if !fc.subgraphs.is_empty() {
        out.push_str("<g class=\"mermaid-subgraphs\">");
        for sg in &fc.subgraphs {
            let mut sx0 = f64::INFINITY;
            let mut sy0 = f64::INFINITY;
            let mut sx1 = f64::NEG_INFINITY;
            let mut sy1 = f64::NEG_INFINITY;
            for nid in &sg.nodes {
                if let Some(&idx) = id_to_idx.get(nid.as_str()) {
                    if let Some(r) = rects.get(idx) {
                        sx0 = sx0.min(r.x);
                        sy0 = sy0.min(r.y);
                        sx1 = sx1.max(r.x + r.w);
                        sy1 = sy1.max(r.y + r.h);
                    }
                }
            }
            if sx0.is_finite() {
                let gx = round2(sx0 - 18.0);
                let gy = round2(sy0 - 30.0);
                let gw = round2(sx1 - sx0 + 36.0);
                let gh = round2(sy1 - sy0 + 48.0);
                out.push_str(&format!(
                    "<g class=\"mermaid-subgraph\" data-subgraph-id=\"{}\">\
                     <rect x=\"{gx}\" y=\"{gy}\" width=\"{gw}\" height=\"{gh}\" rx=\"8\" \
                     fill=\"#f8fafc\" stroke=\"#94a3b8\" stroke-width=\"1.25\" stroke-dasharray=\"6 4\" />\
                     <text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"12\" \
                     font-weight=\"700\" fill=\"#334155\">{}</text></g>",
                    escape_html(&sg.id),
                    round2(gx + 10.0),
                    round2(gy + 18.0),
                    escape_html(&sg.title)
                ));
            }
        }
        out.push_str("</g>");
    }

    // Layer 2: Edges
    out.push_str("<g class=\"mermaid-edges\">");
    for edge in &fc.edges {
        let (Some(&u), Some(&v)) = (
            id_to_idx.get(edge.from.as_str()),
            id_to_idx.get(edge.to.as_str()),
        ) else {
            continue;
        };
        let (Some(ru), Some(rv)) = (rects.get(u).copied(), rects.get(v).copied()) else {
            continue;
        };
        let (stroke_w, dash) = match edge.style {
            FlowEdgeStyle::Solid => ("1.75", ""),
            FlowEdgeStyle::Dotted => ("1.6", " stroke-dasharray=\"5 4\""),
            FlowEdgeStyle::Thick => ("3", ""),
        };
        let end_m = if edge.arrow_end {
            format!(" marker-end=\"url(#mmd-{uid}-arrow)\"")
        } else {
            String::new()
        };
        let start_m = if edge.arrow_start {
            format!(" marker-start=\"url(#mmd-{uid}-arrow)\"")
        } else {
            String::new()
        };

        let (path_d, lx, ly) = if u == v {
            // Self-loop on right side of node
            let sx = round2(ru.x + ru.w);
            let sy1 = round2(ru.y + ru.h * 0.3);
            let sy2 = round2(ru.y + ru.h * 0.7);
            let ox = round2(sx + 38.0);
            (
                format!("M {sx} {sy1} C {ox} {sy1}, {ox} {sy2}, {sx} {sy2}"),
                round2(sx + 34.0),
                round2(ru.cy()),
            )
        } else if back_edges.contains(&(u, v)) {
            // Curved back-edge routing around the outer edge
            if horiz {
                let x1 = round2(ru.cx());
                let y1 = round2(ru.y);
                let x2 = round2(rv.cx());
                let y2 = round2(rv.y);
                let arc_y = round2(y1.min(y2) - 42.0);
                (
                    format!("M {x1} {y1} C {x1} {arc_y}, {x2} {arc_y}, {x2} {y2}"),
                    round2((x1 + x2) / 2.0),
                    round2(arc_y + 10.0),
                )
            } else {
                let x1 = round2(ru.x + ru.w);
                let y1 = round2(ru.cy());
                let x2 = round2(rv.x + rv.w);
                let y2 = round2(rv.cy());
                let arc_x = round2(x1.max(x2) + 42.0);
                (
                    format!("M {x1} {y1} C {arc_x} {y1}, {arc_x} {y2}, {x2} {y2}"),
                    round2(arc_x - 6.0),
                    round2((y1 + y2) / 2.0),
                )
            }
        } else if horiz {
            let (x1, x2) = if ru.cx() <= rv.cx() {
                (round2(ru.x + ru.w), round2(rv.x))
            } else {
                (round2(ru.x), round2(rv.x + rv.w))
            };
            let y1 = round2(ru.cy());
            let y2 = round2(rv.cy());
            let mid_x = round2((x1 + x2) / 2.0);
            (
                format!("M {x1} {y1} C {mid_x} {y1}, {mid_x} {y2}, {x2} {y2}"),
                mid_x,
                round2((y1 + y2) / 2.0),
            )
        } else {
            let x1 = round2(ru.cx());
            let x2 = round2(rv.cx());
            let (y1, y2) = if ru.cy() <= rv.cy() {
                (round2(ru.y + ru.h), round2(rv.y))
            } else {
                (round2(ru.y), round2(rv.y + rv.h))
            };
            let mid_y = round2((y1 + y2) / 2.0);
            (
                format!("M {x1} {y1} C {x1} {mid_y}, {x2} {mid_y}, {x2} {y2}"),
                round2((x1 + x2) / 2.0),
                mid_y,
            )
        };

        out.push_str(&format!(
            "<g class=\"mermaid-edge\" data-from=\"{}\" data-to=\"{}\">\
             <path d=\"{path_d}\" fill=\"none\" stroke=\"#475569\" stroke-width=\"{stroke_w}\"\
             {dash}{start_m}{end_m} />",
            escape_html(&edge.from),
            escape_html(&edge.to)
        ));
        if let Some(lbl) = edge.label.as_deref().filter(|s| !s.is_empty()) {
            let pill_w = round2(((lbl.chars().count() as f64) * 6.8 + 14.0).clamp(30.0, 200.0));
            let px = round2(lx - pill_w / 2.0);
            let py = round2(ly - 10.0);
            out.push_str(&format!(
                "<rect x=\"{px}\" y=\"{py}\" width=\"{pill_w}\" height=\"20\" rx=\"4\" \
                 fill=\"#ffffff\" stroke=\"#cbd5e1\" stroke-width=\"1\" />\
                 <text x=\"{lx}\" y=\"{}\" text-anchor=\"middle\" font-family=\"sans-serif\" \
                 font-size=\"11\" fill=\"#334155\">{}</text>",
                round2(ly + 4.0),
                escape_html(lbl)
            ));
        }
        out.push_str("</g>");
    }
    out.push_str("</g>");

    // Layer 3: Nodes
    out.push_str("<g class=\"mermaid-nodes\">");
    for (i, node) in fc.nodes.iter().enumerate() {
        let Some(r) = rects.get(i).copied() else {
            continue;
        };
        let nid_esc = escape_html(&node.id);
        out.push_str(&format!(
            "<g class=\"mermaid-node\" data-node-id=\"{nid_esc}\">"
        ));
        match node.shape {
            FlowNodeShape::Rectangle => {
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"4\" \
                     fill=\"#eff6ff\" stroke=\"#2563eb\" stroke-width=\"1.6\" />",
                    r.x, r.y, r.w, r.h
                ));
            }
            FlowNodeShape::Rounded => {
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"14\" \
                     fill=\"#eff6ff\" stroke=\"#2563eb\" stroke-width=\"1.6\" />",
                    r.x, r.y, r.w, r.h
                ));
            }
            FlowNodeShape::Stadium => {
                let rad = round2(r.h / 2.0);
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{rad}\" ry=\"{rad}\" \
                     fill=\"#ecfdf5\" stroke=\"#059669\" stroke-width=\"1.6\" />",
                    r.x, r.y, r.w, r.h
                ));
            }
            FlowNodeShape::Circle => {
                let rad = round2(r.w.min(r.h) / 2.0);
                out.push_str(&format!(
                    "<circle cx=\"{}\" cy=\"{}\" r=\"{rad}\" fill=\"#f5f3ff\" \
                     stroke=\"#7c3aed\" stroke-width=\"1.6\" />",
                    round2(r.cx()),
                    round2(r.cy())
                ));
            }
            FlowNodeShape::Diamond => {
                let cx = round2(r.cx());
                let cy = round2(r.cy());
                out.push_str(&format!(
                    "<polygon points=\"{cx},{} {},{cy} {cx},{} {},{cy}\" \
                     fill=\"#fffbeb\" stroke=\"#d97706\" stroke-width=\"1.6\" stroke-linejoin=\"round\" />",
                    r.y,
                    round2(r.x + r.w),
                    round2(r.y + r.h),
                    r.x
                ));
            }
            FlowNodeShape::Hexagon => {
                let inset = 12.0;
                let cy = round2(r.cy());
                out.push_str(&format!(
                    "<polygon points=\"{},{} {},{} {},{cy} {},{} {},{} {},{cy}\" \
                     fill=\"#f0f9ff\" stroke=\"#0284c7\" stroke-width=\"1.6\" stroke-linejoin=\"round\" />",
                    round2(r.x + inset),
                    r.y,
                    round2(r.x + r.w - inset),
                    r.y,
                    round2(r.x + r.w),
                    round2(r.x + r.w - inset),
                    round2(r.y + r.h),
                    round2(r.x + inset),
                    round2(r.y + r.h),
                    r.x
                ));
            }
            FlowNodeShape::Cylinder => {
                let rx = round2(r.w / 2.0);
                let ry = 7.0;
                let cx = round2(r.cx());
                let top_y = round2(r.y + ry);
                let bot_y = round2(r.y + r.h - ry);
                out.push_str(&format!(
                    "<path d=\"M {} {top_y} L {} {bot_y} A {rx} {ry} 0 0 0 {} {bot_y} \
                     L {} {top_y}\" fill=\"#f8fafc\" stroke=\"#334155\" stroke-width=\"1.6\" />\
                     <ellipse cx=\"{cx}\" cy=\"{top_y}\" rx=\"{rx}\" ry=\"{ry}\" \
                     fill=\"#e2e8f0\" stroke=\"#334155\" stroke-width=\"1.6\" />",
                    r.x,
                    r.x,
                    round2(r.x + r.w),
                    round2(r.x + r.w)
                ));
            }
            FlowNodeShape::Subroutine => {
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"3\" \
                     fill=\"#eff6ff\" stroke=\"#2563eb\" stroke-width=\"1.6\" />\
                     <line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#2563eb\" stroke-width=\"1.4\" />\
                     <line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#2563eb\" stroke-width=\"1.4\" />",
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    round2(r.x + 8.0),
                    r.y,
                    round2(r.x + 8.0),
                    round2(r.y + r.h),
                    round2(r.x + r.w - 8.0),
                    r.y,
                    round2(r.x + r.w - 8.0),
                    round2(r.y + r.h)
                ));
            }
        }

        // Render centered single/multi-line label
        let lines = split_mermaid_label_lines(&node.label);
        let line_step = 16.0;
        let total_h = line_step * (lines.len().max(1) as f64);
        let cx = round2(r.cx());
        let first_y = round2(r.cy() - total_h / 2.0 + 12.0);
        out.push_str(&format!(
            "<text x=\"{cx}\" y=\"{first_y}\" text-anchor=\"middle\" \
             font-family=\"-apple-system, BlinkMacSystemFont, sans-serif\" font-size=\"13\" \
             font-weight=\"500\" fill=\"#0f172a\">"
        ));
        for (li, line) in lines.iter().enumerate() {
            let ly = round2(first_y + (li as f64) * line_step);
            out.push_str(&format!(
                "<tspan x=\"{cx}\" y=\"{ly}\">{}</tspan>",
                escape_html(line)
            ));
        }
        out.push_str("</text></g>");
    }
    out.push_str("</g></svg>");
    out
}

fn barycenter(node: usize, preds: &[Vec<usize>], order: &[f64]) -> f64 {
    let ps = preds.get(node).map(Vec::as_slice).unwrap_or(&[]);
    if ps.is_empty() {
        return node as f64;
    }
    let sum: f64 = ps
        .iter()
        .map(|&p| order.get(p).copied().unwrap_or(0.0))
        .sum();
    sum / (ps.len() as f64)
}

// ----------------------------------------------------------------------------
// Mermaid Sequence Diagram Parser & SVG Renderer
// ----------------------------------------------------------------------------

fn parse_mermaid_sequence(lines: &[&str]) -> Result<MermaidSequence, VaultError> {
    let mut title: Option<String> = None;
    let mut autonumber = false;
    let mut participants: Vec<SeqParticipant> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut items: Vec<SeqItem> = Vec::new();

    for &raw_line in lines {
        let line = strip_mermaid_inline_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low == "autonumber" {
            autonumber = true;
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "title ") {
            title = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "participant ") {
            let (id, label) = parse_participant_decl(rest);
            if !id.is_empty() && seen_ids.insert(id.clone()) {
                participants.push(SeqParticipant {
                    id,
                    label,
                    kind: SeqParticipantKind::Participant,
                });
            }
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "actor ") {
            let (id, label) = parse_participant_decl(rest);
            if !id.is_empty() && seen_ids.insert(id.clone()) {
                participants.push(SeqParticipant {
                    id,
                    label,
                    kind: SeqParticipantKind::Actor,
                });
            }
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "activate ") {
            let id = rest.trim().to_string();
            if !id.is_empty() {
                ensure_seq_participant(&id, &mut participants, &mut seen_ids);
                items.push(SeqItem::Activate { participant: id });
            }
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "deactivate ") {
            let id = rest.trim().to_string();
            if !id.is_empty() {
                ensure_seq_participant(&id, &mut participants, &mut seen_ids);
                items.push(SeqItem::Deactivate { participant: id });
            }
            continue;
        }
        if let Some(note_item) = parse_seq_note(line) {
            if let SeqItem::Note {
                participants: ref note_ps,
                ..
            } = note_item
            {
                for p in note_ps {
                    ensure_seq_participant(p, &mut participants, &mut seen_ids);
                }
            }
            items.push(note_item);
            continue;
        }
        if low == "end" {
            items.push(SeqItem::BlockEnd);
            continue;
        }
        if let Some((bkind, blabel)) = parse_seq_block_start(line) {
            items.push(SeqItem::BlockStart {
                block_kind: bkind,
                label: blabel,
            });
            continue;
        }
        if let Some((bkind, blabel)) = parse_seq_block_divider(line) {
            items.push(SeqItem::BlockDivider {
                block_kind: bkind,
                label: blabel,
            });
            continue;
        }

        if let Some(msg) = parse_seq_message(line) {
            if let SeqItem::Message {
                ref from, ref to, ..
            } = msg
            {
                ensure_seq_participant(from, &mut participants, &mut seen_ids);
                ensure_seq_participant(to, &mut participants, &mut seen_ids);
            }
            items.push(msg);
        }
    }

    Ok(MermaidSequence {
        title,
        autonumber,
        participants,
        items,
    })
}

fn ensure_seq_participant(
    id: &str,
    participants: &mut Vec<SeqParticipant>,
    seen: &mut BTreeSet<String>,
) {
    if !id.is_empty() && seen.insert(id.to_string()) {
        participants.push(SeqParticipant {
            id: id.to_string(),
            label: id.to_string(),
            kind: SeqParticipantKind::Participant,
        });
    }
}

fn parse_participant_decl(rest: &str) -> (String, String) {
    let trimmed = rest.trim();
    if let Some(pos) = find_ci(trimmed, " as ") {
        let id = trimmed.get(..pos).unwrap_or("").trim();
        let label = trimmed.get(pos + 4..).unwrap_or("").trim();
        let final_label = if label.is_empty() { id } else { label };
        (id.to_string(), unquote_mermaid_label(final_label))
    } else {
        let clean = unquote_mermaid_label(trimmed);
        (clean.clone(), clean)
    }
}

fn parse_seq_note(line: &str) -> Option<SeqItem> {
    let rest = strip_prefix_ci(line, "note ")?;
    let (header, text_raw) = rest.split_once(':')?;
    let header = header.trim();
    let text = text_raw.trim().to_string();

    let (position, target_str) = if let Some(p) = strip_prefix_ci(header, "left of ") {
        (SeqNotePosition::LeftOf, p)
    } else if let Some(p) = strip_prefix_ci(header, "right of ") {
        (SeqNotePosition::RightOf, p)
    } else {
        let p = strip_prefix_ci(header, "over ")?;
        (SeqNotePosition::Over, p)
    };

    let participants: Vec<String> = target_str
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if participants.is_empty() {
        return None;
    }
    Some(SeqItem::Note {
        position,
        participants,
        text,
    })
}

fn parse_seq_block_start(line: &str) -> Option<(String, String)> {
    for kw in ["loop", "alt", "opt", "par", "critical", "rect"] {
        if let Some(rest) = strip_prefix_ci(line, &format!("{kw} ")) {
            return Some((kw.to_string(), rest.trim().to_string()));
        }
        if line.eq_ignore_ascii_case(kw) {
            return Some((kw.to_string(), String::new()));
        }
    }
    None
}

fn parse_seq_block_divider(line: &str) -> Option<(String, String)> {
    for kw in ["else", "and", "option"] {
        if let Some(rest) = strip_prefix_ci(line, &format!("{kw} ")) {
            return Some((kw.to_string(), rest.trim().to_string()));
        }
        if line.eq_ignore_ascii_case(kw) {
            return Some((kw.to_string(), String::new()));
        }
    }
    None
}

fn parse_seq_message(line: &str) -> Option<SeqItem> {
    let (lhs, text_raw) = line.split_once(':')?;
    let text = text_raw.trim().to_string();
    let lhs = lhs.trim();

    // Longest operators first
    let arrows: &[(&str, SeqArrowStyle)] = &[
        ("-->>", SeqArrowStyle::DashedArrow),
        ("->>", SeqArrowStyle::SolidArrow),
        ("--x", SeqArrowStyle::DashedCross),
        ("-x", SeqArrowStyle::SolidCross),
        ("--)", SeqArrowStyle::DashedAsync),
        ("-)", SeqArrowStyle::SolidAsync),
        ("-->", SeqArrowStyle::DashedLine),
        ("->", SeqArrowStyle::SolidLine),
    ];

    for &(op, style) in arrows {
        if let Some(pos) = lhs.find(op) {
            let from = lhs.get(..pos)?.trim();
            let mut to_raw = lhs.get(pos + op.len()..)?.trim();
            let mut activate_target = false;
            let mut deactivate_source = false;
            if let Some(stripped) = to_raw.strip_prefix('+') {
                activate_target = true;
                to_raw = stripped.trim();
            } else if let Some(stripped) = to_raw.strip_prefix('-') {
                deactivate_source = true;
                to_raw = stripped.trim();
            }
            if !from.is_empty() && !to_raw.is_empty() {
                return Some(SeqItem::Message {
                    from: from.to_string(),
                    to: to_raw.to_string(),
                    text,
                    style,
                    activate_target,
                    deactivate_source,
                });
            }
        }
    }
    None
}

fn render_sequence_svg(seq: &MermaidSequence) -> String {
    if seq.participants.is_empty() {
        return concat!(
            "<svg class=\"obsidian-mermaid-svg obsidian-mermaid-sequence\" ",
            "xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 320 100\" width=\"320\" height=\"100\" ",
            "role=\"img\" aria-label=\"Empty Mermaid sequence diagram\">",
            "<rect x=\"4\" y=\"4\" width=\"312\" height=\"92\" rx=\"8\" fill=\"#f8fafc\" ",
            "stroke=\"#cbd5e1\" stroke-dasharray=\"6 4\" />",
            "<text x=\"160\" y=\"54\" text-anchor=\"middle\" font-family=\"sans-serif\" ",
            "font-size=\"13\" fill=\"#64748b\">Empty sequence diagram</text></svg>"
        )
        .to_string();
    }

    let p_count = seq.participants.len();
    let mut id_to_col: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, p) in seq.participants.iter().enumerate() {
        id_to_col.insert(p.id.as_str(), i);
    }

    // Compute per-participant box widths and column x centers
    let box_widths: Vec<f64> = seq
        .participants
        .iter()
        .map(|p| ((p.label.chars().count() as f64) * 8.2 + 30.0).clamp(96.0, 220.0))
        .collect();
    let mut col_gap = 160.0f64;
    for item in &seq.items {
        if let SeqItem::Message { from, to, text, .. } = item {
            if from != to {
                if let (Some(&c1), Some(&c2)) =
                    (id_to_col.get(from.as_str()), id_to_col.get(to.as_str()))
                {
                    let span = c1.abs_diff(c2).max(1) as f64;
                    let needed = ((text.chars().count() as f64) * 7.2 + 44.0) / span;
                    col_gap = col_gap.max(needed.min(280.0));
                }
            }
        }
    }

    let left_margin = 48.0;
    let mut col_x: Vec<f64> = Vec::with_capacity(p_count);
    let mut cursor_x = left_margin;
    for (i, &bw) in box_widths.iter().enumerate() {
        let cx = if i == 0 {
            cursor_x + bw / 2.0
        } else {
            let prev_cx = col_x.get(i - 1).copied().unwrap_or(cursor_x);
            let prev_half = box_widths.get(i - 1).copied().unwrap_or(100.0) / 2.0;
            (prev_cx + col_gap).max(prev_cx + prev_half + bw / 2.0 + 36.0)
        };
        col_x.push(round2(cx));
        cursor_x = cx + bw / 2.0;
    }

    let title_offset = if seq.title.is_some() { 34.0 } else { 0.0 };
    let header_y = 20.0 + title_offset;
    let header_h = 40.0;
    let lifeline_start_y = header_y + header_h;

    // Pre-layout rows and track activation spans & block frames
    struct RenderedBlock {
        kind: String,
        label: String,
        y_start: f64,
        y_end: f64,
        dividers: Vec<(f64, String)>,
    }

    let mut y = lifeline_start_y + 28.0;
    let mut row_ys: Vec<f64> = Vec::with_capacity(seq.items.len());
    let mut open_blocks: Vec<RenderedBlock> = Vec::new();
    let mut closed_blocks: Vec<RenderedBlock> = Vec::new();
    let mut active_starts: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
    let mut active_spans: Vec<(usize, f64, f64)> = Vec::new();

    for item in &seq.items {
        row_ys.push(y);
        match item {
            SeqItem::Message {
                from,
                to,
                activate_target,
                deactivate_source,
                ..
            } => {
                if *activate_target {
                    if let Some(&tc) = id_to_col.get(to.as_str()) {
                        active_starts.entry(tc).or_default().push(y);
                    }
                }
                if *deactivate_source {
                    if let Some(&fc) = id_to_col.get(from.as_str()) {
                        if let Some(start_y) = active_starts.get_mut(&fc).and_then(Vec::pop) {
                            active_spans.push((fc, start_y, y));
                        }
                    }
                }
                y += if from == to { 58.0 } else { 46.0 };
            }
            SeqItem::Note { text, .. } => {
                let line_cnt = split_mermaid_label_lines(text).len().max(1) as f64;
                y += line_cnt * 16.0 + 30.0;
            }
            SeqItem::Activate { participant } => {
                if let Some(&c) = id_to_col.get(participant.as_str()) {
                    active_starts.entry(c).or_default().push(y);
                }
            }
            SeqItem::Deactivate { participant } => {
                if let Some(&c) = id_to_col.get(participant.as_str()) {
                    if let Some(start_y) = active_starts.get_mut(&c).and_then(Vec::pop) {
                        active_spans.push((c, start_y, y));
                    }
                }
            }
            SeqItem::BlockStart { block_kind, label } => {
                open_blocks.push(RenderedBlock {
                    kind: block_kind.clone(),
                    label: label.clone(),
                    y_start: y - 10.0,
                    y_end: y + 20.0,
                    dividers: Vec::new(),
                });
                y += 28.0;
            }
            SeqItem::BlockDivider { block_kind, label } => {
                if let Some(top) = open_blocks.last_mut() {
                    let div_lbl = if label.is_empty() {
                        block_kind.clone()
                    } else {
                        format!("[{label}]")
                    };
                    top.dividers.push((y - 6.0, div_lbl));
                }
                y += 26.0;
            }
            SeqItem::BlockEnd => {
                if let Some(mut top) = open_blocks.pop() {
                    top.y_end = y;
                    closed_blocks.push(top);
                }
                y += 18.0;
            }
        }
    }

    let lifeline_end_y = y + 18.0;
    for (col, starts) in active_starts {
        for sy in starts {
            active_spans.push((col, sy, lifeline_end_y - 10.0));
        }
    }
    for mut unclosed in open_blocks {
        unclosed.y_end = lifeline_end_y - 8.0;
        closed_blocks.push(unclosed);
    }

    let footer_y = lifeline_end_y;
    let total_w = round2(cursor_x + 76.0).max(320.0);
    let total_h = round2(footer_y + header_h + 24.0);

    let hash_seed = format!(
        "seq:{}:{}:{}",
        p_count,
        seq.items.len(),
        seq.participants
            .first()
            .map(|p| p.id.as_str())
            .unwrap_or("")
    );
    let uid = short_hash(&hash_seed);

    let mut out = String::with_capacity(p_count * 260 + seq.items.len() * 240 + 800);
    out.push_str(&format!(
        "<svg class=\"obsidian-mermaid-svg obsidian-mermaid-sequence\" \
         xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total_w} {total_h}\" \
         width=\"{total_w}\" height=\"{total_h}\" preserveAspectRatio=\"xMidYMid meet\" \
         role=\"img\" aria-label=\"Mermaid sequence diagram\" data-diagram=\"mermaid\" \
         data-mermaid-kind=\"sequence\">"
    ));
    out.push_str(&format!(
        "<defs>\
         <marker id=\"seq-{uid}-arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" \
         markerWidth=\"8\" markerHeight=\"8\" orient=\"auto\">\
         <path d=\"M 0 1 L 10 5 L 0 9 z\" fill=\"#334155\" /></marker>\
         <marker id=\"seq-{uid}-async\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" \
         markerWidth=\"8\" markerHeight=\"8\" orient=\"auto\">\
         <path d=\"M 1 1 L 9 5 L 1 9\" fill=\"none\" stroke=\"#334155\" stroke-width=\"1.6\" /></marker>\
         <marker id=\"seq-{uid}-cross\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" \
         markerWidth=\"8\" markerHeight=\"8\" orient=\"auto\">\
         <path d=\"M 1 1 L 9 9 M 9 1 L 1 9\" stroke=\"#dc2626\" stroke-width=\"1.8\" /></marker>\
         </defs>"
    ));
    out.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{total_w}\" height=\"{total_h}\" fill=\"#ffffff\" />"
    ));

    if let Some(title_text) = seq.title.as_deref() {
        out.push_str(&format!(
            "<text x=\"{}\" y=\"26\" text-anchor=\"middle\" font-family=\"sans-serif\" \
             font-size=\"15\" font-weight=\"700\" fill=\"#0f172a\">{}</text>",
            round2(total_w / 2.0),
            escape_html(title_text)
        ));
    }

    // Layer 1: Control blocks (`loop`, `alt`, `opt`, etc.)
    if !closed_blocks.is_empty() {
        let bx = 22.0;
        let bw = round2(total_w - 44.0);
        out.push_str("<g class=\"mermaid-seq-blocks\">");
        for blk in &closed_blocks {
            let bh = round2((blk.y_end - blk.y_start).max(24.0));
            let tag_w = round2(((blk.kind.chars().count() as f64) * 8.0 + 18.0).clamp(44.0, 110.0));
            out.push_str(&format!(
                "<rect x=\"{bx}\" y=\"{}\" width=\"{bw}\" height=\"{bh}\" rx=\"4\" \
                 fill=\"#f8fafc\" fill-opacity=\"0.55\" stroke=\"#94a3b8\" stroke-width=\"1.25\" />\
                 <polygon points=\"{bx},{} {},{} {},{} {},{} {bx},{}\" \
                 fill=\"#e2e8f0\" stroke=\"#94a3b8\" stroke-width=\"1\" />\
                 <text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"11\" \
                 font-weight=\"700\" fill=\"#1e293b\">{}</text>",
                round2(blk.y_start),
                round2(blk.y_start),
                round2(bx + tag_w),
                round2(blk.y_start),
                round2(bx + tag_w),
                round2(blk.y_start + 14.0),
                round2(bx + tag_w - 6.0),
                round2(blk.y_start + 20.0),
                round2(blk.y_start + 20.0),
                round2(bx + 8.0),
                round2(blk.y_start + 14.0),
                escape_html(&blk.kind)
            ));
            if !blk.label.is_empty() {
                out.push_str(&format!(
                    "<text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"11\" \
                     font-weight=\"600\" fill=\"#334155\">[{}]</text>",
                    round2(bx + tag_w + 10.0),
                    round2(blk.y_start + 14.0),
                    escape_html(&blk.label)
                ));
            }
            for (dy, dlbl) in &blk.dividers {
                out.push_str(&format!(
                    "<line x1=\"{bx}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" \
                     stroke=\"#94a3b8\" stroke-width=\"1.1\" stroke-dasharray=\"5 4\" />\
                     <text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"11\" \
                     font-weight=\"600\" fill=\"#475569\">{}</text>",
                    round2(*dy),
                    round2(bx + bw),
                    round2(*dy),
                    round2(bx + 10.0),
                    round2(*dy + 14.0),
                    escape_html(dlbl)
                ));
            }
        }
        out.push_str("</g>");
    }

    // Layer 2: Lifelines & Participants (top + bottom)
    out.push_str("<g class=\"mermaid-seq-lifelines\">");
    for (i, p) in seq.participants.iter().enumerate() {
        let cx = col_x.get(i).copied().unwrap_or(100.0);
        let bw = box_widths.get(i).copied().unwrap_or(100.0);
        out.push_str(&format!(
            "<line x1=\"{cx}\" y1=\"{}\" x2=\"{cx}\" y2=\"{}\" \
             stroke=\"#94a3b8\" stroke-width=\"1.25\" stroke-dasharray=\"5 4\" />",
            round2(lifeline_start_y),
            round2(lifeline_end_y)
        ));
        render_seq_participant_box(p, cx, header_y, bw, header_h, &mut out);
        render_seq_participant_box(p, cx, footer_y, bw, header_h, &mut out);
    }
    out.push_str("</g>");

    // Layer 3: Activation bars
    if !active_spans.is_empty() {
        out.push_str("<g class=\"mermaid-seq-activations\">");
        for &(col, sy, ey) in &active_spans {
            if let Some(&cx) = col_x.get(col) {
                let h = round2((ey - sy).max(16.0));
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"10\" height=\"{h}\" rx=\"2\" \
                     fill=\"#dbeafe\" stroke=\"#2563eb\" stroke-width=\"1.2\" />",
                    round2(cx - 5.0),
                    round2(sy)
                ));
            }
        }
        out.push_str("</g>");
    }

    // Layer 4: Messages & Notes
    out.push_str("<g class=\"mermaid-seq-messages\">");
    let mut msg_num = 0usize;
    for (idx, item) in seq.items.iter().enumerate() {
        let ry = row_ys.get(idx).copied().unwrap_or(lifeline_start_y + 28.0);
        match item {
            SeqItem::Message {
                from,
                to,
                text,
                style,
                ..
            } => {
                let (Some(&c1), Some(&c2)) =
                    (id_to_col.get(from.as_str()), id_to_col.get(to.as_str()))
                else {
                    continue;
                };
                let (Some(&x1), Some(&x2)) = (col_x.get(c1), col_x.get(c2)) else {
                    continue;
                };
                msg_num += 1;
                let display_text = if seq.autonumber {
                    format!("{msg_num}. {text}")
                } else {
                    text.clone()
                };
                let dash = match style {
                    SeqArrowStyle::DashedArrow
                    | SeqArrowStyle::DashedLine
                    | SeqArrowStyle::DashedCross
                    | SeqArrowStyle::DashedAsync => " stroke-dasharray=\"6 4\"",
                    _ => "",
                };
                let marker = match style {
                    SeqArrowStyle::SolidArrow | SeqArrowStyle::DashedArrow => {
                        format!(" marker-end=\"url(#seq-{uid}-arrow)\"")
                    }
                    SeqArrowStyle::SolidAsync | SeqArrowStyle::DashedAsync => {
                        format!(" marker-end=\"url(#seq-{uid}-async)\"")
                    }
                    SeqArrowStyle::SolidCross | SeqArrowStyle::DashedCross => {
                        format!(" marker-end=\"url(#seq-{uid}-cross)\"")
                    }
                    SeqArrowStyle::SolidLine | SeqArrowStyle::DashedLine => String::new(),
                };

                if c1 == c2 {
                    // Self-message loop on right of lifeline
                    let loop_x = round2(x1 + 42.0);
                    let y2 = round2(ry + 24.0);
                    out.push_str(&format!(
                        "<g class=\"mermaid-seq-message\" data-from=\"{}\" data-to=\"{}\">\
                         <path d=\"M {x1} {} L {loop_x} {} L {loop_x} {y2} L {x1} {y2}\" \
                         fill=\"none\" stroke=\"#334155\" stroke-width=\"1.6\"{dash}{marker} />\
                         <text x=\"{}\" y=\"{}\" text-anchor=\"start\" font-family=\"sans-serif\" \
                         font-size=\"12\" fill=\"#0f172a\">{}</text></g>",
                        escape_html(from),
                        escape_html(to),
                        round2(ry),
                        round2(ry),
                        round2(loop_x + 6.0),
                        round2(ry + 16.0),
                        escape_html(&display_text)
                    ));
                } else {
                    let mid_x = round2((x1 + x2) / 2.0);
                    out.push_str(&format!(
                        "<g class=\"mermaid-seq-message\" data-from=\"{}\" data-to=\"{}\">\
                         <line x1=\"{x1}\" y1=\"{}\" x2=\"{x2}\" y2=\"{}\" \
                         stroke=\"#334155\" stroke-width=\"1.6\"{dash}{marker} />\
                         <text x=\"{mid_x}\" y=\"{}\" text-anchor=\"middle\" font-family=\"sans-serif\" \
                         font-size=\"12\" fill=\"#0f172a\">{}</text></g>",
                        escape_html(from),
                        escape_html(to),
                        round2(ry),
                        round2(ry),
                        round2(ry - 7.0),
                        escape_html(&display_text)
                    ));
                }
            }
            SeqItem::Note {
                position,
                participants: note_ps,
                text,
            } => {
                let cols: Vec<usize> = note_ps
                    .iter()
                    .filter_map(|p| id_to_col.get(p.as_str()).copied())
                    .collect();
                let Some(&first_col) = cols.first() else {
                    continue;
                };
                let first_x = col_x.get(first_col).copied().unwrap_or(100.0);
                let lines = split_mermaid_label_lines(text);
                let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(4);
                let note_w = ((max_chars as f64) * 7.2 + 24.0).clamp(80.0, 220.0);
                let note_h = (lines.len().max(1) as f64) * 16.0 + 14.0;
                let (nx, nw) = match position {
                    SeqNotePosition::RightOf => (round2(first_x + 14.0), round2(note_w)),
                    SeqNotePosition::LeftOf => (round2(first_x - note_w - 14.0), round2(note_w)),
                    SeqNotePosition::Over => {
                        let min_c = cols.iter().copied().min().unwrap_or(first_col);
                        let max_c = cols.iter().copied().max().unwrap_or(first_col);
                        let lx = col_x.get(min_c).copied().unwrap_or(first_x);
                        let rx = col_x.get(max_c).copied().unwrap_or(first_x);
                        let span_w = (rx - lx + 80.0).max(note_w);
                        (round2((lx + rx) / 2.0 - span_w / 2.0), round2(span_w))
                    }
                };
                let ny = round2(ry - 8.0);
                out.push_str(&format!(
                    "<g class=\"mermaid-seq-note\">\
                     <rect x=\"{nx}\" y=\"{ny}\" width=\"{nw}\" height=\"{}\" rx=\"3\" \
                     fill=\"#fef9c3\" stroke=\"#ca8a04\" stroke-width=\"1.2\" />",
                    round2(note_h)
                ));
                let tx = round2(nx + nw / 2.0);
                for (li, ln) in lines.iter().enumerate() {
                    let ly = round2(ny + 16.0 + (li as f64) * 16.0);
                    out.push_str(&format!(
                        "<text x=\"{tx}\" y=\"{ly}\" text-anchor=\"middle\" \
                         font-family=\"sans-serif\" font-size=\"11\" fill=\"#422006\">{}</text>",
                        escape_html(ln)
                    ));
                }
                out.push_str("</g>");
            }
            _ => {}
        }
    }
    out.push_str("</g></svg>");
    out
}

fn render_seq_participant_box(
    p: &SeqParticipant,
    cx: f64,
    y: f64,
    w: f64,
    h: f64,
    out: &mut String,
) {
    let bx = round2(cx - w / 2.0);
    let fill = match p.kind {
        SeqParticipantKind::Actor => "#f0fdf4",
        SeqParticipantKind::Participant => "#eff6ff",
    };
    let stroke = match p.kind {
        SeqParticipantKind::Actor => "#15803d",
        SeqParticipantKind::Participant => "#2563eb",
    };
    out.push_str(&format!(
        "<g class=\"mermaid-seq-participant\" data-participant=\"{}\">\
         <rect x=\"{bx}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"6\" \
         fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\" />\
         <text x=\"{cx}\" y=\"{}\" text-anchor=\"middle\" font-family=\"sans-serif\" \
         font-size=\"13\" font-weight=\"600\" fill=\"#0f172a\">{}</text></g>",
        escape_html(&p.id),
        round2(y),
        round2(w),
        round2(h),
        round2(y + h / 2.0 + 4.5),
        escape_html(&p.label)
    ));
}

// ============================================================================
// Shared Sanitization & Parsing Helpers
// ============================================================================

/// Strictly validate and sanitize a CSS/SVG color string, preventing attribute injection or
/// `url(...)` / `javascript:` payloads.
pub fn sanitize_svg_color(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "transparent" || lower == "none" {
        return lower;
    }
    if let Some(hex) = lower.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return format!("#{hex}");
        }
        return fallback.to_string();
    }
    if (lower.starts_with("rgb(") || lower.starts_with("rgba(")) && lower.ends_with(')') {
        let inner = lower
            .split_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .unwrap_or("");
        if !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'.' | b' ' | b'%'))
        {
            return lower;
        }
        return fallback.to_string();
    }
    if matches!(
        lower.as_str(),
        "black"
            | "white"
            | "red"
            | "green"
            | "blue"
            | "yellow"
            | "orange"
            | "purple"
            | "pink"
            | "gray"
            | "grey"
            | "cyan"
            | "magenta"
            | "teal"
            | "navy"
            | "maroon"
            | "olive"
            | "silver"
            | "lime"
            | "aqua"
            | "fuchsia"
            | "indigo"
            | "violet"
            | "gold"
            | "coral"
            | "salmon"
            | "brown"
    ) {
        return lower;
    }
    fallback.to_string()
}

fn split_mermaid_label_lines(label: &str) -> Vec<String> {
    // Support Mermaid `<br>`, `<br/>`, `<br />`, and literal `\n` line breaks without allowing raw HTML
    let normalized = label
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("<BR/>", "\n")
        .replace("<BR />", "\n")
        .replace("<BR>", "\n")
        .replace("\\n", "\n");
    normalized
        .split('\n')
        .map(|s| s.trim().to_string())
        .collect()
}

fn strip_mermaid_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quotes = false;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && b == b'%' && bytes.get(i + 1) == Some(&b'%') {
            return line.get(..i).unwrap_or(line);
        }
        i += 1;
    }
    line
}

fn split_mermaid_statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut in_quotes = false;
    let mut depth_bracket = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        match b {
            b'"' => in_quotes = !in_quotes,
            b'[' | b'(' | b'{' if !in_quotes => depth_bracket += 1,
            b']' | b')' | b'}' if !in_quotes => depth_bracket = (depth_bracket - 1).max(0),
            b';' if !in_quotes && depth_bracket == 0 => {
                if let Some(part) = line.get(start..i) {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(tail) = line.get(start..) {
        out.push(tail);
    }
    out
}

fn unquote_mermaid_label(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t.get(1..t.len() - 1).unwrap_or(t).to_string()
    } else {
        t.to_string()
    }
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, &str)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed.get(count..)?.trim();
    let lang = rest.split_whitespace().next().unwrap_or("");
    Some((first, count, lang))
}

fn is_fence_close(trimmed: &str, fc: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fc).count();
    count >= min_len && trimmed.chars().all(|c| c == fc)
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let h_low = haystack.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    h_low.find(&n_low)
}

fn normalize_box(x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let (rx, rw) = if w < 0.0 { (x + w, -w) } else { (x, w) };
    let (ry, rh) = if h < 0.0 { (y + h, -h) } else { (y, h) };
    (
        round2(rx),
        round2(ry),
        round2(rw.max(1.0)),
        round2(rh.max(1.0)),
    )
}

fn finite_coord(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(-MAX_COORD_ABS, MAX_COORD_ABS)
    } else {
        0.0
    }
}

fn color_id_slug(color: &str) -> String {
    let mut out = String::with_capacity(color.len());
    for ch in color.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    if out.is_empty() {
        "ink".to_string()
    } else {
        out
    }
}

fn sanitize_id_slug(s: &str, idx: usize) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch == '-' || ch == ' ' {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        format!("sg_{idx}")
    } else {
        trimmed
    }
}

fn short_hash(seed: &str) -> String {
    let h = sha256_hex(seed.as_bytes());
    h.get(..8).unwrap_or("00000000").to_string()
}

#[inline]
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn renders_all_seven_excalidraw_element_types_and_blocks_xss() {
        let md = r##"---
excalidraw-plugin: parsed
tags: [excalidraw]
---
## Text Elements
Arch Title ^t1

## Drawing
```json
{
  "type": "excalidraw",
  "version": 2,
  "appState": { "viewBackgroundColor": "#ffffff" },
  "elements": [
    { "id": "r1", "type": "rectangle", "x": 10, "y": 20, "width": 160, "height": 80, "strokeColor": "#1e40af", "backgroundColor": "#dbeafe", "roundness": { "type": 3, "value": 10 }, "link": "javascript:alert(1)" },
    { "id": "e1", "type": "ellipse", "x": 220, "y": 20, "width": 100, "height": 80, "strokeColor": "#059669", "backgroundColor": "#d1fae5" },
    { "id": "d1", "type": "diamond", "x": 360, "y": 20, "width": 100, "height": 80, "strokeColor": "#d97706", "backgroundColor": "#fef3c7" },
    { "id": "l1", "type": "line", "x": 10, "y": 140, "width": 120, "height": 0, "points": [[0,0],[120,0]], "strokeStyle": "dashed" },
    { "id": "a1", "type": "arrow", "x": 170, "y": 60, "width": 50, "height": 0, "points": [[0,0],[50,0]], "endArrowhead": "arrow" },
    { "id": "t1", "type": "text", "x": 20, "y": 48, "width": 140, "height": 24, "text": "<script>alert(1)</script>", "fontSize": 18, "fontFamily": 2 },
    { "id": "f1", "type": "freedraw", "x": 200, "y": 130, "width": 80, "height": 30, "points": [[0,0,0.5],[25,18,0.6],[55,8,0.5],[80,25,0.4]] },
    { "id": "del", "type": "rectangle", "x": 0, "y": 0, "width": 50, "height": 50, "isDeleted": true }
  ]
}
```
"##;
        let doc = match parse_excalidraw_from_markdown("Arch.excalidraw.md", md) {
            Ok(d) => d,
            Err(e) => panic!("parse failed: {e}"),
        };
        assert_eq!(doc.elements.len(), 8);
        let svg = render_excalidraw_to_svg(&doc);
        assert!(svg.contains("class=\"obsidian-excalidraw-svg\""));
        assert!(svg.contains("class=\"excalidraw-rectangle\""));
        assert!(svg.contains("class=\"excalidraw-ellipse\""));
        assert!(svg.contains("class=\"excalidraw-diamond\""));
        assert!(svg.contains("class=\"excalidraw-line\""));
        assert!(svg.contains("class=\"excalidraw-arrow\""));
        assert!(svg.contains("class=\"excalidraw-text\""));
        assert!(svg.contains("class=\"excalidraw-freedraw\""));
        assert!(!svg.contains("data-element-id=\"del\""));
        assert!(svg.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!svg.contains("<script>"));
        assert!(!svg.contains("javascript:"));
    }

    #[test]
    fn renders_mermaid_flowchart_td_lr_subgraphs_and_sequence_diagram() {
        let fc_src = r#"
graph LR
  subgraph Storage [Local Engine]
    A[Vault MD] --> B[(SQLite FTS5)]
  end
  B -->|query| C{Found?}
  C -- Yes --> D((Hit))
  C -. No .-> E([Miss])
  D ==> A
"#;
        let fc_svg = match render_mermaid_to_svg(fc_src) {
            Ok(s) => s,
            Err(e) => panic!("fc render failed: {e}"),
        };
        assert!(fc_svg.contains("obsidian-mermaid-flowchart"));
        assert!(fc_svg.contains("data-direction=\"LR\""));
        assert!(fc_svg.contains("mermaid-subgraph"));
        assert!(fc_svg.contains("Local Engine"));
        assert!(fc_svg.contains("SQLite FTS5"));
        assert!(fc_svg.contains("Found?"));
        assert!(!fc_svg.contains("<script"));

        let seq_src = r#"
sequenceDiagram
  autonumber
  actor U as User
  participant S as Vault Server
  U->>+S: GET /api/search?q=<script>x</script>
  Note right of S: Runs FTS5 BM25
  alt Matches found
    S-->>-U: 200 OK JSON
  else Empty
    S--xU: 404 Not Found
  end
"#;
        let seq_svg = match render_mermaid_to_svg(seq_src) {
            Ok(s) => s,
            Err(e) => panic!("seq render failed: {e}"),
        };
        assert!(seq_svg.contains("obsidian-mermaid-sequence"));
        assert!(seq_svg.contains("Vault Server"));
        assert!(seq_svg.contains("1. GET /api/search?q=&lt;script&gt;x&lt;/script&gt;"));
        assert!(seq_svg.contains("Runs FTS5 BM25"));
        assert!(seq_svg.contains("alt"));
        assert!(!seq_svg.contains("<script>"));
    }

    proptest! {
        #[test]
        fn proptest_excalidraw_and_mermaid_never_panic_and_block_xss(
            label in "[^\\x00]{0,80}",
            bad_color in "[^\\x00]{0,40}",
            x in -10_000.0f64..10_000.0f64,
            y in -10_000.0f64..10_000.0f64,
        ) {
            let injected = format!("{label}<script>alert(1)</script>\" onmouseover=\"alert(2)");
            let payload = serde_json::json!({
                "type": "excalidraw",
                "version": 2,
                "appState": { "viewBackgroundColor": bad_color },
                "elements": [
                    {
                        "id": "r1\" onmouseover=\"alert(3)",
                        "type": "rectangle",
                        "x": x,
                        "y": y,
                        "width": 120.0,
                        "height": 60.0,
                        "strokeColor": format!("{bad_color}\" onmouseover=\"alert(4)"),
                        "backgroundColor": bad_color,
                        "link": "javascript:alert(1)"
                    },
                    {
                        "id": "t1",
                        "type": "text",
                        "x": x,
                        "y": y,
                        "width": 100.0,
                        "height": 24.0,
                        "text": injected
                    }
                ]
            });
            let json_str = payload.to_string();
            let doc = parse_excalidraw_json("Fuzz.excalidraw.md", &json_str);
            prop_assert!(doc.is_ok());
            if let Ok(d) = doc {
                let svg = render_excalidraw_to_svg(&d);
                let low = svg.to_ascii_lowercase();
                prop_assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
                prop_assert!(!low.contains("<script"));
                prop_assert!(!low.contains("<foreignobject"));
                prop_assert!(!low.contains("javascript:"));
                prop_assert!(!low.contains("\" onmouseover="));
            }

            let mmd_fc = format!("graph TD\n  A[\"{}\"] --> B[Done]\n", injected.replace('"', "'"));
            if let Ok(svg) = render_mermaid_to_svg(&mmd_fc) {
                let low = svg.to_ascii_lowercase();
                prop_assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
                prop_assert!(!low.contains("<script"));
                prop_assert!(!low.contains("<foreignobject"));
                prop_assert!(!low.contains("javascript:"));
            }

            let mmd_seq = format!("sequenceDiagram\n  Alice->>Bob: {injected}\n");
            if let Ok(svg) = render_mermaid_to_svg(&mmd_seq) {
                let low = svg.to_ascii_lowercase();
                prop_assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
                prop_assert!(!low.contains("<script"));
                prop_assert!(!low.contains("<foreignobject"));
                prop_assert!(!low.contains("javascript:"));
            }
        }

        #[test]
        fn proptest_lz_base64_excalidraw_roundtrip(
            payload in "[\\x20-\\x7E\\n\\u{00E9}\\u{2603}]{1,300}"
        ) {
            let compressed = compress_excalidraw_lz_base64(&payload);
            let decompressed = decompress_lz_base64(&compressed, MAX_DECOMPRESSED_EXCALIDRAW_BYTES);
            prop_assert_eq!(decompressed.ok(), Some(payload));
        }
    }
}
