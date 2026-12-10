use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::parser::{diagnose_footnotes, normalize_vault_path, Note};
use crate::templates::parse_iso_date;
use crate::yaml::{parse_yaml_document, YamlValue};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

/// Default schema filenames auto-discovered at the root of a vault by `obsidian-rs lint`.
pub const DEFAULT_SCHEMA_FILENAMES: &[&str] = &[
    ".obsidian-rs-schema.json",
    ".obsidian-rs-schema.yaml",
    ".obsidian-rs-schema.yml",
];

/// Expected type of a YAML frontmatter property in a vault lint schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyType {
    String,
    Number,
    Boolean,
    Date,
    List,
    Enum,
}

impl PropertyType {
    pub fn as_str(self) -> &'static str {
        match self {
            PropertyType::String => "string",
            PropertyType::Number => "number",
            PropertyType::Boolean => "boolean",
            PropertyType::Date => "date",
            PropertyType::List => "list",
            PropertyType::Enum => "enum",
        }
    }

    fn parse_name(s: &str) -> Result<Self, VaultError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "string" | "str" | "text" => Ok(PropertyType::String),
            "number" | "num" | "int" | "integer" | "float" => Ok(PropertyType::Number),
            "boolean" | "bool" => Ok(PropertyType::Boolean),
            "date" | "iso_date" => Ok(PropertyType::Date),
            "list" | "array" => Ok(PropertyType::List),
            "enum" => Ok(PropertyType::Enum),
            other => Err(VaultError::Lint(format!(
                "unknown property type '{other}' (expected string|number|boolean|date|list|enum)"
            ))),
        }
    }
}

/// Validation constraints for a single YAML frontmatter property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertySchema {
    #[serde(rename = "type")]
    pub prop_type: PropertyType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_type: Option<Box<PropertyType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
    #[serde(default)]
    pub allow_null: bool,
}

impl PropertySchema {
    pub fn simple(prop_type: PropertyType) -> Self {
        Self {
            prop_type,
            pattern: None,
            enum_values: Vec::new(),
            item_type: None,
            min: None,
            max: None,
            min_length: None,
            max_length: None,
            allow_null: false,
        }
    }
}

/// A folder-scoped and/or tag-scoped frontmatter schema rule.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SchemaRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub properties: BTreeMap<String, PropertySchema>,
    #[serde(default)]
    pub forbid_unknown_properties: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_broken_links: Option<usize>,
}

/// Top-level vault schema validation and linting specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultLintSchema {
    #[serde(default)]
    pub rules: Vec<SchemaRule>,
    #[serde(default)]
    pub allowed_tags: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_nested_tags: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_broken_links: Option<usize>,
    #[serde(default = "default_true")]
    pub check_footnotes: bool,
    #[serde(default)]
    pub require_frontmatter: bool,
}

fn default_true() -> bool {
    true
}

impl Default for VaultLintSchema {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            allowed_tags: Vec::new(),
            allow_nested_tags: true,
            max_broken_links: None,
            check_footnotes: true,
            require_frontmatter: false,
        }
    }
}

/// Diagnostic severity emitted by the vault linter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintSeverity {
    Error,
    Warning,
}

/// Single deterministic schema or quality diagnostic emitted by `obsidian-rs lint`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LintViolation {
    pub path: String,
    pub severity: LintSeverity,
    pub code: String,
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    pub message: String,
}

/// Complete deterministic report returned by `obsidian-rs lint`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LintReport {
    pub passed: bool,
    pub notes_checked: usize,
    pub rules_evaluated: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub broken_link_count: usize,
    pub elapsed_ms: f64,
    pub violations: Vec<LintViolation>,
}

impl LintReport {
    /// Render the lint report as a clean, CI-friendly Markdown document.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        let status = if self.passed { "PASSED" } else { "FAILED" };
        out.push_str(&format!("# Vault Schema Lint Report — {status}\n\n"));
        out.push_str(&format!(
            "- **Notes checked:** {}\n- **Rules evaluated:** {}\n- **Errors:** {}\n- **Warnings:** {}\n- **Broken links:** {}\n- **Elapsed:** {:.2} ms\n\n",
            self.notes_checked,
            self.rules_evaluated,
            self.error_count,
            self.warning_count,
            self.broken_link_count,
            self.elapsed_ms
        ));
        if self.violations.is_empty() {
            out.push_str("No schema or quality violations found.\n");
            return out;
        }
        out.push_str(
            "| Severity | Path | Code | Rule | Property | Message |\n|---|---|---|---|---|---|\n",
        );
        for v in &self.violations {
            let sev = match v.severity {
                LintSeverity::Error => "error",
                LintSeverity::Warning => "warning",
            };
            let prop = v.property.as_deref().unwrap_or("-");
            out.push_str(&format!(
                "| {sev} | `{}` | `{}` | `{}` | `{}` | {} |\n",
                v.path,
                v.code,
                v.rule,
                prop,
                v.message.replace('|', "\\|")
            ));
        }
        out
    }
}

/// Parse a `VaultLintSchema` from JSON or YAML automatically.
pub fn parse_lint_schema(raw: &str) -> Result<VaultLintSchema, VaultError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(VaultLintSchema::default());
    }
    if trimmed.starts_with('{') {
        return parse_lint_schema_json(trimmed);
    }
    parse_lint_schema_yaml(trimmed)
}

/// Parse a `VaultLintSchema` from JSON.
pub fn parse_lint_schema_json(json: &str) -> Result<VaultLintSchema, VaultError> {
    let schema: VaultLintSchema = serde_json::from_str(json)
        .map_err(|e| VaultError::Lint(format!("invalid lint schema JSON: {e}")))?;
    validate_schema_patterns(&schema)?;
    Ok(schema)
}

/// Parse a `VaultLintSchema` from YAML using the built-in zero-panic YAML parser.
pub fn parse_lint_schema_yaml(yaml: &str) -> Result<VaultLintSchema, VaultError> {
    let lines: Vec<&str> = yaml.lines().collect();
    let doc = parse_yaml_document(&lines);
    let mut schema = VaultLintSchema::default();

    if let Some(v) = doc.get("allow_nested_tags").and_then(YamlValue::as_bool) {
        schema.allow_nested_tags = v;
    }
    if let Some(v) = doc.get("check_footnotes").and_then(YamlValue::as_bool) {
        schema.check_footnotes = v;
    }
    if let Some(v) = doc.get("require_frontmatter").and_then(YamlValue::as_bool) {
        schema.require_frontmatter = v;
    }
    if let Some(v) = doc.get("max_broken_links") {
        match v {
            YamlValue::Int(n) if *n >= 0 => schema.max_broken_links = Some(*n as usize),
            YamlValue::Null => schema.max_broken_links = None,
            _ => {
                return Err(VaultError::Lint(
                    "max_broken_links must be a non-negative integer".into(),
                ))
            }
        }
    }
    if let Some(tags) = doc.get("allowed_tags") {
        schema.allowed_tags = tags
            .to_string_list()
            .into_iter()
            .map(|t| t.trim().trim_start_matches('#').to_string())
            .filter(|t| !t.is_empty())
            .collect();
    }

    if let Some(rules_val) = doc.get("rules") {
        match rules_val {
            YamlValue::List(items) => {
                for (idx, item) in items.iter().enumerate() {
                    let map = item.as_map().ok_or_else(|| {
                        VaultError::Lint(format!("rules[{idx}] must be a YAML mapping"))
                    })?;
                    schema.rules.push(parse_yaml_schema_rule(map, idx)?);
                }
            }
            YamlValue::Map(map) => {
                for (name, val) in map {
                    let rule_map = val.as_map().ok_or_else(|| {
                        VaultError::Lint(format!("rule '{name}' must be a YAML mapping"))
                    })?;
                    let mut rule = parse_yaml_schema_rule(rule_map, 0)?;
                    if rule.name.is_empty() {
                        rule.name = name.clone();
                    }
                    schema.rules.push(rule);
                }
            }
            _ => {
                return Err(VaultError::Lint(
                    "schema 'rules' must be a list or mapping".into(),
                ))
            }
        }
    }

    validate_schema_patterns(&schema)?;
    Ok(schema)
}

fn parse_yaml_schema_rule(
    map: &BTreeMap<String, YamlValue>,
    idx: usize,
) -> Result<SchemaRule, VaultError> {
    let name = map
        .get("name")
        .map(YamlValue::display_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("rule_{}", idx + 1));
    let folder = map
        .get("folder")
        .map(YamlValue::display_string)
        .filter(|s| !s.is_empty());
    let tag = map
        .get("tag")
        .map(YamlValue::display_string)
        .map(|s| s.trim().trim_start_matches('#').to_string())
        .filter(|s| !s.is_empty());
    let required = map
        .get("required")
        .map(YamlValue::to_string_list)
        .unwrap_or_default();
    let forbid_unknown_properties = map
        .get("forbid_unknown_properties")
        .and_then(YamlValue::as_bool)
        .unwrap_or(false);
    let max_broken_links = match map.get("max_broken_links") {
        Some(YamlValue::Int(n)) if *n >= 0 => Some(*n as usize),
        Some(YamlValue::Null) | None => None,
        Some(_) => {
            return Err(VaultError::Lint(format!(
                "rule '{name}': max_broken_links must be a non-negative integer"
            )))
        }
    };

    let mut properties = BTreeMap::new();
    if let Some(props_val) = map.get("properties") {
        let props_map = props_val.as_map().ok_or_else(|| {
            VaultError::Lint(format!("rule '{name}': properties must be a mapping"))
        })?;
        for (prop_key, spec_val) in props_map {
            let spec = parse_yaml_property_schema(prop_key, spec_val)?;
            properties.insert(prop_key.clone(), spec);
        }
    }

    Ok(SchemaRule {
        name,
        folder,
        tag,
        required,
        properties,
        forbid_unknown_properties,
        max_broken_links,
    })
}

fn parse_yaml_property_schema(
    prop_key: &str,
    val: &YamlValue,
) -> Result<PropertySchema, VaultError> {
    if let YamlValue::String(type_str) = val {
        return Ok(PropertySchema::simple(PropertyType::parse_name(type_str)?));
    }
    let map = val.as_map().ok_or_else(|| {
        VaultError::Lint(format!(
            "property '{prop_key}' schema must be a type string or mapping"
        ))
    })?;
    let type_str = map
        .get("type")
        .map(YamlValue::display_string)
        .unwrap_or_else(|| "string".to_string());
    let prop_type = PropertyType::parse_name(&type_str)?;
    let pattern = map
        .get("pattern")
        .map(YamlValue::display_string)
        .filter(|s| !s.is_empty());
    let enum_values = map
        .get("enum_values")
        .or_else(|| map.get("enum"))
        .or_else(|| map.get("values"))
        .map(YamlValue::to_string_list)
        .unwrap_or_default();
    let item_type = match map.get("item_type") {
        Some(v) => Some(Box::new(PropertyType::parse_name(&v.display_string())?)),
        None => None,
    };
    let min = map.get("min").and_then(YamlValue::as_f64);
    let max = map.get("max").and_then(YamlValue::as_f64);
    let min_length = map.get("min_length").and_then(|v| match v {
        YamlValue::Int(n) if *n >= 0 => Some(*n as usize),
        _ => None,
    });
    let max_length = map.get("max_length").and_then(|v| match v {
        YamlValue::Int(n) if *n >= 0 => Some(*n as usize),
        _ => None,
    });
    let allow_null = map
        .get("allow_null")
        .and_then(YamlValue::as_bool)
        .unwrap_or(false);

    Ok(PropertySchema {
        prop_type,
        pattern,
        enum_values,
        item_type,
        min,
        max,
        min_length,
        max_length,
        allow_null,
    })
}

fn validate_schema_patterns(schema: &VaultLintSchema) -> Result<(), VaultError> {
    for rule in &schema.rules {
        for (prop, spec) in &rule.properties {
            if let Some(pat) = &spec.pattern {
                SimpleRegex::compile(pat).map_err(|e| {
                    VaultError::Lint(format!(
                        "invalid regex pattern for rule '{}' property '{}': {e}",
                        rule.name, prop
                    ))
                })?;
            }
        }
    }
    Ok(())
}

/// Lint an in-memory vault (`path -> content`) against a `VaultLintSchema`.
pub fn lint_vault(
    files: &BTreeMap<String, String>,
    schema: &VaultLintSchema,
) -> Result<LintReport, VaultError> {
    let idx = index_vault(files);
    lint_index(&idx, schema)
}

/// Load a schema from `schema_path` (or auto-discover `.obsidian-rs-schema.{json,yaml,yml}` in
/// `vault_dir`) and lint the vault directory on disk.
pub fn lint_directory(
    vault_dir: impl AsRef<Path>,
    schema_path: Option<&Path>,
) -> Result<LintReport, VaultError> {
    let root = vault_dir.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let schema = if let Some(sp) = schema_path {
        let raw = fs::read_to_string(sp).map_err(|source| VaultError::Io {
            path: sp.to_path_buf(),
            source,
        })?;
        parse_lint_schema(&raw)?
    } else {
        let mut discovered = None;
        for name in DEFAULT_SCHEMA_FILENAMES {
            let cand = root.join(name);
            if cand.is_file() {
                let raw = fs::read_to_string(&cand)
                    .map_err(|source| VaultError::Io { path: cand, source })?;
                discovered = Some(parse_lint_schema(&raw)?);
                break;
            }
        }
        discovered.unwrap_or_default()
    };

    let idx = index_directory(root)?;
    lint_index(&idx, &schema)
}

struct CompiledPropSchema {
    spec: PropertySchema,
    regex: Option<SimpleRegex>,
    enum_set: BTreeSet<String>,
}

struct CompiledRule {
    name: String,
    folder_prefix: Option<String>,
    tag: Option<String>,
    required: Vec<String>,
    properties: BTreeMap<String, CompiledPropSchema>,
    allowed_keys: BTreeSet<String>,
    forbid_unknown_properties: bool,
    max_broken_links: Option<usize>,
}

struct CompiledSchema {
    rules: Vec<CompiledRule>,
    allowed_tags_lower: Vec<String>,
    allow_nested_tags: bool,
    max_broken_links: Option<usize>,
    check_footnotes: bool,
    require_frontmatter: bool,
}

impl CompiledSchema {
    fn compile(schema: &VaultLintSchema) -> Result<Self, VaultError> {
        let mut compiled_rules = Vec::with_capacity(schema.rules.len());
        for rule in &schema.rules {
            let folder_prefix = rule.folder.as_deref().map(|f| {
                let norm = normalize_vault_path(f);
                norm.trim_end_matches('/').to_lowercase()
            });
            let tag = rule
                .tag
                .as_deref()
                .map(|t| t.trim().trim_start_matches('#').to_lowercase())
                .filter(|t| !t.is_empty());

            let mut props = BTreeMap::new();
            let mut allowed_keys: BTreeSet<String> = BTreeSet::new();
            for req in &rule.required {
                allowed_keys.insert(req.to_lowercase());
            }
            for std_key in ["tags", "tag", "aliases", "alias", "cssclasses", "cssclass"] {
                allowed_keys.insert(std_key.to_string());
            }

            for (k, spec) in &rule.properties {
                allowed_keys.insert(k.to_lowercase());
                let regex = match &spec.pattern {
                    Some(pat) => Some(SimpleRegex::compile(pat).map_err(|e| {
                        VaultError::Lint(format!(
                            "invalid regex pattern for rule '{}' property '{}': {e}",
                            rule.name, k
                        ))
                    })?),
                    None => None,
                };
                let enum_set: BTreeSet<String> = spec.enum_values.iter().cloned().collect();
                props.insert(
                    k.clone(),
                    CompiledPropSchema {
                        spec: spec.clone(),
                        regex,
                        enum_set,
                    },
                );
            }

            compiled_rules.push(CompiledRule {
                name: rule.name.clone(),
                folder_prefix,
                tag,
                required: rule.required.clone(),
                properties: props,
                allowed_keys,
                forbid_unknown_properties: rule.forbid_unknown_properties,
                max_broken_links: rule.max_broken_links,
            });
        }

        let allowed_tags_lower: Vec<String> = schema
            .allowed_tags
            .iter()
            .map(|t| t.trim().trim_start_matches('#').to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        Ok(Self {
            rules: compiled_rules,
            allowed_tags_lower,
            allow_nested_tags: schema.allow_nested_tags,
            max_broken_links: schema.max_broken_links,
            check_footnotes: schema.check_footnotes,
            require_frontmatter: schema.require_frontmatter,
        })
    }
}

/// Validate an indexed vault (`VaultIndex`) against a typed `VaultLintSchema`.
/// Automatically parallelizes across CPU cores for large vaults (100,000+ notes) while guaranteeing
/// 100% deterministic violation ordering.
pub fn lint_index(idx: &VaultIndex, schema: &VaultLintSchema) -> Result<LintReport, VaultError> {
    let t0 = Instant::now();
    let compiled = CompiledSchema::compile(schema)?;
    let notes: Vec<&Note> = idx.notes.values().collect();
    let notes_checked = notes.len();

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);

    let (mut violations, broken_link_count, rules_evaluated) =
        if notes.len() < 256 || worker_count <= 1 {
            evaluate_note_slice(&notes, &compiled)
        } else {
            let chunk_size = notes.len().div_ceil(worker_count);
            let mut all_v: Vec<LintViolation> = Vec::new();
            let mut total_broken = 0usize;
            let mut total_rules = 0usize;
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in notes.chunks(chunk_size) {
                    let compiled_ref = &compiled;
                    handles.push(scope.spawn(move || evaluate_note_slice(chunk, compiled_ref)));
                }
                for handle in handles {
                    if let Ok((v, b, r)) = handle.join() {
                        all_v.extend(v);
                        total_broken += b;
                        total_rules += r;
                    }
                }
            });
            (all_v, total_broken, total_rules)
        };

    // Vault-wide broken link threshold check
    if let Some(max_broken) = compiled.max_broken_links {
        if broken_link_count > max_broken {
            violations.push(LintViolation {
                path: "<vault>".to_string(),
                severity: LintSeverity::Error,
                code: "broken_link_threshold_exceeded".to_string(),
                rule: "vault.max_broken_links".to_string(),
                property: None,
                message: format!(
                    "vault has {broken_link_count} broken link(s), exceeding threshold {max_broken}"
                ),
            });
        }
    }

    violations.sort();

    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    for v in &violations {
        match v.severity {
            LintSeverity::Error => error_count += 1,
            LintSeverity::Warning => warning_count += 1,
        }
    }

    Ok(LintReport {
        passed: error_count == 0,
        notes_checked,
        rules_evaluated,
        error_count,
        warning_count,
        broken_link_count,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        violations,
    })
}

fn evaluate_note_slice(
    notes: &[&Note],
    schema: &CompiledSchema,
) -> (Vec<LintViolation>, usize, usize) {
    let mut violations = Vec::new();
    let mut total_broken = 0usize;
    let mut total_rules_eval = 0usize;

    for &note in notes {
        let note_broken = note
            .links
            .iter()
            .filter(|l| l.resolved_path.is_none() && !l.target.is_empty())
            .count()
            + note
                .embeds
                .iter()
                .filter(|e| e.resolved_path.is_none() && !e.target.is_empty())
                .count();
        total_broken += note_broken;

        if schema.require_frontmatter && note.frontmatter.is_empty() {
            violations.push(LintViolation {
                path: note.path.clone(),
                severity: LintSeverity::Error,
                code: "missing_frontmatter".to_string(),
                rule: "vault.require_frontmatter".to_string(),
                property: None,
                message: "note is missing required YAML frontmatter".to_string(),
            });
        }

        // Allowed tag taxonomy check
        if !schema.allowed_tags_lower.is_empty() {
            for tag in &note.tags {
                let tl = tag.to_lowercase();
                let allowed = schema.allowed_tags_lower.iter().any(|allowed_tag| {
                    tl == *allowed_tag
                        || (schema.allow_nested_tags
                            && tl.starts_with(allowed_tag.as_str())
                            && tl.as_bytes().get(allowed_tag.len()) == Some(&b'/'))
                });
                if !allowed {
                    violations.push(LintViolation {
                        path: note.path.clone(),
                        severity: LintSeverity::Error,
                        code: "disallowed_tag".to_string(),
                        rule: "vault.allowed_tags".to_string(),
                        property: Some("tags".to_string()),
                        message: format!("tag '#{tag}' is not in the allowed tag taxonomy"),
                    });
                }
            }
        }

        // Footnote diagnostics
        if schema.check_footnotes
            && (!note.footnote_refs.is_empty() || !note.footnote_defs.is_empty())
        {
            let diag = diagnose_footnotes(note);
            for missing in diag.missing_definitions {
                violations.push(LintViolation {
                    path: note.path.clone(),
                    severity: LintSeverity::Error,
                    code: "missing_footnote_definition".to_string(),
                    rule: "vault.footnotes".to_string(),
                    property: None,
                    message: format!(
                        "footnote reference '[^{missing}]' has no matching definition"
                    ),
                });
            }
            for unused in diag.unused_definitions {
                violations.push(LintViolation {
                    path: note.path.clone(),
                    severity: LintSeverity::Warning,
                    code: "unused_footnote_definition".to_string(),
                    rule: "vault.footnotes".to_string(),
                    property: None,
                    message: format!("footnote definition '[^{unused}]:' is never referenced"),
                });
            }
            for dup in diag.duplicate_definitions {
                violations.push(LintViolation {
                    path: note.path.clone(),
                    severity: LintSeverity::Error,
                    code: "duplicate_footnote_definition".to_string(),
                    rule: "vault.footnotes".to_string(),
                    property: None,
                    message: format!("footnote definition '[^{dup}]:' is defined multiple times"),
                });
            }
        }

        // Folder / tag scoped rules
        let folder_lower = note.folder.to_lowercase();
        for rule in &schema.rules {
            if !rule_matches_note(rule, &folder_lower, note) {
                continue;
            }
            total_rules_eval += 1;

            if let Some(max_b) = rule.max_broken_links {
                if note_broken > max_b {
                    violations.push(LintViolation {
                        path: note.path.clone(),
                        severity: LintSeverity::Error,
                        code: "broken_link_threshold_exceeded".to_string(),
                        rule: rule.name.clone(),
                        property: None,
                        message: format!(
                            "note has {note_broken} broken link(s), exceeding rule limit {max_b}"
                        ),
                    });
                }
            }

            // Required properties
            for req in &rule.required {
                if lookup_frontmatter_case_insensitive(&note.frontmatter, req).is_none() {
                    violations.push(LintViolation {
                        path: note.path.clone(),
                        severity: LintSeverity::Error,
                        code: "missing_required_property".to_string(),
                        rule: rule.name.clone(),
                        property: Some(req.clone()),
                        message: format!("missing required frontmatter property '{req}'"),
                    });
                }
            }

            // Typed property validation
            for (prop_name, cspec) in &rule.properties {
                if let Some(val) = lookup_frontmatter_case_insensitive(&note.frontmatter, prop_name)
                {
                    validate_property_value(
                        &note.path,
                        &rule.name,
                        prop_name,
                        val,
                        cspec,
                        &mut violations,
                    );
                }
            }

            // Unknown frontmatter keys check
            if rule.forbid_unknown_properties {
                for key in note.frontmatter.keys() {
                    if !rule.allowed_keys.contains(&key.to_lowercase()) {
                        violations.push(LintViolation {
                            path: note.path.clone(),
                            severity: LintSeverity::Error,
                            code: "unknown_property".to_string(),
                            rule: rule.name.clone(),
                            property: Some(key.clone()),
                            message: format!(
                                "unknown frontmatter property '{key}' forbidden by schema rule '{}'",
                                rule.name
                            ),
                        });
                    }
                }
            }
        }
    }

    (violations, total_broken, total_rules_eval)
}

fn rule_matches_note(rule: &CompiledRule, note_folder_lower: &str, note: &Note) -> bool {
    if let Some(ref fp) = rule.folder_prefix {
        if !fp.is_empty() {
            let matches_folder = note_folder_lower == *fp
                || (note_folder_lower.starts_with(fp.as_str())
                    && note_folder_lower.as_bytes().get(fp.len()) == Some(&b'/'));
            if !matches_folder {
                return false;
            }
        }
    }
    if let Some(ref tag) = rule.tag {
        if !note.has_tag(tag) {
            return false;
        }
    }
    true
}

fn lookup_frontmatter_case_insensitive<'a>(
    fm: &'a BTreeMap<String, YamlValue>,
    key: &str,
) -> Option<&'a YamlValue> {
    if let Some(v) = fm.get(key) {
        return Some(v);
    }
    let lower = key.to_lowercase();
    fm.iter()
        .find(|(k, _)| k.to_lowercase() == lower)
        .map(|(_, v)| v)
}

fn validate_property_value(
    path: &str,
    rule_name: &str,
    prop_name: &str,
    val: &YamlValue,
    cspec: &CompiledPropSchema,
    violations: &mut Vec<LintViolation>,
) {
    if matches!(val, YamlValue::Null) {
        if cspec.spec.allow_null {
            return;
        }
        violations.push(LintViolation {
            path: path.to_string(),
            severity: LintSeverity::Error,
            code: "invalid_property_type".to_string(),
            rule: rule_name.to_string(),
            property: Some(prop_name.to_string()),
            message: format!(
                "property '{prop_name}' is null, expected {}",
                cspec.spec.prop_type.as_str()
            ),
        });
        return;
    }

    match cspec.spec.prop_type {
        PropertyType::String => match val {
            YamlValue::String(s) => {
                check_string_constraints(path, rule_name, prop_name, s, cspec, violations);
            }
            other => {
                violations.push(type_mismatch_violation(
                    path,
                    rule_name,
                    prop_name,
                    "string",
                    yaml_type_name(other),
                ));
            }
        },
        PropertyType::Number => match val {
            YamlValue::Int(n) => {
                check_number_bounds(path, rule_name, prop_name, *n as f64, cspec, violations);
            }
            YamlValue::Float(f) => {
                check_number_bounds(path, rule_name, prop_name, *f, cspec, violations);
            }
            other => {
                violations.push(type_mismatch_violation(
                    path,
                    rule_name,
                    prop_name,
                    "number",
                    yaml_type_name(other),
                ));
            }
        },
        PropertyType::Boolean => {
            if !matches!(val, YamlValue::Bool(_)) {
                violations.push(type_mismatch_violation(
                    path,
                    rule_name,
                    prop_name,
                    "boolean",
                    yaml_type_name(val),
                ));
            }
        }
        PropertyType::Date => match val {
            YamlValue::String(s) => {
                if parse_iso_date(s.trim()).is_err() {
                    violations.push(LintViolation {
                        path: path.to_string(),
                        severity: LintSeverity::Error,
                        code: "invalid_property_type".to_string(),
                        rule: rule_name.to_string(),
                        property: Some(prop_name.to_string()),
                        message: format!(
                            "property '{prop_name}' value '{s}' is not a valid ISO date (YYYY-MM-DD)"
                        ),
                    });
                } else if let Some(re) = &cspec.regex {
                    if !re.is_match(s) {
                        violations.push(LintViolation {
                            path: path.to_string(),
                            severity: LintSeverity::Error,
                            code: "pattern_mismatch".to_string(),
                            rule: rule_name.to_string(),
                            property: Some(prop_name.to_string()),
                            message: format!(
                                "property '{prop_name}' value '{s}' does not match pattern '{}'",
                                cspec.spec.pattern.as_deref().unwrap_or("")
                            ),
                        });
                    }
                }
            }
            other => {
                violations.push(type_mismatch_violation(
                    path,
                    rule_name,
                    prop_name,
                    "date",
                    yaml_type_name(other),
                ));
            }
        },
        PropertyType::List => match val {
            YamlValue::List(items) => {
                if let Some(min_len) = cspec.spec.min_length {
                    if items.len() < min_len {
                        violations.push(LintViolation {
                            path: path.to_string(),
                            severity: LintSeverity::Error,
                            code: "length_out_of_bounds".to_string(),
                            rule: rule_name.to_string(),
                            property: Some(prop_name.to_string()),
                            message: format!(
                                "list '{prop_name}' has {} item(s), fewer than min_length {min_len}",
                                items.len()
                            ),
                        });
                    }
                }
                if let Some(max_len) = cspec.spec.max_length {
                    if items.len() > max_len {
                        violations.push(LintViolation {
                            path: path.to_string(),
                            severity: LintSeverity::Error,
                            code: "length_out_of_bounds".to_string(),
                            rule: rule_name.to_string(),
                            property: Some(prop_name.to_string()),
                            message: format!(
                                "list '{prop_name}' has {} item(s), exceeding max_length {max_len}",
                                items.len()
                            ),
                        });
                    }
                }
                for (idx, item) in items.iter().enumerate() {
                    if let Some(item_ty) = &cspec.spec.item_type {
                        let ok = match **item_ty {
                            PropertyType::String => matches!(item, YamlValue::String(_)),
                            PropertyType::Number => {
                                matches!(item, YamlValue::Int(_) | YamlValue::Float(_))
                            }
                            PropertyType::Boolean => matches!(item, YamlValue::Bool(_)),
                            PropertyType::Date => {
                                matches!(item, YamlValue::String(s) if parse_iso_date(s.trim()).is_ok())
                            }
                            PropertyType::List => matches!(item, YamlValue::List(_)),
                            PropertyType::Enum => {
                                cspec.enum_set.is_empty()
                                    || cspec.enum_set.contains(&item.display_string())
                            }
                        };
                        if !ok {
                            violations.push(LintViolation {
                                path: path.to_string(),
                                severity: LintSeverity::Error,
                                code: "invalid_property_type".to_string(),
                                rule: rule_name.to_string(),
                                property: Some(format!("{prop_name}[{idx}]")),
                                message: format!(
                                    "list item '{prop_name}[{idx}]' has type {}, expected {}",
                                    yaml_type_name(item),
                                    item_ty.as_str()
                                ),
                            });
                        }
                    }
                    if let Some(re) = &cspec.regex {
                        let s = item.display_string();
                        if !re.is_match(&s) {
                            violations.push(LintViolation {
                                path: path.to_string(),
                                severity: LintSeverity::Error,
                                code: "pattern_mismatch".to_string(),
                                rule: rule_name.to_string(),
                                property: Some(format!("{prop_name}[{idx}]")),
                                message: format!(
                                    "list item '{prop_name}[{idx}]' value '{s}' does not match pattern '{}'",
                                    cspec.spec.pattern.as_deref().unwrap_or("")
                                ),
                            });
                        }
                    }
                }
            }
            other => {
                violations.push(type_mismatch_violation(
                    path,
                    rule_name,
                    prop_name,
                    "list",
                    yaml_type_name(other),
                ));
            }
        },
        PropertyType::Enum => {
            let s = match val {
                YamlValue::String(s) => s.clone(),
                YamlValue::Int(i) => i.to_string(),
                YamlValue::Bool(b) => b.to_string(),
                other => {
                    violations.push(type_mismatch_violation(
                        path,
                        rule_name,
                        prop_name,
                        "enum",
                        yaml_type_name(other),
                    ));
                    return;
                }
            };
            if !cspec.enum_set.is_empty() && !cspec.enum_set.contains(&s) {
                violations.push(LintViolation {
                    path: path.to_string(),
                    severity: LintSeverity::Error,
                    code: "invalid_enum_value".to_string(),
                    rule: rule_name.to_string(),
                    property: Some(prop_name.to_string()),
                    message: format!(
                        "property '{prop_name}' value '{s}' is not one of {:?}",
                        cspec.spec.enum_values
                    ),
                });
            }
        }
    }
}

fn check_string_constraints(
    path: &str,
    rule_name: &str,
    prop_name: &str,
    s: &str,
    cspec: &CompiledPropSchema,
    violations: &mut Vec<LintViolation>,
) {
    let char_len = s.chars().count();
    if let Some(min_len) = cspec.spec.min_length {
        if char_len < min_len {
            violations.push(LintViolation {
                path: path.to_string(),
                severity: LintSeverity::Error,
                code: "length_out_of_bounds".to_string(),
                rule: rule_name.to_string(),
                property: Some(prop_name.to_string()),
                message: format!(
                    "property '{prop_name}' length {char_len} is shorter than min_length {min_len}"
                ),
            });
        }
    }
    if let Some(max_len) = cspec.spec.max_length {
        if char_len > max_len {
            violations.push(LintViolation {
                path: path.to_string(),
                severity: LintSeverity::Error,
                code: "length_out_of_bounds".to_string(),
                rule: rule_name.to_string(),
                property: Some(prop_name.to_string()),
                message: format!(
                    "property '{prop_name}' length {char_len} exceeds max_length {max_len}"
                ),
            });
        }
    }
    if let Some(re) = &cspec.regex {
        if !re.is_match(s) {
            violations.push(LintViolation {
                path: path.to_string(),
                severity: LintSeverity::Error,
                code: "pattern_mismatch".to_string(),
                rule: rule_name.to_string(),
                property: Some(prop_name.to_string()),
                message: format!(
                    "property '{prop_name}' value '{s}' does not match pattern '{}'",
                    cspec.spec.pattern.as_deref().unwrap_or("")
                ),
            });
        }
    }
}

fn check_number_bounds(
    path: &str,
    rule_name: &str,
    prop_name: &str,
    n: f64,
    cspec: &CompiledPropSchema,
    violations: &mut Vec<LintViolation>,
) {
    if let Some(min) = cspec.spec.min {
        if n < min {
            violations.push(LintViolation {
                path: path.to_string(),
                severity: LintSeverity::Error,
                code: "number_out_of_bounds".to_string(),
                rule: rule_name.to_string(),
                property: Some(prop_name.to_string()),
                message: format!("property '{prop_name}' value {n} is below minimum {min}"),
            });
        }
    }
    if let Some(max) = cspec.spec.max {
        if n > max {
            violations.push(LintViolation {
                path: path.to_string(),
                severity: LintSeverity::Error,
                code: "number_out_of_bounds".to_string(),
                rule: rule_name.to_string(),
                property: Some(prop_name.to_string()),
                message: format!("property '{prop_name}' value {n} exceeds maximum {max}"),
            });
        }
    }
}

fn type_mismatch_violation(
    path: &str,
    rule_name: &str,
    prop_name: &str,
    expected: &str,
    got: &str,
) -> LintViolation {
    LintViolation {
        path: path.to_string(),
        severity: LintSeverity::Error,
        code: "invalid_property_type".to_string(),
        rule: rule_name.to_string(),
        property: Some(prop_name.to_string()),
        message: format!("property '{prop_name}' has type {got}, expected {expected}"),
    }
}

fn yaml_type_name(v: &YamlValue) -> &'static str {
    match v {
        YamlValue::Null => "null",
        YamlValue::Bool(_) => "boolean",
        YamlValue::Int(_) | YamlValue::Float(_) => "number",
        YamlValue::String(_) => "string",
        YamlValue::List(_) => "list",
        YamlValue::Map(_) => "map",
    }
}

// ============================================================================
// ReDoS-Proof Pure-Rust Linear-Time Thompson NFA Regex Engine
// ============================================================================

const MAX_REGEX_PATTERN_LEN: usize = 2048;
const MAX_REGEX_QUANTIFIER: usize = 128;
const MAX_REGEX_INSTRUCTIONS: usize = 8192;

#[derive(Debug, Clone)]
enum CharMatcher {
    Literal(char),
    AnyNonNewline,
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
        builtins: Vec<CharMatcher>,
    },
}

impl CharMatcher {
    fn matches(&self, ch: char) -> bool {
        match self {
            CharMatcher::Literal(c) => ch == *c,
            CharMatcher::AnyNonNewline => ch != '\n',
            CharMatcher::Digit => ch.is_ascii_digit(),
            CharMatcher::NonDigit => !ch.is_ascii_digit(),
            CharMatcher::Word => ch.is_ascii_alphanumeric() || ch == '_',
            CharMatcher::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            CharMatcher::Space => ch.is_whitespace(),
            CharMatcher::NonSpace => !ch.is_whitespace(),
            CharMatcher::Class {
                negated,
                ranges,
                builtins,
            } => {
                let hit = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi)
                    || builtins.iter().any(|b| b.matches(ch));
                if *negated {
                    !hit
                } else {
                    hit
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum RegexAst {
    Empty,
    Matcher(CharMatcher),
    StartAnchor,
    EndAnchor,
    Concat(Vec<RegexAst>),
    Alt(Vec<RegexAst>),
    Repeat {
        inner: Box<RegexAst>,
        min: usize,
        max: Option<usize>,
    },
}

#[derive(Debug, Clone)]
enum NfaInst {
    Consume(CharMatcher),
    StartAnchor,
    EndAnchor,
    Split(usize, usize),
    Jmp(usize),
    Match,
}

/// Pure-Rust, zero-unsafe, ReDoS-proof O(N*M) Thompson NFA regex engine.
#[derive(Debug, Clone)]
pub struct SimpleRegex {
    program: Vec<NfaInst>,
    anchored_start: bool,
}

impl SimpleRegex {
    /// Compile a regex pattern supporting `^`, `$`, `.`, `[]`, `[^]`, `\d\w\s`, `()`, `|`, `*+?{m,n}`.
    pub fn compile(pattern: &str) -> Result<Self, String> {
        if pattern.len() > MAX_REGEX_PATTERN_LEN {
            return Err(format!(
                "regex pattern exceeds max length {MAX_REGEX_PATTERN_LEN}"
            ));
        }
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = RegexParser { chars, pos: 0 };
        let ast = parser.parse_alt()?;
        if parser.pos < parser.chars.len() {
            return Err(format!(
                "unexpected character '{}' at offset {}",
                parser.chars.get(parser.pos).copied().unwrap_or('?'),
                parser.pos
            ));
        }
        let anchored_start = ast_starts_with_caret(&ast);
        let mut program = Vec::new();
        compile_ast(&ast, &mut program)?;
        program.push(NfaInst::Match);
        if program.len() > MAX_REGEX_INSTRUCTIONS {
            return Err(format!(
                "compiled regex exceeds instruction limit {MAX_REGEX_INSTRUCTIONS}"
            ));
        }
        Ok(Self {
            program,
            anchored_start,
        })
    }

    /// Return `true` if the pattern matches anywhere in `text` (or from the start if `^`-anchored).
    pub fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        if self.anchored_start {
            return self.run_from(&chars, 0);
        }
        for start in 0..=chars.len() {
            if self.run_from(&chars, start) {
                return true;
            }
        }
        false
    }

    fn run_from(&self, chars: &[char], start_idx: usize) -> bool {
        let prog_len = self.program.len();
        let mut seen_epoch = vec![0u32; prog_len];
        let mut epoch: u32 = 1;
        let mut cur_states: Vec<usize> = Vec::with_capacity(32);
        let mut next_states: Vec<usize> = Vec::with_capacity(32);

        self.add_state(
            0,
            start_idx,
            chars.len(),
            &mut cur_states,
            &mut seen_epoch,
            epoch,
        );

        let mut pos = start_idx;
        loop {
            if cur_states
                .iter()
                .any(|&pc| matches!(self.program.get(pc), Some(NfaInst::Match)))
            {
                return true;
            }
            let Some(&ch) = chars.get(pos) else {
                break;
            };
            epoch = epoch.wrapping_add(1);
            if epoch == 0 {
                seen_epoch.fill(0);
                epoch = 1;
            }
            next_states.clear();
            let next_pos = pos + 1;
            for &pc in &cur_states {
                if let Some(NfaInst::Consume(matcher)) = self.program.get(pc) {
                    if matcher.matches(ch) {
                        self.add_state(
                            pc + 1,
                            next_pos,
                            chars.len(),
                            &mut next_states,
                            &mut seen_epoch,
                            epoch,
                        );
                    }
                }
            }
            std::mem::swap(&mut cur_states, &mut next_states);
            if cur_states.is_empty() {
                break;
            }
            pos = next_pos;
        }
        false
    }

    fn add_state(
        &self,
        initial_pc: usize,
        pos: usize,
        text_len: usize,
        list: &mut Vec<usize>,
        seen_epoch: &mut [u32],
        epoch: u32,
    ) {
        let mut stack = vec![initial_pc];
        while let Some(pc) = stack.pop() {
            if pc >= self.program.len() {
                continue;
            }
            if seen_epoch.get(pc).copied() == Some(epoch) {
                continue;
            }
            if let Some(slot) = seen_epoch.get_mut(pc) {
                *slot = epoch;
            }
            match self.program.get(pc) {
                Some(NfaInst::Jmp(target)) => stack.push(*target),
                Some(NfaInst::Split(a, b)) => {
                    stack.push(*b);
                    stack.push(*a);
                }
                Some(NfaInst::StartAnchor) => {
                    if pos == 0 {
                        stack.push(pc + 1);
                    }
                }
                Some(NfaInst::EndAnchor) => {
                    if pos == text_len {
                        stack.push(pc + 1);
                    }
                }
                Some(NfaInst::Consume(_)) | Some(NfaInst::Match) => {
                    list.push(pc);
                }
                None => {}
            }
        }
    }
}

fn ast_starts_with_caret(ast: &RegexAst) -> bool {
    match ast {
        RegexAst::StartAnchor => true,
        RegexAst::Concat(parts) => parts.first().is_some_and(ast_starts_with_caret),
        _ => false,
    }
}

struct RegexParser {
    chars: Vec<char>,
    pos: usize,
}

impl RegexParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<RegexAst, String> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            Ok(branches.into_iter().next().unwrap_or(RegexAst::Empty))
        } else {
            Ok(RegexAst::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<RegexAst, String> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            items.push(self.parse_quantified()?);
        }
        match items.len() {
            0 => Ok(RegexAst::Empty),
            1 => Ok(items.into_iter().next().unwrap_or(RegexAst::Empty)),
            _ => Ok(RegexAst::Concat(items)),
        }
    }

    fn parse_quantified(&mut self) -> Result<RegexAst, String> {
        let mut atom = self.parse_atom()?;
        while let Some(q) = self.peek() {
            match q {
                '*' => {
                    self.next();
                    if self.peek() == Some('?') {
                        self.next();
                    }
                    atom = RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: None,
                    };
                }
                '+' => {
                    self.next();
                    if self.peek() == Some('?') {
                        self.next();
                    }
                    atom = RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 1,
                        max: None,
                    };
                }
                '?' => {
                    self.next();
                    if self.peek() == Some('?') {
                        self.next();
                    }
                    atom = RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: Some(1),
                    };
                }
                '{' => {
                    let (min, max) = self.parse_braced_quantifier()?;
                    if self.peek() == Some('?') {
                        self.next();
                    }
                    atom = RegexAst::Repeat {
                        inner: Box::new(atom),
                        min,
                        max,
                    };
                }
                _ => break,
            }
        }
        Ok(atom)
    }

    fn parse_braced_quantifier(&mut self) -> Result<(usize, Option<usize>), String> {
        self.next(); // consume '{'
        let min = self.read_uint()?;
        if min > MAX_REGEX_QUANTIFIER {
            return Err(format!(
                "regex quantifier {{{min}}} exceeds limit {MAX_REGEX_QUANTIFIER}"
            ));
        }
        match self.peek() {
            Some('}') => {
                self.next();
                Ok((min, Some(min)))
            }
            Some(',') => {
                self.next();
                if self.peek() == Some('}') {
                    self.next();
                    Ok((min, None))
                } else {
                    let max = self.read_uint()?;
                    if max > MAX_REGEX_QUANTIFIER {
                        return Err(format!(
                            "regex quantifier max {max} exceeds limit {MAX_REGEX_QUANTIFIER}"
                        ));
                    }
                    if max < min {
                        return Err(format!("regex quantifier {{{min},{max}}} has max < min"));
                    }
                    if self.next() != Some('}') {
                        return Err("expected '}' closing quantifier".into());
                    }
                    Ok((min, Some(max)))
                }
            }
            _ => Err("invalid braced quantifier syntax".into()),
        }
    }

    fn read_uint(&mut self) -> Result<usize, String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.next();
        }
        if self.pos == start {
            return Err("expected integer inside quantifier".into());
        }
        let s: String = self
            .chars
            .get(start..self.pos)
            .unwrap_or(&[])
            .iter()
            .collect();
        s.parse::<usize>()
            .map_err(|_| format!("invalid quantifier integer '{s}'"))
    }

    fn parse_atom(&mut self) -> Result<RegexAst, String> {
        match self.next() {
            Some('^') => Ok(RegexAst::StartAnchor),
            Some('$') => Ok(RegexAst::EndAnchor),
            Some('.') => Ok(RegexAst::Matcher(CharMatcher::AnyNonNewline)),
            Some('(') => {
                // Support optional non-capturing `(?:...)`
                if self.peek() == Some('?') && self.chars.get(self.pos + 1) == Some(&':') {
                    self.pos += 2;
                }
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err("unclosed '(' in regex".into());
                }
                Ok(inner)
            }
            Some('[') => self.parse_char_class(),
            Some('\\') => Ok(RegexAst::Matcher(self.parse_escape()?)),
            Some(c @ ('*' | '+' | '?' | '{')) => {
                Err(format!("unexpected quantifier '{c}' without atom"))
            }
            Some(ch) => Ok(RegexAst::Matcher(CharMatcher::Literal(ch))),
            None => Err("unexpected end of regex".into()),
        }
    }

    fn parse_escape(&mut self) -> Result<CharMatcher, String> {
        match self.next() {
            Some('d') => Ok(CharMatcher::Digit),
            Some('D') => Ok(CharMatcher::NonDigit),
            Some('w') => Ok(CharMatcher::Word),
            Some('W') => Ok(CharMatcher::NonWord),
            Some('s') => Ok(CharMatcher::Space),
            Some('S') => Ok(CharMatcher::NonSpace),
            Some('n') => Ok(CharMatcher::Literal('\n')),
            Some('t') => Ok(CharMatcher::Literal('\t')),
            Some('r') => Ok(CharMatcher::Literal('\r')),
            Some(ch) => Ok(CharMatcher::Literal(ch)),
            None => Err("dangling trailing '\\' in regex".into()),
        }
    }

    fn parse_char_class(&mut self) -> Result<RegexAst, String> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut ranges: Vec<(char, char)> = Vec::new();
        let mut builtins: Vec<CharMatcher> = Vec::new();
        let mut first = true;

        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.next();
                return Ok(RegexAst::Matcher(CharMatcher::Class {
                    negated,
                    ranges,
                    builtins,
                }));
            }
            first = false;
            let start_item = if ch == '\\' {
                self.next();
                let esc = self.parse_escape()?;
                match esc {
                    CharMatcher::Literal(c) => Some(c),
                    other => {
                        builtins.push(other);
                        None
                    }
                }
            } else {
                self.next()
            };

            if let Some(lo) = start_item {
                if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                    self.next(); // consume '-'
                    let hi = if self.peek() == Some('\\') {
                        self.next();
                        match self.parse_escape()? {
                            CharMatcher::Literal(c) => c,
                            _ => return Err("cannot use shorthand class as range endpoint".into()),
                        }
                    } else {
                        self.next()
                            .ok_or_else(|| "unterminated character class".to_string())?
                    };
                    if hi < lo {
                        return Err(format!("invalid character range '{lo}-{hi}'"));
                    }
                    ranges.push((lo, hi));
                } else {
                    ranges.push((lo, lo));
                }
            }
        }
        Err("unclosed '[' character class in regex".into())
    }
}

fn compile_ast(ast: &RegexAst, prog: &mut Vec<NfaInst>) -> Result<(), String> {
    if prog.len() > MAX_REGEX_INSTRUCTIONS {
        return Err(format!(
            "compiled regex exceeds instruction limit {MAX_REGEX_INSTRUCTIONS}"
        ));
    }
    match ast {
        RegexAst::Empty => {}
        RegexAst::Matcher(m) => prog.push(NfaInst::Consume(m.clone())),
        RegexAst::StartAnchor => prog.push(NfaInst::StartAnchor),
        RegexAst::EndAnchor => prog.push(NfaInst::EndAnchor),
        RegexAst::Concat(items) => {
            for item in items {
                compile_ast(item, prog)?;
            }
        }
        RegexAst::Alt(branches) => {
            if branches.is_empty() {
                return Ok(());
            }
            let mut jmp_to_end = Vec::new();
            for (idx, branch) in branches.iter().enumerate() {
                let is_last = idx + 1 == branches.len();
                if is_last {
                    compile_ast(branch, prog)?;
                } else {
                    let split_pc = prog.len();
                    prog.push(NfaInst::Split(split_pc + 1, 0));
                    compile_ast(branch, prog)?;
                    let jmp_pc = prog.len();
                    prog.push(NfaInst::Jmp(0));
                    jmp_to_end.push(jmp_pc);
                    let next_branch_pc = prog.len();
                    if let Some(NfaInst::Split(_, b)) = prog.get_mut(split_pc) {
                        *b = next_branch_pc;
                    }
                }
            }
            let end_pc = prog.len();
            for jpc in jmp_to_end {
                if let Some(NfaInst::Jmp(t)) = prog.get_mut(jpc) {
                    *t = end_pc;
                }
            }
        }
        RegexAst::Repeat { inner, min, max } => {
            for _ in 0..*min {
                compile_ast(inner, prog)?;
            }
            match max {
                Some(mx) => {
                    for _ in *min..*mx {
                        let split_pc = prog.len();
                        prog.push(NfaInst::Split(split_pc + 1, 0));
                        compile_ast(inner, prog)?;
                        let after = prog.len();
                        if let Some(NfaInst::Split(_, b)) = prog.get_mut(split_pc) {
                            *b = after;
                        }
                    }
                }
                None => {
                    let loop_start = prog.len();
                    prog.push(NfaInst::Split(loop_start + 1, 0));
                    compile_ast(inner, prog)?;
                    prog.push(NfaInst::Jmp(loop_start));
                    let after = prog.len();
                    if let Some(NfaInst::Split(_, b)) = prog.get_mut(loop_start) {
                        *b = after;
                    }
                }
            }
        }
    }
    Ok(())
}
