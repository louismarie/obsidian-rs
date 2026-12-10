use crate::error::VaultError;
use crate::parser::normalize_vault_path;
use crate::yaml::{serialize_yaml_document, split_frontmatter_and_body, YamlValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default daily note template used when no custom template path is provided.
pub const DEFAULT_DAILY_TEMPLATE: &str = concat!(
    "---\n",
    "date: {{date}}\n",
    "created: {{date}} {{time}}\n",
    "tags: [daily]\n",
    "---\n",
    "# {{title}}\n\n",
    "## Tasks\n\n",
    "- [ ] \n\n",
    "## Notes\n\n",
);

/// Context values substituted during template variable & Templater macro expansion
/// (`{{date}}`, `{{time}}`, `{{title}}`, `<% tp.file.title %>`, `<% tp.file.folder() %>`,
/// `<% tp.date.now("YYYY-MM-DD", offset_days) %>`, `<% tp.file.cursor() %>`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateContext {
    pub title: String,
    /// ISO date string `YYYY-MM-DD`.
    pub date: String,
    /// Time string `HH:MM`.
    pub time: String,
    /// Vault-relative folder of the target note (e.g. `"Projects/Specs"` or `""` for root).
    #[serde(default)]
    pub folder: String,
    /// Full vault-relative path of the target note (e.g. `"Projects/Specs/RFC.md"`).
    #[serde(default)]
    pub file_path: String,
    /// Optional custom template variables (`{{key}}`).
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

impl TemplateContext {
    /// Construct a deterministic context with explicit title, date (`YYYY-MM-DD`), and time (`HH:MM`).
    pub fn new(title: impl Into<String>, date: impl Into<String>, time: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            date: date.into(),
            time: time.into(),
            folder: String::new(),
            file_path: String::new(),
            extra: BTreeMap::new(),
        }
    }

    /// Construct a context using the current UTC date and time.
    pub fn now_utc(title: impl Into<String>) -> Self {
        let (y, m, d, hh, mm) = current_utc_ymdhms();
        Self {
            title: title.into(),
            date: format!("{y:04}-{m:02}-{d:02}"),
            time: format!("{hh:02}:{mm:02}"),
            folder: String::new(),
            file_path: String::new(),
            extra: BTreeMap::new(),
        }
    }

    /// Populate `file_path` and `folder` from a normalized vault-relative note path.
    pub fn with_vault_path(mut self, rel_path: &str) -> Self {
        let norm = normalize_vault_path(rel_path);
        let folder = norm
            .rsplit_once('/')
            .map(|(dir, _)| dir.to_string())
            .unwrap_or_default();
        self.file_path = norm;
        self.folder = folder;
        self
    }
}

/// Output of rendering a template containing core `{{...}}` and Templater `<% ... %>` tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateRenderResult {
    /// Final rendered Markdown content (with `<% tp.file.cursor() %>` markers stripped).
    pub content: String,
    /// Byte offset of the first `<% tp.file.cursor() %>` token in `content`, if present.
    pub cursor_offset: Option<usize>,
    /// 1-based line number of the first `<% tp.file.cursor() %>` token, if present.
    pub cursor_line: Option<usize>,
    /// 1-based column (UTF-8 char offset) of the first `<% tp.file.cursor() %>` token, if present.
    pub cursor_col: Option<usize>,
}

/// Configuration for `create_note_from_template` (`obsidian-rs new`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewNoteConfig {
    /// Target vault-relative note path (e.g. `"Projects/RFC.md"` or `"Projects/RFC"`).
    pub note_path: String,
    /// Optional template name or vault-relative path (e.g. `"Meeting"` -> `"Templates/Meeting.md"`, or `"Templates/Meeting.md"`).
    pub template: Option<String>,
    /// Optional explicit title override (defaults to target file stem).
    pub title: Option<String>,
    /// Optional explicit ISO date (`YYYY-MM-DD`); defaults to current UTC date.
    pub date: Option<String>,
    /// Optional explicit time (`HH:MM`); defaults to current UTC time.
    pub time: Option<String>,
    /// Optional extra `{{key}}` template variables.
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
    /// Optional YAML frontmatter properties merged into the rendered note's frontmatter.
    #[serde(default)]
    pub frontmatter_props: BTreeMap<String, YamlValue>,
    /// Allow overwriting an existing note at `note_path` (default `false`).
    #[serde(default)]
    pub overwrite: bool,
}

impl NewNoteConfig {
    pub fn new(note_path: impl Into<String>) -> Self {
        Self {
            note_path: note_path.into(),
            template: None,
            title: None,
            date: None,
            time: None,
            extra: BTreeMap::new(),
            frontmatter_props: BTreeMap::new(),
            overwrite: false,
        }
    }
}

/// Outcome of `create_note_from_template` (`obsidian-rs new`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewNoteResult {
    pub path: String,
    pub abs_path: PathBuf,
    pub title: String,
    pub folder: String,
    pub date: String,
    pub time: String,
    pub template_used: Option<String>,
    pub cursor_offset: Option<usize>,
    pub cursor_line: Option<usize>,
    pub cursor_col: Option<usize>,
    pub content: String,
}

/// Configuration for `create_or_open_daily_note` (`obsidian-rs daily`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyNoteConfig {
    /// Target date `YYYY-MM-DD`. If `None`, uses current UTC date.
    pub date: Option<String>,
    /// Target time `HH:MM`. If `None`, uses current UTC time.
    pub time: Option<String>,
    /// Vault-relative folder for daily notes (default: `"Daily"`). Empty string places notes at vault root.
    pub folder: String,
    /// Optional vault-relative path to a Markdown template file (e.g. `"Templates/Daily.md"`).
    pub template_path: Option<String>,
    /// Optional custom title override (defaults to `YYYY-MM-DD`).
    pub title: Option<String>,
    /// Optional extra template variables.
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

impl Default for DailyNoteConfig {
    fn default() -> Self {
        Self {
            date: None,
            time: None,
            folder: "Daily".to_string(),
            template_path: None,
            title: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Outcome of `create_or_open_daily_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyNoteResult {
    /// Vault-relative normalized path (e.g. `"Daily/2026-12-09.md"`).
    pub path: String,
    /// Absolute filesystem path to the daily note.
    pub abs_path: PathBuf,
    /// `true` if a new daily note was created; `false` if it already existed.
    pub created: bool,
    /// Effective ISO date `YYYY-MM-DD`.
    pub date: String,
    /// Effective time `HH:MM`.
    pub time: String,
    /// Template path used (if any).
    pub template_used: Option<String>,
    /// Final Markdown content of the daily note.
    pub content: String,
}

/// Validate a vault-relative path to strictly prevent directory traversal (`..`), absolute paths,
/// Windows drive prefixes, NUL bytes, control chars, or hidden dotfiles/dirs.
pub fn validate_safe_vault_rel_path(raw: &str) -> Result<String, VaultError> {
    if raw.contains('\0') || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(VaultError::InvalidPath(format!(
            "control character or NUL byte in vault path: {raw:?}"
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::InvalidPath("path cannot be empty".into()));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(VaultError::InvalidPath(format!(
            "absolute path forbidden: {raw}"
        )));
    }
    // Reject Windows drive-letter paths (e.g. `C:\...` or `C:/...`)
    if trimmed.as_bytes().get(1) == Some(&b':')
        && trimmed
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return Err(VaultError::InvalidPath(format!(
            "drive-prefixed path forbidden: {raw}"
        )));
    }

    let replaced = trimmed.replace('\\', "/");
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return Err(VaultError::InvalidPath(format!(
                "forbidden path segment '{seg}' in '{raw}'"
            )));
        }
    }
    Ok(normalize_vault_path(&replaced))
}

/// Validate a vault-relative path AND verify component-by-component on disk that no existing
/// component or symlink escapes `vault_root` (rejecting dangling or escaping symlinks).
pub fn resolve_confined_vault_path(
    vault_root: &Path,
    raw_rel: &str,
) -> Result<(String, PathBuf), VaultError> {
    let safe_rel = validate_safe_vault_rel_path(raw_rel)?;
    let canon_root = fs::canonicalize(vault_root)
        .map_err(|_| VaultError::InvalidVaultDir(vault_root.to_path_buf()))?;

    let mut cur = canon_root.clone();
    for seg in safe_rel.split('/') {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let canon_target = fs::canonicalize(&cur).map_err(|_| {
                        VaultError::InvalidPath(format!(
                            "dangling or escaping symlink forbidden: '{safe_rel}'"
                        ))
                    })?;
                    if !canon_target.starts_with(&canon_root) {
                        return Err(VaultError::InvalidPath(format!(
                            "symlink escapes vault root: '{safe_rel}'"
                        )));
                    }
                    cur = canon_target;
                } else {
                    let canon_cur = fs::canonicalize(&cur).map_err(|_| {
                        VaultError::InvalidPath(format!("unresolvable vault path: '{safe_rel}'"))
                    })?;
                    if !canon_cur.starts_with(&canon_root) {
                        return Err(VaultError::InvalidPath(format!(
                            "path escapes vault root: '{safe_rel}'"
                        )));
                    }
                    cur = canon_cur;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Remaining components do not yet exist inside the verified ancestor directory.
                break;
            }
            Err(source) => {
                return Err(VaultError::Io { path: cur, source });
            }
        }
    }

    let final_abs = canon_root.join(&safe_rel);
    Ok((safe_rel, final_abs))
}

/// Ensure a normalized path ends with `.md` (case-insensitive check).
pub fn ensure_markdown_ext(path: &str) -> String {
    if path.len() >= 3
        && path
            .get(path.len() - 3..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
    {
        path.to_string()
    } else {
        format!("{path}.md")
    }
}

/// Write bytes atomically using a sibling temporary file in the same directory + `fs::rename`.
pub fn atomic_write_file(target: &Path, content: &[u8]) -> Result<(), VaultError> {
    let parent = target
        .parent()
        .ok_or_else(|| VaultError::InvalidPath(format!("no parent for {}", target.display())))?;
    fs::create_dir_all(parent).map_err(|source| VaultError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_name = format!(
        ".obsidian-rs-tmp-{}-{}-{}.tmp",
        std::process::id(),
        nonce,
        seq
    );
    let tmp_path = parent.join(tmp_name);

    if let Err(source) = fs::write(&tmp_path, content) {
        let _ = fs::remove_file(&tmp_path);
        return Err(VaultError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(VaultError::Io {
            path: target.to_path_buf(),
            source,
        });
    }

    Ok(())
}

/// Expand Obsidian core (`{{...}}`) and Templater (`<% ... %>`) template tokens deterministically:
/// - `{{title}}`, `{{folder}}`
/// - `{{date}}` and `{{date:FORMAT}}` (`YYYY`, `YY`, `MM`, `DD`, `dddd`, `ddd`, `MMMM`, `MMM`, `HH`, `mm`)
/// - `{{time}}` and `{{time:FORMAT}}` (`HH`, `mm`)
/// - `{{yesterday}}` and `{{tomorrow}}`
/// - `{{key}}` for any key present in `ctx.extra`
/// - `<% tp.file.title %>`
/// - `<% tp.file.folder() %>` and `<% tp.file.folder(true) %>`
/// - `<% tp.file.path() %>` and `<% tp.file.path(true) %>`
/// - `<% tp.file.creation_date("FORMAT") %>`
/// - `<% tp.date.now("FORMAT", offset_days) %>`, `<% tp.date.tomorrow("FORMAT") %>`, `<% tp.date.yesterday("FORMAT") %>`
/// - `<% tp.file.cursor() %>` (stripped from content; cursor position recorded in `TemplateRenderResult`)
///
/// Unknown placeholders are preserved verbatim.
pub fn expand_template_with_metadata(
    template: &str,
    ctx: &TemplateContext,
) -> TemplateRenderResult {
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 64);
    let mut i = 0usize;
    let mut cursor_offset: Option<usize> = None;

    let parsed_date = parse_iso_date(&ctx.date).ok();
    let parsed_time = parse_hm_time(&ctx.time).unwrap_or((0, 0));

    while i < len {
        // Templater tag `<% ... %>`
        if bytes.get(i) == Some(&b'<') && bytes.get(i + 1) == Some(&b'%') {
            if let Some(rel_end) = template.get(i + 2..).and_then(|s| s.find("%>")) {
                let raw_inner = template.get(i + 2..i + 2 + rel_end).unwrap_or("");
                let trim_left = raw_inner.starts_with('-') || raw_inner.starts_with('_');
                let trim_right = raw_inner.ends_with('-') || raw_inner.ends_with('_');
                let mut expr = raw_inner;
                if trim_left {
                    expr = expr.get(1..).unwrap_or("");
                }
                if trim_right && !expr.is_empty() {
                    expr = expr.get(..expr.len() - 1).unwrap_or("");
                }
                let expr_trimmed = expr.trim();

                match resolve_templater_expr(expr_trimmed, ctx, parsed_date, parsed_time) {
                    TemplaterResolution::Replaced(val) => {
                        if trim_left {
                            trim_trailing_horizontal_ws(&mut out);
                        }
                        out.push_str(&val);
                        i = i + 2 + rel_end + 2;
                        if trim_right {
                            i = skip_leading_horizontal_ws_and_one_newline(template, i);
                        }
                        continue;
                    }
                    TemplaterResolution::Cursor => {
                        if trim_left {
                            trim_trailing_horizontal_ws(&mut out);
                        }
                        if cursor_offset.is_none() {
                            cursor_offset = Some(out.len());
                        }
                        i = i + 2 + rel_end + 2;
                        if trim_right {
                            i = skip_leading_horizontal_ws_and_one_newline(template, i);
                        }
                        continue;
                    }
                    TemplaterResolution::Unknown => {
                        out.push_str("<%");
                        out.push_str(raw_inner);
                        out.push_str("%>");
                        i = i + 2 + rel_end + 2;
                        continue;
                    }
                }
            }
        }

        // Core Obsidian `{{...}}` placeholder
        if bytes.get(i) == Some(&b'{') && bytes.get(i + 1) == Some(&b'{') {
            if let Some(rel_end) = template.get(i + 2..).and_then(|s| s.find("}}")) {
                let inner_raw = template.get(i + 2..i + 2 + rel_end).unwrap_or("");
                let inner = inner_raw.trim();
                if let Some(replacement) = resolve_placeholder(inner, ctx, parsed_date, parsed_time)
                {
                    out.push_str(&replacement);
                } else {
                    out.push_str("{{");
                    out.push_str(inner_raw);
                    out.push_str("}}");
                }
                i = i + 2 + rel_end + 2;
                continue;
            }
        }

        if let Some(ch) = template.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    let (cursor_line, cursor_col) = cursor_offset
        .map(|off| compute_line_col(&out, off))
        .map(|(l, c)| (Some(l), Some(c)))
        .unwrap_or((None, None));

    TemplateRenderResult {
        content: out,
        cursor_offset,
        cursor_line,
        cursor_col,
    }
}

/// Expand Obsidian core (`{{...}}`) and Templater (`<% ... %>`) placeholders into a rendered string.
pub fn expand_template(template: &str, ctx: &TemplateContext) -> String {
    expand_template_with_metadata(template, ctx).content
}

enum TemplaterResolution {
    Replaced(String),
    Cursor,
    Unknown,
}

fn trim_trailing_horizontal_ws(s: &mut String) {
    while s.ends_with(' ') || s.ends_with('\t') {
        s.pop();
    }
}

fn skip_leading_horizontal_ws_and_one_newline(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    while matches!(bytes.get(pos), Some(b' ' | b'\t')) {
        pos += 1;
    }
    if bytes.get(pos) == Some(&b'\r') && bytes.get(pos + 1) == Some(&b'\n') {
        pos += 2;
    } else if bytes.get(pos) == Some(&b'\n') {
        pos += 1;
    }
    pos
}

fn compute_line_col(text: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(text.len());
    let prefix = text.get(..clamped).unwrap_or("");
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let last_line = prefix.rsplit('\n').next().unwrap_or("");
    let col = last_line.chars().count() + 1;
    (line, col)
}

fn resolve_templater_expr(
    expr: &str,
    ctx: &TemplateContext,
    parsed_date: Option<(i32, u32, u32)>,
    parsed_time: (u32, u32),
) -> TemplaterResolution {
    let clean = expr.trim().trim_end_matches(';').trim();

    if clean == "tp.file.title" {
        return TemplaterResolution::Replaced(ctx.title.clone());
    }

    if let Some(args) = parse_tp_call(clean, "tp.file.folder") {
        let relative_full = args
            .first()
            .map(|a| a.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let folder = if relative_full {
            ctx.folder.clone()
        } else {
            ctx.folder.rsplit('/').next().unwrap_or("").to_string()
        };
        return TemplaterResolution::Replaced(folder);
    }

    if let Some(_args) = parse_tp_call(clean, "tp.file.path") {
        return TemplaterResolution::Replaced(ctx.file_path.clone());
    }

    if let Some(_args) = parse_tp_call(clean, "tp.file.cursor") {
        return TemplaterResolution::Cursor;
    }

    if let Some(args) = parse_tp_call(clean, "tp.file.creation_date") {
        let fmt = args
            .first()
            .and_then(|a| unquote_js_string(a))
            .unwrap_or("YYYY-MM-DD HH:mm");
        if let Some((y, m, d)) = parsed_date {
            return TemplaterResolution::Replaced(format_date_pattern(
                fmt,
                y,
                m,
                d,
                parsed_time.0,
                parsed_time.1,
            ));
        }
        return TemplaterResolution::Replaced(format!("{} {}", ctx.date, ctx.time));
    }

    if let Some(args) = parse_tp_call(clean, "tp.date.now") {
        let fmt = args
            .first()
            .and_then(|a| unquote_js_string(a))
            .unwrap_or("YYYY-MM-DD");
        let offset_days: i64 = args.get(1).and_then(|a| parse_offset_days(a)).unwrap_or(0);
        if let Some((y, m, d)) = parsed_date {
            let shifted = ymd_to_unix_days(y, m, d).saturating_add(offset_days);
            let (ny, nm, nd) = unix_days_to_ymd(shifted);
            return TemplaterResolution::Replaced(format_date_pattern(
                fmt,
                ny,
                nm,
                nd,
                parsed_time.0,
                parsed_time.1,
            ));
        }
        return TemplaterResolution::Replaced(ctx.date.clone());
    }

    if let Some(args) = parse_tp_call(clean, "tp.date.tomorrow") {
        let fmt = args
            .first()
            .and_then(|a| unquote_js_string(a))
            .unwrap_or("YYYY-MM-DD");
        if let Some((y, m, d)) = parsed_date {
            let shifted = ymd_to_unix_days(y, m, d).saturating_add(1);
            let (ny, nm, nd) = unix_days_to_ymd(shifted);
            return TemplaterResolution::Replaced(format_date_pattern(
                fmt,
                ny,
                nm,
                nd,
                parsed_time.0,
                parsed_time.1,
            ));
        }
        return TemplaterResolution::Unknown;
    }

    if let Some(args) = parse_tp_call(clean, "tp.date.yesterday") {
        let fmt = args
            .first()
            .and_then(|a| unquote_js_string(a))
            .unwrap_or("YYYY-MM-DD");
        if let Some((y, m, d)) = parsed_date {
            let shifted = ymd_to_unix_days(y, m, d).saturating_sub(1);
            let (ny, nm, nd) = unix_days_to_ymd(shifted);
            return TemplaterResolution::Replaced(format_date_pattern(
                fmt,
                ny,
                nm,
                nd,
                parsed_time.0,
                parsed_time.1,
            ));
        }
        return TemplaterResolution::Unknown;
    }

    if let Some(key) = clean.strip_prefix("tp.frontmatter.") {
        let key = key.trim();
        if let Some(val) = ctx.extra.get(key) {
            return TemplaterResolution::Replaced(val.clone());
        }
    }

    TemplaterResolution::Unknown
}

fn parse_tp_call<'a>(expr: &'a str, fn_name: &str) -> Option<Vec<&'a str>> {
    let rest = expr.strip_prefix(fn_name)?.trim();
    if !rest.starts_with('(') || !rest.ends_with(')') || rest.len() < 2 {
        return None;
    }
    let inner = rest.get(1..rest.len() - 1)?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    Some(split_js_args(inner))
}

fn split_js_args(s: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if (in_single || in_double) && b == b'\\' {
            escape = true;
            continue;
        }
        if !in_double && b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && b == b'"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && b == b',' {
            if let Some(arg) = s.get(start..idx) {
                args.push(arg.trim());
            }
            start = idx + 1;
        }
    }
    if let Some(tail) = s.get(start..) {
        args.push(tail.trim());
    }
    args
}

fn unquote_js_string(raw: &str) -> Option<&str> {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s.get(1..s.len() - 1)
    } else {
        None
    }
}

fn parse_offset_days(raw: &str) -> Option<i64> {
    let s = unquote_js_string(raw).unwrap_or(raw).trim();
    if let Ok(days) = s.parse::<i64>() {
        return Some(days);
    }
    // Support ISO-8601 simple day duration like `P7D` or `-P3D`
    let (sign, body) = if let Some(rest) = s.strip_prefix('-') {
        (-1i64, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (1i64, rest)
    } else {
        (1i64, s)
    };
    if let Some(inner) = body.strip_prefix('P').and_then(|b| b.strip_suffix('D')) {
        if let Ok(days) = inner.parse::<i64>() {
            return Some(sign.saturating_mul(days));
        }
    }
    None
}

/// Merge additional YAML frontmatter properties into a rendered Markdown note.
/// Existing frontmatter properties are preserved; list fields (`tags`, `aliases`, `cssclasses`)
/// are unioned without duplicates; other keys in `overrides` are added or updated.
pub fn merge_frontmatter_properties(
    rendered: &str,
    overrides: &BTreeMap<String, YamlValue>,
) -> String {
    if overrides.is_empty() {
        return rendered.to_string();
    }
    let (fm_opt, body) = split_frontmatter_and_body(rendered);
    let mut merged_map = fm_opt.map(|(_, m)| m).unwrap_or_default();

    for (k, v) in overrides {
        if matches!(
            k.to_ascii_lowercase().as_str(),
            "tags" | "tag" | "aliases" | "alias" | "cssclasses" | "cssclass"
        ) {
            if let Some(existing) = merged_map.get(k) {
                let mut combined = existing.to_string_list();
                for item in v.to_string_list() {
                    if !combined.iter().any(|x| x == &item) {
                        combined.push(item);
                    }
                }
                merged_map.insert(
                    k.clone(),
                    YamlValue::List(combined.into_iter().map(YamlValue::String).collect()),
                );
                continue;
            }
        }
        merged_map.insert(k.clone(), v.clone());
    }

    let yaml = serialize_yaml_document(&merged_map);
    format!("---\n{yaml}---\n{body}")
}

fn resolve_placeholder(
    inner: &str,
    ctx: &TemplateContext,
    parsed_date: Option<(i32, u32, u32)>,
    parsed_time: (u32, u32),
) -> Option<String> {
    if inner.eq_ignore_ascii_case("title") {
        return Some(ctx.title.clone());
    }
    if inner.eq_ignore_ascii_case("folder") {
        return Some(ctx.folder.clone());
    }
    if inner.eq_ignore_ascii_case("date") {
        return Some(ctx.date.clone());
    }
    if inner.eq_ignore_ascii_case("time") {
        return Some(ctx.time.clone());
    }
    if inner.eq_ignore_ascii_case("yesterday") {
        let (y, m, d) = parsed_date?;
        let days = ymd_to_unix_days(y, m, d) - 1;
        let (ny, nm, nd) = unix_days_to_ymd(days);
        return Some(format!("{ny:04}-{nm:02}-{nd:02}"));
    }
    if inner.eq_ignore_ascii_case("tomorrow") {
        let (y, m, d) = parsed_date?;
        let days = ymd_to_unix_days(y, m, d) + 1;
        let (ny, nm, nd) = unix_days_to_ymd(days);
        return Some(format!("{ny:04}-{nm:02}-{nd:02}"));
    }

    if let Some((prefix, fmt)) = inner.split_once(':') {
        let key = prefix.trim();
        let fmt = fmt.trim();
        if key.eq_ignore_ascii_case("date") {
            let (y, m, d) = parsed_date?;
            return Some(format_date_pattern(
                fmt,
                y,
                m,
                d,
                parsed_time.0,
                parsed_time.1,
            ));
        }
        if key.eq_ignore_ascii_case("time") {
            let (y, m, d) = parsed_date.unwrap_or((1970, 1, 1));
            return Some(format_date_pattern(
                fmt,
                y,
                m,
                d,
                parsed_time.0,
                parsed_time.1,
            ));
        }
    }

    if let Some(val) = ctx.extra.get(inner) {
        return Some(val.clone());
    }
    // Case-insensitive lookup in extra
    let lower = inner.to_lowercase();
    for (k, v) in &ctx.extra {
        if k.to_lowercase() == lower {
            return Some(v.clone());
        }
    }

    None
}

fn format_date_pattern(fmt: &str, y: i32, m: u32, d: u32, hh: u32, mm: u32) -> String {
    let mut out = String::with_capacity(fmt.len() + 16);
    let mut rest = fmt;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("YYYY") {
            out.push_str(&format!("{y:04}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("YY") {
            out.push_str(&format!("{:02}", y.rem_euclid(100)));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MMMM") {
            out.push_str(month_name_long(m));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MMM") {
            out.push_str(month_name_short(m));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MM") {
            out.push_str(&format!("{m:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("dddd") {
            out.push_str(weekday_name_long(y, m, d));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("ddd") {
            out.push_str(weekday_name_short(y, m, d));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("DD") {
            out.push_str(&format!("{d:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("HH") {
            out.push_str(&format!("{hh:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("mm") {
            out.push_str(&format!("{mm:02}"));
            rest = after;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or("");
        } else {
            break;
        }
    }
    out
}

/// Create (atomically) or open an existing daily note inside `vault_root`.
pub fn create_or_open_daily_note(
    vault_root: impl AsRef<Path>,
    config: &DailyNoteConfig,
) -> Result<DailyNoteResult, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let (cur_y, cur_m, cur_d, cur_hh, cur_mm) = current_utc_ymdhms();
    let date_str = match &config.date {
        Some(raw) => {
            let (y, m, d) = parse_iso_date(raw)?;
            format!("{y:04}-{m:02}-{d:02}")
        }
        None => format!("{cur_y:04}-{cur_m:02}-{cur_d:02}"),
    };
    let time_str = match &config.time {
        Some(raw) => {
            let (hh, mm) = parse_hm_time(raw)?;
            format!("{hh:02}:{mm:02}")
        }
        None => format!("{cur_hh:02}:{cur_mm:02}"),
    };

    let rel_path = if config.folder.trim().is_empty() {
        format!("{date_str}.md")
    } else {
        let folder_clean = validate_safe_vault_rel_path(&config.folder)?;
        format!("{folder_clean}/{date_str}.md")
    };
    let (rel_path, abs_path) = resolve_confined_vault_path(root, &rel_path)?;

    if abs_path.is_file() {
        let existing = fs::read_to_string(&abs_path).map_err(|source| VaultError::Io {
            path: abs_path.clone(),
            source,
        })?;
        return Ok(DailyNoteResult {
            path: rel_path,
            abs_path,
            created: false,
            date: date_str,
            time: time_str,
            template_used: config.template_path.clone(),
            content: existing,
        });
    }

    let (template_body, template_used) = match &config.template_path {
        Some(tpl_raw) => {
            let (tpl_norm, tpl_abs) = resolve_confined_vault_path(root, tpl_raw)?;
            if !tpl_abs.is_file() {
                return Err(VaultError::Template(format!(
                    "template file not found: {tpl_norm}"
                )));
            }
            let body = fs::read_to_string(&tpl_abs).map_err(|source| VaultError::Io {
                path: tpl_abs,
                source,
            })?;
            (body, Some(tpl_norm))
        }
        None => (DEFAULT_DAILY_TEMPLATE.to_string(), None),
    };

    let title = config
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| date_str.clone());

    let mut ctx = TemplateContext::new(title, &date_str, &time_str).with_vault_path(&rel_path);
    ctx.extra = config.extra.clone();

    let rendered = expand_template(&template_body, &ctx);
    atomic_write_file(&abs_path, rendered.as_bytes())?;

    Ok(DailyNoteResult {
        path: rel_path,
        abs_path,
        created: true,
        date: date_str,
        time: time_str,
        template_used,
        content: rendered,
    })
}

/// Create a new note inside `vault_root` from an optional core/Templater template with
/// YAML frontmatter property merging and strict vault path confinement.
pub fn create_note_from_template(
    vault_root: impl AsRef<Path>,
    config: &NewNoteConfig,
) -> Result<NewNoteResult, VaultError> {
    let root = vault_root.as_ref();
    if !root.is_dir() {
        return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
    }

    let raw_target = ensure_markdown_ext(config.note_path.trim());
    let (rel_path, abs_path) = resolve_confined_vault_path(root, &raw_target)?;

    if abs_path.exists() && !config.overwrite {
        return Err(VaultError::Template(format!(
            "target note already exists (pass overwrite=true to replace): {rel_path}"
        )));
    }

    let (cur_y, cur_m, cur_d, cur_hh, cur_mm) = current_utc_ymdhms();
    let date_str = match &config.date {
        Some(raw) => {
            let (y, m, d) = parse_iso_date(raw)?;
            format!("{y:04}-{m:02}-{d:02}")
        }
        None => format!("{cur_y:04}-{cur_m:02}-{cur_d:02}"),
    };
    let time_str = match &config.time {
        Some(raw) => {
            let (hh, mm) = parse_hm_time(raw)?;
            format!("{hh:02}:{mm:02}")
        }
        None => format!("{cur_hh:02}:{cur_mm:02}"),
    };

    let (template_body, template_used) = match &config.template {
        Some(tpl_raw) => {
            let (tpl_norm, tpl_abs) = resolve_template_file_confined(root, tpl_raw)?;
            let body = fs::read_to_string(&tpl_abs).map_err(|source| VaultError::Io {
                path: tpl_abs,
                source,
            })?;
            (body, Some(tpl_norm))
        }
        None => ("# {{title}}\n\n".to_string(), None),
    };

    let stem = rel_path
        .rsplit('/')
        .next()
        .unwrap_or(&rel_path)
        .strip_suffix(".md")
        .or_else(|| {
            rel_path
                .rsplit('/')
                .next()
                .unwrap_or(&rel_path)
                .strip_suffix(".MD")
        })
        .unwrap_or(&rel_path)
        .to_string();

    let title = config
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(stem);

    let mut ctx = TemplateContext::new(&title, &date_str, &time_str).with_vault_path(&rel_path);
    ctx.extra = config.extra.clone();

    let rendered = expand_template_with_metadata(&template_body, &ctx);
    let final_content = if config.frontmatter_props.is_empty() {
        rendered.content.clone()
    } else {
        merge_frontmatter_properties(&rendered.content, &config.frontmatter_props)
    };

    // Recompute cursor offset if frontmatter merge shifted the body offset
    let (cursor_offset, cursor_line, cursor_col) = if let Some(orig_off) = rendered.cursor_offset {
        let delta = final_content.len() as isize - rendered.content.len() as isize;
        let adjusted = if delta >= 0 {
            orig_off.saturating_add(delta as usize)
        } else {
            orig_off.saturating_sub(delta.unsigned_abs())
        }
        .min(final_content.len());
        let (l, c) = compute_line_col(&final_content, adjusted);
        (Some(adjusted), Some(l), Some(c))
    } else {
        (None, None, None)
    };

    atomic_write_file(&abs_path, final_content.as_bytes())?;

    Ok(NewNoteResult {
        path: rel_path,
        abs_path,
        title,
        folder: ctx.folder,
        date: date_str,
        time: time_str,
        template_used,
        cursor_offset,
        cursor_line,
        cursor_col,
        content: final_content,
    })
}

fn resolve_template_file_confined(
    vault_root: &Path,
    raw_name: &str,
) -> Result<(String, PathBuf), VaultError> {
    let safe_raw = validate_safe_vault_rel_path(raw_name)?;
    let candidates: Vec<String> =
        if safe_raw.contains('/') || safe_raw.to_lowercase().ends_with(".md") {
            vec![ensure_markdown_ext(&safe_raw)]
        } else {
            vec![
                format!("Templates/{safe_raw}.md"),
                format!("templates/{safe_raw}.md"),
                format!("{safe_raw}.md"),
            ]
        };

    for cand in &candidates {
        let (norm, abs) = resolve_confined_vault_path(vault_root, cand)?;
        if abs.is_file() {
            return Ok((norm, abs));
        }
    }

    Err(VaultError::Template(format!(
        "template not found in vault: '{raw_name}' (searched: {})",
        candidates.join(", ")
    )))
}

/// Validate and parse an ISO date `YYYY-MM-DD`, checking real calendar bounds including leap years.
pub fn parse_iso_date(raw: &str) -> Result<(i32, u32, u32), VaultError> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split('-');
    let y_str = parts.next().ok_or_else(|| {
        VaultError::Template(format!("invalid date '{raw}', expected YYYY-MM-DD"))
    })?;
    let m_str = parts.next().ok_or_else(|| {
        VaultError::Template(format!("invalid date '{raw}', expected YYYY-MM-DD"))
    })?;
    let d_str = parts.next().ok_or_else(|| {
        VaultError::Template(format!("invalid date '{raw}', expected YYYY-MM-DD"))
    })?;
    if parts.next().is_some() {
        return Err(VaultError::Template(format!(
            "invalid date '{raw}', expected YYYY-MM-DD"
        )));
    }
    let y: i32 = y_str
        .parse()
        .map_err(|_| VaultError::Template(format!("invalid year in date '{raw}'")))?;
    let m: u32 = m_str
        .parse()
        .map_err(|_| VaultError::Template(format!("invalid month in date '{raw}'")))?;
    let d: u32 = d_str
        .parse()
        .map_err(|_| VaultError::Template(format!("invalid day in date '{raw}'")))?;
    if !(1..=12).contains(&m) {
        return Err(VaultError::Template(format!(
            "month out of range in date '{raw}'"
        )));
    }
    let max_d = days_in_month(y, m);
    if d == 0 || d > max_d {
        return Err(VaultError::Template(format!(
            "day out of range in date '{raw}'"
        )));
    }
    Ok((y, m, d))
}

/// Parse `HH:MM` (24-hour clock).
pub fn parse_hm_time(raw: &str) -> Result<(u32, u32), VaultError> {
    let trimmed = raw.trim();
    let (h_str, m_str) = trimmed
        .split_once(':')
        .ok_or_else(|| VaultError::Template(format!("invalid time '{raw}', expected HH:MM")))?;
    let hh: u32 = h_str
        .parse()
        .map_err(|_| VaultError::Template(format!("invalid hour in time '{raw}'")))?;
    let mm: u32 = m_str
        .parse()
        .map_err(|_| VaultError::Template(format!("invalid minute in time '{raw}'")))?;
    if hh >= 24 || mm >= 60 {
        return Err(VaultError::Template(format!(
            "time out of range '{raw}', expected 00:00..23:59"
        )));
    }
    Ok((hh, mm))
}

fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

pub(crate) fn current_utc_ymdhms() -> (i32, u32, u32, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = (rem / 3600) as u32;
    let mm = ((rem % 3600) / 60) as u32;
    let (y, m, d) = unix_days_to_ymd(days);
    (y, m, d, hh, mm)
}

/// Return the current UTC date formatted as `YYYY-MM-DD`.
pub fn current_utc_iso_date() -> String {
    let (y, m, d, _, _) = current_utc_ymdhms();
    format!("{y:04}-{m:02}-{d:02}")
}

/// Shift an ISO date (`YYYY-MM-DD`) by `delta_days` calendar days (leap-year exact).
pub fn add_days_iso_date(iso: &str, delta_days: i64) -> Result<String, VaultError> {
    let (y, m, d) = parse_iso_date(iso)?;
    let days = ymd_to_unix_days(y, m, d)
        .checked_add(delta_days)
        .ok_or_else(|| VaultError::Template("date offset overflow".into()))?;
    let (ny, nm, nd) = unix_days_to_ymd(days);
    Ok(format!("{ny:04}-{nm:02}-{nd:02}"))
}

/// Exact signed number of calendar days from `from_iso` to `to_iso` (`to_iso - from_iso`).
pub fn days_between_iso_dates(from_iso: &str, to_iso: &str) -> Result<i64, VaultError> {
    let (fy, fm, fd) = parse_iso_date(from_iso)?;
    let (ty, tm, td) = parse_iso_date(to_iso)?;
    let from_days = ymd_to_unix_days(fy, fm, fd);
    let to_days = ymd_to_unix_days(ty, tm, td);
    to_days
        .checked_sub(from_days)
        .ok_or_else(|| VaultError::Template("date difference overflow".into()))
}

fn ymd_to_unix_days(y: i32, m: u32, d: u32) -> i64 {
    // Howard Hinnant's days-from-civil algorithm
    let y = i64::from(y) - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn unix_days_to_ymd(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
}

fn weekday_index(y: i32, m: u32, d: u32) -> usize {
    // 1970-01-01 was Thursday (index 4 where 0 = Sunday)
    let days = ymd_to_unix_days(y, m, d);
    ((days + 4).rem_euclid(7)) as usize
}

fn weekday_name_long(y: i32, m: u32, d: u32) -> &'static str {
    const NAMES: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    NAMES.get(weekday_index(y, m, d)).copied().unwrap_or("")
}

fn weekday_name_short(y: i32, m: u32, d: u32) -> &'static str {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    NAMES.get(weekday_index(y, m, d)).copied().unwrap_or("")
}

fn month_name_long(m: u32) -> &'static str {
    const NAMES: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    NAMES
        .get(m.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
}

fn month_name_short(m: u32) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES
        .get(m.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_date_time_title_formats_and_neighbors() {
        let mut ctx = TemplateContext::new("Daily Standup", "2026-12-09", "09:45");
        ctx.extra.insert("author".into(), "Alice".into());
        let tpl = concat!(
            "# {{title}}\n",
            "Date: {{date}} ({{date:dddd, MMMM DD, YYYY}}) at {{time}}\n",
            "Prev: [[{{yesterday}}]] | Next: [[{{tomorrow}}]]\n",
            "Author: {{author}} | Unknown: {{keep_me}}\n",
        );
        let out = expand_template(tpl, &ctx);
        assert!(out.contains("# Daily Standup"));
        assert!(out.contains("Date: 2026-12-09 (Wednesday, December 09, 2026) at 09:45"));
        assert!(out.contains("Prev: [[2026-12-08]] | Next: [[2026-12-10]]"));
        assert!(out.contains("Author: Alice | Unknown: {{keep_me}}"));
    }

    #[test]
    fn validates_leap_years_and_rejects_bad_dates() {
        assert!(parse_iso_date("2024-02-29").is_ok());
        assert!(parse_iso_date("2026-02-29").is_err());
        assert!(parse_iso_date("2026-13-01").is_err());
        assert!(parse_hm_time("23:59").is_ok());
        assert!(parse_hm_time("24:00").is_err());
    }
}
