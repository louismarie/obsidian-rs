use crate::discovery::{hybrid_search, HybridSearchConfig, HybridSearchHit};
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::parser::heading_slug;
use crate::search::{execute_search, SearchHit};
use crate::templates::{
    atomic_write_file, create_note_from_template, create_or_open_daily_note, ensure_markdown_ext,
    resolve_confined_vault_path, validate_safe_vault_rel_path, DailyNoteConfig, NewNoteConfig,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Parsed, validated `obsidian://` URI action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum ObsidianUriAction {
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
    },
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default)]
        append: bool,
        #[serde(default)]
        prepend: bool,
        #[serde(default)]
        overwrite: bool,
        #[serde(default)]
        silent: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        template: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time: Option<String>,
    },
    Search {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        query: String,
        #[serde(default)]
        hybrid: bool,
        #[serde(default = "default_search_limit")]
        limit: usize,
    },
    Daily {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        template: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default)]
        append: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time: Option<String>,
    },
}

fn default_search_limit() -> usize {
    25
}

impl ObsidianUriAction {
    pub fn vault_name(&self) -> Option<&str> {
        match self {
            ObsidianUriAction::Open { vault, .. }
            | ObsidianUriAction::New { vault, .. }
            | ObsidianUriAction::Search { vault, .. }
            | ObsidianUriAction::Daily { vault, .. } => vault.as_deref(),
        }
    }
}

/// Dispatch options for executing an `obsidian://` URI against a vault.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UriDispatchOptions {
    /// Preview write actions (`new`, `daily`) without modifying files on disk.
    pub dry_run: bool,
    /// Optional fallback date (`YYYY-MM-DD`) when a `daily` or `new` URI omits `&date=`.
    pub default_date: Option<String>,
    /// Optional fallback time (`HH:MM`) for deterministic template expansion.
    pub default_time: Option<String>,
    /// Optional default daily folder override (defaults to `"Daily"`).
    pub default_daily_folder: Option<String>,
}

/// Structured result of dispatching an `obsidian://` URI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum UriDispatchResult {
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        path: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched_line: Option<usize>,
        backlink_count: usize,
        content: String,
    },
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        path: String,
        mode: String,
        dry_run: bool,
        content: String,
    },
    Search {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        query: String,
        mode: String,
        total_hits: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        structured_hits: Vec<SearchHit>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hybrid_hits: Vec<HybridSearchHit>,
    },
    Daily {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<String>,
        path: String,
        date: String,
        created: bool,
        appended: bool,
        dry_run: bool,
        content: String,
    },
}

/// Strictly parse and security-validate an `obsidian://` URI.
/// Rejects non-`obsidian://` schemes, NUL bytes, path traversal (`../`, `..\`), absolute paths,
/// hidden dotfiles, unsafe vault names, and XSS/script injection vectors in routing parameters.
pub fn parse_obsidian_uri(raw: &str) -> Result<ObsidianUriAction, VaultError> {
    if raw.contains('\0') {
        return Err(VaultError::UriSecurity(
            "URI contains forbidden NUL byte".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::UriParse("empty URI".into()));
    }

    // Scheme check (strictly `obsidian://`, case-insensitive)
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(VaultError::UriParse(format!(
            "invalid URI scheme in '{trimmed}', expected obsidian://"
        )));
    };
    if !scheme.eq_ignore_ascii_case("obsidian") {
        return Err(VaultError::UriSecurity(format!(
            "unsupported or unsafe URI scheme '{scheme}://', only obsidian:// is permitted"
        )));
    }

    // Strip optional URL fragment `#...` (not allowed to smuggle NUL/script)
    let (before_frag, frag_opt) = match rest.split_once('#') {
        Some((l, r)) => (l, Some(r)),
        None => (rest, None),
    };
    if let Some(frag) = frag_opt {
        let decoded_frag = percent_decode(frag)?;
        reject_xss_and_controls("fragment", &decoded_frag)?;
    }

    let (action_raw, query_raw) = match before_frag.split_once('?') {
        Some((a, q)) => (a, q),
        None => (before_frag, ""),
    };

    let action = action_raw.trim_end_matches('/').to_lowercase();
    if action.is_empty() || action.contains('/') || action.contains('\\') {
        return Err(VaultError::UriSecurity(format!(
            "invalid obsidian:// action '{action_raw}'"
        )));
    }

    let params = parse_query_params(query_raw)?;

    let vault = match params.get("vault") {
        Some(v) => {
            validate_safe_vault_name(v)?;
            Some(v.clone())
        }
        None => None,
    };

    match action.as_str() {
        "open" => {
            let raw_file = params
                .get("file")
                .or_else(|| params.get("path"))
                .ok_or_else(|| {
                    VaultError::UriParse(
                        "obsidian://open requires 'file' or 'path' parameter".into(),
                    )
                })?;
            let (file_part, inline_subpath) = split_file_subpath(raw_file);
            let safe_file = validate_uri_rel_path("file", file_part)?;

            let mut heading = params.get("heading").cloned();
            let mut block = params.get("block").cloned();
            if let Some(sub) = inline_subpath {
                if let Some(blk) = sub.strip_prefix('^') {
                    if block.is_none() && !blk.is_empty() {
                        block = Some(blk.to_string());
                    }
                } else if heading.is_none() && !sub.is_empty() {
                    heading = Some(sub.to_string());
                }
            }
            if let Some(ref h) = heading {
                reject_xss_and_controls("heading", h)?;
            }
            if let Some(ref b) = block {
                reject_xss_and_controls("block", b)?;
            }

            Ok(ObsidianUriAction::Open {
                vault,
                file: safe_file,
                heading,
                block,
            })
        }
        "new" => {
            let raw_file = params
                .get("file")
                .or_else(|| params.get("name"))
                .ok_or_else(|| {
                    VaultError::UriParse(
                        "obsidian://new requires 'file' or 'name' parameter".into(),
                    )
                })?;
            let safe_file = ensure_markdown_ext(&validate_uri_rel_path("file", raw_file)?);

            let content = match params.get("content") {
                Some(c) => {
                    reject_dangerous_content_injection(c)?;
                    Some(c.clone())
                }
                None => None,
            };
            let template = match params.get("template") {
                Some(t) => Some(validate_uri_rel_path("template", t)?),
                None => None,
            };
            let date = match params.get("date") {
                Some(d) => {
                    reject_xss_and_controls("date", d)?;
                    Some(d.clone())
                }
                None => None,
            };
            let time = match params.get("time") {
                Some(t) => {
                    reject_xss_and_controls("time", t)?;
                    Some(t.clone())
                }
                None => None,
            };

            Ok(ObsidianUriAction::New {
                vault,
                file: safe_file,
                content,
                append: parse_bool_param(params.get("append")),
                prepend: parse_bool_param(params.get("prepend")),
                overwrite: parse_bool_param(params.get("overwrite")),
                silent: parse_bool_param(params.get("silent")),
                template,
                date,
                time,
            })
        }
        "search" => {
            let query = params.get("query").ok_or_else(|| {
                VaultError::UriParse("obsidian://search requires 'query' parameter".into())
            })?;
            reject_xss_and_controls("query", query)?;
            if query.trim().is_empty() {
                return Err(VaultError::UriParse(
                    "obsidian://search query cannot be empty".into(),
                ));
            }
            let hybrid = parse_bool_param(params.get("hybrid"));
            let limit = match params.get("limit") {
                Some(v) => v
                    .parse::<usize>()
                    .map_err(|_| VaultError::UriParse(format!("invalid search limit '{v}'")))?
                    .clamp(1, 500),
                None => default_search_limit(),
            };
            Ok(ObsidianUriAction::Search {
                vault,
                query: query.clone(),
                hybrid,
                limit,
            })
        }
        "daily" => {
            let date = match params.get("date") {
                Some(d) => {
                    reject_xss_and_controls("date", d)?;
                    Some(d.clone())
                }
                None => None,
            };
            let folder = match params.get("folder") {
                Some(f) => Some(validate_uri_rel_path("folder", f)?),
                None => None,
            };
            let template = match params.get("template") {
                Some(t) => Some(validate_uri_rel_path("template", t)?),
                None => None,
            };
            let content = match params.get("content") {
                Some(c) => {
                    reject_dangerous_content_injection(c)?;
                    Some(c.clone())
                }
                None => None,
            };
            let time = match params.get("time") {
                Some(t) => {
                    reject_xss_and_controls("time", t)?;
                    Some(t.clone())
                }
                None => None,
            };
            Ok(ObsidianUriAction::Daily {
                vault,
                date,
                folder,
                template,
                content,
                append: parse_bool_param(params.get("append")),
                time,
            })
        }
        other => Err(VaultError::UriParse(format!(
            "unsupported obsidian:// action '{other}' (supported: open, new, search, daily)"
        ))),
    }
}

/// Dispatch an `obsidian://` URI against a single vault root directory.
pub fn dispatch_obsidian_uri(
    vault_root: &Path,
    raw_uri: &str,
    opts: &UriDispatchOptions,
) -> Result<UriDispatchResult, VaultError> {
    let action = parse_obsidian_uri(raw_uri)?;
    dispatch_parsed_action(vault_root, None, &action, opts)
}

/// Dispatch an `obsidian://` URI across a named multi-vault registry with strict vault-name lookup
/// (never interpolates `vault` into a filesystem path).
pub fn dispatch_obsidian_uri_multi_vault(
    vaults: &BTreeMap<String, PathBuf>,
    default_vault: Option<&str>,
    raw_uri: &str,
    opts: &UriDispatchOptions,
) -> Result<UriDispatchResult, VaultError> {
    let action = parse_obsidian_uri(raw_uri)?;
    let chosen_name = match action.vault_name() {
        Some(v) => v.to_string(),
        None => default_vault
            .map(ToString::to_string)
            .or_else(|| vaults.keys().next().cloned())
            .ok_or_else(|| VaultError::UriParse("no vault specified or registered".into()))?,
    };
    let root = vaults.get(&chosen_name).ok_or_else(|| {
        VaultError::UriSecurity(format!(
            "unknown or unregistered vault '{chosen_name}' in obsidian:// URI"
        ))
    })?;
    dispatch_parsed_action(root, Some(chosen_name), &action, opts)
}

fn dispatch_parsed_action(
    vault_root: &Path,
    resolved_vault_name: Option<String>,
    action: &ObsidianUriAction,
    opts: &UriDispatchOptions,
) -> Result<UriDispatchResult, VaultError> {
    if !vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
    }
    let vault_label = resolved_vault_name.or_else(|| action.vault_name().map(ToString::to_string));

    match action {
        ObsidianUriAction::Open {
            file,
            heading,
            block,
            ..
        } => {
            // Try exact path (or with `.md`) under strict confinement first; fallback to shortest-path vault index resolution.
            let candidate_md = ensure_markdown_ext(file);
            let idx = index_directory(vault_root)?;
            let target_rel = if idx.notes.contains_key(file) {
                file.clone()
            } else if idx.notes.contains_key(&candidate_md) {
                candidate_md
            } else {
                crate::discovery::resolve_note_path(&idx, file)?
            };

            // Enforce strict on-disk confinement (blocks escaping symlinks!)
            let (norm_rel, abs_path) = resolve_confined_vault_path(vault_root, &target_rel)?;
            let content = fs::read_to_string(&abs_path).map_err(|source| VaultError::Io {
                path: abs_path.clone(),
                source,
            })?;

            let note = idx.notes.get(&norm_rel);
            let title = note
                .map(|n| n.name.clone())
                .unwrap_or_else(|| norm_rel.clone());
            let backlink_count = idx
                .graph
                .backlinks
                .get(&norm_rel)
                .map_or(0, |set| set.len());

            let matched_line = if let Some(ref b) = block {
                note.and_then(|n| {
                    n.block_ids
                        .iter()
                        .find(|bid| bid.id == *b)
                        .map(|bid| bid.line)
                })
            } else if let Some(ref h) = heading {
                let wanted_slug = heading_slug(h);
                note.and_then(|n| {
                    n.headings
                        .iter()
                        .find(|hd| {
                            hd.text.eq_ignore_ascii_case(h)
                                || hd.slug.eq_ignore_ascii_case(&wanted_slug)
                        })
                        .map(|hd| hd.line)
                })
            } else {
                None
            };

            Ok(UriDispatchResult::Open {
                vault: vault_label,
                path: norm_rel,
                title,
                heading: heading.clone(),
                block: block.clone(),
                matched_line,
                backlink_count,
                content,
            })
        }
        ObsidianUriAction::New {
            file,
            content,
            append,
            prepend,
            overwrite,
            template,
            date,
            time,
            ..
        } => {
            let (norm_rel, abs_path) = resolve_confined_vault_path(vault_root, file)?;
            let exists = abs_path.exists();

            if exists && (*append || *prepend) {
                let existing = fs::read_to_string(&abs_path).map_err(|source| VaultError::Io {
                    path: abs_path.clone(),
                    source,
                })?;
                let payload = content.as_deref().unwrap_or("");
                let (mode, updated) = if *append {
                    let sep = if existing.is_empty() || existing.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    ("appended".to_string(), format!("{existing}{sep}{payload}"))
                } else {
                    let sep = if payload.is_empty() || payload.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    ("prepended".to_string(), format!("{payload}{sep}{existing}"))
                };
                if !opts.dry_run {
                    atomic_write_file(&abs_path, updated.as_bytes())?;
                }
                return Ok(UriDispatchResult::New {
                    vault: vault_label,
                    path: norm_rel,
                    mode,
                    dry_run: opts.dry_run,
                    content: updated,
                });
            }

            if exists && !*overwrite {
                return Err(VaultError::Template(format!(
                    "note already exists at '{norm_rel}' (pass overwrite=true, append=true, or prepend=true)"
                )));
            }

            if let Some(ref tpl) = template {
                let mut cfg = NewNoteConfig::new(&norm_rel);
                cfg.template = Some(tpl.clone());
                cfg.date = date.clone().or_else(|| opts.default_date.clone());
                cfg.time = time.clone().or_else(|| opts.default_time.clone());
                cfg.overwrite = *overwrite;
                if opts.dry_run {
                    let (_, tpl_abs) = resolve_confined_vault_path(vault_root, tpl)?;
                    let tpl_raw =
                        fs::read_to_string(&tpl_abs).map_err(|source| VaultError::Io {
                            path: tpl_abs,
                            source,
                        })?;
                    let title = Path::new(&norm_rel)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Untitled");
                    let ctx = crate::templates::TemplateContext::new(
                        title,
                        cfg.date
                            .clone()
                            .unwrap_or_else(crate::templates::current_utc_iso_date),
                        cfg.time.clone().unwrap_or_else(|| "09:00".into()),
                    )
                    .with_vault_path(&norm_rel);
                    let rendered = crate::templates::expand_template_with_metadata(&tpl_raw, &ctx);
                    let final_body = match content {
                        Some(extra) if !extra.is_empty() => {
                            format!("{}\n{}", rendered.content, extra)
                        }
                        _ => rendered.content,
                    };
                    return Ok(UriDispatchResult::New {
                        vault: vault_label,
                        path: norm_rel,
                        mode: if exists { "overwritten" } else { "created" }.to_string(),
                        dry_run: true,
                        content: final_body,
                    });
                }
                let created = create_note_from_template(vault_root, &cfg)?;
                let final_body = match content {
                    Some(extra) if !extra.is_empty() => {
                        let sep = if created.content.ends_with('\n') {
                            ""
                        } else {
                            "\n"
                        };
                        let combined = format!("{}{sep}{extra}", created.content);
                        atomic_write_file(&created.abs_path, combined.as_bytes())?;
                        combined
                    }
                    _ => created.content,
                };
                return Ok(UriDispatchResult::New {
                    vault: vault_label,
                    path: created.path,
                    mode: if exists { "overwritten" } else { "created" }.to_string(),
                    dry_run: false,
                    content: final_body,
                });
            }

            let body = content.clone().unwrap_or_default();
            if !opts.dry_run {
                atomic_write_file(&abs_path, body.as_bytes())?;
            }
            Ok(UriDispatchResult::New {
                vault: vault_label,
                path: norm_rel,
                mode: if exists { "overwritten" } else { "created" }.to_string(),
                dry_run: opts.dry_run,
                content: body,
            })
        }
        ObsidianUriAction::Search {
            query,
            hybrid,
            limit,
            ..
        } => {
            let idx = index_directory(vault_root)?;
            if *hybrid {
                let cfg = HybridSearchConfig {
                    limit: *limit,
                    ..HybridSearchConfig::default()
                };
                let hits = hybrid_search(&idx, query, &cfg);
                Ok(UriDispatchResult::Search {
                    vault: vault_label,
                    query: query.clone(),
                    mode: "hybrid".to_string(),
                    total_hits: hits.len(),
                    structured_hits: Vec::new(),
                    hybrid_hits: hits,
                })
            } else {
                let mut hits = execute_search(&idx.notes, query)?;
                hits.truncate(*limit);
                Ok(UriDispatchResult::Search {
                    vault: vault_label,
                    query: query.clone(),
                    mode: "structured".to_string(),
                    total_hits: hits.len(),
                    structured_hits: hits,
                    hybrid_hits: Vec::new(),
                })
            }
        }
        ObsidianUriAction::Daily {
            date,
            folder,
            template,
            content,
            append,
            time,
            ..
        } => {
            let folder_eff = folder
                .clone()
                .or_else(|| opts.default_daily_folder.clone())
                .unwrap_or_else(|| "Daily".to_string());
            let date_eff = date
                .clone()
                .or_else(|| opts.default_date.clone())
                .unwrap_or_else(crate::templates::current_utc_iso_date);

            if opts.dry_run {
                let rel = format!("{}/{}.md", folder_eff.trim_end_matches('/'), date_eff);
                let (norm_rel, abs_path) = resolve_confined_vault_path(vault_root, &rel)?;
                let exists = abs_path.exists();
                let preview = if exists {
                    let existing = fs::read_to_string(&abs_path).unwrap_or_default();
                    if *append {
                        if let Some(extra) = content {
                            format!("{existing}\n{extra}")
                        } else {
                            existing
                        }
                    } else {
                        existing
                    }
                } else {
                    content.clone().unwrap_or_else(|| format!("# {date_eff}\n"))
                };
                return Ok(UriDispatchResult::Daily {
                    vault: vault_label,
                    path: norm_rel,
                    date: date_eff,
                    created: !exists,
                    appended: *append && content.is_some(),
                    dry_run: true,
                    content: preview,
                });
            }

            let cfg = DailyNoteConfig {
                date: Some(date_eff),
                time: time.clone().or_else(|| opts.default_time.clone()),
                folder: folder_eff,
                template_path: template.clone(),
                title: None,
                extra: BTreeMap::new(),
            };
            let res = create_or_open_daily_note(vault_root, &cfg)?;
            let (final_content, did_append) = match content {
                Some(extra) if !extra.is_empty() && (*append || res.created) => {
                    let sep = if res.content.is_empty() || res.content.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    let combined = format!("{}{sep}{extra}", res.content);
                    atomic_write_file(&res.abs_path, combined.as_bytes())?;
                    (combined, true)
                }
                _ => (res.content, false),
            };
            Ok(UriDispatchResult::Daily {
                vault: vault_label,
                path: res.path,
                date: res.date,
                created: res.created,
                appended: did_append,
                dry_run: false,
                content: final_content,
            })
        }
    }
}

fn split_file_subpath(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('#') {
        Some((file, sub)) => (file, Some(sub)),
        None => (raw, None),
    }
}

fn parse_bool_param(val: Option<&String>) -> bool {
    val.is_some_and(|v| {
        matches!(
            v.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on" | ""
        )
    })
}

fn parse_query_params(query: &str) -> Result<BTreeMap<String, String>, VaultError> {
    let mut map = BTreeMap::new();
    if query.is_empty() {
        return Ok(map);
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k_raw, v_raw) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = percent_decode(k_raw)?.to_lowercase();
        let val = percent_decode(v_raw)?;
        if key.contains('\0') || val.contains('\0') {
            return Err(VaultError::UriSecurity(
                "decoded URI parameter contains NUL byte".into(),
            ));
        }
        if key.is_empty() {
            return Err(VaultError::UriParse("empty query parameter key".into()));
        }
        map.insert(key, val);
    }
    Ok(map)
}

fn percent_decode(input: &str) -> Result<String, VaultError> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(&b) = bytes.get(i) else {
            break;
        };
        match b {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                    return Err(VaultError::UriParse(format!(
                        "truncated percent-encoding in '{input}'"
                    )));
                };
                let v1 = hex_nibble(h1).ok_or_else(|| {
                    VaultError::UriParse(format!("invalid hex escape in '{input}'"))
                })?;
                let v2 = hex_nibble(h2).ok_or_else(|| {
                    VaultError::UriParse(format!("invalid hex escape in '{input}'"))
                })?;
                let decoded = (v1 << 4) | v2;
                if decoded == 0 {
                    return Err(VaultError::UriSecurity(
                        "percent-encoded NUL byte (%00) rejected".into(),
                    ));
                }
                out.push(decoded);
                i += 3;
            }
            0 => {
                return Err(VaultError::UriSecurity(
                    "raw NUL byte in URI parameter rejected".into(),
                ));
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| VaultError::UriParse("non-UTF-8 byte sequence in URI".into()))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Validate a vault identifier in `vault=<name>` (strictly forbids path separators, traversal,
/// NUL, control characters, and XSS payloads).
pub fn validate_safe_vault_name(name: &str) -> Result<(), VaultError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(VaultError::UriSecurity("vault name cannot be empty".into()));
    }
    if trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.starts_with('.')
        || trimmed.contains(':')
    {
        return Err(VaultError::UriSecurity(format!(
            "unsafe vault name '{name}' rejected (vault escape attempt)"
        )));
    }
    reject_xss_and_controls("vault", trimmed)?;
    Ok(())
}

fn validate_uri_rel_path(field: &str, raw: &str) -> Result<String, VaultError> {
    reject_xss_and_controls(field, raw)?;
    if raw.contains('\\') || raw.contains("..") || raw.starts_with('/') {
        return Err(VaultError::UriSecurity(format!(
            "path traversal or absolute path rejected in '{field}': '{raw}'"
        )));
    }
    // Check for Windows drive letter prefix like `C:`
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
    {
        return Err(VaultError::UriSecurity(format!(
            "drive-letter path rejected in '{field}': '{raw}'"
        )));
    }
    validate_safe_vault_rel_path(raw).map_err(|e| VaultError::UriSecurity(format!("{field}: {e}")))
}

fn reject_xss_and_controls(field: &str, value: &str) -> Result<(), VaultError> {
    if value
        .chars()
        .any(|c| c == '\0' || (c.is_control() && c != ' '))
    {
        return Err(VaultError::UriSecurity(format!(
            "forbidden control character in URI parameter '{field}'"
        )));
    }
    let lower = value.to_lowercase();
    for forbidden in [
        "<script",
        "</script",
        "<iframe",
        "<object",
        "<embed",
        "javascript:",
        "vbscript:",
        "data:text/html",
        "onerror=",
        "onload=",
        "onclick=",
        "onmouseover=",
    ] {
        if lower.contains(forbidden) {
            return Err(VaultError::UriSecurity(format!(
                "XSS / script injection pattern '{forbidden}' rejected in URI parameter '{field}'"
            )));
        }
    }
    Ok(())
}

fn reject_dangerous_content_injection(content: &str) -> Result<(), VaultError> {
    if content.contains('\0') {
        return Err(VaultError::UriSecurity(
            "NUL byte rejected in URI content parameter".into(),
        ));
    }
    let lower = content.to_lowercase();
    for forbidden in [
        "<script",
        "</script",
        "javascript:",
        "vbscript:",
        "data:text/html",
        "onerror=",
        "onload=",
    ] {
        if lower.contains(forbidden) {
            return Err(VaultError::UriSecurity(format!(
                "XSS / script injection pattern '{forbidden}' rejected in URI content"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_standard_obsidian_uri_actions() {
        let open = parse_obsidian_uri(
            "obsidian://open?vault=Work&file=Projects%2FRoadmap.md%23Milestones",
        );
        assert!(matches!(
            open,
            Ok(ObsidianUriAction::Open {
                vault: Some(ref v),
                ref file,
                heading: Some(ref h),
                block: None
            }) if v == "Work" && file == "Projects/Roadmap.md" && h == "Milestones"
        ));

        let new_act = parse_obsidian_uri(
            "obsidian://new?vault=Work&file=Inbox/Idea&content=Hello%20World&append=true",
        );
        assert!(matches!(
            new_act,
            Ok(ObsidianUriAction::New {
                ref file,
                content: Some(ref c),
                append: true,
                ..
            }) if file == "Inbox/Idea.md" && c == "Hello World"
        ));

        let search =
            parse_obsidian_uri("obsidian://search?query=tag%3A%23rust&hybrid=true&limit=10");
        assert!(matches!(
            search,
            Ok(ObsidianUriAction::Search {
                ref query,
                hybrid: true,
                limit: 10,
                ..
            }) if query == "tag:#rust"
        ));

        let daily = parse_obsidian_uri("obsidian://daily?vault=Work&date=2026-12-10&append=true");
        assert!(matches!(
            daily,
            Ok(ObsidianUriAction::Daily {
                date: Some(ref d),
                append: true,
                ..
            }) if d == "2026-12-10"
        ));
    }

    #[test]
    fn blocks_traversal_nul_xss_and_vault_escape() {
        let hostile = [
            "obsidian://open?file=../../etc/passwd",
            "obsidian://open?file=%2e%2e%2fsecret.md",
            "obsidian://open?file=Notes/foo%00.md",
            "obsidian://open?vault=../other&file=Note.md",
            "obsidian://open?file=/etc/hosts",
            "obsidian://open?file=C:\\Windows\\win.ini",
            "obsidian://new?file=Note.md&content=%3Cscript%3Ealert(1)%3C/script%3E",
            "obsidian://search?query=javascript:alert(1)",
            "javascript://alert(1)",
            "file:///etc/passwd",
        ];
        for uri in hostile {
            let res = parse_obsidian_uri(uri);
            assert!(res.is_err(), "expected security rejection for: {uri}");
        }
    }

    proptest! {
        #[test]
        fn proptest_obsidian_uri_parser_never_panics_and_blocks_traversal(
            seg in "[a-zA-Z0-9._%/-]{0,60}",
            raw in ".{0,80}",
        ) {
            let _ = parse_obsidian_uri(&raw);
            let trav = format!("obsidian://open?file=../{seg}");
            prop_assert!(parse_obsidian_uri(&trav).is_err());
            let nul = format!("obsidian://open?file={seg}%00.md");
            prop_assert!(parse_obsidian_uri(&nul).is_err());
        }
    }
}
