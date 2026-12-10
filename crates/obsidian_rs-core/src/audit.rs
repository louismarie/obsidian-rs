use crate::bases::is_base_path;
use crate::canvas::is_canvas_path;
use crate::doctor::doctor_index;
use crate::error::VaultError;
use crate::fix_links::plan_fix_links_in_memory;
use crate::fs::index_directory;
use crate::index_vault;
use crate::lint::{
    lint_index, parse_lint_schema, LintSeverity, VaultLintSchema, DEFAULT_SCHEMA_FILENAMES,
};
use crate::parser::{heading_slug, normalize_vault_path};
use crate::yaml::YamlValue;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const SARIF_SCHEMA_URI: &str = "https://json.schemastore.org/sarif-2.1.0.json";
pub const SARIF_VERSION: &str = "2.1.0";

pub const RULE_BROKEN_WIKILINK: &str = "OBS001";
pub const RULE_AMBIGUOUS_WIKILINK: &str = "OBS002";
pub const RULE_ORPHAN_ATTACHMENT: &str = "OBS003";
pub const RULE_DUPLICATE_BLOCK_ID: &str = "OBS004";
pub const RULE_FRONTMATTER_SCHEMA: &str = "OBS005";
pub const RULE_SECRET_EXPOSURE: &str = "OBS006";

/// Severity level mapped cleanly to OASIS SARIF 2.1.0 result levels (`error`, `warning`, `note`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditLevel {
    Error,
    Warning,
    Note,
}

impl AuditLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            AuditLevel::Error => "error",
            AuditLevel::Warning => "warning",
            AuditLevel::Note => "note",
        }
    }
}

/// Configuration controlling `obsidian-rs audit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditConfig {
    /// Optional explicit frontmatter lint schema (auto-discovered from vault root if `None` on disk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<VaultLintSchema>,
    /// Enable high-entropy token & private-key header scanning (default: `true`).
    pub check_secrets: bool,
    /// Minimum Shannon entropy (bits per character) required to flag generic high-entropy tokens (default: `3.5`).
    pub min_secret_entropy: f64,
    /// Minimum character length for generic high-entropy secret assignments (default: `20`).
    pub min_secret_length: usize,
    /// Check broken `#heading` and `^block-id` anchors on resolved notes in addition to missing notes (default: `true`).
    pub check_anchors: bool,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            schema: None,
            check_secrets: true,
            min_secret_entropy: 3.5,
            min_secret_length: 20,
            check_anchors: true,
        }
    }
}

/// Secondary location associated with a finding (e.g., first definition of a duplicate `^block-id`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AuditRelatedLocation {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

/// Single deterministic vault integrity finding emitted by `obsidian-rs audit`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AuditFinding {
    pub rule_id: String,
    pub rule_name: String,
    pub level: AuditLevel,
    pub file: String,
    pub line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<AuditRelatedLocation>,
    pub fingerprint: String,
}

/// Complete structured vault integrity audit report (`obsidian-rs audit --format json|sarif`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    pub healthy: bool,
    pub note_count: usize,
    pub attachment_count: usize,
    pub total_findings: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub note_level_count: usize,
    pub counts_by_rule: BTreeMap<String, usize>,
    pub findings: Vec<AuditFinding>,
}

// ---------------------------------------------------------------------------
// OASIS SARIF 2.1.0 Schema Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifLog {
    #[serde(rename = "$schema")]
    pub schema: String,
    pub version: String,
    pub runs: Vec<SarifRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifRun {
    pub tool: SarifTool,
    pub column_kind: String,
    pub results: Vec<SarifResult>,
    pub invocations: Vec<SarifInvocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifTool {
    pub driver: SarifDriver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifDriver {
    pub name: String,
    pub version: String,
    pub information_uri: String,
    pub rules: Vec<SarifRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifRule {
    pub id: String,
    pub name: String,
    pub short_description: SarifMessage,
    pub full_description: SarifMessage,
    pub default_configuration: SarifRuleConfiguration,
    pub properties: SarifRuleProperties,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifRuleConfiguration {
    pub level: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifRuleProperties {
    pub tags: Vec<String>,
    pub precision: String,
    #[serde(rename = "problem.severity")]
    pub problem_severity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SarifMessage {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifResult {
    pub rule_id: String,
    pub rule_index: usize,
    pub level: String,
    pub message: SarifMessage,
    pub locations: Vec<SarifLocation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_locations: Vec<SarifRelatedLocation>,
    pub partial_fingerprints: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifLocation {
    pub physical_location: SarifPhysicalLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifRelatedLocation {
    pub id: usize,
    pub physical_location: SarifPhysicalLocation,
    pub message: SarifMessage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifPhysicalLocation {
    pub artifact_location: SarifArtifactLocation,
    pub region: SarifRegion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifArtifactLocation {
    pub uri: String,
    pub uri_base_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifRegion {
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SarifInvocation {
    pub execution_successful: bool,
}

impl AuditReport {
    /// Convert this audit report into a standards-compliant OASIS SARIF 2.1.0 log object.
    pub fn to_sarif(&self) -> SarifLog {
        let rules = builtin_sarif_rules();
        let rule_index_map: BTreeMap<&str, usize> = rules
            .iter()
            .enumerate()
            .map(|(idx, r)| (r.id.as_str(), idx))
            .collect();

        let results: Vec<SarifResult> = self
            .findings
            .iter()
            .map(|f| {
                let rule_index = rule_index_map.get(f.rule_id.as_str()).copied().unwrap_or(0);
                let related_locations = f
                    .related
                    .iter()
                    .enumerate()
                    .map(|(i, rel)| SarifRelatedLocation {
                        id: i + 1,
                        physical_location: SarifPhysicalLocation {
                            artifact_location: SarifArtifactLocation {
                                uri: encode_sarif_uri(&rel.file),
                                uri_base_id: "%SRCROOT%".to_string(),
                            },
                            region: SarifRegion {
                                start_line: rel.line.max(1),
                                start_column: rel.column.max(1),
                                end_line: rel.line.max(1),
                                end_column: rel.column.max(1),
                            },
                        },
                        message: SarifMessage {
                            text: rel.message.clone(),
                        },
                    })
                    .collect();

                let mut partial_fingerprints = BTreeMap::new();
                partial_fingerprints
                    .insert("primaryLocationLineHash".to_string(), f.fingerprint.clone());

                SarifResult {
                    rule_id: f.rule_id.clone(),
                    rule_index,
                    level: f.level.as_str().to_string(),
                    message: SarifMessage {
                        text: f.message.clone(),
                    },
                    locations: vec![SarifLocation {
                        physical_location: SarifPhysicalLocation {
                            artifact_location: SarifArtifactLocation {
                                uri: encode_sarif_uri(&f.file),
                                uri_base_id: "%SRCROOT%".to_string(),
                            },
                            region: SarifRegion {
                                start_line: f.line.max(1),
                                start_column: f.start_column.max(1),
                                end_line: f.end_line.max(f.line.max(1)),
                                end_column: f.end_column.max(f.start_column.max(1)),
                            },
                        },
                    }],
                    related_locations,
                    partial_fingerprints,
                }
            })
            .collect();

        SarifLog {
            schema: SARIF_SCHEMA_URI.to_string(),
            version: SARIF_VERSION.to_string(),
            runs: vec![SarifRun {
                tool: SarifTool {
                    driver: SarifDriver {
                        name: "obsidian-rs".to_string(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        information_uri: "https://github.com/louismarie/obsidian-rs".to_string(),
                        rules,
                    },
                },
                column_kind: "utf16CodeUnits".to_string(),
                results,
                invocations: vec![SarifInvocation {
                    execution_successful: true,
                }],
            }],
        }
    }

    /// Serialize this audit report directly to pretty-printed OASIS SARIF 2.1.0 JSON.
    pub fn to_sarif_json(&self) -> Result<String, VaultError> {
        serde_json::to_string_pretty(&self.to_sarif())
            .map_err(|e| VaultError::Audit(format!("failed to serialize SARIF 2.1.0 JSON: {e}")))
    }

    /// Render a concise human-readable text report.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        let status = if self.healthy {
            "PASS (0 findings)"
        } else {
            "FINDINGS DETECTED"
        };
        out.push_str(&format!(
            "obsidian-rs audit: {status} — {} notes, {} attachments, {} finding(s) ({} error, {} warning, {} note)\n",
            self.note_count,
            self.attachment_count,
            self.total_findings,
            self.error_count,
            self.warning_count,
            self.note_level_count
        ));
        for f in &self.findings {
            out.push_str(&format!(
                "  [{}] {}: {}:{}:{} — {}\n",
                f.rule_id,
                f.level.as_str().to_uppercase(),
                f.file,
                f.line,
                f.start_column,
                f.message
            ));
        }
        out
    }
}

/// Audit a vault directory on disk (auto-discovering `.obsidian-rs-schema.{json,yaml,yml}` if no
/// explicit schema is supplied in `config` or `schema_path`).
pub fn audit_directory(
    vault_root: impl AsRef<Path>,
    schema_path: Option<&Path>,
    config: &AuditConfig,
) -> Result<AuditReport, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let mut effective_cfg = config.clone();
    if effective_cfg.schema.is_none() {
        if let Some(sp) = schema_path {
            let raw = fs::read_to_string(sp).map_err(|source| VaultError::Io {
                path: sp.to_path_buf(),
                source,
            })?;
            effective_cfg.schema = Some(parse_lint_schema(&raw)?);
        } else {
            for candidate in DEFAULT_SCHEMA_FILENAMES {
                let p = root.join(candidate);
                if p.is_file() {
                    let raw = fs::read_to_string(&p)
                        .map_err(|source| VaultError::Io { path: p, source })?;
                    effective_cfg.schema = Some(parse_lint_schema(&raw)?);
                    break;
                }
            }
        }
    }

    let idx = index_directory(root)?;
    let mut attachments = BTreeSet::new();
    collect_attachments(root, root, &mut attachments)?;
    audit_index(&idx, &attachments, &effective_cfg)
}

/// Audit an in-memory vault (`path -> content`) deterministically.
pub fn audit_vault(
    files: &BTreeMap<String, String>,
    config: &AuditConfig,
) -> Result<AuditReport, VaultError> {
    let mut effective_cfg = config.clone();
    if effective_cfg.schema.is_none() {
        for candidate in DEFAULT_SCHEMA_FILENAMES {
            if let Some(raw) = files.get(*candidate) {
                effective_cfg.schema = Some(parse_lint_schema(raw)?);
                break;
            }
        }
    }

    let idx = index_vault(files);
    let mut attachments = BTreeSet::new();
    for raw_path in files.keys() {
        let norm = normalize_vault_path(raw_path);
        if norm.starts_with('.') {
            continue;
        }
        if !is_md_path(&norm) && !is_canvas_path(&norm) && !is_base_path(&norm) {
            attachments.insert(norm);
        }
    }
    audit_index(&idx, &attachments, &effective_cfg)
}

/// Audit an already-indexed `VaultIndex` together with its non-Markdown attachments set.
pub fn audit_index(
    idx: &VaultIndex,
    attachments: &BTreeSet<String>,
    config: &AuditConfig,
) -> Result<AuditReport, VaultError> {
    let mut findings: Vec<AuditFinding> = Vec::new();

    // 1. OBS001: Broken wikilinks, embeds, and unresolved heading/block anchors
    check_broken_links_and_anchors(idx, config.check_anchors, &mut findings);

    // 2. OBS002: Ambiguous shortest-path, duplicate-stem, and duplicate-alias wikilinks
    check_ambiguous_links(idx, &mut findings);

    // 3. OBS003: Unreferenced / orphan binary & non-Markdown attachments
    check_orphan_attachments(idx, attachments, &mut findings);

    // 4. OBS004: Duplicate `^block-id` anchors within a note
    check_duplicate_block_ids(idx, &mut findings);

    // 5. OBS005: Invalid YAML frontmatter + typed frontmatter schema errors
    check_frontmatter_and_schema(idx, attachments, config.schema.as_ref(), &mut findings)?;

    // 6. OBS006: Accidental high-entropy tokens & private-key headers
    if config.check_secrets {
        check_secrets_in_notes(
            idx,
            config.min_secret_entropy,
            config.min_secret_length,
            &mut findings,
        );
    }

    // Sort deterministically for stable JSON & SARIF output
    findings.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then(a.line.cmp(&b.line))
            .then(a.start_column.cmp(&b.start_column))
            .then(a.rule_id.cmp(&b.rule_id))
            .then(a.message.cmp(&b.message))
    });

    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut note_level_count = 0usize;
    let mut counts_by_rule: BTreeMap<String, usize> = BTreeMap::new();
    for f in &findings {
        match f.level {
            AuditLevel::Error => error_count += 1,
            AuditLevel::Warning => warning_count += 1,
            AuditLevel::Note => note_level_count += 1,
        }
        *counts_by_rule.entry(f.rule_id.clone()).or_insert(0) += 1;
    }

    let total_findings = findings.len();
    Ok(AuditReport {
        healthy: total_findings == 0,
        note_count: idx.note_count,
        attachment_count: attachments.len(),
        total_findings,
        error_count,
        warning_count,
        note_level_count,
        counts_by_rule,
        findings,
    })
}

fn check_broken_links_and_anchors(
    idx: &VaultIndex,
    check_anchors: bool,
    out: &mut Vec<AuditFinding>,
) {
    for note in idx.notes.values() {
        let lines: Vec<&str> = note.content.lines().collect();

        for link in &note.links {
            if link.resolved_path.is_none() && !link.target.is_empty() {
                let (sc, ec) = find_token_columns(&lines, link.line, &link.target);
                let msg = format!(
                    "Unresolved {} target '{}'",
                    match link.kind {
                        crate::parser::LinkKind::Wikilink => "wikilink",
                        crate::parser::LinkKind::Markdown => "Markdown link",
                    },
                    link.target
                );
                out.push(make_finding(
                    RULE_BROKEN_WIKILINK,
                    "BrokenWikilink",
                    AuditLevel::Error,
                    &note.path,
                    link.line,
                    sc,
                    link.line,
                    ec,
                    msg,
                    Vec::new(),
                ));
            } else if check_anchors {
                let target_note = link
                    .resolved_path
                    .as_deref()
                    .and_then(|p| idx.notes.get(p))
                    .or(if link.target.is_empty() {
                        Some(note)
                    } else {
                        None
                    });
                if let Some(tn) = target_note {
                    if let Some(bid) = &link.block_id {
                        if !tn.block_ids.iter().any(|b| b.id == *bid) {
                            let needle = format!("^{bid}");
                            let (sc, ec) = find_token_columns(&lines, link.line, &needle);
                            out.push(make_finding(
                                RULE_BROKEN_WIKILINK,
                                "BrokenWikilink",
                                AuditLevel::Error,
                                &note.path,
                                link.line,
                                sc,
                                link.line,
                                ec,
                                format!("Unresolved block anchor '^{bid}' in '{}'", tn.path),
                                Vec::new(),
                            ));
                        }
                    } else if let Some(heading) = &link.heading {
                        let want_slug = heading_slug(heading);
                        let found = tn
                            .headings
                            .iter()
                            .any(|h| h.text.eq_ignore_ascii_case(heading) || h.slug == want_slug);
                        if !found {
                            let (sc, ec) = find_token_columns(&lines, link.line, heading);
                            out.push(make_finding(
                                RULE_BROKEN_WIKILINK,
                                "BrokenWikilink",
                                AuditLevel::Error,
                                &note.path,
                                link.line,
                                sc,
                                link.line,
                                ec,
                                format!("Unresolved heading anchor '#{heading}' in '{}'", tn.path),
                                Vec::new(),
                            ));
                        }
                    }
                }
            }
        }

        for embed in &note.embeds {
            if embed.resolved_path.is_none() && !embed.target.is_empty() {
                let (sc, ec) = find_token_columns(&lines, embed.line, &embed.target);
                out.push(make_finding(
                    RULE_BROKEN_WIKILINK,
                    "BrokenWikilink",
                    AuditLevel::Error,
                    &note.path,
                    embed.line,
                    sc,
                    embed.line,
                    ec,
                    format!("Unresolved embed target '![[{}]]'", embed.target),
                    Vec::new(),
                ));
            }
        }
    }
}

fn check_ambiguous_links(idx: &VaultIndex, out: &mut Vec<AuditFinding>) {
    let mut mem_files: BTreeMap<String, String> = BTreeMap::new();
    for (p, note) in &idx.notes {
        mem_files.insert(p.clone(), note.content.clone());
    }
    let plan = plan_fix_links_in_memory(&mem_files, true);
    for rw in plan.report.rewrites {
        let lines: Vec<&str> = idx
            .notes
            .get(&rw.file)
            .map(|n| n.content.lines().collect())
            .unwrap_or_default();
        let (sc, ec) = find_token_columns(&lines, rw.line, &rw.before);
        let msg = format!(
            "Ambiguous shortest-path link '{}' matches multiple targets ({}); consider '{}'",
            rw.raw_target,
            rw.candidates.join(", "),
            rw.after
        );
        out.push(make_finding(
            RULE_AMBIGUOUS_WIKILINK,
            "AmbiguousWikilink",
            AuditLevel::Warning,
            &rw.file,
            rw.line,
            sc,
            rw.line,
            ec,
            msg,
            Vec::new(),
        ));
    }
}

fn check_orphan_attachments(
    idx: &VaultIndex,
    attachments: &BTreeSet<String>,
    out: &mut Vec<AuditFinding>,
) {
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for note in idx.notes.values() {
        for link in &note.links {
            if let Some(res) = &link.resolved_path {
                referenced.insert(res.clone());
            }
        }
        for embed in &note.embeds {
            if let Some(res) = &embed.resolved_path {
                referenced.insert(res.clone());
            }
        }
        // Also recognize frontmatter image/cover/banner references
        for key in ["image", "cover", "banner"] {
            if let Some(raw) = note.get_property(key).and_then(YamlValue::as_str) {
                let norm = normalize_vault_path(
                    raw.trim().trim_start_matches("[[").trim_end_matches("]]"),
                );
                if attachments.contains(&norm) {
                    referenced.insert(norm);
                }
            }
        }
    }
    for canvas in idx.canvases.values() {
        for fref in &canvas.file_refs {
            if let Some(res) = &fref.resolved_path {
                referenced.insert(res.clone());
            }
        }
    }

    for att in attachments {
        if !referenced.contains(att) {
            out.push(make_finding(
                RULE_ORPHAN_ATTACHMENT,
                "OrphanAttachment",
                AuditLevel::Warning,
                att,
                1,
                1,
                1,
                1,
                format!(
                    "Unreferenced orphan attachment '{att}' is not linked by any note or canvas"
                ),
                Vec::new(),
            ));
        }
    }
}

fn check_duplicate_block_ids(idx: &VaultIndex, out: &mut Vec<AuditFinding>) {
    for note in idx.notes.values() {
        let lines: Vec<&str> = note.content.lines().collect();
        let mut first_seen: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for bid in &note.block_ids {
            let needle = format!("^{}", bid.id);
            let (sc, ec) = find_token_columns(&lines, bid.line, &needle);
            if let Some(&(first_line, first_col)) = first_seen.get(&bid.id) {
                out.push(make_finding(
                    RULE_DUPLICATE_BLOCK_ID,
                    "DuplicateBlockId",
                    AuditLevel::Error,
                    &note.path,
                    bid.line,
                    sc,
                    bid.line,
                    ec,
                    format!(
                        "Duplicate block ID '^{}' (first declared on line {first_line})",
                        bid.id
                    ),
                    vec![AuditRelatedLocation {
                        file: note.path.clone(),
                        line: first_line,
                        column: first_col,
                        message: format!("First declaration of block ID '^{}'", bid.id),
                    }],
                ));
            } else {
                first_seen.insert(bid.id.clone(), (bid.line, sc));
            }
        }
    }
}

fn check_frontmatter_and_schema(
    idx: &VaultIndex,
    attachments: &BTreeSet<String>,
    schema: Option<&VaultLintSchema>,
    out: &mut Vec<AuditFinding>,
) -> Result<(), VaultError> {
    // Syntax errors in YAML frontmatter (via doctor)
    let doc_report = doctor_index(idx, attachments);
    for inv in doc_report.invalid_yaml {
        let end_col = idx
            .notes
            .get(&inv.path)
            .and_then(|n| n.content.lines().nth(inv.line.saturating_sub(1)))
            .map(|l| utf16_len(l).max(1))
            .unwrap_or(1);
        out.push(make_finding(
            RULE_FRONTMATTER_SCHEMA,
            "FrontmatterSchemaError",
            AuditLevel::Error,
            &inv.path,
            inv.line.max(1),
            1,
            inv.line.max(1),
            end_col,
            format!("Invalid YAML frontmatter: {}", inv.message),
            Vec::new(),
        ));
    }

    // Typed schema validation errors (via lint)
    if let Some(sc) = schema {
        let lint_report = lint_index(idx, sc)?;
        for v in lint_report.violations {
            let level = match v.severity {
                LintSeverity::Error => AuditLevel::Error,
                LintSeverity::Warning => AuditLevel::Warning,
            };
            let note_content = idx.notes.get(&v.path).map(|n| n.content.as_str());
            let line = v
                .property
                .as_deref()
                .and_then(|prop| note_content.and_then(|c| find_frontmatter_property_line(c, prop)))
                .unwrap_or(1)
                .max(1);
            let end_col = note_content
                .and_then(|c| c.lines().nth(line.saturating_sub(1)))
                .map(|l| utf16_len(l).max(1))
                .unwrap_or(1);
            out.push(make_finding(
                RULE_FRONTMATTER_SCHEMA,
                "FrontmatterSchemaError",
                level,
                &v.path,
                line,
                1,
                line,
                end_col,
                format!("[{}] {}", v.rule, v.message),
                Vec::new(),
            ));
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Secret & High-Entropy Token Scanner (all detector prefixes assembled dynamically)
// ---------------------------------------------------------------------------

fn check_secrets_in_notes(
    idx: &VaultIndex,
    min_entropy: f64,
    min_len: usize,
    out: &mut Vec<AuditFinding>,
) {
    let prefix_rules = build_known_secret_prefix_rules();
    let webhook_marker = ["hooks.", "slack.", "com/ser", "vices/"].concat();

    for note in idx.notes.values() {
        for (idx0, line) in note.content.lines().enumerate() {
            if line.contains("obsidian-audit-ignore") {
                continue;
            }
            let line_no = idx0 + 1;
            let mut reported_line = false;

            // 1. PEM Private Key Headers
            if let Some(start_byte) = find_pem_private_key_header(line) {
                let sc = byte_to_utf16_col1(line, start_byte);
                let ec = byte_to_utf16_col1(line, line.len());
                out.push(make_finding(
                    RULE_SECRET_EXPOSURE,
                    "SecretExposure",
                    AuditLevel::Error,
                    &note.path,
                    line_no,
                    sc,
                    line_no,
                    ec,
                    "Accidental private key PEM header detected in note ([REDACTED])".to_string(),
                    Vec::new(),
                ));
                continue;
            }

            // 2. Webhook URL signature
            if let Some(pos) = line.find(&webhook_marker) {
                let rest = line.get(pos + webhook_marker.len()..).unwrap_or("");
                let token_end = rest
                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ']'))
                    .unwrap_or(rest.len());
                let suffix = rest.get(..token_end).unwrap_or("");
                if suffix.matches('/').count() >= 2 && suffix.len() >= 18 {
                    let sc = byte_to_utf16_col1(line, pos);
                    let ec = byte_to_utf16_col1(line, pos + webhook_marker.len() + token_end);
                    out.push(make_finding(
                        RULE_SECRET_EXPOSURE,
                        "SecretExposure",
                        AuditLevel::Error,
                        &note.path,
                        line_no,
                        sc,
                        line_no,
                        ec,
                        "Accidental incoming webhook URL credential detected ([REDACTED])"
                            .to_string(),
                        Vec::new(),
                    ));
                    reported_line = true;
                }
            }

            // 3. Known vendor token prefix signatures
            if !reported_line {
                for rule in &prefix_rules {
                    if let Some((start_b, end_b, tok_len)) = find_prefixed_token(line, rule) {
                        let sc = byte_to_utf16_col1(line, start_b);
                        let ec = byte_to_utf16_col1(line, end_b);
                        out.push(make_finding(
                            RULE_SECRET_EXPOSURE,
                            "SecretExposure",
                            AuditLevel::Error,
                            &note.path,
                            line_no,
                            sc,
                            line_no,
                            ec,
                            format!(
                                "Accidental {} credential detected ({tok_len} chars, [REDACTED])",
                                rule.label
                            ),
                            Vec::new(),
                        ));
                        reported_line = true;
                        break;
                    }
                }
            }

            // 4. JWT token detection (`eyJ... . eyJ... . sig`)
            if !reported_line {
                if let Some((start_b, end_b, ent)) = find_jwt_token(line, min_entropy) {
                    let sc = byte_to_utf16_col1(line, start_b);
                    let ec = byte_to_utf16_col1(line, end_b);
                    out.push(make_finding(
                        RULE_SECRET_EXPOSURE,
                        "SecretExposure",
                        AuditLevel::Error,
                        &note.path,
                        line_no,
                        sc,
                        line_no,
                        ec,
                        format!(
                            "Accidental high-entropy JWT token detected (entropy {ent:.2} bits/char, [REDACTED])"
                        ),
                        Vec::new(),
                    ));
                    reported_line = true;
                }
            }

            // 5. Generic high-entropy credential assignment (`api_key = ...`, `token: ...`, `Bearer ...`)
            if !reported_line {
                if let Some((start_b, end_b, key_name, tok_len, ent)) =
                    find_high_entropy_assignment(line, min_entropy, min_len)
                {
                    let sc = byte_to_utf16_col1(line, start_b);
                    let ec = byte_to_utf16_col1(line, end_b);
                    out.push(make_finding(
                        RULE_SECRET_EXPOSURE,
                        "SecretExposure",
                        AuditLevel::Error,
                        &note.path,
                        line_no,
                        sc,
                        line_no,
                        ec,
                        format!(
                            "High-entropy secret value assigned to '{key_name}' ({tok_len} chars, entropy {ent:.2} bits/char, [REDACTED])"
                        ),
                        Vec::new(),
                    ));
                }
            }
        }
    }
}

struct SecretPrefixRule {
    label: &'static str,
    prefix: String,
    min_suffix_len: usize,
    max_suffix_len: Option<usize>,
    uppercase_alnum_only: bool,
    allow_dash: bool,
}

fn build_known_secret_prefix_rules() -> Vec<SecretPrefixRule> {
    vec![
        SecretPrefixRule {
            label: "cloud access key ID",
            prefix: ["AK", "IA"].concat(),
            min_suffix_len: 16,
            max_suffix_len: Some(16),
            uppercase_alnum_only: true,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "temporary cloud access key ID",
            prefix: ["AS", "IA"].concat(),
            min_suffix_len: 16,
            max_suffix_len: Some(16),
            uppercase_alnum_only: true,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "personal access token",
            prefix: ["gh", "p_"].concat(),
            min_suffix_len: 20,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "OAuth access token",
            prefix: ["gh", "o_"].concat(),
            min_suffix_len: 20,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "fine-grained access token",
            prefix: ["github", "_pat_"].concat(),
            min_suffix_len: 24,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "payment live secret key",
            prefix: ["sk", "_live_"].concat(),
            min_suffix_len: 16,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "payment restricted live key",
            prefix: ["rk", "_live_"].concat(),
            min_suffix_len: 16,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: false,
        },
        SecretPrefixRule {
            label: "workspace bot token",
            prefix: ["xox", "b-"].concat(),
            min_suffix_len: 16,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: true,
        },
        SecretPrefixRule {
            label: "workspace user token",
            prefix: ["xox", "p-"].concat(),
            min_suffix_len: 16,
            max_suffix_len: None,
            uppercase_alnum_only: false,
            allow_dash: true,
        },
    ]
}

fn find_pem_private_key_header(line: &str) -> Option<usize> {
    let start = line.find("-----BEGIN ")?;
    let rest = line.get(start..)?;
    if rest.contains("PRIVATE KEY-----") {
        Some(start)
    } else {
        None
    }
}

fn find_prefixed_token(line: &str, rule: &SecretPrefixRule) -> Option<(usize, usize, usize)> {
    let bytes = line.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = line.get(search_from..).and_then(|s| s.find(&rule.prefix)) {
        let start = search_from + rel;
        let prev_ok = if start == 0 {
            true
        } else {
            let prev = bytes.get(start - 1).copied().unwrap_or(b' ');
            !prev.is_ascii_alphanumeric() && prev != b'_'
        };
        if prev_ok {
            let after_prefix = start + rule.prefix.len();
            let mut end = after_prefix;
            while let Some(&b) = bytes.get(end) {
                let valid = if rule.uppercase_alnum_only {
                    b.is_ascii_uppercase() || b.is_ascii_digit()
                } else {
                    b.is_ascii_alphanumeric() || b == b'_' || (rule.allow_dash && b == b'-')
                };
                if valid {
                    end += 1;
                } else {
                    break;
                }
            }
            let suffix_len = end.saturating_sub(after_prefix);
            let next_ok = bytes
                .get(end)
                .is_none_or(|&b| !b.is_ascii_alphanumeric() && b != b'_');
            let within_max = rule.max_suffix_len.is_none_or(|mx| suffix_len <= mx);
            if next_ok && suffix_len >= rule.min_suffix_len && within_max {
                return Some((start, end, end - start));
            }
        }
        search_from = start + rule.prefix.len();
    }
    None
}

fn find_jwt_token(line: &str, min_entropy: f64) -> Option<(usize, usize, f64)> {
    let bytes = line.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = line.get(search_from..).and_then(|s| s.find("eyJ")) {
        let start = search_from + rel;
        let prev_ok = start == 0
            || !bytes
                .get(start - 1)
                .copied()
                .unwrap_or(b' ')
                .is_ascii_alphanumeric();
        if prev_ok {
            let mut end = start;
            while let Some(&b) = bytes.get(end) {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                    end += 1;
                } else {
                    break;
                }
            }
            let cand = line.get(start..end).unwrap_or("");
            let parts: Vec<&str> = cand.split('.').collect();
            if parts.len() == 3
                && cand.len() >= 40
                && parts.first().is_some_and(|p| p.len() >= 12)
                && parts.get(1).is_some_and(|p| p.len() >= 12)
                && parts.get(2).is_some_and(|p| p.len() >= 12)
            {
                let ent = shannon_entropy_bits(cand);
                if ent >= min_entropy {
                    return Some((start, end, ent));
                }
            }
        }
        search_from = start + 3;
    }
    None
}

fn find_high_entropy_assignment(
    line: &str,
    min_entropy: f64,
    min_len: usize,
) -> Option<(usize, usize, String, usize, f64)> {
    const SENSITIVE_KEYS: &[&str] = &[
        "api_key",
        "apikey",
        "api-key",
        "api_secret",
        "access_token",
        "auth_token",
        "secret_key",
        "client_secret",
        "private_key",
        "signing_key",
        "bearer_token",
        "webhook_secret",
        "password",
        "passwd",
        "secret",
        "token",
        "bearer",
    ];

    let lower = line.to_ascii_lowercase();
    for &kw in SENSITIVE_KEYS {
        let mut search_from = 0usize;
        while let Some(rel) = lower.get(search_from..).and_then(|s| s.find(kw)) {
            let kw_start = search_from + rel;
            let kw_end = kw_start + kw.len();
            search_from = kw_end;

            let left_ok = kw_start == 0
                || !lower
                    .as_bytes()
                    .get(kw_start - 1)
                    .copied()
                    .unwrap_or(b' ')
                    .is_ascii_alphanumeric();
            if !left_ok {
                continue;
            }

            let after_kw = line.get(kw_end..).unwrap_or("");
            // Skip optional closing quote around key name, then require `=`, `:`, or whitespace (for `Bearer `)
            let mut offset = 0usize;
            let ab = after_kw.as_bytes();
            if matches!(ab.get(offset), Some(b'"' | b'\'' | b'`')) {
                offset += 1;
            }
            while matches!(ab.get(offset), Some(b' ' | b'\t')) {
                offset += 1;
            }
            let sep_ok = if kw == "bearer" {
                offset > 0
            } else if matches!(ab.get(offset), Some(b'=' | b':')) {
                offset += 1;
                true
            } else {
                false
            };
            if !sep_ok {
                continue;
            }
            while matches!(ab.get(offset), Some(b' ' | b'\t')) {
                offset += 1;
            }
            if matches!(ab.get(offset), Some(b'"' | b'\'' | b'`')) {
                offset += 1;
            }

            let val_start = kw_end + offset;
            let mut val_end = val_start;
            let lb = line.as_bytes();
            while let Some(&b) = lb.get(val_end) {
                if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-' | b'.')
                {
                    val_end += 1;
                } else {
                    break;
                }
            }
            let cand = line.get(val_start..val_end).unwrap_or("");
            if cand.len() < min_len {
                continue;
            }
            if is_obvious_non_secret_placeholder(cand) {
                continue;
            }
            let classes = count_char_classes(cand);
            let ent = shannon_entropy_bits(cand);
            let passes_complexity = (classes >= 3 && ent >= min_entropy)
                || (classes >= 2 && cand.len() >= 32 && ent >= min_entropy.max(3.6));
            if passes_complexity {
                return Some((val_start, val_end, kw.to_string(), cand.len(), ent));
            }
        }
    }
    None
}

fn is_obvious_non_secret_placeholder(val: &str) -> bool {
    let low = val.to_ascii_lowercase();
    if low.starts_with("http://")
        || low.starts_with("https://")
        || low.contains("placeholder")
        || low.contains("example")
        || low.contains("your_")
        || low.contains("your-")
        || low.contains("changeme")
        || low.contains("redacted")
        || low.contains("dummy")
    {
        return true;
    }
    // Path-like values with >= 2 slashes and common file extensions
    if val.matches('/').count() >= 2
        && (low.ends_with(".md")
            || low.ends_with(".json")
            || low.ends_with(".yaml")
            || low.ends_with(".png"))
    {
        return true;
    }
    false
}

fn count_char_classes(s: &str) -> usize {
    let mut lower = false;
    let mut upper = false;
    let mut digit = false;
    let mut sym = false;
    for b in s.bytes() {
        if b.is_ascii_lowercase() {
            lower = true;
        } else if b.is_ascii_uppercase() {
            upper = true;
        } else if b.is_ascii_digit() {
            digit = true;
        } else {
            sym = true;
        }
    }
    usize::from(lower) + usize::from(upper) + usize::from(digit) + usize::from(sym)
}

/// Compute Shannon entropy in bits per character for a string.
pub fn shannon_entropy_bits(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    let bytes = s.as_bytes();
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0_f64;
    for &c in &counts {
        if c > 0 {
            let p = (c as f64) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

// ---------------------------------------------------------------------------
// Helpers & Rule Catalog
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn make_finding(
    rule_id: &str,
    rule_name: &str,
    level: AuditLevel,
    file: &str,
    line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
    message: String,
    related: Vec<AuditRelatedLocation>,
) -> AuditFinding {
    let norm_line = line.max(1);
    let norm_sc = start_column.max(1);
    let norm_el = end_line.max(norm_line);
    let norm_ec = end_column.max(norm_sc);

    let mut hasher = Sha256::new();
    hasher.update(rule_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(file.as_bytes());
    hasher.update(b"\0");
    hasher.update((norm_line as u64).to_be_bytes());
    hasher.update((norm_sc as u64).to_be_bytes());
    hasher.update(message.as_bytes());
    let digest = hasher.finalize();
    let mut fp = String::with_capacity(16);
    for &b in digest.get(..8).unwrap_or(&[]) {
        use std::fmt::Write;
        let _ = write!(&mut fp, "{b:02x}");
    }

    AuditFinding {
        rule_id: rule_id.to_string(),
        rule_name: rule_name.to_string(),
        level,
        file: file.to_string(),
        line: norm_line,
        start_column: norm_sc,
        end_line: norm_el,
        end_column: norm_ec,
        message,
        related,
        fingerprint: fp,
    }
}

fn builtin_sarif_rules() -> Vec<SarifRule> {
    vec![
        SarifRule {
            id: RULE_BROKEN_WIKILINK.to_string(),
            name: "BrokenWikilink".to_string(),
            short_description: SarifMessage {
                text: "Broken wikilink, embed, or heading/block anchor".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects wikilinks, internal Markdown links, embeds, or heading/block anchors whose target does not exist in the vault.".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "error".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["vault-integrity".to_string(), "links".to_string()],
                precision: "very-high".to_string(),
                problem_severity: "error".to_string(),
            },
        },
        SarifRule {
            id: RULE_AMBIGUOUS_WIKILINK.to_string(),
            name: "AmbiguousWikilink".to_string(),
            short_description: SarifMessage {
                text: "Ambiguous shortest-path or duplicate-alias wikilink".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects wikilinks and embeds whose target matches multiple notes by stem, partial path suffix, or duplicate YAML alias.".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "warning".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["vault-integrity".to_string(), "links".to_string()],
                precision: "high".to_string(),
                problem_severity: "warning".to_string(),
            },
        },
        SarifRule {
            id: RULE_ORPHAN_ATTACHMENT.to_string(),
            name: "OrphanAttachment".to_string(),
            short_description: SarifMessage {
                text: "Unreferenced orphan attachment".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects non-Markdown attachments (images, PDFs, media, binaries) that are not referenced by any note or canvas in the vault.".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "warning".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["vault-hygiene".to_string(), "attachments".to_string()],
                precision: "high".to_string(),
                problem_severity: "warning".to_string(),
            },
        },
        SarifRule {
            id: RULE_DUPLICATE_BLOCK_ID.to_string(),
            name: "DuplicateBlockId".to_string(),
            short_description: SarifMessage {
                text: "Duplicate ^block-id anchor in note".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects duplicate ^block-id anchors declared more than once in the same Markdown note, making block transclusions and links ambiguous.".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "error".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["vault-integrity".to_string(), "anchors".to_string()],
                precision: "very-high".to_string(),
                problem_severity: "error".to_string(),
            },
        },
        SarifRule {
            id: RULE_FRONTMATTER_SCHEMA.to_string(),
            name: "FrontmatterSchemaError".to_string(),
            short_description: SarifMessage {
                text: "Invalid YAML frontmatter or schema violation".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects malformed YAML frontmatter syntax and violations of typed vault frontmatter schemas (required keys, types, regex patterns, enums, allowed tags).".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "error".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["frontmatter".to_string(), "schema".to_string()],
                precision: "very-high".to_string(),
                problem_severity: "error".to_string(),
            },
        },
        SarifRule {
            id: RULE_SECRET_EXPOSURE.to_string(),
            name: "SecretExposure".to_string(),
            short_description: SarifMessage {
                text: "Potential accidental secret, token, or private key in note".to_string(),
            },
            full_description: SarifMessage {
                text: "Detects PEM private key headers, known API token formats, JWTs, webhook credentials, and high-entropy secret assignments accidentally stored in Markdown notes.".to_string(),
            },
            default_configuration: SarifRuleConfiguration {
                level: "error".to_string(),
            },
            properties: SarifRuleProperties {
                tags: vec!["security".to_string(), "secrets".to_string()],
                precision: "high".to_string(),
                problem_severity: "error".to_string(),
            },
        },
    ]
}

fn find_frontmatter_property_line(content: &str, property: &str) -> Option<usize> {
    let lines: Vec<&str> = content.lines().collect();
    if lines
        .first()
        .copied()?
        .trim_start_matches('\u{feff}')
        .trim_end()
        != "---"
    {
        return None;
    }
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if let Some((key, _)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(property) {
                return Some(idx + 1);
            }
        }
    }
    None
}

fn find_token_columns(lines: &[&str], line_1based: usize, token: &str) -> (usize, usize) {
    let Some(line) = lines.get(line_1based.saturating_sub(1)).copied() else {
        return (1, 1);
    };
    if !token.is_empty() {
        if let Some(byte_pos) = line.find(token) {
            let sc = byte_to_utf16_col1(line, byte_pos);
            let ec = byte_to_utf16_col1(line, byte_pos + token.len());
            return (sc, ec.max(sc));
        }
    }
    (1, utf16_len(line).max(1))
}

fn byte_to_utf16_col1(line: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(line.len());
    let mut end = clamped;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = line.get(..end).unwrap_or("");
    utf16_len(prefix) + 1
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn encode_sarif_uri(rel_path: &str) -> String {
    let mut out = String::with_capacity(rel_path.len() + 8);
    for &b in rel_path.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn is_md_path(path: &str) -> bool {
    path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|e| e.eq_ignore_ascii_case(".md"))
}

fn collect_attachments(
    root: &Path,
    dir: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), VaultError> {
    let read_dir = fs::read_dir(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut dirs = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| VaultError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ftype = entry.file_type().map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if ftype.is_symlink() {
            continue;
        }
        if ftype.is_dir() {
            dirs.push(path);
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            let norm = normalize_vault_path(&rel);
            if !is_md_path(&norm) && !is_canvas_path(&norm) && !is_base_path(&norm) {
                out.insert(norm);
            }
        }
    }
    dirs.sort();
    for d in dirs {
        collect_attachments(root, &d, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_detects_all_six_categories_and_emits_valid_sarif_2_1_0() {
        let mut files = BTreeMap::new();
        let fake_pem = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();
        let fake_pat = ["gh", "p_", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6"].concat();
        let fake_aws = ["AK", "IA", "IOSFODNN7EXAMPLE"].concat();

        files.insert(
            "Projects/Alpha/Overview.md".into(),
            "---\nstatus: invalid_state\n---\n# Alpha\nSee [[MissingNote]] and [[Overview]].\n\nPara one ^dup-id\n\nPara two ^dup-id\n".into(),
        );
        files.insert(
            "Projects/Beta/Overview.md".into(),
            "---\nstatus: active\n---\n# Beta\nUsed image ![[Media/used.png]].\n".into(),
        );
        files.insert(
            "Secrets.md".into(),
            format!(
                "---\nstatus: active\n---\n# Ops\n{fake_pem}\npat = {fake_pat}\naws = {fake_aws}\n"
            ),
        );
        files.insert("Media/used.png".into(), "PNGDATA".into());
        files.insert("Media/orphan.bin".into(), "ORPHAN".into());

        let schema = parse_lint_schema(
            r#"{
              "rules": [
                {
                  "name": "status-check",
                  "properties": {
                    "status": { "type": "enum", "enum_values": ["active", "done"] }
                  }
                }
              ]
            }"#,
        )
        .unwrap();

        let cfg = AuditConfig {
            schema: Some(schema),
            ..AuditConfig::default()
        };
        let report = audit_vault(&files, &cfg).unwrap();
        assert!(!report.healthy);
        assert!(report.counts_by_rule.contains_key(RULE_BROKEN_WIKILINK));
        assert!(report.counts_by_rule.contains_key(RULE_AMBIGUOUS_WIKILINK));
        assert!(report.counts_by_rule.contains_key(RULE_ORPHAN_ATTACHMENT));
        assert!(report.counts_by_rule.contains_key(RULE_DUPLICATE_BLOCK_ID));
        assert!(report.counts_by_rule.contains_key(RULE_FRONTMATTER_SCHEMA));
        assert_eq!(report.counts_by_rule.get(RULE_SECRET_EXPOSURE), Some(&3));

        // Ensure raw secrets are NEVER echoed in findings or SARIF JSON
        let sarif_json = report.to_sarif_json().unwrap();
        assert!(!sarif_json.contains(&fake_pat));
        assert!(!sarif_json.contains(&fake_aws));
        assert!(!sarif_json.contains(&fake_pem));

        // Verify SARIF 2.1.0 structure
        let v: serde_json::Value = serde_json::from_str(&sarif_json).unwrap();
        assert_eq!(v["version"], "2.1.0");
        assert_eq!(v["$schema"], SARIF_SCHEMA_URI);
        let run = &v["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "obsidian-rs");
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 6);
        assert_eq!(
            run["results"].as_array().unwrap().len(),
            report.total_findings
        );
        assert_eq!(run["invocations"][0]["executionSuccessful"], true);
    }

    #[test]
    fn audit_clean_vault_produces_zero_findings() {
        let mut files = BTreeMap::new();
        files.insert(
            "Home.md".into(),
            "---\ntitle: Home\n---\n# Home\nSee [[Target#Section]] and ![[Media/logo.png]].\n"
                .into(),
        );
        files.insert(
            "Target.md".into(),
            "# Target\n## Section\nClean paragraph ^blk-1\napi_key = YOUR_API_KEY_PLACEHOLDER_HERE\n"
                .into(),
        );
        files.insert("Media/logo.png".into(), "PNG".into());

        let rep = audit_vault(&files, &AuditConfig::default()).unwrap();
        assert!(rep.healthy, "expected clean vault, got: {:?}", rep.findings);
        assert_eq!(rep.total_findings, 0);
    }
}
