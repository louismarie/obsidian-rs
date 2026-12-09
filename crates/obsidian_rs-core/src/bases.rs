use crate::error::VaultError;
use crate::graph::VaultGraph;
use crate::parser::{normalize_vault_path, Note};
use crate::render::{escape_html, format_note_href, sanitize_html, RenderOptions};
use crate::yaml::{parse_yaml_document, YamlValue};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const MAX_EXPR_DEPTH: usize = 64;
const MAX_FILTER_DEPTH: usize = 32;

/// Returns `true` when `path` ends with `.base` (case-insensitive).
pub fn is_base_path(path: &str) -> bool {
    path.len() >= 5
        && path
            .get(path.len() - 5..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".base"))
}

/// View display layout supported by Obsidian `.base` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BaseViewType {
    Table,
    Cards,
}

impl BaseViewType {
    pub fn as_str(&self) -> &'static str {
        match self {
            BaseViewType::Table => "table",
            BaseViewType::Cards => "cards",
        }
    }
}

/// Recursive boolean filter tree in a `.base` specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaseFilter {
    And { items: Vec<BaseFilter> },
    Or { items: Vec<BaseFilter> },
    Not { items: Vec<BaseFilter> },
    Expr { source: String },
}

/// Sort directive in a `.base` view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseSortSpec {
    pub property: String,
    pub descending: bool,
}

/// Group-by directive in a `.base` view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseGroupBySpec {
    pub property: String,
    pub descending: bool,
}

/// Display metadata for a property column declared under top-level `properties:`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasePropertyMeta {
    pub display_name: Option<String>,
}

/// Single view definition inside a `.base` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseViewSpec {
    pub view_type: BaseViewType,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<BaseFilter>,
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub sort: Vec<BaseSortSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<BaseGroupBySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// Parsed Obsidian `.base` database specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseDocument {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<BaseFilter>,
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub properties: BTreeMap<String, BasePropertyMeta>,
    #[serde(default)]
    pub views: Vec<BaseViewSpec>,
    #[serde(default)]
    pub raw_yaml: String,
}

/// Evaluated row in a `.base` view result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseRow {
    pub file: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub cells: Vec<YamlValue>,
    pub values: BTreeMap<String, YamlValue>,
}

/// Group bucket when `groupBy` is active on a `.base` view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseGroup {
    pub key: String,
    pub count: usize,
    pub rows: Vec<BaseRow>,
}

/// Deterministic evaluation output of a `.base` view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseViewResult {
    pub base_path: String,
    pub view_name: String,
    pub view_type: BaseViewType,
    pub columns: Vec<String>,
    pub column_labels: Vec<String>,
    pub total_matched: usize,
    pub rows: Vec<BaseRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<BaseGroup>,
}

impl BaseViewResult {
    /// Render the evaluated `.base` view as clean deterministic Markdown.
    pub fn render_markdown(&self) -> String {
        if self.columns.is_empty() {
            return String::new();
        }
        match self.view_type {
            BaseViewType::Table => {
                if !self.groups.is_empty() {
                    let mut out = String::new();
                    for grp in &self.groups {
                        out.push_str(&format!("### {} ({})\n\n", grp.key, grp.count));
                        out.push_str(&render_markdown_table(&self.column_labels, &grp.rows));
                        out.push('\n');
                    }
                    out
                } else {
                    render_markdown_table(&self.column_labels, &self.rows)
                }
            }
            BaseViewType::Cards => {
                let mut out = String::new();
                if !self.groups.is_empty() {
                    for grp in &self.groups {
                        out.push_str(&format!("### {} ({})\n\n", grp.key, grp.count));
                        for row in &grp.rows {
                            render_markdown_card(&mut out, &self.column_labels, row);
                        }
                    }
                } else {
                    for row in &self.rows {
                        render_markdown_card(&mut out, &self.column_labels, row);
                    }
                }
                out
            }
        }
    }
}

fn render_markdown_table(headers: &[String], rows: &[BaseRow]) -> String {
    let mut out = String::new();
    out.push_str("| ");
    out.push_str(&headers.join(" | "));
    out.push_str(" |\n| ");
    let sep: Vec<&str> = headers.iter().map(|_| "---").collect();
    out.push_str(&sep.join(" | "));
    out.push_str(" |\n");
    for row in rows {
        let cells: Vec<String> = row
            .cells
            .iter()
            .map(|v| v.display_string().replace('|', "\\|"))
            .collect();
        out.push_str("| ");
        out.push_str(&cells.join(" | "));
        out.push_str(" |\n");
    }
    out
}

fn render_markdown_card(out: &mut String, labels: &[String], row: &BaseRow) {
    out.push_str(&format!("- **{}** (`{}`)", row.name, row.file));
    if let Some(img) = &row.image {
        out.push_str(&format!(" [image: {img}]"));
    }
    let mut pairs = Vec::new();
    for (label, cell) in labels.iter().zip(row.cells.iter()) {
        let disp = cell.display_string();
        if !disp.is_empty() {
            pairs.push(format!("{label}: {disp}"));
        }
    }
    if !pairs.is_empty() {
        out.push_str(" — ");
        out.push_str(&pairs.join(" · "));
    }
    out.push('\n');
}

/// Render an evaluated `.base` view to clean, XSS-sanitized HTML (`table` or `cards`).
pub fn render_base_view_to_html(result: &BaseViewResult, opts: &RenderOptions) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<section class=\"base-view base-view-{}\" data-base=\"{}\" data-view=\"{}\">",
        result.view_type.as_str(),
        escape_html(&result.base_path),
        escape_html(&result.view_name),
    ));
    out.push_str(&format!(
        "<div class=\"base-view-header\"><span class=\"base-view-title\">{}</span> <span class=\"base-view-count\">{} row(s)</span></div>",
        escape_html(&result.view_name),
        result.rows.len()
    ));

    match result.view_type {
        BaseViewType::Table => {
            if !result.groups.is_empty() {
                for grp in &result.groups {
                    out.push_str(&format!(
                        "<div class=\"base-group\"><h4 class=\"base-group-title\">{} <span class=\"base-group-count\">({})</span></h4>",
                        escape_html(&grp.key),
                        grp.count
                    ));
                    render_html_table(
                        &mut out,
                        &result.columns,
                        &result.column_labels,
                        &grp.rows,
                        opts,
                    );
                    out.push_str("</div>");
                }
            } else {
                render_html_table(
                    &mut out,
                    &result.columns,
                    &result.column_labels,
                    &result.rows,
                    opts,
                );
            }
        }
        BaseViewType::Cards => {
            if !result.groups.is_empty() {
                for grp in &result.groups {
                    out.push_str(&format!(
                        "<div class=\"base-group\"><h4 class=\"base-group-title\">{} <span class=\"base-group-count\">({})</span></h4>",
                        escape_html(&grp.key),
                        grp.count
                    ));
                    render_html_cards(
                        &mut out,
                        &result.columns,
                        &result.column_labels,
                        &grp.rows,
                        opts,
                    );
                    out.push_str("</div>");
                }
            } else {
                render_html_cards(
                    &mut out,
                    &result.columns,
                    &result.column_labels,
                    &result.rows,
                    opts,
                );
            }
        }
    }

    out.push_str("</section>");
    sanitize_html(&out)
}

fn render_html_table(
    out: &mut String,
    columns: &[String],
    labels: &[String],
    rows: &[BaseRow],
    opts: &RenderOptions,
) {
    out.push_str("<table class=\"base-table\"><thead><tr>");
    for label in labels {
        out.push_str("<th>");
        out.push_str(&escape_html(label));
        out.push_str("</th>");
    }
    out.push_str("</tr></thead><tbody>");
    for row in rows {
        out.push_str("<tr>");
        for (idx, cell) in row.cells.iter().enumerate() {
            out.push_str("<td>");
            let col_key = columns.get(idx).map(String::as_str).unwrap_or("");
            let disp = cell.display_string();
            if col_key == "file.name" || col_key == "file.path" || col_key == "file.basename" {
                let href = format_note_href(&row.file, opts);
                out.push_str(&format!(
                    "<a class=\"internal-link\" href=\"{}\">{}</a>",
                    escape_html(&href),
                    escape_html(&disp)
                ));
            } else {
                out.push_str(&escape_html(&disp));
            }
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
}

fn render_html_cards(
    out: &mut String,
    columns: &[String],
    labels: &[String],
    rows: &[BaseRow],
    opts: &RenderOptions,
) {
    out.push_str("<div class=\"base-cards\">");
    for row in rows {
        let href = format_note_href(&row.file, opts);
        out.push_str("<article class=\"base-card\">");
        if let Some(img) = &row.image {
            let trimmed = img.trim();
            if !trimmed.is_empty() && crate::render::is_safe_url(trimmed) {
                let src = if trimmed.starts_with("http://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with('/')
                {
                    trimmed.to_string()
                } else {
                    format!("{}{}", opts.asset_link_prefix, trimmed)
                };
                out.push_str(&format!(
                    "<div class=\"base-card-image\"><img src=\"{}\" alt=\"{}\"></div>",
                    escape_html(&src),
                    escape_html(&row.name)
                ));
            }
        }
        out.push_str(&format!(
            "<h4 class=\"base-card-title\"><a class=\"internal-link\" href=\"{}\">{}</a></h4>",
            escape_html(&href),
            escape_html(&row.name)
        ));
        out.push_str("<dl class=\"base-card-props\">");
        for (idx, (label, cell)) in labels.iter().zip(row.cells.iter()).enumerate() {
            let col_key = columns.get(idx).map(String::as_str).unwrap_or("");
            if col_key == "file.name" {
                continue;
            }
            let disp = cell.display_string();
            if !disp.is_empty() {
                out.push_str(&format!(
                    "<div class=\"base-card-prop\"><dt>{}</dt><dd>{}</dd></div>",
                    escape_html(label),
                    escape_html(&disp)
                ));
            }
        }
        out.push_str("</dl></article>");
    }
    out.push_str("</div>");
}

// ============================================================================
// Parsing `.base` YAML specifications
// ============================================================================

/// Parse and validate an Obsidian `.base` YAML specification, including compiling all
/// filter/formula expressions and enforcing strict formula cycle detection.
pub fn parse_base(path: &str, content: &str) -> Result<BaseDocument, VaultError> {
    let norm_path = normalize_vault_path(path);
    let cleaned = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = cleaned.lines().collect();
    let root = parse_yaml_document(&lines);

    if root.is_empty() && !cleaned.trim().is_empty() {
        return Err(VaultError::BaseParse(format!(
            "invalid or empty YAML mapping in {norm_path}"
        )));
    }

    let filters = match root.get("filters") {
        Some(v) if !matches!(v, YamlValue::Null) => Some(parse_filter_yaml(v, 0)?),
        _ => None,
    };

    let mut formulas = BTreeMap::new();
    if let Some(fval) = root.get("formulas") {
        let Some(fmap) = fval.as_map() else {
            return Err(VaultError::BaseParse(
                "'formulas' must be a YAML mapping of formula_name: expression".into(),
            ));
        };
        for (k, v) in fmap {
            let expr_str = yaml_to_expr_string(v);
            if expr_str.trim().is_empty() {
                return Err(VaultError::BaseParse(format!(
                    "formula '{k}' has an empty expression"
                )));
            }
            formulas.insert(k.clone(), expr_str);
        }
    }

    let mut properties = BTreeMap::new();
    if let Some(pval) = root.get("properties") {
        if let Some(pmap) = pval.as_map() {
            for (k, v) in pmap {
                let display_name = v
                    .as_map()
                    .and_then(|m| {
                        m.get("displayName")
                            .or_else(|| m.get("display_name"))
                            .and_then(YamlValue::as_str)
                    })
                    .map(ToString::to_string);
                properties.insert(k.clone(), BasePropertyMeta { display_name });
            }
        }
    }

    let mut views = Vec::new();
    if let Some(vval) = root.get("views") {
        let Some(vlist) = vval.as_list() else {
            return Err(VaultError::BaseParse(
                "'views' must be a YAML sequence of view definitions".into(),
            ));
        };
        for (idx, item) in vlist.iter().enumerate() {
            views.push(parse_view_yaml(item, idx)?);
        }
    }

    // If no explicit views were specified, provide a deterministic default table view
    if views.is_empty() {
        views.push(BaseViewSpec {
            view_type: BaseViewType::Table,
            name: "Default".to_string(),
            filters: None,
            order: vec!["file.name".to_string(), "file.folder".to_string()],
            sort: vec![BaseSortSpec {
                property: "file.path".to_string(),
                descending: false,
            }],
            group_by: None,
            limit: None,
            image: None,
        });
    }

    let doc = BaseDocument {
        path: norm_path,
        filters,
        formulas,
        properties,
        views,
        raw_yaml: cleaned.to_string(),
    };

    // Compile all expressions and verify formula DAG has zero cycles
    compile_and_validate_base(&doc)?;

    Ok(doc)
}

fn yaml_to_expr_string(v: &YamlValue) -> String {
    match v {
        YamlValue::String(s) => s.clone(),
        YamlValue::Int(i) => i.to_string(),
        YamlValue::Float(f) => f.to_string(),
        YamlValue::Bool(b) => b.to_string(),
        YamlValue::Null => "null".to_string(),
        other => other.display_string(),
    }
}

fn parse_filter_yaml(val: &YamlValue, depth: usize) -> Result<BaseFilter, VaultError> {
    if depth > MAX_FILTER_DEPTH {
        return Err(VaultError::BaseParse(
            "filter nesting exceeded maximum allowed depth".into(),
        ));
    }
    match val {
        YamlValue::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(VaultError::BaseParse("empty filter expression".into()));
            }
            // Validate syntax immediately
            let _ = parse_base_expr(trimmed)?;
            Ok(BaseFilter::Expr {
                source: trimmed.to_string(),
            })
        }
        YamlValue::List(items) => {
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                parsed.push(parse_filter_yaml(item, depth + 1)?);
            }
            Ok(BaseFilter::And { items: parsed })
        }
        YamlValue::Map(map) => {
            if let Some(and_val) = map.get("and") {
                let items = parse_filter_list_or_single(and_val, depth + 1)?;
                return Ok(BaseFilter::And { items });
            }
            if let Some(or_val) = map.get("or") {
                let items = parse_filter_list_or_single(or_val, depth + 1)?;
                return Ok(BaseFilter::Or { items });
            }
            if let Some(not_val) = map.get("not") {
                let items = parse_filter_list_or_single(not_val, depth + 1)?;
                return Ok(BaseFilter::Not { items });
            }
            // Support structured shorthand maps: { tag: "work" }, { folder: "Projects" }, { link: "Hub" }, { property: "status", op: "==", value: "active" }
            if let Some(tag) = map.get("tag").and_then(YamlValue::as_str) {
                let src = format!("file.hasTag(\"{}\")", escape_expr_string(tag));
                let _ = parse_base_expr(&src)?;
                return Ok(BaseFilter::Expr { source: src });
            }
            if let Some(folder) = map.get("folder").and_then(YamlValue::as_str) {
                let src = format!("file.inFolder(\"{}\")", escape_expr_string(folder));
                let _ = parse_base_expr(&src)?;
                return Ok(BaseFilter::Expr { source: src });
            }
            if let Some(link) = map.get("link").and_then(YamlValue::as_str) {
                let src = format!("file.hasLink(\"{}\")", escape_expr_string(link));
                let _ = parse_base_expr(&src)?;
                return Ok(BaseFilter::Expr { source: src });
            }
            if let Some(prop) = map.get("property").and_then(YamlValue::as_str) {
                let op = map
                    .get("op")
                    .or_else(|| map.get("operator"))
                    .and_then(YamlValue::as_str)
                    .unwrap_or("==");
                let rhs = map.get("value").unwrap_or(&YamlValue::Null);
                let rhs_src = match rhs {
                    YamlValue::String(s) => format!("\"{}\"", escape_expr_string(s)),
                    other => yaml_to_expr_string(other),
                };
                let src = format!("{prop} {op} {rhs_src}");
                let _ = parse_base_expr(&src)?;
                return Ok(BaseFilter::Expr { source: src });
            }
            Err(VaultError::BaseParse(
                "filter map must contain 'and', 'or', 'not', 'tag', 'folder', 'link', or 'property'".into(),
            ))
        }
        other => Err(VaultError::BaseParse(format!(
            "unsupported filter node: {}",
            other.display_string()
        ))),
    }
}

fn parse_filter_list_or_single(
    val: &YamlValue,
    depth: usize,
) -> Result<Vec<BaseFilter>, VaultError> {
    match val {
        YamlValue::List(list) => {
            let mut out = Vec::with_capacity(list.len());
            for item in list {
                out.push(parse_filter_yaml(item, depth)?);
            }
            Ok(out)
        }
        single => Ok(vec![parse_filter_yaml(single, depth)?]),
    }
}

fn escape_expr_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn parse_view_yaml(val: &YamlValue, idx: usize) -> Result<BaseViewSpec, VaultError> {
    let Some(map) = val.as_map() else {
        return Err(VaultError::BaseParse(format!(
            "view #{idx} must be a YAML mapping"
        )));
    };

    let type_str = map
        .get("type")
        .and_then(YamlValue::as_str)
        .unwrap_or("table")
        .trim()
        .to_ascii_lowercase();
    let view_type = match type_str.as_str() {
        "table" => BaseViewType::Table,
        "cards" | "card" => BaseViewType::Cards,
        other => {
            return Err(VaultError::BaseParse(format!(
                "unsupported view type '{other}' (expected 'table' or 'cards')"
            )));
        }
    };

    let name = map
        .get("name")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("View {}", idx + 1));

    let filters = match map.get("filters") {
        Some(v) if !matches!(v, YamlValue::Null) => Some(parse_filter_yaml(v, 0)?),
        _ => None,
    };

    let mut order = Vec::new();
    if let Some(oval) = map.get("order").or_else(|| map.get("columns")) {
        if let Some(list) = oval.as_list() {
            for item in list {
                if let Some(s) = item.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        order.push(trimmed.to_string());
                    }
                }
            }
        }
    }

    let mut sort = Vec::new();
    if let Some(sval) = map.get("sort") {
        if let Some(list) = sval.as_list() {
            for item in list {
                sort.push(parse_sort_item(item)?);
            }
        } else if sval.as_map().is_some() || sval.as_str().is_some() {
            sort.push(parse_sort_item(sval)?);
        }
    }

    let group_by = match map.get("groupBy").or_else(|| map.get("group_by")) {
        Some(v) if !matches!(v, YamlValue::Null) => Some(parse_group_by_item(v)?),
        _ => None,
    };

    let limit = match map.get("limit") {
        Some(YamlValue::Int(i)) if *i >= 0 => Some(*i as usize),
        Some(YamlValue::Int(i)) => {
            return Err(VaultError::BaseParse(format!(
                "view '{name}' limit must be non-negative, got {i}"
            )));
        }
        Some(YamlValue::Null) | None => None,
        Some(other) => {
            return Err(VaultError::BaseParse(format!(
                "view '{name}' limit must be an integer, got {}",
                other.display_string()
            )));
        }
    };

    let image = map
        .get("image")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(BaseViewSpec {
        view_type,
        name,
        filters,
        order,
        sort,
        group_by,
        limit,
        image,
    })
}

fn parse_sort_item(val: &YamlValue) -> Result<BaseSortSpec, VaultError> {
    if let Some(map) = val.as_map() {
        let prop = map
            .get("property")
            .or_else(|| map.get("column"))
            .and_then(YamlValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| VaultError::BaseParse("sort entry missing 'property'".into()))?;
        let dir = map
            .get("direction")
            .and_then(YamlValue::as_str)
            .unwrap_or("ASC")
            .trim()
            .to_ascii_uppercase();
        let descending = match dir.as_str() {
            "ASC" | "ASCENDING" => false,
            "DESC" | "DESCENDING" => true,
            other => {
                return Err(VaultError::BaseParse(format!(
                    "invalid sort direction '{other}' (expected ASC or DESC)"
                )));
            }
        };
        return Ok(BaseSortSpec {
            property: prop.to_string(),
            descending,
        });
    }

    if let Some(s) = val.as_str() {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if let Some(&first) = parts.first() {
            let descending = parts.get(1).is_some_and(|d| {
                d.eq_ignore_ascii_case("DESC") || d.eq_ignore_ascii_case("DESCENDING")
            });
            return Ok(BaseSortSpec {
                property: first.to_string(),
                descending,
            });
        }
    }

    Err(VaultError::BaseParse(
        "sort item must be a mapping { property, direction } or string".into(),
    ))
}

fn parse_group_by_item(val: &YamlValue) -> Result<BaseGroupBySpec, VaultError> {
    if let Some(map) = val.as_map() {
        let prop = map
            .get("property")
            .and_then(YamlValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| VaultError::BaseParse("groupBy mapping missing 'property'".into()))?;
        let dir = map
            .get("direction")
            .and_then(YamlValue::as_str)
            .unwrap_or("ASC")
            .trim()
            .to_ascii_uppercase();
        let descending = matches!(dir.as_str(), "DESC" | "DESCENDING");
        return Ok(BaseGroupBySpec {
            property: prop.to_string(),
            descending,
        });
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok(BaseGroupBySpec {
                property: trimmed.to_string(),
                descending: false,
            });
        }
    }
    Err(VaultError::BaseParse(
        "groupBy must be a property string or { property, direction } mapping".into(),
    ))
}

// ============================================================================
// Expression AST, Lexer, Parser & Formula Cycle Detection
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum BaseExpr {
    Literal(YamlValue),
    TagLit(String),
    Ident(String),
    Member {
        object: Box<BaseExpr>,
        property: String,
    },
    Index {
        object: Box<BaseExpr>,
        index: Box<BaseExpr>,
    },
    Call {
        name: String,
        args: Vec<BaseExpr>,
    },
    MethodCall {
        object: Box<BaseExpr>,
        method: String,
        args: Vec<BaseExpr>,
    },
    List(Vec<BaseExpr>),
    UnaryNot(Box<BaseExpr>),
    UnaryNeg(Box<BaseExpr>),
    Binary {
        op: BaseBinOp,
        left: Box<BaseExpr>,
        right: Box<BaseExpr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BaseBinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    Tag(String),
    Ident(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
}

fn tokenize_base_expr(input: &str) -> Result<Vec<Token>, VaultError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < len {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // String literal
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < len {
                let ch_byte = bytes.get(i).copied().unwrap_or(0);
                if ch_byte == b'\\' && i + 1 < len {
                    i += 1;
                    let esc = bytes.get(i).copied().unwrap_or(0);
                    match esc {
                        b'n' => s.push('\n'),
                        b'r' => s.push('\r'),
                        b't' => s.push('\t'),
                        b'\\' => s.push('\\'),
                        b'"' => s.push('"'),
                        b'\'' => s.push('\''),
                        other => s.push(other as char),
                    }
                    i += 1;
                    continue;
                }
                if ch_byte == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                if let Some(rest) = input.get(i..) {
                    if let Some(ch) = rest.chars().next() {
                        s.push(ch);
                        i += ch.len_utf8();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if !closed {
                return Err(VaultError::BaseParse(format!(
                    "unterminated string literal in expression: {input}"
                )));
            }
            tokens.push(Token::Str(s));
            continue;
        }

        // Tag shorthand `#tag/sub`
        if b == b'#' {
            i += 1;
            let start = i;
            while i < len {
                if let Some(rest) = input.get(i..) {
                    if let Some(ch) = rest.chars().next() {
                        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                            i += ch.len_utf8();
                            continue;
                        }
                    }
                }
                break;
            }
            let tag = input.get(start..i).unwrap_or("");
            if tag.is_empty() {
                return Err(VaultError::BaseParse(format!(
                    "empty tag literal '#' in expression: {input}"
                )));
            }
            tokens.push(Token::Tag(tag.to_string()));
            continue;
        }

        // Two-character operators
        let next = bytes.get(i + 1).copied();
        match (b, next) {
            (b'=', Some(b'=')) => {
                tokens.push(Token::EqEq);
                i += 2;
                continue;
            }
            (b'!', Some(b'=')) => {
                tokens.push(Token::Ne);
                i += 2;
                continue;
            }
            (b'<', Some(b'=')) => {
                tokens.push(Token::Le);
                i += 2;
                continue;
            }
            (b'>', Some(b'=')) => {
                tokens.push(Token::Ge);
                i += 2;
                continue;
            }
            (b'&', Some(b'&')) => {
                tokens.push(Token::AndAnd);
                i += 2;
                continue;
            }
            (b'|', Some(b'|')) => {
                tokens.push(Token::OrOr);
                i += 2;
                continue;
            }
            _ => {}
        }

        // Single-character punctuation & operators
        match b {
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
                continue;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
                continue;
            }
            b'[' => {
                tokens.push(Token::LBracket);
                i += 1;
                continue;
            }
            b']' => {
                tokens.push(Token::RBracket);
                i += 1;
                continue;
            }
            b'.' => {
                tokens.push(Token::Dot);
                i += 1;
                continue;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
                continue;
            }
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
                continue;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
                continue;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
                continue;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
                continue;
            }
            b'%' => {
                tokens.push(Token::Percent);
                i += 1;
                continue;
            }
            b'!' => {
                tokens.push(Token::Bang);
                i += 1;
                continue;
            }
            b'=' => {
                tokens.push(Token::EqEq);
                i += 1;
                continue;
            }
            b'<' => {
                tokens.push(Token::Lt);
                i += 1;
                continue;
            }
            b'>' => {
                tokens.push(Token::Gt);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            let mut seen_dot = false;
            while i < len {
                let c = bytes.get(i).copied().unwrap_or(0);
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == b'.' && !seen_dot && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str = input.get(start..i).unwrap_or("0");
            if seen_dot {
                let f = num_str.parse::<f64>().map_err(|_| {
                    VaultError::BaseParse(format!("invalid float literal '{num_str}'"))
                })?;
                tokens.push(Token::Float(f));
            } else {
                let n = num_str.parse::<i64>().map_err(|_| {
                    VaultError::BaseParse(format!("invalid integer literal '{num_str}'"))
                })?;
                tokens.push(Token::Int(n));
            }
            continue;
        }

        // Identifiers (including Unicode letters for international property names)
        if let Some(rest) = input.get(i..) {
            if let Some(first_ch) = rest.chars().next() {
                if first_ch.is_alphabetic() || first_ch == '_' {
                    let start = i;
                    i += first_ch.len_utf8();
                    while i < len {
                        if let Some(tail) = input.get(i..) {
                            if let Some(ch) = tail.chars().next() {
                                if ch.is_alphanumeric() || ch == '_' {
                                    i += ch.len_utf8();
                                    continue;
                                }
                            }
                        }
                        break;
                    }
                    let word = input.get(start..i).unwrap_or("");
                    match word {
                        "true" | "TRUE" => tokens.push(Token::Bool(true)),
                        "false" | "FALSE" => tokens.push(Token::Bool(false)),
                        "null" | "NULL" => tokens.push(Token::Null),
                        "and" | "AND" => tokens.push(Token::AndAnd),
                        "or" | "OR" => tokens.push(Token::OrOr),
                        "not" | "NOT" => tokens.push(Token::Bang),
                        _ => tokens.push(Token::Ident(word.to_string())),
                    }
                    continue;
                }
            }
        }

        return Err(VaultError::BaseParse(format!(
            "unexpected character at byte {i} in expression: {input}"
        )));
    }

    Ok(tokens)
}

struct ExprParser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_or(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::BaseParse(
                "expression depth limit exceeded".into(),
            ));
        }
        let mut lhs = self.parse_and(depth + 1)?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.next();
            let rhs = self.parse_and(depth + 1)?;
            lhs = BaseExpr::Binary {
                op: BaseBinOp::Or,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::BaseParse(
                "expression depth limit exceeded".into(),
            ));
        }
        let mut lhs = self.parse_equality(depth + 1)?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            let rhs = self.parse_equality(depth + 1)?;
            lhs = BaseExpr::Binary {
                op: BaseBinOp::And,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        let mut lhs = self.parse_comparison(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::EqEq) => BaseBinOp::Eq,
                Some(Token::Ne) => BaseBinOp::Ne,
                _ => break,
            };
            self.next();
            let rhs = self.parse_comparison(depth + 1)?;
            lhs = BaseExpr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_comparison(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        let mut lhs = self.parse_additive(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => BaseBinOp::Lt,
                Some(Token::Le) => BaseBinOp::Le,
                Some(Token::Gt) => BaseBinOp::Gt,
                Some(Token::Ge) => BaseBinOp::Ge,
                _ => break,
            };
            self.next();
            let rhs = self.parse_additive(depth + 1)?;
            lhs = BaseExpr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_additive(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        let mut lhs = self.parse_multiplicative(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BaseBinOp::Add,
                Some(Token::Minus) => BaseBinOp::Sub,
                _ => break,
            };
            self.next();
            let rhs = self.parse_multiplicative(depth + 1)?;
            lhs = BaseExpr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        let mut lhs = self.parse_unary(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BaseBinOp::Mul,
                Some(Token::Slash) => BaseBinOp::Div,
                Some(Token::Percent) => BaseBinOp::Mod,
                _ => break,
            };
            self.next();
            let rhs = self.parse_unary(depth + 1)?;
            lhs = BaseExpr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::BaseParse(
                "expression depth limit exceeded".into(),
            ));
        }
        match self.peek() {
            Some(Token::Bang) => {
                self.next();
                let inner = self.parse_unary(depth + 1)?;
                Ok(BaseExpr::UnaryNot(Box::new(inner)))
            }
            Some(Token::Minus) => {
                self.next();
                let inner = self.parse_unary(depth + 1)?;
                Ok(BaseExpr::UnaryNeg(Box::new(inner)))
            }
            _ => self.parse_postfix(depth + 1),
        }
    }

    fn parse_postfix(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::BaseParse(
                "expression depth limit exceeded".into(),
            ));
        }
        let mut expr = self.parse_primary(depth + 1)?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.next();
                    let prop = match self.next() {
                        Some(Token::Ident(name)) => name.clone(),
                        _ => {
                            return Err(VaultError::BaseParse(
                                "expected identifier after '.'".into(),
                            ));
                        }
                    };
                    if matches!(self.peek(), Some(Token::LParen)) {
                        self.next();
                        let args = self.parse_arg_list(depth + 1)?;
                        expr = BaseExpr::MethodCall {
                            object: Box::new(expr),
                            method: prop,
                            args,
                        };
                    } else {
                        expr = BaseExpr::Member {
                            object: Box::new(expr),
                            property: prop,
                        };
                    }
                }
                Some(Token::LBracket) => {
                    self.next();
                    let index_expr = self.parse_or(depth + 1)?;
                    if !matches!(self.next(), Some(Token::RBracket)) {
                        return Err(VaultError::BaseParse("expected closing ']'".into()));
                    }
                    expr = BaseExpr::Index {
                        object: Box::new(expr),
                        index: Box::new(index_expr),
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<BaseExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::BaseParse(
                "expression depth limit exceeded".into(),
            ));
        }
        match self.next() {
            Some(Token::Int(i)) => Ok(BaseExpr::Literal(YamlValue::Int(*i))),
            Some(Token::Float(f)) => Ok(BaseExpr::Literal(YamlValue::Float(*f))),
            Some(Token::Str(s)) => Ok(BaseExpr::Literal(YamlValue::String(s.clone()))),
            Some(Token::Bool(b)) => Ok(BaseExpr::Literal(YamlValue::Bool(*b))),
            Some(Token::Null) => Ok(BaseExpr::Literal(YamlValue::Null)),
            Some(Token::Tag(t)) => Ok(BaseExpr::TagLit(t.clone())),
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let args = self.parse_arg_list(depth + 1)?;
                    Ok(BaseExpr::Call {
                        name: name.clone(),
                        args,
                    })
                } else {
                    Ok(BaseExpr::Ident(name.clone()))
                }
            }
            Some(Token::LParen) => {
                let inner = self.parse_or(depth + 1)?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::BaseParse("expected closing ')'".into()));
                }
                Ok(inner)
            }
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                if !matches!(self.peek(), Some(Token::RBracket)) {
                    loop {
                        items.push(self.parse_or(depth + 1)?);
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                            if matches!(self.peek(), Some(Token::RBracket)) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(VaultError::BaseParse("expected closing ']' in list".into()));
                }
                Ok(BaseExpr::List(items))
            }
            _ => Err(VaultError::BaseParse(
                "unexpected token or end of expression".into(),
            )),
        }
    }

    fn parse_arg_list(&mut self, depth: usize) -> Result<Vec<BaseExpr>, VaultError> {
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                args.push(self.parse_or(depth + 1)?);
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.next();
                    if matches!(self.peek(), Some(Token::RParen)) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        if !matches!(self.next(), Some(Token::RParen)) {
            return Err(VaultError::BaseParse("expected ')' after arguments".into()));
        }
        Ok(args)
    }
}

fn parse_base_expr(input: &str) -> Result<BaseExpr, VaultError> {
    let tokens = tokenize_base_expr(input)?;
    if tokens.is_empty() {
        return Err(VaultError::BaseParse("empty expression".into()));
    }
    let mut parser = ExprParser {
        tokens: &tokens,
        pos: 0,
    };
    let expr = parser.parse_or(0)?;
    if parser.pos < tokens.len() {
        return Err(VaultError::BaseParse(format!(
            "unexpected trailing tokens in expression: {input}"
        )));
    }
    Ok(expr)
}

#[derive(Debug, Clone)]
enum CompiledFilter {
    And(Vec<CompiledFilter>),
    Or(Vec<CompiledFilter>),
    Not(Vec<CompiledFilter>),
    Expr(BaseExpr),
}

struct CompiledBase {
    top_filter: Option<CompiledFilter>,
    formulas: BTreeMap<String, BaseExpr>,
    formula_order: Vec<String>,
}

fn compile_filter(filter: &BaseFilter) -> Result<CompiledFilter, VaultError> {
    match filter {
        BaseFilter::And { items } => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(compile_filter(item)?);
            }
            Ok(CompiledFilter::And(out))
        }
        BaseFilter::Or { items } => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(compile_filter(item)?);
            }
            Ok(CompiledFilter::Or(out))
        }
        BaseFilter::Not { items } => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(compile_filter(item)?);
            }
            Ok(CompiledFilter::Not(out))
        }
        BaseFilter::Expr { source } => Ok(CompiledFilter::Expr(parse_base_expr(source)?)),
    }
}

/// Compile every filter & formula AST and run strict deterministic 3-color DFS cycle detection
/// over formula references (`formula.<name>` and bare `<name>` references to declared formulas).
fn compile_and_validate_base(doc: &BaseDocument) -> Result<CompiledBase, VaultError> {
    let top_filter = match &doc.filters {
        Some(f) => Some(compile_filter(f)?),
        None => None,
    };

    for view in &doc.views {
        if let Some(vf) = &view.filters {
            let _ = compile_filter(vf)?;
        }
    }

    let mut formulas = BTreeMap::new();
    let formula_names: BTreeSet<String> = doc.formulas.keys().cloned().collect();
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (name, src) in &doc.formulas {
        let ast = parse_base_expr(src)?;
        let mut refs = BTreeSet::new();
        collect_formula_refs(&ast, &formula_names, &mut refs);
        deps.insert(name.clone(), refs);
        formulas.insert(name.clone(), ast);
    }

    let formula_order = topological_sort_formulas(&deps)?;

    Ok(CompiledBase {
        top_filter,
        formulas,
        formula_order,
    })
}

fn collect_formula_refs(
    expr: &BaseExpr,
    known_formulas: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match expr {
        BaseExpr::Literal(_) | BaseExpr::TagLit(_) => {}
        BaseExpr::Ident(name) => {
            if known_formulas.contains(name) {
                out.insert(name.clone());
            }
        }
        BaseExpr::Member { object, property } => {
            if matches!(object.as_ref(), BaseExpr::Ident(id) if id == "formula") {
                out.insert(property.clone());
            } else {
                collect_formula_refs(object, known_formulas, out);
            }
        }
        BaseExpr::Index { object, index } => {
            if matches!(object.as_ref(), BaseExpr::Ident(id) if id == "formula") {
                if let BaseExpr::Literal(YamlValue::String(s)) = index.as_ref() {
                    out.insert(s.clone());
                }
            }
            collect_formula_refs(object, known_formulas, out);
            collect_formula_refs(index, known_formulas, out);
        }
        BaseExpr::Call { args, .. } | BaseExpr::List(args) => {
            for a in args {
                collect_formula_refs(a, known_formulas, out);
            }
        }
        BaseExpr::MethodCall { object, args, .. } => {
            collect_formula_refs(object, known_formulas, out);
            for a in args {
                collect_formula_refs(a, known_formulas, out);
            }
        }
        BaseExpr::UnaryNot(inner) | BaseExpr::UnaryNeg(inner) => {
            collect_formula_refs(inner, known_formulas, out);
        }
        BaseExpr::Binary { left, right, .. } => {
            collect_formula_refs(left, known_formulas, out);
            collect_formula_refs(right, known_formulas, out);
        }
    }
}

/// Deterministic 3-color DFS returning topological evaluation order or `BaseFormulaCycle`.
fn topological_sort_formulas(
    deps: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<String>, VaultError> {
    // 0 = unvisited, 1 = visiting (gray), 2 = done (black)
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut order: Vec<String> = Vec::with_capacity(deps.len());

    fn dfs<'a>(
        node: &'a str,
        deps: &'a BTreeMap<String, BTreeSet<String>>,
        state: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<String>,
        order: &mut Vec<String>,
    ) -> Result<(), VaultError> {
        state.insert(node, 1);
        stack.push(node.to_string());

        if let Some(children) = deps.get(node) {
            for child in children {
                if !deps.contains_key(child) {
                    continue;
                }
                match state.get(child.as_str()).copied().unwrap_or(0) {
                    1 => {
                        let start_idx = stack.iter().position(|s| s == child).unwrap_or(0);
                        let mut cycle: Vec<String> = stack.get(start_idx..).unwrap_or(&[]).to_vec();
                        cycle.push(child.clone());
                        return Err(VaultError::BaseFormulaCycle(cycle));
                    }
                    0 => {
                        dfs(child.as_str(), deps, state, stack, order)?;
                    }
                    _ => {}
                }
            }
        }

        stack.pop();
        state.insert(node, 2);
        order.push(node.to_string());
        Ok(())
    }

    for name in deps.keys() {
        if state.get(name.as_str()).copied().unwrap_or(0) == 0 {
            dfs(name.as_str(), deps, &mut state, &mut stack, &mut order)?;
        }
    }

    Ok(order)
}

// ============================================================================
// Evaluation Engine
// ============================================================================

/// Evaluate a parsed `BaseDocument` view against an in-memory vault (`notes` + `graph`).
/// If `view_name` is `None`, the first view declared in the `.base` file is evaluated.
pub fn evaluate_base_view(
    doc: &BaseDocument,
    view_name: Option<&str>,
    notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
) -> Result<BaseViewResult, VaultError> {
    let compiled = compile_and_validate_base(doc)?;
    let view = select_view(doc, view_name)?;
    let view_filter = match &view.filters {
        Some(f) => Some(compile_filter(f)?),
        None => None,
    };

    let columns: Vec<String> = if !view.order.is_empty() {
        view.order.clone()
    } else {
        let mut defaults = vec!["file.name".to_string()];
        for fname in doc.formulas.keys() {
            defaults.push(format!("formula.{fname}"));
        }
        defaults
    };

    let column_labels: Vec<String> = columns
        .iter()
        .map(|col| {
            doc.properties
                .get(col)
                .and_then(|m| m.display_name.clone())
                .unwrap_or_else(|| col.clone())
        })
        .collect();

    // Parse column, sort, groupBy, and image selectors once
    let col_exprs: Vec<BaseExpr> = columns
        .iter()
        .map(|c| parse_base_expr(c).unwrap_or_else(|_| BaseExpr::Ident(c.clone())))
        .collect();
    let sort_exprs: Vec<(BaseExpr, bool)> = view
        .sort
        .iter()
        .map(|s| {
            let expr = parse_base_expr(&s.property)
                .unwrap_or_else(|_| BaseExpr::Ident(s.property.clone()));
            (expr, s.descending)
        })
        .collect();
    let group_expr = view.group_by.as_ref().map(|g| {
        let expr =
            parse_base_expr(&g.property).unwrap_or_else(|_| BaseExpr::Ident(g.property.clone()));
        (expr, g.descending)
    });
    let image_expr = view
        .image
        .as_ref()
        .map(|img| parse_base_expr(img).unwrap_or_else(|_| BaseExpr::Ident(img.clone())));

    struct CandidateRow {
        row: BaseRow,
        sort_keys: Vec<YamlValue>,
        group_key: Option<YamlValue>,
    }

    let mut candidates: Vec<CandidateRow> = Vec::new();

    for note in notes.values() {
        let mut formula_cache: BTreeMap<String, YamlValue> = BTreeMap::new();
        let mut formulas_computed = false;

        // Fast-path: check top-level filter before computing unused formulas if filter doesn't need them
        if let Some(tf) = &compiled.top_filter {
            if filter_references_formula(tf, &compiled.formulas) {
                compute_all_formulas(note, graph, &compiled, &mut formula_cache);
                formulas_computed = true;
            }
            if !eval_filter(tf, note, graph, &formula_cache) {
                continue;
            }
        }

        if let Some(vf) = &view_filter {
            if !formulas_computed && filter_references_formula(vf, &compiled.formulas) {
                compute_all_formulas(note, graph, &compiled, &mut formula_cache);
                formulas_computed = true;
            }
            if !eval_filter(vf, note, graph, &formula_cache) {
                continue;
            }
        }

        if !formulas_computed && !compiled.formula_order.is_empty() {
            compute_all_formulas(note, graph, &compiled, &mut formula_cache);
        }

        let mut cells = Vec::with_capacity(columns.len());
        let mut values = BTreeMap::new();
        for (col_name, col_expr) in columns.iter().zip(col_exprs.iter()) {
            let val = eval_expr(col_expr, note, graph, &formula_cache);
            values.insert(col_name.clone(), val.clone());
            cells.push(val);
        }

        let sort_keys: Vec<YamlValue> = sort_exprs
            .iter()
            .map(|(expr, _)| eval_expr(expr, note, graph, &formula_cache))
            .collect();

        let group_key = group_expr
            .as_ref()
            .map(|(expr, _)| eval_expr(expr, note, graph, &formula_cache));
        let group_str = group_key.as_ref().map(|v| {
            let s = v.display_string();
            if s.is_empty() {
                "(none)".to_string()
            } else {
                s
            }
        });

        let image = image_expr.as_ref().and_then(|expr| {
            let v = eval_expr(expr, note, graph, &formula_cache);
            let s = v.display_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        });

        candidates.push(CandidateRow {
            row: BaseRow {
                file: note.path.clone(),
                name: note.name.clone(),
                group: group_str,
                image,
                cells,
                values,
            },
            sort_keys,
            group_key,
        });
    }

    let total_matched = candidates.len();

    // Deterministic sort (respecting groupBy primary order if present, then sort keys, then file path)
    candidates.sort_by(|a, b| {
        if let Some((_, g_desc)) = &group_expr {
            let ga = a.group_key.as_ref().unwrap_or(&YamlValue::Null);
            let gb = b.group_key.as_ref().unwrap_or(&YamlValue::Null);
            let mut ord = cmp_yaml_values(ga, gb);
            if *g_desc {
                ord = ord.reverse();
            }
            if ord != Ordering::Equal {
                return ord;
            }
        }
        for (idx, (_, desc)) in sort_exprs.iter().enumerate() {
            let va = a.sort_keys.get(idx).unwrap_or(&YamlValue::Null);
            let vb = b.sort_keys.get(idx).unwrap_or(&YamlValue::Null);
            let mut ord = cmp_yaml_values(va, vb);
            if *desc {
                ord = ord.reverse();
            }
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.row.file.cmp(&b.row.file)
    });

    if let Some(lim) = view.limit {
        candidates.truncate(lim);
    }

    let mut rows: Vec<BaseRow> = Vec::with_capacity(candidates.len());
    let mut groups: Vec<BaseGroup> = Vec::new();

    if group_expr.is_some() {
        for cand in candidates {
            let gkey = cand
                .row
                .group
                .clone()
                .unwrap_or_else(|| "(none)".to_string());
            if groups.last().is_some_and(|g| g.key == gkey) {
                if let Some(last) = groups.last_mut() {
                    last.count += 1;
                    last.rows.push(cand.row.clone());
                }
            } else {
                groups.push(BaseGroup {
                    key: gkey,
                    count: 1,
                    rows: vec![cand.row.clone()],
                });
            }
            rows.push(cand.row);
        }
    } else {
        for cand in candidates {
            rows.push(cand.row);
        }
    }

    Ok(BaseViewResult {
        base_path: doc.path.clone(),
        view_name: view.name.clone(),
        view_type: view.view_type,
        columns,
        column_labels,
        total_matched,
        rows,
        groups,
    })
}

/// Parse raw `.base` YAML and evaluate the requested (or first) view immediately.
pub fn evaluate_base_yaml(
    base_path: &str,
    yaml_content: &str,
    view_name: Option<&str>,
    notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
) -> Result<BaseViewResult, VaultError> {
    let doc = parse_base(base_path, yaml_content)?;
    evaluate_base_view(&doc, view_name, notes, graph)
}

fn select_view<'a>(
    doc: &'a BaseDocument,
    view_name: Option<&str>,
) -> Result<&'a BaseViewSpec, VaultError> {
    match view_name {
        Some(wanted) if !wanted.trim().is_empty() => {
            let w = wanted.trim();
            doc.views
                .iter()
                .find(|v| v.name == w || v.name.eq_ignore_ascii_case(w))
                .ok_or_else(|| {
                    VaultError::BaseEval(format!(
                        "view '{w}' not found in '{}' (available: {})",
                        doc.path,
                        doc.views
                            .iter()
                            .map(|v| v.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                })
        }
        _ => doc
            .views
            .first()
            .ok_or_else(|| VaultError::BaseEval(format!("no views defined in '{}'", doc.path))),
    }
}

fn filter_references_formula(
    filter: &CompiledFilter,
    formulas: &BTreeMap<String, BaseExpr>,
) -> bool {
    if formulas.is_empty() {
        return false;
    }
    let known: BTreeSet<String> = formulas.keys().cloned().collect();
    fn check(f: &CompiledFilter, known: &BTreeSet<String>) -> bool {
        match f {
            CompiledFilter::And(items) | CompiledFilter::Or(items) | CompiledFilter::Not(items) => {
                items.iter().any(|it| check(it, known))
            }
            CompiledFilter::Expr(e) => {
                let mut refs = BTreeSet::new();
                collect_formula_refs(e, known, &mut refs);
                !refs.is_empty()
            }
        }
    }
    check(filter, &known)
}

fn compute_all_formulas(
    note: &Note,
    graph: &VaultGraph,
    compiled: &CompiledBase,
    cache: &mut BTreeMap<String, YamlValue>,
) {
    for name in &compiled.formula_order {
        if let Some(expr) = compiled.formulas.get(name) {
            let val = eval_expr(expr, note, graph, cache);
            cache.insert(name.clone(), val);
        }
    }
}

fn eval_filter(
    filter: &CompiledFilter,
    note: &Note,
    graph: &VaultGraph,
    formulas: &BTreeMap<String, YamlValue>,
) -> bool {
    match filter {
        CompiledFilter::And(items) => items
            .iter()
            .all(|it| eval_filter(it, note, graph, formulas)),
        CompiledFilter::Or(items) => items
            .iter()
            .any(|it| eval_filter(it, note, graph, formulas)),
        CompiledFilter::Not(items) => !items
            .iter()
            .any(|it| eval_filter(it, note, graph, formulas)),
        CompiledFilter::Expr(expr) => is_truthy(&eval_expr(expr, note, graph, formulas)),
    }
}

fn eval_expr(
    expr: &BaseExpr,
    note: &Note,
    graph: &VaultGraph,
    formulas: &BTreeMap<String, YamlValue>,
) -> YamlValue {
    match expr {
        BaseExpr::Literal(v) => v.clone(),
        BaseExpr::TagLit(tag) => YamlValue::Bool(note_has_tag(note, tag)),
        BaseExpr::Ident(name) => lookup_bare_ident(name, note, formulas),
        BaseExpr::List(items) => YamlValue::List(
            items
                .iter()
                .map(|it| eval_expr(it, note, graph, formulas))
                .collect(),
        ),
        BaseExpr::Member { object, property } => {
            eval_member(object, property, note, graph, formulas)
        }
        BaseExpr::Index { object, index } => {
            let idx_val = eval_expr(index, note, graph, formulas);
            if matches!(object.as_ref(), BaseExpr::Ident(id) if id == "formula") {
                if let Some(k) = idx_val.as_str() {
                    return formulas.get(k).cloned().unwrap_or(YamlValue::Null);
                }
            }
            if matches!(object.as_ref(), BaseExpr::Ident(id) if id == "note") {
                if let Some(k) = idx_val.as_str() {
                    return note.get_property(k).cloned().unwrap_or(YamlValue::Null);
                }
            }
            let obj_val = eval_expr(object, note, graph, formulas);
            match (&obj_val, &idx_val) {
                (YamlValue::List(items), YamlValue::Int(i)) if *i >= 0 => {
                    items.get(*i as usize).cloned().unwrap_or(YamlValue::Null)
                }
                (YamlValue::Map(map), YamlValue::String(k)) => {
                    map.get(k).cloned().unwrap_or(YamlValue::Null)
                }
                _ => YamlValue::Null,
            }
        }
        BaseExpr::Call { name, args } => eval_global_call(name, args, note, graph, formulas),
        BaseExpr::MethodCall {
            object,
            method,
            args,
        } => eval_method_call(object, method, args, note, graph, formulas),
        BaseExpr::UnaryNot(inner) => {
            YamlValue::Bool(!is_truthy(&eval_expr(inner, note, graph, formulas)))
        }
        BaseExpr::UnaryNeg(inner) => match eval_expr(inner, note, graph, formulas) {
            YamlValue::Int(i) => YamlValue::Int(i.saturating_neg()),
            YamlValue::Float(f) => {
                let v = -f;
                if v.is_finite() {
                    YamlValue::Float(v)
                } else {
                    YamlValue::Null
                }
            }
            _ => YamlValue::Null,
        },
        BaseExpr::Binary { op, left, right } => match op {
            BaseBinOp::And => {
                let l = is_truthy(&eval_expr(left, note, graph, formulas));
                if !l {
                    YamlValue::Bool(false)
                } else {
                    YamlValue::Bool(is_truthy(&eval_expr(right, note, graph, formulas)))
                }
            }
            BaseBinOp::Or => {
                let l = is_truthy(&eval_expr(left, note, graph, formulas));
                if l {
                    YamlValue::Bool(true)
                } else {
                    YamlValue::Bool(is_truthy(&eval_expr(right, note, graph, formulas)))
                }
            }
            _ => {
                let lv = eval_expr(left, note, graph, formulas);
                let rv = eval_expr(right, note, graph, formulas);
                eval_binary(*op, &lv, &rv)
            }
        },
    }
}

fn lookup_bare_ident(name: &str, note: &Note, formulas: &BTreeMap<String, YamlValue>) -> YamlValue {
    if let Some(prop) = note.get_property(name) {
        return prop.clone();
    }
    if name.eq_ignore_ascii_case("tags") {
        return YamlValue::List(
            note.tags
                .iter()
                .map(|t| YamlValue::String(t.clone()))
                .collect(),
        );
    }
    if name.eq_ignore_ascii_case("aliases") {
        return YamlValue::List(
            note.aliases
                .iter()
                .map(|a| YamlValue::String(a.clone()))
                .collect(),
        );
    }
    if let Some(fval) = formulas.get(name) {
        return fval.clone();
    }
    YamlValue::Null
}

fn eval_member(
    object: &BaseExpr,
    property: &str,
    note: &Note,
    graph: &VaultGraph,
    formulas: &BTreeMap<String, YamlValue>,
) -> YamlValue {
    if let BaseExpr::Ident(ns) = object {
        if ns == "file" {
            return eval_file_property(property, note, graph);
        }
        if ns == "formula" {
            return formulas.get(property).cloned().unwrap_or(YamlValue::Null);
        }
        if ns == "note" {
            return note
                .get_property(property)
                .cloned()
                .unwrap_or(YamlValue::Null);
        }
    }

    // Handle dotted nested property paths like `note.meta.owner` or `meta.owner`
    if let Some(dotted) = extract_dotted_path(object, property) {
        if let Some(rest) = dotted.strip_prefix("note.") {
            if let Some(v) = note.get_property(rest) {
                return v.clone();
            }
        }
    }

    let obj_val = eval_expr(object, note, graph, formulas);
    match property {
        "length" | "len" => match &obj_val {
            YamlValue::List(items) => YamlValue::Int(items.len() as i64),
            YamlValue::String(s) => YamlValue::Int(s.chars().count() as i64),
            YamlValue::Map(m) => YamlValue::Int(m.len() as i64),
            _ => YamlValue::Int(0),
        },
        _ => match &obj_val {
            YamlValue::Map(_) => obj_val
                .get_path(property)
                .cloned()
                .unwrap_or(YamlValue::Null),
            _ => YamlValue::Null,
        },
    }
}

fn extract_dotted_path(object: &BaseExpr, prop: &str) -> Option<String> {
    match object {
        BaseExpr::Ident(id) => Some(format!("{id}.{prop}")),
        BaseExpr::Member {
            object: inner,
            property: inner_prop,
        } => Some(format!(
            "{}.{prop}",
            extract_dotted_path(inner, inner_prop)?
        )),
        _ => None,
    }
}

fn eval_file_property(prop: &str, note: &Note, graph: &VaultGraph) -> YamlValue {
    match prop {
        "name" | "basename" => YamlValue::String(note.name.clone()),
        "path" => YamlValue::String(note.path.clone()),
        "folder" => YamlValue::String(note.folder.clone()),
        "ext" => {
            let ext = note.path.rsplit_once('.').map(|(_, e)| e).unwrap_or("md");
            YamlValue::String(ext.to_string())
        }
        "tags" => YamlValue::List(
            note.tags
                .iter()
                .map(|t| YamlValue::String(t.clone()))
                .collect(),
        ),
        "aliases" => YamlValue::List(
            note.aliases
                .iter()
                .map(|a| YamlValue::String(a.clone()))
                .collect(),
        ),
        "links" => {
            let mut targets: Vec<YamlValue> = Vec::with_capacity(note.links.len());
            let mut seen = BTreeSet::new();
            for link in &note.links {
                let item = link
                    .resolved_path
                    .clone()
                    .unwrap_or_else(|| link.target.clone());
                if seen.insert(item.clone()) {
                    targets.push(YamlValue::String(item));
                }
            }
            YamlValue::List(targets)
        }
        "backlinks" => {
            let list = graph
                .backlinks
                .get(&note.path)
                .map(|set| {
                    set.iter()
                        .map(|p| YamlValue::String(p.clone()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            YamlValue::List(list)
        }
        "embeds" => YamlValue::List(
            note.embeds
                .iter()
                .map(|e| {
                    YamlValue::String(e.resolved_path.clone().unwrap_or_else(|| e.target.clone()))
                })
                .collect(),
        ),
        "tasks" => YamlValue::List(
            note.tasks
                .iter()
                .map(|t| YamlValue::String(t.text.clone()))
                .collect(),
        ),
        "size" => YamlValue::Int(note.content.len() as i64),
        "mtime" => YamlValue::Int(note.mtime_ns),
        "link" => YamlValue::String(format!("[[{}|{}]]", note.path, note.name)),
        _ => YamlValue::Null,
    }
}

fn eval_method_call(
    object: &BaseExpr,
    method: &str,
    args: &[BaseExpr],
    note: &Note,
    graph: &VaultGraph,
    formulas: &BTreeMap<String, YamlValue>,
) -> YamlValue {
    // Namespace methods on `file.*`
    if let BaseExpr::Ident(ns) = object {
        if ns == "file" {
            let eval_args: Vec<YamlValue> = args
                .iter()
                .map(|a| eval_expr(a, note, graph, formulas))
                .collect();
            return match method {
                "hasTag" | "has_tag" => {
                    let matched = eval_args
                        .iter()
                        .filter_map(YamlValue::as_str)
                        .any(|tag| note_has_tag(note, tag));
                    YamlValue::Bool(matched)
                }
                "inFolder" | "in_folder" => {
                    let matched = eval_args
                        .iter()
                        .filter_map(YamlValue::as_str)
                        .any(|folder| note_in_folder(note, folder));
                    YamlValue::Bool(matched)
                }
                "hasLink" | "has_link" => {
                    let matched = eval_args
                        .iter()
                        .filter_map(YamlValue::as_str)
                        .any(|target| note_has_link(note, graph, target));
                    YamlValue::Bool(matched)
                }
                "hasProperty" | "has_property" => {
                    let matched = eval_args
                        .iter()
                        .filter_map(YamlValue::as_str)
                        .any(|prop| note.get_property(prop).is_some());
                    YamlValue::Bool(matched)
                }
                _ => YamlValue::Null,
            };
        }
    }

    let receiver = eval_expr(object, note, graph, formulas);
    let eval_args: Vec<YamlValue> = args
        .iter()
        .map(|a| eval_expr(a, note, graph, formulas))
        .collect();

    match method {
        "contains" => {
            let Some(needle) = eval_args.first() else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(value_contains(&receiver, needle, false))
        }
        "icontains" | "containsIgnoreCase" => {
            let Some(needle) = eval_args.first() else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(value_contains(&receiver, needle, true))
        }
        "containsAny" => {
            let matched = eval_args.iter().any(|n| value_contains(&receiver, n, true));
            YamlValue::Bool(matched)
        }
        "containsAll" => {
            let matched = eval_args.iter().all(|n| value_contains(&receiver, n, true));
            YamlValue::Bool(matched)
        }
        "startsWith" | "starts_with" => {
            let Some(prefix) = eval_args.first().map(YamlValue::display_string) else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(receiver.display_string().starts_with(&prefix))
        }
        "endsWith" | "ends_with" => {
            let Some(suffix) = eval_args.first().map(YamlValue::display_string) else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(receiver.display_string().ends_with(&suffix))
        }
        "isEmpty" | "is_empty" => {
            let empty = match &receiver {
                YamlValue::Null => true,
                YamlValue::String(s) => s.is_empty(),
                YamlValue::List(items) => items.is_empty(),
                YamlValue::Map(m) => m.is_empty(),
                _ => false,
            };
            YamlValue::Bool(empty)
        }
        "lower" | "toLowerCase" => YamlValue::String(receiver.display_string().to_lowercase()),
        "upper" | "toUpperCase" => YamlValue::String(receiver.display_string().to_uppercase()),
        "trim" => YamlValue::String(receiver.display_string().trim().to_string()),
        "replace" => {
            let from = eval_args
                .first()
                .map(YamlValue::display_string)
                .unwrap_or_default();
            let to = eval_args
                .get(1)
                .map(YamlValue::display_string)
                .unwrap_or_default();
            YamlValue::String(receiver.display_string().replace(&from, &to))
        }
        "join" => {
            let sep = eval_args
                .first()
                .map(YamlValue::display_string)
                .unwrap_or_else(|| ", ".to_string());
            match &receiver {
                YamlValue::List(items) => YamlValue::String(
                    items
                        .iter()
                        .map(YamlValue::display_string)
                        .collect::<Vec<_>>()
                        .join(&sep),
                ),
                other => YamlValue::String(other.display_string()),
            }
        }
        "round" => {
            let digits = eval_args
                .first()
                .and_then(YamlValue::as_i64)
                .unwrap_or(0)
                .clamp(0, 12) as i32;
            round_yaml_value(&receiver, digits)
        }
        "abs" => match receiver {
            YamlValue::Int(i) => YamlValue::Int(i.saturating_abs()),
            YamlValue::Float(f) if f.is_finite() => YamlValue::Float(f.abs()),
            _ => YamlValue::Null,
        },
        "floor" => receiver
            .as_f64()
            .filter(|f| f.is_finite())
            .map(|f| YamlValue::Int(f.floor() as i64))
            .unwrap_or(YamlValue::Null),
        "ceil" => receiver
            .as_f64()
            .filter(|f| f.is_finite())
            .map(|f| YamlValue::Int(f.ceil() as i64))
            .unwrap_or(YamlValue::Null),
        "toString" => YamlValue::String(receiver.display_string()),
        _ => YamlValue::Null,
    }
}

fn eval_global_call(
    name: &str,
    args: &[BaseExpr],
    note: &Note,
    graph: &VaultGraph,
    formulas: &BTreeMap<String, YamlValue>,
) -> YamlValue {
    let lower = name.to_ascii_lowercase();
    if lower == "if" || lower == "choice" {
        let Some(cond_expr) = args.first() else {
            return YamlValue::Null;
        };
        let cond = is_truthy(&eval_expr(cond_expr, note, graph, formulas));
        if cond {
            return args
                .get(1)
                .map(|e| eval_expr(e, note, graph, formulas))
                .unwrap_or(YamlValue::Null);
        } else {
            return args
                .get(2)
                .map(|e| eval_expr(e, note, graph, formulas))
                .unwrap_or(YamlValue::Null);
        }
    }

    let vals: Vec<YamlValue> = args
        .iter()
        .map(|a| eval_expr(a, note, graph, formulas))
        .collect();

    match lower.as_str() {
        "default" => {
            let first = vals.first().cloned().unwrap_or(YamlValue::Null);
            let fallback = vals.get(1).cloned().unwrap_or(YamlValue::Null);
            match &first {
                YamlValue::Null => fallback,
                YamlValue::String(s) if s.is_empty() => fallback,
                _ => first,
            }
        }
        "round" => {
            let Some(v) = vals.first() else {
                return YamlValue::Null;
            };
            let digits = vals
                .get(1)
                .and_then(YamlValue::as_i64)
                .unwrap_or(0)
                .clamp(0, 12) as i32;
            round_yaml_value(v, digits)
        }
        "abs" => match vals.first() {
            Some(YamlValue::Int(i)) => YamlValue::Int(i.saturating_abs()),
            Some(YamlValue::Float(f)) if f.is_finite() => YamlValue::Float(f.abs()),
            _ => YamlValue::Null,
        },
        "floor" => vals
            .first()
            .and_then(YamlValue::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| YamlValue::Int(f.floor() as i64))
            .unwrap_or(YamlValue::Null),
        "ceil" => vals
            .first()
            .and_then(YamlValue::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| YamlValue::Int(f.ceil() as i64))
            .unwrap_or(YamlValue::Null),
        "min" => {
            let mut best: Option<&YamlValue> = None;
            for v in &vals {
                if matches!(v, YamlValue::Null) {
                    continue;
                }
                best = match best {
                    None => Some(v),
                    Some(cur) => {
                        if cmp_yaml_values(v, cur) == Ordering::Less {
                            Some(v)
                        } else {
                            Some(cur)
                        }
                    }
                };
            }
            best.cloned().unwrap_or(YamlValue::Null)
        }
        "max" => {
            let mut best: Option<&YamlValue> = None;
            for v in &vals {
                if matches!(v, YamlValue::Null) {
                    continue;
                }
                best = match best {
                    None => Some(v),
                    Some(cur) => {
                        if cmp_yaml_values(v, cur) == Ordering::Greater {
                            Some(v)
                        } else {
                            Some(cur)
                        }
                    }
                };
            }
            best.cloned().unwrap_or(YamlValue::Null)
        }
        "lower" => vals
            .first()
            .map(|v| YamlValue::String(v.display_string().to_lowercase()))
            .unwrap_or(YamlValue::Null),
        "upper" => vals
            .first()
            .map(|v| YamlValue::String(v.display_string().to_uppercase()))
            .unwrap_or(YamlValue::Null),
        "length" | "len" => match vals.first() {
            Some(YamlValue::List(items)) => YamlValue::Int(items.len() as i64),
            Some(YamlValue::String(s)) => YamlValue::Int(s.chars().count() as i64),
            Some(YamlValue::Map(m)) => YamlValue::Int(m.len() as i64),
            _ => YamlValue::Int(0),
        },
        "contains" => match (vals.first(), vals.get(1)) {
            (Some(h), Some(n)) => YamlValue::Bool(value_contains(h, n, false)),
            _ => YamlValue::Bool(false),
        },
        "icontains" => match (vals.first(), vals.get(1)) {
            (Some(h), Some(n)) => YamlValue::Bool(value_contains(h, n, true)),
            _ => YamlValue::Bool(false),
        },
        "number" => match vals.first() {
            Some(YamlValue::Int(i)) => YamlValue::Int(*i),
            Some(YamlValue::Float(f)) if f.is_finite() => YamlValue::Float(*f),
            Some(YamlValue::String(s)) => {
                let t = s.trim();
                if let Ok(i) = t.parse::<i64>() {
                    YamlValue::Int(i)
                } else if let Ok(f) = t.parse::<f64>() {
                    if f.is_finite() {
                        YamlValue::Float(f)
                    } else {
                        YamlValue::Null
                    }
                } else {
                    YamlValue::Null
                }
            }
            _ => YamlValue::Null,
        },
        "string" => vals
            .first()
            .map(|v| YamlValue::String(v.display_string()))
            .unwrap_or(YamlValue::String(String::new())),
        "link" => {
            let target = vals
                .first()
                .map(YamlValue::display_string)
                .unwrap_or_default();
            if target.is_empty() {
                return YamlValue::Null;
            }
            match vals.get(1).map(YamlValue::display_string) {
                Some(alias) if !alias.is_empty() => {
                    YamlValue::String(format!("[[{target}|{alias}]]"))
                }
                _ => YamlValue::String(format!("[[{target}]]")),
            }
        }
        _ => YamlValue::Null,
    }
}

fn round_yaml_value(v: &YamlValue, digits: i32) -> YamlValue {
    let Some(f) = v.as_f64() else {
        return YamlValue::Null;
    };
    if !f.is_finite() {
        return YamlValue::Null;
    }
    if digits == 0 {
        return YamlValue::Int(f.round() as i64);
    }
    let factor = 10_f64.powi(digits);
    let rounded = (f * factor).round() / factor;
    if rounded.is_finite() {
        YamlValue::Float(rounded)
    } else {
        YamlValue::Null
    }
}

fn note_has_tag(note: &Note, raw_tag: &str) -> bool {
    let needle = raw_tag.trim().trim_start_matches('#').to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let prefix = format!("{needle}/");
    note.tags.iter().any(|t| {
        let tl = t.to_lowercase();
        tl == needle || tl.starts_with(&prefix)
    })
}

fn note_in_folder(note: &Note, raw_folder: &str) -> bool {
    let wanted = normalize_vault_path(raw_folder)
        .trim_matches('/')
        .to_lowercase();
    if wanted.is_empty() {
        return true;
    }
    let actual = note.folder.trim_matches('/').to_lowercase();
    actual == wanted || actual.starts_with(&format!("{wanted}/"))
}

fn note_has_link(note: &Note, graph: &VaultGraph, raw_target: &str) -> bool {
    let wanted = normalize_vault_path(raw_target)
        .trim_matches('/')
        .to_lowercase();
    if wanted.is_empty() {
        return false;
    }
    let wanted_no_md = wanted.strip_suffix(".md").unwrap_or(&wanted);

    // Check resolved outgoing edges first
    if let Some(outs) = graph.outgoing_links.get(&note.path) {
        for dst in outs {
            let dl = dst.to_lowercase();
            let dl_no_md = dl.strip_suffix(".md").unwrap_or(&dl);
            let stem = dl_no_md.rsplit('/').next().unwrap_or(dl_no_md);
            if dl == wanted || dl_no_md == wanted_no_md || stem == wanted_no_md {
                return true;
            }
        }
    }

    // Also match unresolved/raw wikilink targets
    for link in &note.links {
        let tl = normalize_vault_path(&link.target).to_lowercase();
        let tl_no_md = tl.strip_suffix(".md").unwrap_or(&tl);
        if tl == wanted || tl_no_md == wanted_no_md {
            return true;
        }
    }
    false
}

fn value_contains(haystack: &YamlValue, needle: &YamlValue, case_insensitive: bool) -> bool {
    match haystack {
        YamlValue::List(items) => {
            let needle_str = needle.display_string();
            let needle_clean = needle_str.trim().trim_start_matches('#');
            let needle_lower = needle_clean.to_lowercase();
            items.iter().any(|item| {
                if item == needle {
                    return true;
                }
                if let YamlValue::String(s) = item {
                    let s_clean = s.trim().trim_start_matches('#');
                    if case_insensitive {
                        let sl = s_clean.to_lowercase();
                        sl == needle_lower
                            || sl.starts_with(&format!("{needle_lower}/"))
                            || sl.strip_suffix(".md") == Some(needle_lower.as_str())
                    } else {
                        s_clean == needle_clean
                            || s_clean.starts_with(&format!("{needle_clean}/"))
                            || s_clean.strip_suffix(".md") == Some(needle_clean)
                            || s_clean.to_lowercase() == needle_lower
                    }
                } else {
                    false
                }
            })
        }
        YamlValue::String(s) => {
            let n = needle.display_string();
            if case_insensitive {
                s.to_lowercase().contains(&n.to_lowercase())
            } else {
                s.contains(&n)
            }
        }
        _ => false,
    }
}

fn eval_binary(op: BaseBinOp, left: &YamlValue, right: &YamlValue) -> YamlValue {
    match op {
        BaseBinOp::Eq => YamlValue::Bool(values_equal(left, right)),
        BaseBinOp::Ne => YamlValue::Bool(!values_equal(left, right)),
        BaseBinOp::Lt => YamlValue::Bool(cmp_yaml_values(left, right) == Ordering::Less),
        BaseBinOp::Le => YamlValue::Bool(matches!(
            cmp_yaml_values(left, right),
            Ordering::Less | Ordering::Equal
        )),
        BaseBinOp::Gt => YamlValue::Bool(cmp_yaml_values(left, right) == Ordering::Greater),
        BaseBinOp::Ge => YamlValue::Bool(matches!(
            cmp_yaml_values(left, right),
            Ordering::Greater | Ordering::Equal
        )),
        BaseBinOp::Add => match (left, right) {
            (YamlValue::Int(a), YamlValue::Int(b)) => match a.checked_add(*b) {
                Some(sum) => YamlValue::Int(sum),
                None => YamlValue::Float((*a as f64) + (*b as f64)),
            },
            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                let sum = a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0);
                if sum.is_finite() {
                    YamlValue::Float(sum)
                } else {
                    YamlValue::Null
                }
            }
            (YamlValue::String(a), b) => YamlValue::String(format!("{a}{}", b.display_string())),
            (a, YamlValue::String(b)) => YamlValue::String(format!("{}{b}", a.display_string())),
            _ => YamlValue::Null,
        },
        BaseBinOp::Sub => match (left, right) {
            (YamlValue::Int(a), YamlValue::Int(b)) => match a.checked_sub(*b) {
                Some(diff) => YamlValue::Int(diff),
                None => YamlValue::Float((*a as f64) - (*b as f64)),
            },
            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                let diff = a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0);
                if diff.is_finite() {
                    YamlValue::Float(diff)
                } else {
                    YamlValue::Null
                }
            }
            _ => YamlValue::Null,
        },
        BaseBinOp::Mul => match (left, right) {
            (YamlValue::Int(a), YamlValue::Int(b)) => match a.checked_mul(*b) {
                Some(prod) => YamlValue::Int(prod),
                None => {
                    let prod = (*a as f64) * (*b as f64);
                    if prod.is_finite() {
                        YamlValue::Float(prod)
                    } else {
                        YamlValue::Null
                    }
                }
            },
            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                let prod = a.as_f64().unwrap_or(0.0) * b.as_f64().unwrap_or(0.0);
                if prod.is_finite() {
                    YamlValue::Float(prod)
                } else {
                    YamlValue::Null
                }
            }
            _ => YamlValue::Null,
        },
        BaseBinOp::Div => {
            let (Some(a), Some(b)) = (left.as_f64(), right.as_f64()) else {
                return YamlValue::Null;
            };
            if b == 0.0 || !b.is_finite() {
                return YamlValue::Null;
            }
            let q = a / b;
            if !q.is_finite() {
                YamlValue::Null
            } else if q.fract() == 0.0 && q >= (i64::MIN as f64) && q <= (i64::MAX as f64) {
                YamlValue::Int(q as i64)
            } else {
                YamlValue::Float(q)
            }
        }
        BaseBinOp::Mod => match (left, right) {
            (YamlValue::Int(_), YamlValue::Int(0)) => YamlValue::Null,
            (YamlValue::Int(a), YamlValue::Int(b)) => a
                .checked_rem(*b)
                .map(YamlValue::Int)
                .unwrap_or(YamlValue::Null),
            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                let bv = b.as_f64().unwrap_or(0.0);
                if bv == 0.0 || !bv.is_finite() {
                    YamlValue::Null
                } else {
                    let r = a.as_f64().unwrap_or(0.0) % bv;
                    if r.is_finite() {
                        YamlValue::Float(r)
                    } else {
                        YamlValue::Null
                    }
                }
            }
            _ => YamlValue::Null,
        },
        BaseBinOp::And | BaseBinOp::Or => YamlValue::Bool(false),
    }
}

fn is_truthy(v: &YamlValue) -> bool {
    match v {
        YamlValue::Null => false,
        YamlValue::Bool(b) => *b,
        YamlValue::Int(i) => *i != 0,
        YamlValue::Float(f) => *f != 0.0 && f.is_finite(),
        YamlValue::String(s) => !s.is_empty(),
        YamlValue::List(items) => !items.is_empty(),
        YamlValue::Map(m) => !m.is_empty(),
    }
}

fn values_equal(a: &YamlValue, b: &YamlValue) -> bool {
    match (a, b) {
        (YamlValue::Null, YamlValue::Null) => true,
        (YamlValue::Bool(x), YamlValue::Bool(y)) => x == y,
        (YamlValue::Int(x), YamlValue::Int(y)) => x == y,
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            let fx = x.as_f64().unwrap_or(0.0);
            let fy = y.as_f64().unwrap_or(0.0);
            (fx - fy).abs() < 1e-12
        }
        (YamlValue::String(x), YamlValue::String(y)) => x == y,
        (YamlValue::List(x), YamlValue::List(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| values_equal(l, r))
        }
        _ => false,
    }
}

fn cmp_yaml_values(a: &YamlValue, b: &YamlValue) -> Ordering {
    match (a, b) {
        (YamlValue::Null, YamlValue::Null) => Ordering::Equal,
        (YamlValue::Null, _) => Ordering::Greater,
        (_, YamlValue::Null) => Ordering::Less,
        (YamlValue::Bool(x), YamlValue::Bool(y)) => x.cmp(y),
        (YamlValue::Int(x), YamlValue::Int(y)) => x.cmp(y),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            let fx = x.as_f64().unwrap_or(0.0);
            let fy = y.as_f64().unwrap_or(0.0);
            fx.total_cmp(&fy)
        }
        (YamlValue::String(x), YamlValue::String(y)) => x
            .to_lowercase()
            .cmp(&y.to_lowercase())
            .then_with(|| x.cmp(y)),
        (x, y) => x.display_string().cmp(&y.display_string()),
    }
}
