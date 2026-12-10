use crate::bases::{is_base_path, parse_base, BaseDocument};
use crate::build_vault_index_from_vec;
use crate::canvas::{is_canvas_path, parse_canvas, CanvasDocument};
use crate::error::VaultError;
use crate::graph::LinkResolver;
use crate::lint::{
    lint_index, parse_lint_schema, LintSeverity, VaultLintSchema, DEFAULT_SCHEMA_FILENAMES,
};
use crate::parser::{
    heading_slug, normalize_vault_path, parse_note, strip_md_extension, LinkKind, Note,
};
use crate::templates::validate_safe_vault_rel_path;
use crate::yaml::split_frontmatter_and_body;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Maximum LSP JSON-RPC message body size accepted over stdio (16 MiB).
pub const DEFAULT_MAX_LSP_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

pub const DIAGNOSTIC_SEVERITY_ERROR: u32 = 1;
pub const DIAGNOSTIC_SEVERITY_WARNING: u32 = 2;
pub const DIAGNOSTIC_SEVERITY_INFORMATION: u32 = 3;
pub const DIAGNOSTIC_SEVERITY_HINT: u32 = 4;

pub const COMPLETION_KIND_PROPERTY: u32 = 10;
pub const COMPLETION_KIND_KEYWORD: u32 = 14;
pub const COMPLETION_KIND_FILE: u32 = 17;
pub const COMPLETION_KIND_REFERENCE: u32 = 18;
pub const COMPLETION_KIND_STRUCT: u32 = 22;

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;
const JSONRPC_SERVER_NOT_INITIALIZED: i64 = -32002;

/// Zero-based LSP 3.17 position using UTF-16 code-unit columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

/// LSP 3.17 text range (start inclusive, end exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

/// LSP 3.17 location pointing to a range inside a document URI.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LspLocation {
    pub uri: String,
    pub range: LspRange,
}

/// LSP 3.17 text edit replacing `range` with `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspTextEdit {
    pub range: LspRange,
    #[serde(rename = "newText")]
    pub new_text: String,
}

/// LSP 3.17 diagnostic emitted via `textDocument/publishDiagnostics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: u32,
    pub code: String,
    pub source: String,
    pub message: String,
}

/// LSP 3.17 markup content (Markdown or plaintext).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspMarkupContent {
    pub kind: String,
    pub value: String,
}

/// LSP 3.17 completion item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspCompletionItem {
    pub label: String,
    pub kind: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<LspMarkupContent>,
    #[serde(rename = "insertText", skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
    #[serde(rename = "filterText", skip_serializing_if = "Option::is_none")]
    pub filter_text: Option<String>,
    #[serde(rename = "sortText", skip_serializing_if = "Option::is_none")]
    pub sort_text: Option<String>,
    #[serde(rename = "textEdit", skip_serializing_if = "Option::is_none")]
    pub text_edit: Option<LspTextEdit>,
}

/// LSP 3.17 hover response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspHover {
    pub contents: LspMarkupContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<LspRange>,
}

/// Configuration for the Obsidian Markdown/PKM Language Server.
#[derive(Debug, Clone)]
pub struct LspConfig {
    /// Vault root directory (used for URI resolution and disk-backed loading).
    pub vault_root: PathBuf,
    /// Optional explicit frontmatter/vault lint schema; auto-discovered from vault root if `None`.
    pub schema: Option<VaultLintSchema>,
    /// Maximum accepted JSON-RPC frame body size in bytes.
    pub max_message_bytes: usize,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            vault_root: PathBuf::from("/vault"),
            schema: None,
            max_message_bytes: DEFAULT_MAX_LSP_MESSAGE_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
struct OpenDocument {
    uri: String,
    version: i64,
}

/// Scanned wikilink, embed, or local Markdown link with exact byte offsets on its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedLink {
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub target_start_byte: usize,
    pub target_end_byte: usize,
    pub heading_start_byte: Option<usize>,
    pub heading_end_byte: Option<usize>,
    pub block_start_byte: Option<usize>,
    pub block_end_byte: Option<usize>,
    pub alias_start_byte: Option<usize>,
    pub alias_end_byte: Option<usize>,
    pub is_embed: bool,
    pub kind: LinkKind,
    pub target: String,
    pub heading: Option<String>,
    pub block_id: Option<String>,
    pub alias: Option<String>,
    pub raw: String,
}

/// Stateful, deterministic Markdown/PKM Language Server Protocol 3.17 backend.
pub struct LspServer {
    vault_root: PathBuf,
    disk_backed: bool,
    schema: Option<VaultLintSchema>,
    max_message_bytes: usize,
    files: BTreeMap<String, String>,
    disk_files: BTreeMap<String, String>,
    parsed_notes: BTreeMap<String, Note>,
    canvases: BTreeMap<String, CanvasDocument>,
    bases: BTreeMap<String, BaseDocument>,
    attachments: BTreeSet<String>,
    open_docs: BTreeMap<String, OpenDocument>,
    index: VaultIndex,
    initialized: bool,
    shutdown_requested: bool,
    exit_received: bool,
    exit_code: i32,
}

impl LspServer {
    /// Construct an in-memory LSP server preloaded with `files` (vault-relative path -> content).
    pub fn from_in_memory(files: &BTreeMap<String, String>, config: LspConfig) -> Self {
        let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in files {
            norm_files.insert(normalize_vault_path(k), v.clone());
        }
        let mut server = Self {
            vault_root: config.vault_root,
            disk_backed: false,
            schema: config.schema,
            max_message_bytes: config.max_message_bytes.max(1024),
            files: norm_files.clone(),
            disk_files: norm_files,
            parsed_notes: BTreeMap::new(),
            canvases: BTreeMap::new(),
            bases: BTreeMap::new(),
            attachments: BTreeSet::new(),
            open_docs: BTreeMap::new(),
            index: build_vault_index_from_vec(
                Vec::new(),
                BTreeMap::new(),
                BTreeMap::new(),
                &BTreeSet::new(),
            ),
            initialized: false,
            shutdown_requested: false,
            exit_received: false,
            exit_code: 0,
        };
        server.rebuild_all_from_files();
        server
    }

    /// Construct a disk-backed LSP server rooted at `vault_root`.
    pub fn from_vault_dir(
        vault_root: impl AsRef<Path>,
        schema: Option<VaultLintSchema>,
    ) -> Result<Self, VaultError> {
        let root = vault_root.as_ref();
        if !root.is_dir() {
            return Err(VaultError::InvalidVaultDir(root.to_path_buf()));
        }
        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let discovered_schema = match schema {
            Some(s) => Some(s),
            None => discover_vault_schema(&canonical_root)?,
        };
        let mut files: BTreeMap<String, String> = BTreeMap::new();
        collect_vault_text_files(&canonical_root, &canonical_root, &mut files)?;
        let mut server = Self::from_in_memory(
            &files,
            LspConfig {
                vault_root: canonical_root,
                schema: discovered_schema,
                max_message_bytes: DEFAULT_MAX_LSP_MESSAGE_BYTES,
            },
        );
        server.disk_backed = true;
        Ok(server)
    }

    /// Return the configured vault root path.
    pub fn vault_root(&self) -> &Path {
        &self.vault_root
    }

    /// Return the live `VaultIndex` reflecting all open unsaved buffers.
    pub fn index(&self) -> &VaultIndex {
        &self.index
    }

    /// Return the current live text of a vault-relative note path.
    pub fn document_text(&self, rel_path: &str) -> Option<&str> {
        let norm = normalize_vault_path(rel_path);
        self.files.get(&norm).map(String::as_str)
    }

    /// Whether the client has sent an `exit` notification.
    pub fn should_exit(&self) -> bool {
        self.exit_received
    }

    /// Standard LSP exit code (`0` if `shutdown` preceded `exit`, `1` otherwise).
    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    /// Update the active lint schema used for live frontmatter diagnostics & key completion.
    pub fn set_schema(&mut self, schema: Option<VaultLintSchema>) {
        self.schema = schema;
    }

    /// Convert a vault-relative path into its `file://` URI under this server's vault root.
    pub fn uri_for_path(&self, rel_path: &str) -> String {
        vault_path_to_uri(&self.vault_root, rel_path)
    }

    /// Run a complete `Content-Length` framed JSON-RPC 2.0 loop over `reader` and `writer`
    /// until EOF or an `exit` notification. Returns the LSP process exit code (`0` or `1`).
    pub fn serve_io<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> Result<i32, VaultError> {
        while !self.exit_received {
            let Some(raw_msg) = read_lsp_frame(reader, self.max_message_bytes)? else {
                break;
            };
            let parsed: Value = match serde_json::from_slice(&raw_msg) {
                Ok(v) => v,
                Err(err) => {
                    let resp = json_rpc_error(
                        Value::Null,
                        JSONRPC_PARSE_ERROR,
                        &format!("invalid JSON-RPC payload: {err}"),
                    );
                    write_lsp_frame(writer, &resp)?;
                    continue;
                }
            };
            let outgoing = self.handle_message(&parsed);
            for msg in outgoing {
                write_lsp_frame(writer, &msg)?;
            }
        }
        Ok(self.exit_code)
    }

    /// Process a single incoming JSON-RPC 2.0 request or notification and return zero or more
    /// outgoing JSON-RPC messages (response + any `textDocument/publishDiagnostics` notifications).
    pub fn handle_message(&mut self, msg: &Value) -> Vec<Value> {
        let Some(obj) = msg.as_object() else {
            return vec![json_rpc_error(
                Value::Null,
                JSONRPC_INVALID_REQUEST,
                "JSON-RPC message must be a JSON object",
            )];
        };

        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            if let Some(req_id) = id {
                return vec![json_rpc_error(
                    req_id,
                    JSONRPC_INVALID_REQUEST,
                    "missing string 'method' field",
                )];
            }
            return Vec::new();
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        // `exit` notification is always handled regardless of lifecycle state
        if method == "exit" {
            self.exit_received = true;
            self.exit_code = if self.shutdown_requested { 0 } else { 1 };
            return Vec::new();
        }

        // Reject requests after shutdown
        if self.shutdown_requested {
            if let Some(req_id) = id {
                return vec![json_rpc_error(
                    req_id,
                    JSONRPC_INVALID_REQUEST,
                    "server is shutting down",
                )];
            }
            return Vec::new();
        }

        // Require `initialize` before all other requests
        if !self.initialized && method != "initialize" {
            if let Some(req_id) = id {
                return vec![json_rpc_error(
                    req_id,
                    JSONRPC_SERVER_NOT_INITIALIZED,
                    "server has not been initialized",
                )];
            }
            return Vec::new();
        }

        match method {
            "initialize" => self.handle_initialize(id, &params),
            "initialized" => self.handle_initialized(),
            "shutdown" => {
                self.shutdown_requested = true;
                match id {
                    Some(req_id) => vec![json_rpc_result(req_id, Value::Null)],
                    None => Vec::new(),
                }
            }
            "textDocument/didOpen" => self.handle_did_open(&params),
            "textDocument/didChange" => self.handle_did_change(&params),
            "textDocument/didSave" => self.handle_did_save(&params),
            "textDocument/didClose" => self.handle_did_close(&params),
            "textDocument/completion" => self.handle_completion(id, &params),
            "textDocument/definition" => self.handle_definition(id, &params),
            "textDocument/hover" => self.handle_hover(id, &params),
            "textDocument/references" => self.handle_references(id, &params),
            "textDocument/prepareRename" => self.handle_prepare_rename(id, &params),
            "textDocument/rename" => self.handle_rename(id, &params),
            "textDocument/documentSymbol" => self.handle_document_symbols(id, &params),
            "$/cancelRequest" | "$/setTrace" => Vec::new(),
            other => match id {
                Some(req_id) => vec![json_rpc_error(
                    req_id,
                    JSONRPC_METHOD_NOT_FOUND,
                    &format!("unsupported LSP method: {other}"),
                )],
                None => Vec::new(),
            },
        }
    }

    fn handle_initialize(&mut self, id: Option<Value>, params: &Value) -> Vec<Value> {
        if let Some(root_path) = extract_initialize_root(params) {
            if root_path.is_dir() && self.files.is_empty() {
                if let Ok(loaded) = Self::from_vault_dir(&root_path, self.schema.clone()) {
                    self.vault_root = loaded.vault_root;
                    self.disk_backed = true;
                    self.schema = loaded.schema;
                    self.files = loaded.files;
                    self.disk_files = loaded.disk_files;
                    self.parsed_notes = loaded.parsed_notes;
                    self.canvases = loaded.canvases;
                    self.bases = loaded.bases;
                    self.attachments = loaded.attachments;
                    self.index = loaded.index;
                }
            } else if !self.disk_backed && self.vault_root == Path::new("/vault") {
                self.vault_root = root_path;
            }
        }
        self.initialized = true;

        let result = json!({
            "capabilities": {
                "positionEncoding": "utf-16",
                "textDocumentSync": {
                    "openClose": true,
                    "change": 2,
                    "save": {
                        "includeText": true
                    }
                },
                "completionProvider": {
                    "triggerCharacters": ["[", "#", "^", ":", "/"],
                    "resolveProvider": false
                },
                "definitionProvider": true,
                "hoverProvider": true,
                "referencesProvider": true,
                "renameProvider": {
                    "prepareProvider": true
                },
                "documentSymbolProvider": true
            },
            "serverInfo": {
                "name": "obsidian-rs",
                "version": env!("CARGO_PKG_VERSION")
            }
        });

        match id {
            Some(req_id) => vec![json_rpc_result(req_id, result)],
            None => Vec::new(),
        }
    }

    fn handle_initialized(&mut self) -> Vec<Value> {
        let mut notifications = Vec::new();
        let open_paths: Vec<(String, String)> = self
            .open_docs
            .iter()
            .map(|(p, doc)| (p.clone(), doc.uri.clone()))
            .collect();
        for (rel_path, uri) in open_paths {
            notifications.push(self.publish_diagnostics_notification(&rel_path, &uri));
        }
        notifications
    }

    fn handle_did_open(&mut self, params: &Value) -> Vec<Value> {
        let Some(td) = params.get("textDocument") else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some(text) = td.get("text").and_then(Value::as_str) else {
            return Vec::new();
        };
        let version = td.get("version").and_then(Value::as_i64).unwrap_or(0);
        let Ok(rel_path) = uri_to_vault_path(&self.vault_root, uri) else {
            return Vec::new();
        };

        self.open_docs.insert(
            rel_path.clone(),
            OpenDocument {
                uri: uri.to_string(),
                version,
            },
        );
        self.update_document_in_index(&rel_path, text.to_string());
        vec![self.publish_diagnostics_notification(&rel_path, uri)]
    }

    fn handle_did_change(&mut self, params: &Value) -> Vec<Value> {
        let Some(td) = params.get("textDocument") else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let version = td.get("version").and_then(Value::as_i64).unwrap_or(0);
        let Ok(rel_path) = uri_to_vault_path(&self.vault_root, uri) else {
            return Vec::new();
        };
        let Some(changes) = params.get("contentChanges").and_then(Value::as_array) else {
            return Vec::new();
        };

        let mut text = self.files.get(&rel_path).cloned().unwrap_or_default();
        for change in changes {
            let Some(new_text) = change.get("text").and_then(Value::as_str) else {
                continue;
            };
            let range: Option<LspRange> = change
                .get("range")
                .and_then(|r| serde_json::from_value(r.clone()).ok());
            text = apply_text_change(&text, range, new_text);
        }

        self.open_docs.insert(
            rel_path.clone(),
            OpenDocument {
                uri: uri.to_string(),
                version,
            },
        );
        self.update_document_in_index(&rel_path, text);

        // Publish updated diagnostics for the edited doc and any other open docs
        // whose link validity / ambiguity might have been affected.
        let mut out = vec![self.publish_diagnostics_notification(&rel_path, uri)];
        let other_open: Vec<(String, String)> = self
            .open_docs
            .iter()
            .filter(|(p, _)| p.as_str() != rel_path.as_str())
            .map(|(p, doc)| (p.clone(), doc.uri.clone()))
            .collect();
        for (other_path, other_uri) in other_open {
            out.push(self.publish_diagnostics_notification(&other_path, &other_uri));
        }
        out
    }

    fn handle_did_save(&mut self, params: &Value) -> Vec<Value> {
        let Some(td) = params.get("textDocument") else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Ok(rel_path) = uri_to_vault_path(&self.vault_root, uri) else {
            return Vec::new();
        };

        if let Some(text) = params.get("text").and_then(Value::as_str) {
            self.disk_files.insert(rel_path.clone(), text.to_string());
            self.update_document_in_index(&rel_path, text.to_string());
        } else if self.disk_backed {
            let full_path = self.vault_root.join(&rel_path);
            if let Ok(disk_text) = fs::read_to_string(&full_path) {
                self.disk_files.insert(rel_path.clone(), disk_text.clone());
                self.update_document_in_index(&rel_path, disk_text);
            }
        } else if let Some(cur) = self.files.get(&rel_path).cloned() {
            self.disk_files.insert(rel_path.clone(), cur);
        }

        vec![self.publish_diagnostics_notification(&rel_path, uri)]
    }

    fn handle_did_close(&mut self, params: &Value) -> Vec<Value> {
        let Some(td) = params.get("textDocument") else {
            return Vec::new();
        };
        let Some(uri) = td.get("uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Ok(rel_path) = uri_to_vault_path(&self.vault_root, uri) else {
            return Vec::new();
        };

        self.open_docs.remove(&rel_path);
        // Revert to last saved / disk state if unsaved edits existed
        if self.disk_backed {
            let full_path = self.vault_root.join(&rel_path);
            if let Ok(disk_text) = fs::read_to_string(&full_path) {
                self.disk_files.insert(rel_path.clone(), disk_text.clone());
                self.update_document_in_index(&rel_path, disk_text);
            } else {
                self.remove_document_from_index(&rel_path);
            }
        } else if let Some(saved) = self.disk_files.get(&rel_path).cloned() {
            self.update_document_in_index(&rel_path, saved);
        } else {
            self.remove_document_from_index(&rel_path);
        }

        // Clear diagnostics on closed document per standard LSP client expectations
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "diagnostics": []
            }
        })]
    }

    fn handle_completion(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let items = self.complete(&rel_path, pos);
        let result = json!({
            "isIncomplete": false,
            "items": items
        });
        vec![json_rpc_result(req_id, result)]
    }

    fn handle_definition(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let loc = self.goto_definition(&rel_path, pos);
        let val = match loc {
            Some(l) => serde_json::to_value(l).unwrap_or(Value::Null),
            None => Value::Null,
        };
        vec![json_rpc_result(req_id, val)]
    }

    fn handle_hover(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let hover = self.hover(&rel_path, pos);
        let val = match hover {
            Some(h) => serde_json::to_value(h).unwrap_or(Value::Null),
            None => Value::Null,
        };
        vec![json_rpc_result(req_id, val)]
    }

    fn handle_references(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let include_decl = params
            .get("context")
            .and_then(|c| c.get("includeDeclaration"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let refs = self.find_references(&rel_path, pos, include_decl);
        let val = serde_json::to_value(refs).unwrap_or_else(|_| Value::Array(Vec::new()));
        vec![json_rpc_result(req_id, val)]
    }

    fn handle_prepare_rename(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let prepared = self.prepare_rename(&rel_path, pos);
        vec![json_rpc_result(req_id, prepared.unwrap_or(Value::Null))]
    }

    fn handle_rename(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some((rel_path, pos)) = extract_text_doc_position(params, &self.vault_root) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing or invalid textDocument/position",
            )];
        };
        let Some(new_name) = params.get("newName").and_then(Value::as_str) else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing 'newName' parameter",
            )];
        };
        match self.rename(&rel_path, pos, new_name) {
            Ok(Some(workspace_edit)) => vec![json_rpc_result(req_id, workspace_edit)],
            Ok(None) => vec![json_rpc_result(req_id, Value::Null)],
            Err(err) => vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                &err.to_string(),
            )],
        }
    }

    fn handle_document_symbols(&self, id: Option<Value>, params: &Value) -> Vec<Value> {
        let Some(req_id) = id else {
            return Vec::new();
        };
        let Some(uri) = params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(Value::as_str)
        else {
            return vec![json_rpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "missing textDocument.uri",
            )];
        };
        let Ok(rel_path) = uri_to_vault_path(&self.vault_root, uri) else {
            return vec![json_rpc_result(req_id, Value::Array(Vec::new()))];
        };
        let symbols = self.document_symbols(&rel_path);
        vec![json_rpc_result(req_id, Value::Array(symbols))]
    }

    // -----------------------------------------------------------------------
    // Core incremental index maintenance
    // -----------------------------------------------------------------------

    fn rebuild_all_from_files(&mut self) {
        self.parsed_notes.clear();
        self.canvases.clear();
        self.bases.clear();
        self.attachments.clear();

        for (path, content) in &self.files {
            let norm = normalize_vault_path(path);
            if is_canvas_path(&norm) {
                self.attachments.insert(norm.clone());
                if let Ok(doc) = parse_canvas(&norm, content) {
                    self.canvases.insert(doc.path.clone(), doc);
                }
            } else if is_base_path(&norm) {
                self.attachments.insert(norm.clone());
                if let Ok(doc) = parse_base(&norm, content) {
                    self.bases.insert(doc.path.clone(), doc);
                }
            } else if norm.to_lowercase().ends_with(".md") {
                let parsed = parse_note(&norm, content);
                self.parsed_notes.insert(norm, parsed);
            } else {
                self.attachments.insert(norm);
            }
        }
        self.rebuild_index_from_parsed();
    }

    /// Incrementally re-parse only the changed document and refresh the vault graph/resolver.
    fn update_document_in_index(&mut self, rel_path: &str, content: String) {
        let norm = normalize_vault_path(rel_path);
        self.files.insert(norm.clone(), content.clone());
        if is_canvas_path(&norm) {
            self.attachments.insert(norm.clone());
            if let Ok(doc) = parse_canvas(&norm, &content) {
                self.canvases.insert(doc.path.clone(), doc);
            }
        } else if is_base_path(&norm) {
            self.attachments.insert(norm.clone());
            if let Ok(doc) = parse_base(&norm, &content) {
                self.bases.insert(doc.path.clone(), doc);
            }
        } else if norm.to_lowercase().ends_with(".md") {
            let parsed = parse_note(&norm, &content);
            self.parsed_notes.insert(norm, parsed);
        } else {
            self.attachments.insert(norm);
        }
        self.rebuild_index_from_parsed();
    }

    fn remove_document_from_index(&mut self, rel_path: &str) {
        let norm = normalize_vault_path(rel_path);
        self.files.remove(&norm);
        self.parsed_notes.remove(&norm);
        self.canvases.remove(&norm);
        self.bases.remove(&norm);
        self.attachments.remove(&norm);
        self.rebuild_index_from_parsed();
    }

    fn rebuild_index_from_parsed(&mut self) {
        let notes_vec: Vec<Note> = self.parsed_notes.values().cloned().collect();
        self.index = build_vault_index_from_vec(
            notes_vec,
            self.canvases.clone(),
            self.bases.clone(),
            &self.attachments,
        );
    }

    fn resolver(&self) -> LinkResolver {
        LinkResolver::new(&self.index.notes, &self.attachments)
    }

    // -----------------------------------------------------------------------
    // 1. Context-Aware Completion (`[[...]]`, `#tags`, YAML frontmatter keys)
    // -----------------------------------------------------------------------

    /// Compute context-aware completions at `pos` inside `rel_path`.
    pub fn complete(&self, rel_path: &str, pos: LspPosition) -> Vec<LspCompletionItem> {
        let norm = normalize_vault_path(rel_path);
        let Some(text) = self.files.get(&norm) else {
            return Vec::new();
        };
        let spans = line_byte_spans(text);
        let Some(&(line_start, line_end, _)) = spans.get(pos.line as usize) else {
            return Vec::new();
        };
        let line_str = text.get(line_start..line_end).unwrap_or("");
        let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);
        let prefix_on_line = line_str.get(..cursor_byte).unwrap_or("");

        // Context A: Inside YAML frontmatter key position
        if is_in_frontmatter_key_position(text, pos.line as usize, prefix_on_line) {
            return self.complete_frontmatter_keys(pos.line, line_str, cursor_byte);
        }

        // Context B: Inside `[[...` wikilink (or `![[...`)
        if let Some(open_idx) = find_open_wikilink_start(prefix_on_line) {
            let inner = prefix_on_line.get(open_idx + 2..).unwrap_or("");
            // If cursor is after `|`, we are typing a display alias; don't suggest targets
            if !inner.contains('|') {
                return self.complete_wikilink(
                    &norm,
                    pos.line,
                    line_str,
                    open_idx + 2,
                    cursor_byte,
                );
            }
        }

        // Context C: Inside `#tag`
        if let Some(hash_idx) = find_open_tag_start(prefix_on_line) {
            return self.complete_tags(pos.line, line_str, hash_idx, cursor_byte);
        }

        Vec::new()
    }

    fn complete_wikilink(
        &self,
        source_path: &str,
        line: u32,
        line_str: &str,
        inner_start_byte: usize,
        cursor_byte: usize,
    ) -> Vec<LspCompletionItem> {
        let inner = line_str.get(inner_start_byte..cursor_byte).unwrap_or("");

        // Subcase A1: Block ID completion (`[[Note#^prefix` or `[[#^prefix`)
        if let Some(hash_pos) = inner.find("#^") {
            let target_raw = inner.get(..hash_pos).unwrap_or("").trim();
            let block_prefix = inner.get(hash_pos + 2..).unwrap_or("");
            let block_prefix_lower = block_prefix.to_lowercase();
            let replace_start_byte = inner_start_byte + hash_pos + 2;
            let replace_range =
                byte_span_to_lsp_range(line, line_str, replace_start_byte, cursor_byte);

            let resolved = if target_raw.is_empty() {
                Some(source_path.to_string())
            } else {
                self.resolver().resolve(source_path, target_raw)
            };
            let Some(target_path) = resolved else {
                return Vec::new();
            };
            let Some(target_note) = self.index.notes.get(&target_path) else {
                return Vec::new();
            };

            let target_lines: Vec<&str> = target_note.content.lines().collect();
            let mut seen: BTreeSet<String> = BTreeSet::new();
            let mut items: Vec<LspCompletionItem> = Vec::new();
            for bid in &target_note.block_ids {
                if !bid.id.to_lowercase().starts_with(&block_prefix_lower)
                    && !bid.id.to_lowercase().contains(&block_prefix_lower)
                {
                    continue;
                }
                if !seen.insert(bid.id.clone()) {
                    continue;
                }
                let snippet = target_lines
                    .get(bid.line.saturating_sub(1))
                    .copied()
                    .unwrap_or("")
                    .trim();
                let sort_rank = if bid.id.to_lowercase().starts_with(&block_prefix_lower) {
                    "0"
                } else {
                    "1"
                };
                items.push(LspCompletionItem {
                    label: format!("^{}", bid.id),
                    kind: COMPLETION_KIND_REFERENCE,
                    detail: Some(format!("Block in {} (line {})", target_note.path, bid.line)),
                    documentation: Some(LspMarkupContent {
                        kind: "markdown".to_string(),
                        value: snippet.to_string(),
                    }),
                    insert_text: Some(bid.id.clone()),
                    filter_text: Some(bid.id.clone()),
                    sort_text: Some(format!("{sort_rank}_{}", bid.id)),
                    text_edit: Some(LspTextEdit {
                        range: replace_range,
                        new_text: bid.id.clone(),
                    }),
                });
            }
            items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then(a.label.cmp(&b.label)));
            return items;
        }

        // Subcase A2: Heading completion (`[[Note#prefix` or `[[#prefix`)
        if let Some(hash_pos) = inner.find('#') {
            let target_raw = inner.get(..hash_pos).unwrap_or("").trim();
            let heading_prefix = inner.get(hash_pos + 1..).unwrap_or("");
            let heading_prefix_lower = heading_prefix.to_lowercase();
            let replace_start_byte = inner_start_byte + hash_pos + 1;
            let replace_range =
                byte_span_to_lsp_range(line, line_str, replace_start_byte, cursor_byte);

            let resolved = if target_raw.is_empty() {
                Some(source_path.to_string())
            } else {
                self.resolver().resolve(source_path, target_raw)
            };
            let Some(target_path) = resolved else {
                return Vec::new();
            };
            let Some(target_note) = self.index.notes.get(&target_path) else {
                return Vec::new();
            };

            let mut items: Vec<LspCompletionItem> = Vec::new();
            for (idx, h) in target_note.headings.iter().enumerate() {
                let h_lower = h.text.to_lowercase();
                if !heading_prefix_lower.is_empty() && !h_lower.contains(&heading_prefix_lower) {
                    continue;
                }
                let rank = if h_lower.starts_with(&heading_prefix_lower) {
                    "0"
                } else {
                    "1"
                };
                items.push(LspCompletionItem {
                    label: h.text.clone(),
                    kind: COMPLETION_KIND_STRUCT,
                    detail: Some(format!(
                        "H{} in {} (line {})",
                        h.level, target_note.path, h.line
                    )),
                    documentation: None,
                    insert_text: Some(h.text.clone()),
                    filter_text: Some(h.text.clone()),
                    sort_text: Some(format!("{rank}_{idx:04}_{}", h_lower)),
                    text_edit: Some(LspTextEdit {
                        range: replace_range,
                        new_text: h.text.clone(),
                    }),
                });
            }
            items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then(a.label.cmp(&b.label)));
            return items;
        }

        // Subcase A3: Note & Alias completion (`[[prefix`)
        let query_lower = inner.trim().to_lowercase();
        let replace_range = byte_span_to_lsp_range(line, line_str, inner_start_byte, cursor_byte);

        // Count stem occurrences to prefer unambiguous path when stems collide
        let mut stem_counts: BTreeMap<String, usize> = BTreeMap::new();
        for note in self.index.notes.values() {
            *stem_counts.entry(note.name.to_lowercase()).or_insert(0) += 1;
        }

        let mut items: Vec<LspCompletionItem> = Vec::new();
        for note in self.index.notes.values() {
            let path_no_md = strip_md_extension(&note.path).to_string();
            let preferred_target = if stem_counts
                .get(&note.name.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                path_no_md.clone()
            } else {
                note.name.clone()
            };

            let name_lower = note.name.to_lowercase();
            let path_lower = path_no_md.to_lowercase();
            if query_lower.is_empty()
                || name_lower.contains(&query_lower)
                || path_lower.contains(&query_lower)
            {
                let rank = if name_lower.starts_with(&query_lower) {
                    "0"
                } else if path_lower.starts_with(&query_lower) {
                    "1"
                } else {
                    "2"
                };
                let excerpt = extract_note_excerpt(note, 2);
                items.push(LspCompletionItem {
                    label: preferred_target.clone(),
                    kind: COMPLETION_KIND_FILE,
                    detail: Some(note.path.clone()),
                    documentation: if excerpt.is_empty() {
                        None
                    } else {
                        Some(LspMarkupContent {
                            kind: "markdown".to_string(),
                            value: excerpt,
                        })
                    },
                    insert_text: Some(preferred_target.clone()),
                    filter_text: Some(format!("{} {}", note.name, path_no_md)),
                    sort_text: Some(format!("{rank}_0_{}", path_lower)),
                    text_edit: Some(LspTextEdit {
                        range: replace_range,
                        new_text: preferred_target.clone(),
                    }),
                });
            }

            // Aliases for this note
            for alias in &note.aliases {
                let alias_trimmed = alias.trim();
                if alias_trimmed.is_empty() {
                    continue;
                }
                let alias_lower = alias_trimmed.to_lowercase();
                if query_lower.is_empty() || alias_lower.contains(&query_lower) {
                    let rank = if alias_lower.starts_with(&query_lower) {
                        "0"
                    } else {
                        "2"
                    };
                    let insert = format!("{preferred_target}|{alias_trimmed}");
                    items.push(LspCompletionItem {
                        label: alias_trimmed.to_string(),
                        kind: COMPLETION_KIND_REFERENCE,
                        detail: Some(format!("Alias -> {}", note.path)),
                        documentation: None,
                        insert_text: Some(insert.clone()),
                        filter_text: Some(alias_trimmed.to_string()),
                        sort_text: Some(format!("{rank}_1_{}_{}", alias_lower, path_lower)),
                        text_edit: Some(LspTextEdit {
                            range: replace_range,
                            new_text: insert,
                        }),
                    });
                }
            }
        }

        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then(a.label.cmp(&b.label)));
        items
    }

    fn complete_tags(
        &self,
        line: u32,
        line_str: &str,
        hash_byte: usize,
        cursor_byte: usize,
    ) -> Vec<LspCompletionItem> {
        let prefix = line_str
            .get(hash_byte + 1..cursor_byte)
            .unwrap_or("")
            .to_lowercase();
        let replace_range = byte_span_to_lsp_range(line, line_str, hash_byte, cursor_byte);

        let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
        for note in self.index.notes.values() {
            for tag in &note.tags {
                let clean = tag.trim_start_matches('#').to_string();
                if !clean.is_empty() {
                    *tag_counts.entry(clean).or_insert(0) += 1;
                }
            }
        }
        if let Some(schema) = &self.schema {
            for tag in &schema.allowed_tags {
                let clean = tag.trim_start_matches('#').to_string();
                if !clean.is_empty() {
                    tag_counts.entry(clean).or_insert(0);
                }
            }
        }

        let mut items: Vec<LspCompletionItem> = Vec::new();
        for (tag, count) in tag_counts {
            let tag_lower = tag.to_lowercase();
            if !prefix.is_empty() && !tag_lower.contains(&prefix) {
                continue;
            }
            let rank = if tag_lower.starts_with(&prefix) {
                "0"
            } else {
                "1"
            };
            let with_hash = format!("#{tag}");
            items.push(LspCompletionItem {
                label: with_hash.clone(),
                kind: COMPLETION_KIND_KEYWORD,
                detail: Some(format!(
                    "Tag ({count} {})",
                    if count == 1 { "note" } else { "notes" }
                )),
                documentation: None,
                insert_text: Some(with_hash.clone()),
                filter_text: Some(with_hash.clone()),
                sort_text: Some(format!("{rank}_{tag_lower}")),
                text_edit: Some(LspTextEdit {
                    range: replace_range,
                    new_text: with_hash,
                }),
            });
        }
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then(a.label.cmp(&b.label)));
        items
    }

    fn complete_frontmatter_keys(
        &self,
        line: u32,
        line_str: &str,
        cursor_byte: usize,
    ) -> Vec<LspCompletionItem> {
        let prefix = line_str
            .get(..cursor_byte)
            .unwrap_or("")
            .trim_start()
            .to_lowercase();
        let replace_range = byte_span_to_lsp_range(line, line_str, 0, cursor_byte);

        let mut key_meta: BTreeMap<String, (usize, Option<String>)> = BTreeMap::new();
        for standard in [
            "aliases",
            "tags",
            "cssclasses",
            "title",
            "created",
            "updated",
            "publish",
            "draft",
        ] {
            key_meta
                .entry(standard.to_string())
                .or_insert((0, Some("Obsidian standard property".to_string())));
        }
        for note in self.index.notes.values() {
            for key in note.frontmatter.keys() {
                let entry = key_meta.entry(key.clone()).or_insert((0, None));
                entry.0 += 1;
            }
        }
        if let Some(schema) = &self.schema {
            for rule in &schema.rules {
                for req in &rule.required {
                    let entry = key_meta.entry(req.clone()).or_insert((0, None));
                    if entry.1.is_none() {
                        entry.1 = Some(format!("Schema required ({})", rule.name));
                    }
                }
                for (prop, pschema) in &rule.properties {
                    let entry = key_meta.entry(prop.clone()).or_insert((0, None));
                    entry.1 = Some(format!(
                        "Schema {} ({})",
                        pschema.prop_type.as_str(),
                        rule.name
                    ));
                }
            }
        }

        let mut items: Vec<LspCompletionItem> = Vec::new();
        for (key, (count, schema_desc)) in key_meta {
            let key_lower = key.to_lowercase();
            if !prefix.is_empty() && !key_lower.contains(&prefix) {
                continue;
            }
            let rank = if key_lower.starts_with(&prefix) {
                "0"
            } else {
                "1"
            };
            let detail = match schema_desc {
                Some(desc) if count > 0 => format!("{desc} · used in {count} notes"),
                Some(desc) => desc,
                None => format!(
                    "Frontmatter property ({count} {})",
                    if count == 1 { "note" } else { "notes" }
                ),
            };
            let insert = format!("{key}: ");
            items.push(LspCompletionItem {
                label: key.clone(),
                kind: COMPLETION_KIND_PROPERTY,
                detail: Some(detail),
                documentation: None,
                insert_text: Some(insert.clone()),
                filter_text: Some(key.clone()),
                sort_text: Some(format!("{rank}_{key_lower}")),
                text_edit: Some(LspTextEdit {
                    range: replace_range,
                    new_text: insert,
                }),
            });
        }
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text).then(a.label.cmp(&b.label)));
        items
    }

    // -----------------------------------------------------------------------
    // 2. Go-to-Definition (`[[Note]]`, `[[Note#Heading]]`, `[[Note#^block]]`, aliases)
    // -----------------------------------------------------------------------

    /// Resolve the definition location for the link under `pos` in `rel_path`.
    pub fn goto_definition(&self, rel_path: &str, pos: LspPosition) -> Option<LspLocation> {
        let norm = normalize_vault_path(rel_path);
        let text = self.files.get(&norm)?;
        let link = find_link_at_position(text, pos)?;
        let resolved_path = if link.target.trim().is_empty() {
            norm.clone()
        } else {
            self.resolver().resolve(&norm, &link.target)?
        };
        let target_uri = self.uri_for_path(&resolved_path);
        let target_note = self.index.notes.get(&resolved_path);

        let range = if let Some(bid) = &link.block_id {
            find_block_id_range(target_note?, bid)?
        } else if let Some(heading) = &link.heading {
            find_heading_range(target_note?, heading)?
        } else {
            LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 0,
                    character: 0,
                },
            }
        };

        Some(LspLocation {
            uri: target_uri,
            range,
        })
    }

    // -----------------------------------------------------------------------
    // 3. Hover Card (Title, tags, frontmatter summary, excerpt, backlink count)
    // -----------------------------------------------------------------------

    /// Compute a rich Markdown hover card for the wikilink or tag under `pos` in `rel_path`.
    pub fn hover(&self, rel_path: &str, pos: LspPosition) -> Option<LspHover> {
        let norm = normalize_vault_path(rel_path);
        let text = self.files.get(&norm)?;
        let spans = line_byte_spans(text);
        let &(line_start, line_end, _) = spans.get(pos.line as usize)?;
        let line_str = text.get(line_start..line_end)?;

        if let Some(link) = find_link_at_position(text, pos) {
            let resolved_path = if link.target.trim().is_empty() {
                norm.clone()
            } else {
                self.resolver().resolve(&norm, &link.target)?
            };
            let target_note = self.index.notes.get(&resolved_path)?;
            let range = byte_span_to_lsp_range(pos.line, line_str, link.start_byte, link.end_byte);
            let card = self.build_note_hover_markdown(
                target_note,
                link.heading.as_deref(),
                link.block_id.as_deref(),
            );
            return Some(LspHover {
                contents: LspMarkupContent {
                    kind: "markdown".to_string(),
                    value: card,
                },
                range: Some(range),
            });
        }

        // Tag hover fallback
        let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);
        if let Some((tag_start, tag_end, tag_name)) = find_tag_at_byte(line_str, cursor_byte) {
            let mut matching_notes: Vec<&str> = Vec::new();
            for note in self.index.notes.values() {
                if note
                    .tags
                    .iter()
                    .any(|t| t.trim_start_matches('#').eq_ignore_ascii_case(&tag_name))
                {
                    matching_notes.push(note.path.as_str());
                }
            }
            let mut md = format!(
                "**Tag `#{tag_name}`**\n\nUsed in **{}** note(s)",
                matching_notes.len()
            );
            if !matching_notes.is_empty() {
                md.push_str(":\n");
                for p in matching_notes.iter().take(8) {
                    md.push_str(&format!("- `{p}`\n"));
                }
            }
            let range = byte_span_to_lsp_range(pos.line, line_str, tag_start, tag_end);
            return Some(LspHover {
                contents: LspMarkupContent {
                    kind: "markdown".to_string(),
                    value: md,
                },
                range: Some(range),
            });
        }

        None
    }

    fn build_note_hover_markdown(
        &self,
        note: &Note,
        heading: Option<&str>,
        block_id: Option<&str>,
    ) -> String {
        let title = note_display_title(note);
        let backlink_count = self
            .index
            .graph
            .backlinks
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let outgoing_count = self
            .index
            .graph
            .outgoing_links
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);

        let mut md = String::new();
        md.push_str(&format!("### {title}\n"));
        md.push_str(&format!(
            "*Path:* `{}` · **Backlinks:** {backlink_count} · **Outgoing:** {outgoing_count}\n",
            note.path
        ));

        if !note.tags.is_empty() {
            let tags_line: Vec<String> = note
                .tags
                .iter()
                .map(|t| format!("`#{}`", t.trim_start_matches('#')))
                .collect();
            md.push_str(&format!("\n**Tags:** {}\n", tags_line.join(" ")));
        }

        if !note.frontmatter.is_empty() {
            md.push_str("\n**Frontmatter:**\n");
            for (k, v) in note.frontmatter.iter().take(8) {
                md.push_str(&format!("- `{k}`: {}\n", v.display_string()));
            }
        }

        let excerpt = if let Some(bid) = block_id {
            extract_block_excerpt(note, bid).unwrap_or_else(|| extract_note_excerpt(note, 5))
        } else if let Some(h) = heading {
            extract_heading_excerpt(note, h, 5).unwrap_or_else(|| extract_note_excerpt(note, 5))
        } else {
            extract_note_excerpt(note, 5)
        };

        if !excerpt.is_empty() {
            md.push_str("\n---\n");
            md.push_str(&excerpt);
        }

        md
    }

    // -----------------------------------------------------------------------
    // 4. Find References (All incoming wikilinks across the vault)
    // -----------------------------------------------------------------------

    /// Return every incoming link location across the vault referencing the note/heading/block at `pos`.
    pub fn find_references(
        &self,
        rel_path: &str,
        pos: LspPosition,
        include_declaration: bool,
    ) -> Vec<LspLocation> {
        let norm = normalize_vault_path(rel_path);
        let Some(text) = self.files.get(&norm) else {
            return Vec::new();
        };
        let resolver = self.resolver();

        // Determine target (note_path, optional heading filter, optional block_id filter)
        let (target_path, heading_filter, block_filter) =
            if let Some(link) = find_link_at_position(text, pos) {
                let resolved = if link.target.trim().is_empty() {
                    norm.clone()
                } else {
                    match resolver.resolve(&norm, &link.target) {
                        Some(p) => p,
                        None => return Vec::new(),
                    }
                };
                (resolved, link.heading, link.block_id)
            } else if let Some(bid) = find_block_id_def_at_position(text, pos) {
                (norm.clone(), None, Some(bid))
            } else {
                (norm.clone(), None, None)
            };

        let mut locations: Vec<LspLocation> = Vec::new();

        if include_declaration {
            if let Some(target_note) = self.index.notes.get(&target_path) {
                let decl_range = if let Some(bid) = &block_filter {
                    find_block_id_range(target_note, bid)
                } else if let Some(h) = &heading_filter {
                    find_heading_range(target_note, h)
                } else {
                    Some(LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 0,
                            character: 0,
                        },
                    })
                };
                if let Some(range) = decl_range {
                    locations.push(LspLocation {
                        uri: self.uri_for_path(&target_path),
                        range,
                    });
                }
            }
        }

        for (note_path, note_text) in &self.files {
            if !note_path.to_lowercase().ends_with(".md") {
                continue;
            }
            let spans = line_byte_spans(note_text);
            let links = scan_document_links(note_text);
            let note_uri = self.uri_for_path(note_path);
            for link in links {
                let resolved = if link.target.trim().is_empty() {
                    note_path.clone()
                } else {
                    match resolver.resolve(note_path, &link.target) {
                        Some(p) => p,
                        None => continue,
                    }
                };
                if resolved != target_path {
                    continue;
                }
                if let Some(want_b) = &block_filter {
                    if link.block_id.as_deref() != Some(want_b.as_str()) {
                        continue;
                    }
                }
                if let Some(want_h) = &heading_filter {
                    let want_slug = heading_slug(want_h);
                    let matched = link.heading.as_deref().is_some_and(|h| {
                        h.eq_ignore_ascii_case(want_h) || heading_slug(h) == want_slug
                    });
                    if !matched {
                        continue;
                    }
                }
                if let Some(&(ls, le, _)) = spans.get(link.line) {
                    let line_str = note_text.get(ls..le).unwrap_or("");
                    let range = byte_span_to_lsp_range(
                        link.line as u32,
                        line_str,
                        link.start_byte,
                        link.end_byte,
                    );
                    locations.push(LspLocation {
                        uri: note_uri.clone(),
                        range,
                    });
                }
            }
        }

        locations.sort();
        locations.dedup();
        locations
    }

    // -----------------------------------------------------------------------
    // 5. Atomic WorkspaceEdit Rename (Note filename OR Heading + all references)
    // -----------------------------------------------------------------------

    /// Return the editable range and placeholder string for `textDocument/prepareRename`.
    pub fn prepare_rename(&self, rel_path: &str, pos: LspPosition) -> Option<Value> {
        let norm = normalize_vault_path(rel_path);
        let text = self.files.get(&norm)?;
        let spans = line_byte_spans(text);
        let &(ls, le, _) = spans.get(pos.line as usize)?;
        let line_str = text.get(ls..le)?;
        let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);

        if let Some(link) = find_link_at_position(text, pos) {
            if let (Some(hs), Some(he), Some(heading)) = (
                link.heading_start_byte,
                link.heading_end_byte,
                link.heading.as_ref(),
            ) {
                if cursor_byte >= hs && cursor_byte <= he {
                    let range = byte_span_to_lsp_range(pos.line, line_str, hs, he);
                    return Some(json!({ "range": range, "placeholder": heading }));
                }
            }
            let range = byte_span_to_lsp_range(
                pos.line,
                line_str,
                link.target_start_byte,
                link.target_end_byte,
            );
            return Some(json!({ "range": range, "placeholder": link.target }));
        }

        if let Some((hs, he, heading_text)) = parse_heading_line_span(line_str) {
            let range = byte_span_to_lsp_range(pos.line, line_str, hs, he);
            return Some(json!({ "range": range, "placeholder": heading_text }));
        }

        // Default: renaming the current note
        let stem = self.index.notes.get(&norm).map(|n| n.name.clone())?;
        let range = LspRange {
            start: LspPosition {
                line: pos.line,
                character: 0,
            },
            end: LspPosition {
                line: pos.line,
                character: byte_offset_to_utf16_col(line_str, line_str.len()),
            },
        };
        Some(json!({ "range": range, "placeholder": stem }))
    }

    /// Compute an atomic LSP 3.17 `WorkspaceEdit` renaming a heading or note across the vault.
    pub fn rename(
        &self,
        rel_path: &str,
        pos: LspPosition,
        new_name: &str,
    ) -> Result<Option<Value>, VaultError> {
        let new_name_trimmed = new_name.trim();
        if new_name_trimmed.is_empty() {
            return Err(VaultError::Lsp("newName must not be empty".to_string()));
        }
        let norm = normalize_vault_path(rel_path);
        let Some(text) = self.files.get(&norm) else {
            return Ok(None);
        };
        let spans = line_byte_spans(text);
        let Some(&(ls, le, _)) = spans.get(pos.line as usize) else {
            return Ok(None);
        };
        let line_str = text.get(ls..le).unwrap_or("");
        let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);

        // Case A: Cursor is on the `#Heading` fragment of a wikilink
        if let Some(link) = find_link_at_position(text, pos) {
            if let (Some(hs), Some(he), Some(old_heading)) = (
                link.heading_start_byte,
                link.heading_end_byte,
                link.heading.as_ref(),
            ) {
                if cursor_byte >= hs && cursor_byte <= he {
                    let target_path = if link.target.trim().is_empty() {
                        norm.clone()
                    } else {
                        match self.resolver().resolve(&norm, &link.target) {
                            Some(p) => p,
                            None => return Ok(None),
                        }
                    };
                    return self.build_heading_rename_edit(
                        &target_path,
                        old_heading,
                        new_name_trimmed,
                    );
                }
            }
            // Cursor is on the note target of a wikilink -> rename that target note
            let target_path = if link.target.trim().is_empty() {
                norm.clone()
            } else {
                match self.resolver().resolve(&norm, &link.target) {
                    Some(p) => p,
                    None => return Ok(None),
                }
            };
            return self.build_note_rename_edit(&target_path, new_name_trimmed);
        }

        // Case B: Cursor is on a Markdown heading line inside the current note
        if let Some((_, _, old_heading)) = parse_heading_line_span(line_str) {
            return self.build_heading_rename_edit(&norm, old_heading, new_name_trimmed);
        }

        // Case C: Rename the current note file and all incoming references
        self.build_note_rename_edit(&norm, new_name_trimmed)
    }

    fn build_heading_rename_edit(
        &self,
        target_path: &str,
        old_heading: &str,
        new_heading: &str,
    ) -> Result<Option<Value>, VaultError> {
        let Some(target_text) = self.files.get(target_path) else {
            return Ok(None);
        };
        let old_slug = heading_slug(old_heading);
        let mut edits_by_uri: BTreeMap<String, Vec<LspTextEdit>> = BTreeMap::new();

        // 1. Update the heading definition line(s) in `target_path`
        let target_spans = line_byte_spans(target_text);
        let target_uri = self.uri_for_path(target_path);
        let mut in_fence = false;
        let mut fence_char = '\0';
        for (line_idx, &(ls, le, _)) in target_spans.iter().enumerate() {
            let line_str = target_text.get(ls..le).unwrap_or("");
            if update_fence_state(line_str, &mut in_fence, &mut fence_char) {
                continue;
            }
            if in_fence {
                continue;
            }
            if let Some((hs, he, htext)) = parse_heading_line_span(line_str) {
                if htext.eq_ignore_ascii_case(old_heading) || heading_slug(htext) == old_slug {
                    let range = byte_span_to_lsp_range(line_idx as u32, line_str, hs, he);
                    edits_by_uri
                        .entry(target_uri.clone())
                        .or_default()
                        .push(LspTextEdit {
                            range,
                            new_text: new_heading.to_string(),
                        });
                }
            }
        }

        // 2. Update every link across the vault targeting `target_path#old_heading`
        let resolver = self.resolver();
        for (note_path, note_text) in &self.files {
            if !note_path.to_lowercase().ends_with(".md") {
                continue;
            }
            let spans = line_byte_spans(note_text);
            let links = scan_document_links(note_text);
            let uri = self.uri_for_path(note_path);
            for link in links {
                let resolved = if link.target.trim().is_empty() {
                    note_path.clone()
                } else {
                    match resolver.resolve(note_path, &link.target) {
                        Some(p) => p,
                        None => continue,
                    }
                };
                if resolved != target_path {
                    continue;
                }
                if let (Some(hs), Some(he), Some(h)) = (
                    link.heading_start_byte,
                    link.heading_end_byte,
                    link.heading.as_ref(),
                ) {
                    if h.eq_ignore_ascii_case(old_heading) || heading_slug(h) == old_slug {
                        if let Some(&(ls, le, _)) = spans.get(link.line) {
                            let line_str = note_text.get(ls..le).unwrap_or("");
                            let replacement = if link.kind == LinkKind::Markdown {
                                percent_encode_md_fragment(new_heading)
                            } else {
                                new_heading.to_string()
                            };
                            let range = byte_span_to_lsp_range(link.line as u32, line_str, hs, he);
                            edits_by_uri
                                .entry(uri.clone())
                                .or_default()
                                .push(LspTextEdit {
                                    range,
                                    new_text: replacement,
                                });
                        }
                    }
                }
            }
        }

        if edits_by_uri.is_empty() {
            return Ok(None);
        }

        let mut document_changes: Vec<Value> = Vec::new();
        for (uri, edits) in &edits_by_uri {
            document_changes.push(json!({
                "textDocument": { "uri": uri, "version": Value::Null },
                "edits": edits
            }));
        }

        Ok(Some(json!({
            "changes": edits_by_uri,
            "documentChanges": document_changes
        })))
    }

    fn build_note_rename_edit(
        &self,
        old_path: &str,
        new_name: &str,
    ) -> Result<Option<Value>, VaultError> {
        if !self.files.contains_key(old_path) {
            return Ok(None);
        }

        // Compute target vault-relative path preserving parent folder if `new_name` has no `/`
        let raw_new_path = if new_name.contains('/') || new_name.contains('\\') {
            if new_name.to_lowercase().ends_with(".md") {
                new_name.to_string()
            } else {
                format!("{new_name}.md")
            }
        } else {
            let clean_stem = strip_md_extension(new_name);
            match old_path.rsplit_once('/') {
                Some((folder, _)) => format!("{folder}/{clean_stem}.md"),
                None => format!("{clean_stem}.md"),
            }
        };

        let new_path = validate_safe_vault_rel_path(&raw_new_path)?;
        if new_path == old_path {
            return Ok(None);
        }
        if self.files.contains_key(&new_path) {
            return Err(VaultError::Lsp(format!(
                "cannot rename '{old_path}' to existing note '{new_path}'"
            )));
        }

        let new_stem = path_stem(&new_path);
        let new_stem_lower = new_stem.to_lowercase();
        let new_stem_is_unique = !self.files.keys().any(|p| {
            p != old_path
                && p.to_lowercase().ends_with(".md")
                && path_stem(p).to_lowercase() == new_stem_lower
        });
        let new_wiki_target = if new_stem_is_unique {
            new_stem.to_string()
        } else {
            strip_md_extension(&new_path).to_string()
        };

        let resolver = self.resolver();
        let old_note = self.index.notes.get(old_path);
        let old_aliases_lower: BTreeSet<String> = old_note
            .map(|n| n.aliases.iter().map(|a| a.trim().to_lowercase()).collect())
            .unwrap_or_default();

        let mut edits_by_uri: BTreeMap<String, Vec<LspTextEdit>> = BTreeMap::new();

        for (note_path, note_text) in &self.files {
            if !note_path.to_lowercase().ends_with(".md") {
                continue;
            }
            let spans = line_byte_spans(note_text);
            let links = scan_document_links(note_text);
            let uri = self.uri_for_path(note_path);
            let effective_source_dir = if note_path == old_path {
                new_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
            } else {
                note_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
            };

            for link in links {
                if link.target.trim().is_empty() {
                    continue;
                }
                let Some(resolved) = resolver.resolve(note_path, &link.target) else {
                    continue;
                };
                if resolved != old_path {
                    continue;
                }
                let Some(&(ls, le, _)) = spans.get(link.line) else {
                    continue;
                };
                let line_str = note_text.get(ls..le).unwrap_or("");

                match link.kind {
                    LinkKind::Wikilink => {
                        let used_alias_as_target =
                            old_aliases_lower.contains(&link.target.trim().to_lowercase());
                        let range = byte_span_to_lsp_range(
                            link.line as u32,
                            line_str,
                            link.target_start_byte,
                            link.target_end_byte,
                        );
                        // If the link was `[[My Alias]]` (resolving via alias with no explicit `|alias`),
                        // preserve the display text by rewriting to `NewTarget|My Alias` (or if explicit
                        // `|alias` already exists, rewrite only the target portion).
                        let new_text = if used_alias_as_target
                            && link.alias.is_none()
                            && link.heading.is_none()
                            && link.block_id.is_none()
                        {
                            format!("{new_wiki_target}|{}", link.target.trim())
                        } else if link.target.contains('/') {
                            strip_md_extension(&new_path).to_string()
                        } else {
                            new_wiki_target.clone()
                        };
                        edits_by_uri
                            .entry(uri.clone())
                            .or_default()
                            .push(LspTextEdit { range, new_text });
                    }
                    LinkKind::Markdown => {
                        let rel_target = compute_relative_md_path(effective_source_dir, &new_path);
                        let encoded = percent_encode_md_path(&rel_target);
                        let range = byte_span_to_lsp_range(
                            link.line as u32,
                            line_str,
                            link.target_start_byte,
                            link.target_end_byte,
                        );
                        edits_by_uri
                            .entry(uri.clone())
                            .or_default()
                            .push(LspTextEdit {
                                range,
                                new_text: encoded,
                            });
                    }
                }
            }
        }

        let old_uri = self.uri_for_path(old_path);
        let new_uri = self.uri_for_path(&new_path);

        let mut document_changes: Vec<Value> = Vec::new();
        // Emit text edits BEFORE the RenameFile op so edits on `old_uri` apply cleanly
        for (uri, edits) in &edits_by_uri {
            document_changes.push(json!({
                "textDocument": { "uri": uri, "version": Value::Null },
                "edits": edits
            }));
        }
        document_changes.push(json!({
            "kind": "rename",
            "oldUri": old_uri,
            "newUri": new_uri
        }));

        Ok(Some(json!({
            "changes": edits_by_uri,
            "documentChanges": document_changes
        })))
    }

    // -----------------------------------------------------------------------
    // 6. Document Symbols (Headings & Block IDs)
    // -----------------------------------------------------------------------

    fn document_symbols(&self, rel_path: &str) -> Vec<Value> {
        let norm = normalize_vault_path(rel_path);
        let Some(note) = self.index.notes.get(&norm) else {
            return Vec::new();
        };
        let spans = line_byte_spans(&note.content);
        let mut symbols = Vec::new();
        for h in &note.headings {
            let line0 = h.line.saturating_sub(1);
            let end_char = spans
                .get(line0)
                .and_then(|&(ls, le, _)| note.content.get(ls..le))
                .map(|s| byte_offset_to_utf16_col(s, s.len()))
                .unwrap_or(0);
            let range = LspRange {
                start: LspPosition {
                    line: line0 as u32,
                    character: 0,
                },
                end: LspPosition {
                    line: line0 as u32,
                    character: end_char,
                },
            };
            symbols.push(json!({
                "name": h.text,
                "detail": format!("H{}", h.level),
                "kind": 15,
                "range": range,
                "selectionRange": range
            }));
        }
        symbols
    }

    // -----------------------------------------------------------------------
    // 7. Live Diagnostics (broken links, ambiguous links, dup block IDs, schema)
    // -----------------------------------------------------------------------

    /// Compute all live diagnostics for a single note `rel_path`.
    pub fn compute_diagnostics(&self, rel_path: &str) -> Vec<LspDiagnostic> {
        let norm = normalize_vault_path(rel_path);
        let Some(text) = self.files.get(&norm) else {
            return Vec::new();
        };
        let spans = line_byte_spans(text);
        let mut diags: Vec<LspDiagnostic> = Vec::new();

        // 1. Invalid YAML frontmatter syntax check (unclosed fence or tab indentation)
        if let Some(first_line) = spans
            .first()
            .and_then(|&(ls, le, _)| text.get(ls..le))
            .map(|s| s.strip_prefix('\u{feff}').unwrap_or(s).trim_end())
        {
            if first_line == "---" {
                let mut closed_at: Option<usize> = None;
                for (idx, &(ls, le, _)) in spans.iter().enumerate().skip(1) {
                    let trimmed = text.get(ls..le).unwrap_or("").trim_end();
                    if trimmed == "---" || trimmed == "..." {
                        closed_at = Some(idx);
                        break;
                    }
                }
                if closed_at.is_none() {
                    let end_char = spans
                        .first()
                        .and_then(|&(ls, le, _)| text.get(ls..le))
                        .map(|s| byte_offset_to_utf16_col(s, s.len()))
                        .unwrap_or(0);
                    diags.push(LspDiagnostic {
                        range: LspRange {
                            start: LspPosition {
                                line: 0,
                                character: 0,
                            },
                            end: LspPosition {
                                line: 0,
                                character: end_char,
                            },
                        },
                        severity: DIAGNOSTIC_SEVERITY_ERROR,
                        code: "invalid-yaml".to_string(),
                        source: "obsidian-rs".to_string(),
                        message: "Unclosed YAML frontmatter fence (missing closing '---')"
                            .to_string(),
                    });
                }
            }
        }

        // Build ambiguity lookup tables (duplicate stems & duplicate aliases)
        let mut stem_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut alias_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for note in self.index.notes.values() {
            stem_map
                .entry(note.name.to_lowercase())
                .or_default()
                .push(note.path.clone());
            for alias in &note.aliases {
                let a = alias.trim().to_lowercase();
                if !a.is_empty() {
                    alias_map.entry(a).or_default().push(note.path.clone());
                }
            }
        }

        // 2. Broken wikilinks/embeds & ambiguous shortest-path links
        let resolver = self.resolver();
        let links = scan_document_links(text);
        for link in links {
            let Some(&(ls, le, _)) = spans.get(link.line) else {
                continue;
            };
            let line_str = text.get(ls..le).unwrap_or("");
            let range =
                byte_span_to_lsp_range(link.line as u32, line_str, link.start_byte, link.end_byte);

            let resolved = if link.target.trim().is_empty() {
                Some(norm.clone())
            } else {
                resolver.resolve(&norm, &link.target)
            };

            let Some(target_path) = resolved else {
                diags.push(LspDiagnostic {
                    range,
                    severity: DIAGNOSTIC_SEVERITY_ERROR,
                    code: "broken-link".to_string(),
                    source: "obsidian-rs".to_string(),
                    message: format!("Unresolved link target: '{}'", link.target),
                });
                continue;
            };

            // Verify target heading / block_id if present
            if let Some(target_note) = self.index.notes.get(&target_path) {
                if let Some(bid) = &link.block_id {
                    if !target_note.block_ids.iter().any(|b| b.id == *bid) {
                        diags.push(LspDiagnostic {
                            range,
                            severity: DIAGNOSTIC_SEVERITY_ERROR,
                            code: "broken-block-link".to_string(),
                            source: "obsidian-rs".to_string(),
                            message: format!("Block ID '^{bid}' not found in '{target_path}'"),
                        });
                    }
                } else if let Some(h) = &link.heading {
                    let h_slug = heading_slug(h);
                    let exists = target_note.headings.iter().any(|th| {
                        th.text.eq_ignore_ascii_case(h) || heading_slug(&th.text) == h_slug
                    });
                    if !exists {
                        diags.push(LspDiagnostic {
                            range,
                            severity: DIAGNOSTIC_SEVERITY_ERROR,
                            code: "broken-heading-link".to_string(),
                            source: "obsidian-rs".to_string(),
                            message: format!("Heading '#{h}' not found in '{target_path}'"),
                        });
                    }
                }
            }

            // Ambiguity check for bare wikilink stems / aliases
            if link.kind == LinkKind::Wikilink && !link.target.trim().is_empty() {
                let target_clean = link.target.trim();
                let target_lower = strip_md_extension(&target_clean.to_lowercase()).to_string();
                if !target_clean.contains('/') && !target_clean.contains('\\') {
                    if let Some(cands) = stem_map.get(&target_lower) {
                        if cands.len() > 1 {
                            diags.push(LspDiagnostic {
                                range,
                                severity: DIAGNOSTIC_SEVERITY_WARNING,
                                code: "ambiguous-link".to_string(),
                                source: "obsidian-rs".to_string(),
                                message: format!(
                                    "Ambiguous shortest-path link '{}' matches multiple notes: {}",
                                    target_clean,
                                    cands.join(", ")
                                ),
                            });
                        }
                    } else if let Some(cands) = alias_map.get(&target_lower) {
                        if cands.len() > 1 {
                            diags.push(LspDiagnostic {
                                range,
                                severity: DIAGNOSTIC_SEVERITY_WARNING,
                                code: "ambiguous-link".to_string(),
                                source: "obsidian-rs".to_string(),
                                message: format!(
                                    "Ambiguous alias link '{}' matches multiple notes: {}",
                                    target_clean,
                                    cands.join(", ")
                                ),
                            });
                        }
                    }
                }
            }
        }

        // 3. Duplicate block IDs in this note
        if let Some(note) = self.index.notes.get(&norm) {
            let mut seen_blocks: BTreeMap<String, usize> = BTreeMap::new();
            for bid in &note.block_ids {
                if let Some(&first_line) = seen_blocks.get(&bid.id) {
                    let line0 = bid.line.saturating_sub(1);
                    let range = if let Some(&(ls, le, _)) = spans.get(line0) {
                        let line_str = text.get(ls..le).unwrap_or("");
                        let needle = format!("^{}", bid.id);
                        if let Some(idx) = line_str.rfind(&needle) {
                            byte_span_to_lsp_range(line0 as u32, line_str, idx, idx + needle.len())
                        } else {
                            byte_span_to_lsp_range(line0 as u32, line_str, 0, line_str.len())
                        }
                    } else {
                        LspRange {
                            start: LspPosition {
                                line: line0 as u32,
                                character: 0,
                            },
                            end: LspPosition {
                                line: line0 as u32,
                                character: 0,
                            },
                        }
                    };
                    diags.push(LspDiagnostic {
                        range,
                        severity: DIAGNOSTIC_SEVERITY_ERROR,
                        code: "duplicate-block-id".to_string(),
                        source: "obsidian-rs".to_string(),
                        message: format!(
                            "Duplicate block ID '^{}' (first defined on line {first_line})",
                            bid.id
                        ),
                    });
                } else {
                    seen_blocks.insert(bid.id.clone(), bid.line);
                }
            }
        }

        // 4. Frontmatter schema lint violations
        if let Some(schema) = &self.schema {
            if let Ok(report) = lint_index(&self.index, schema) {
                for violation in report.violations {
                    if violation.path != norm {
                        continue;
                    }
                    let line0 =
                        find_frontmatter_property_line(text, violation.property.as_deref(), None);
                    let end_char = spans
                        .get(line0)
                        .and_then(|&(ls, le, _)| text.get(ls..le))
                        .map(|s| byte_offset_to_utf16_col(s, s.len()))
                        .unwrap_or(0);
                    let severity = match violation.severity {
                        LintSeverity::Error => DIAGNOSTIC_SEVERITY_ERROR,
                        LintSeverity::Warning => DIAGNOSTIC_SEVERITY_WARNING,
                    };
                    diags.push(LspDiagnostic {
                        range: LspRange {
                            start: LspPosition {
                                line: line0 as u32,
                                character: 0,
                            },
                            end: LspPosition {
                                line: line0 as u32,
                                character: end_char,
                            },
                        },
                        severity,
                        code: format!("schema-violation:{}", violation.code),
                        source: "obsidian-rs".to_string(),
                        message: violation.message,
                    });
                }
            }
        }

        diags.sort_by(|a, b| {
            a.range
                .cmp(&b.range)
                .then(a.code.cmp(&b.code))
                .then(a.message.cmp(&b.message))
        });
        diags
    }

    fn publish_diagnostics_notification(&self, rel_path: &str, uri: &str) -> Value {
        let diagnostics = self.compute_diagnostics(rel_path);
        let version = self.open_docs.get(rel_path).map(|d| d.version);
        let mut params = json!({
            "uri": uri,
            "diagnostics": diagnostics
        });
        if let (Some(v), Some(obj)) = (version, params.as_object_mut()) {
            obj.insert("version".to_string(), json!(v));
        }
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": params
        })
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 + Content-Length Framing (LSP 3.17 Base Protocol)
// ---------------------------------------------------------------------------

/// Encode a JSON-RPC message into an LSP `Content-Length` framed byte vector.
pub fn encode_lsp_frame(message: &Value) -> Result<Vec<u8>, VaultError> {
    let body = serde_json::to_vec(message)
        .map_err(|e| VaultError::Lsp(format!("failed to serialize JSON-RPC message: {e}")))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Write a single `Content-Length` framed JSON-RPC message to `writer` and flush.
pub fn write_lsp_frame<W: Write>(writer: &mut W, message: &Value) -> Result<(), VaultError> {
    let frame = encode_lsp_frame(message)?;
    writer
        .write_all(&frame)
        .map_err(|e| VaultError::Lsp(format!("LSP write error: {e}")))?;
    writer
        .flush()
        .map_err(|e| VaultError::Lsp(format!("LSP flush error: {e}")))?;
    Ok(())
}

/// Read a single `Content-Length` framed JSON-RPC body from `reader`.
/// Returns `Ok(None)` cleanly on EOF before any header bytes are read.
pub fn read_lsp_frame<R: BufRead>(
    reader: &mut R,
    max_message_bytes: usize,
) -> Result<Option<Vec<u8>>, VaultError> {
    let mut content_length: Option<usize> = None;
    let mut saw_any_header = false;
    let mut line_buf = String::new();

    loop {
        line_buf.clear();
        let n = reader
            .read_line(&mut line_buf)
            .map_err(|e| VaultError::Lsp(format!("LSP header read error: {e}")))?;
        if n == 0 {
            if saw_any_header {
                return Err(VaultError::Lsp(
                    "unexpected EOF while reading LSP message headers".to_string(),
                ));
            }
            return Ok(None);
        }
        let trimmed = line_buf.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if saw_any_header {
                break;
            }
            continue;
        }
        saw_any_header = true;
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                let parsed = value.trim().parse::<usize>().map_err(|e| {
                    VaultError::Lsp(format!("invalid Content-Length header '{value}': {e}"))
                })?;
                if parsed > max_message_bytes {
                    return Err(VaultError::Lsp(format!(
                        "LSP Content-Length {parsed} exceeds limit {max_message_bytes}"
                    )));
                }
                content_length = Some(parsed);
            }
        }
    }

    let len = content_length
        .ok_or_else(|| VaultError::Lsp("missing Content-Length header in LSP frame".to_string()))?;
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .map_err(|e| VaultError::Lsp(format!("truncated LSP body (expected {len} bytes): {e}")))?;
    Ok(Some(body))
}

/// Decode all `Content-Length` framed JSON-RPC messages from an in-memory byte buffer.
pub fn decode_lsp_frames(bytes: &[u8]) -> Result<Vec<Value>, VaultError> {
    let mut cursor = std::io::Cursor::new(bytes);
    let mut messages = Vec::new();
    while let Some(body) = read_lsp_frame(&mut cursor, DEFAULT_MAX_LSP_MESSAGE_BYTES)? {
        let val: Value = serde_json::from_slice(&body)
            .map_err(|e| VaultError::Lsp(format!("invalid JSON in LSP frame: {e}")))?;
        messages.push(val);
    }
    Ok(messages)
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

// ---------------------------------------------------------------------------
// UTF-16 Position & Incremental Text Edit Utilities
// ---------------------------------------------------------------------------

/// Compute `(line_start_byte, line_end_byte_no_eol, next_line_start_byte)` for every line in `text`.
fn line_byte_spans(text: &str) -> Vec<(usize, usize, usize)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            spans.push((start, end, i + 1));
            start = i + 1;
        }
        i += 1;
    }
    // Always include final line (even if empty after trailing '\n'); only `\r\n` is stripped above.
    spans.push((start, bytes.len(), bytes.len()));
    spans
}

/// Convert a UTF-16 code-unit column on `line` into a valid UTF-8 byte offset within `line`.
/// Clamps safely to valid UTF-8 character boundaries and line length without ever panicking.
pub fn utf16_col_to_byte_offset(line: &str, utf16_col: u32) -> usize {
    let mut utf16_acc: u32 = 0;
    for (byte_idx, ch) in line.char_indices() {
        if utf16_acc >= utf16_col {
            return byte_idx;
        }
        let ch_u16 = ch.len_utf16() as u32;
        if utf16_acc.saturating_add(ch_u16) > utf16_col {
            // Position falls inside a surrogate pair; clamp to character start boundary.
            return byte_idx;
        }
        utf16_acc = utf16_acc.saturating_add(ch_u16);
    }
    line.len()
}

/// Convert a UTF-8 byte offset within `line` into a UTF-16 code-unit column.
pub fn byte_offset_to_utf16_col(line: &str, byte_offset: usize) -> u32 {
    let clamped = byte_offset.min(line.len());
    let mut utf16_acc: u32 = 0;
    for (byte_idx, ch) in line.char_indices() {
        if byte_idx >= clamped {
            break;
        }
        utf16_acc = utf16_acc.saturating_add(ch.len_utf16() as u32);
    }
    utf16_acc
}

/// Convert a 0-based UTF-16 `LspPosition` into a UTF-8 byte offset inside `text`.
pub fn position_to_byte_offset(text: &str, pos: LspPosition) -> usize {
    let spans = line_byte_spans(text);
    let line_idx = pos.line as usize;
    let Some(&(ls, le, _)) = spans.get(line_idx) else {
        return text.len();
    };
    let line_str = text.get(ls..le).unwrap_or("");
    ls + utf16_col_to_byte_offset(line_str, pos.character)
}

/// Convert a UTF-8 byte offset inside `text` into a 0-based UTF-16 `LspPosition`.
pub fn byte_offset_to_position(text: &str, byte_offset: usize) -> LspPosition {
    let target = byte_offset.min(text.len());
    let spans = line_byte_spans(text);
    for (line_idx, &(ls, le, next_start)) in spans.iter().enumerate() {
        if target < next_start || line_idx + 1 == spans.len() {
            let line_str = text.get(ls..le).unwrap_or("");
            let rel = target.saturating_sub(ls).min(line_str.len());
            return LspPosition {
                line: line_idx as u32,
                character: byte_offset_to_utf16_col(line_str, rel),
            };
        }
    }
    LspPosition {
        line: 0,
        character: 0,
    }
}

/// Apply an LSP incremental (`Some(range)`) or full (`None`) text change safely.
pub fn apply_text_change(text: &str, range: Option<LspRange>, new_text: &str) -> String {
    let Some(r) = range else {
        return new_text.to_string();
    };
    let a = position_to_byte_offset(text, r.start);
    let b = position_to_byte_offset(text, r.end);
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let prefix = text.get(..start).unwrap_or("");
    let suffix = text.get(end..).unwrap_or("");
    let mut out = String::with_capacity(prefix.len() + new_text.len() + suffix.len());
    out.push_str(prefix);
    out.push_str(new_text);
    out.push_str(suffix);
    out
}

fn byte_span_to_lsp_range(
    line: u32,
    line_str: &str,
    start_byte: usize,
    end_byte: usize,
) -> LspRange {
    LspRange {
        start: LspPosition {
            line,
            character: byte_offset_to_utf16_col(line_str, start_byte),
        },
        end: LspPosition {
            line,
            character: byte_offset_to_utf16_col(line_str, end_byte),
        },
    }
}

// ---------------------------------------------------------------------------
// URI <-> Vault-Relative Path Conversion
// ---------------------------------------------------------------------------

/// Convert `(vault_root, vault-relative path)` into a deterministic `file://` URI.
pub fn vault_path_to_uri(vault_root: &Path, rel_path: &str) -> String {
    let norm_rel = normalize_vault_path(rel_path);
    let root_str = vault_root.to_string_lossy().replace('\\', "/");
    let trimmed_root = root_str.trim_end_matches('/');
    let full = if trimmed_root.is_empty() {
        format!("/{norm_rel}")
    } else if trimmed_root.starts_with('/') {
        format!("{trimmed_root}/{norm_rel}")
    } else {
        format!("/{trimmed_root}/{norm_rel}")
    };
    format!("file://{}", percent_encode_uri_path(&full))
}

/// Convert a `file://` URI into a confined vault-relative path under `vault_root`.
pub fn uri_to_vault_path(vault_root: &Path, uri: &str) -> Result<String, VaultError> {
    let raw_path = if let Some(rest) = uri.strip_prefix("file://") {
        let without_host = if let Some(after_localhost) = rest.strip_prefix("localhost/") {
            format!("/{after_localhost}")
        } else {
            rest.to_string()
        };
        percent_decode_utf8(&without_host)?
    } else {
        percent_decode_utf8(uri)?
    };

    let norm_full = raw_path.replace('\\', "/");
    let root_str = vault_root.to_string_lossy().replace('\\', "/");
    let root_norm = if root_str.starts_with('/') {
        root_str.trim_end_matches('/').to_string()
    } else {
        format!("/{}", root_str.trim_end_matches('/'))
    };

    let rel = if let Some(stripped) = norm_full.strip_prefix(&format!("{root_norm}/")) {
        stripped.to_string()
    } else if let Ok(canon) = fs::canonicalize(vault_root) {
        let canon_str = canon.to_string_lossy().replace('\\', "/");
        let canon_norm = canon_str.trim_end_matches('/');
        if let Some(stripped) = norm_full.strip_prefix(&format!("{canon_norm}/")) {
            stripped.to_string()
        } else {
            return Err(VaultError::Lsp(format!(
                "URI '{uri}' is outside vault root '{}'",
                vault_root.display()
            )));
        }
    } else {
        return Err(VaultError::Lsp(format!(
            "URI '{uri}' is outside vault root '{}'",
            vault_root.display()
        )));
    };

    validate_safe_vault_rel_path(&rel)
}

fn percent_encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        let safe =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_encode_md_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b == b' ' {
            out.push_str("%20");
        } else {
            out.push(b as char);
        }
    }
    out
}

fn percent_encode_md_fragment(fragment: &str) -> String {
    fragment.replace(' ', "%20")
}

fn percent_decode_utf8(input: &str) -> Result<String, VaultError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|e| VaultError::Lsp(format!("invalid UTF-8 in URI: {e}")))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_initialize_root(params: &Value) -> Option<PathBuf> {
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        if let Some(p) = file_uri_to_pathbuf(uri) {
            return Some(p);
        }
    }
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        for f in folders {
            if let Some(uri) = f.get("uri").and_then(Value::as_str) {
                if let Some(p) = file_uri_to_pathbuf(uri) {
                    return Some(p);
                }
            }
        }
    }
    if let Some(rp) = params.get("rootPath").and_then(Value::as_str) {
        return Some(PathBuf::from(rp));
    }
    None
}

fn file_uri_to_pathbuf(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let without_host = rest
        .strip_prefix("localhost/")
        .map(|s| format!("/{s}"))
        .unwrap_or_else(|| rest.to_string());
    let decoded = percent_decode_utf8(&without_host).ok()?;
    Some(PathBuf::from(decoded))
}

fn extract_text_doc_position(params: &Value, vault_root: &Path) -> Option<(String, LspPosition)> {
    let uri = params
        .get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(Value::as_str)?;
    let pos: LspPosition = serde_json::from_value(params.get("position")?.clone()).ok()?;
    let rel_path = uri_to_vault_path(vault_root, uri).ok()?;
    Some((rel_path, pos))
}

// ---------------------------------------------------------------------------
// Document Link / Heading / Block / Tag Scanners
// ---------------------------------------------------------------------------

/// Scan all wikilinks, embeds, and local Markdown links in `text` with exact line/byte spans,
/// skipping YAML frontmatter, fenced code blocks, inline code spans, and Obsidian `%%` comments.
pub fn scan_document_links(text: &str) -> Vec<ScannedLink> {
    let spans = line_byte_spans(text);
    let mut results = Vec::new();
    let fm_end_line = frontmatter_end_line(text);
    let mut in_fence = false;
    let mut fence_char = '\0';

    for (line_idx, &(ls, le, _)) in spans.iter().enumerate() {
        if let Some(end_l) = fm_end_line {
            if line_idx <= end_l {
                continue;
            }
        }
        let line_str = text.get(ls..le).unwrap_or("");
        if update_fence_state(line_str, &mut in_fence, &mut fence_char) {
            continue;
        }
        if in_fence {
            continue;
        }
        scan_line_links(line_idx, line_str, &mut results);
    }
    results
}

fn scan_line_links(line_idx: usize, line: &str, out: &mut Vec<ScannedLink>) {
    let excluded = compute_inline_excluded_spans(line);
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if is_in_excluded(i, &excluded) {
            i += 1;
            continue;
        }

        // Wikilink or embed: `![[...]]` or `[[...]]`
        let is_wiki_embed =
            bytes[i] == b'!' && i + 2 < bytes.len() && bytes[i + 1] == b'[' && bytes[i + 2] == b'[';
        let is_wiki = bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[';

        if is_wiki_embed || is_wiki {
            let start_byte = i;
            let inner_start = if is_wiki_embed { i + 3 } else { i + 2 };
            if let Some(rel_close) = line.get(inner_start..).and_then(|s| s.find("]]")) {
                let inner_end = inner_start + rel_close;
                let end_byte = inner_end + 2;
                let inner = line.get(inner_start..inner_end).unwrap_or("");
                if !inner.is_empty() && !inner.contains('[') {
                    let (target_part_end, alias_start, alias_end, alias) =
                        if let Some(pipe_rel) = inner.find('|') {
                            let a_start = inner_start + pipe_rel + 1;
                            let a_str = inner.get(pipe_rel + 1..).unwrap_or("").trim();
                            let alias_opt = if a_str.is_empty() {
                                None
                            } else {
                                Some(a_str.to_string())
                            };
                            (
                                inner_start + pipe_rel,
                                Some(a_start),
                                Some(inner_end),
                                alias_opt,
                            )
                        } else {
                            (inner_end, None, None, None)
                        };

                    let target_section = line.get(inner_start..target_part_end).unwrap_or("");
                    let (
                        target_end,
                        heading_start,
                        heading_end,
                        heading,
                        block_start,
                        block_end,
                        block_id,
                    ) = parse_subpath_offsets(inner_start, target_section);

                    let target = line
                        .get(inner_start..target_end)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    out.push(ScannedLink {
                        line: line_idx,
                        start_byte,
                        end_byte,
                        target_start_byte: inner_start,
                        target_end_byte: target_end,
                        heading_start_byte: heading_start,
                        heading_end_byte: heading_end,
                        block_start_byte: block_start,
                        block_end_byte: block_end,
                        alias_start_byte: alias_start,
                        alias_end_byte: alias_end,
                        is_embed: is_wiki_embed,
                        kind: LinkKind::Wikilink,
                        target,
                        heading,
                        block_id,
                        alias,
                        raw: line.get(start_byte..end_byte).unwrap_or("").to_string(),
                    });
                }
                i = end_byte;
                continue;
            }
        }

        // Standard Markdown link: `[label](target)` or `![alt](target)`
        let is_md_embed = bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && bytes.get(i + 2) != Some(&b'[');
        let is_md = bytes[i] == b'[' && bytes.get(i + 1) != Some(&b'[');
        if is_md_embed || is_md {
            let start_byte = i;
            let label_start = if is_md_embed { i + 2 } else { i + 1 };
            if let Some(rel_rb) = line.get(label_start..).and_then(|s| s.find("](")) {
                let dest_start = label_start + rel_rb + 2;
                if let Some(rel_rp) = line.get(dest_start..).and_then(|s| s.find(')')) {
                    let dest_end = dest_start + rel_rp;
                    let end_byte = dest_end + 1;
                    let raw_dest = line.get(dest_start..dest_end).unwrap_or("").trim();
                    let lower_dest = raw_dest.to_ascii_lowercase();
                    let is_external = lower_dest.starts_with("http://")
                        || lower_dest.starts_with("https://")
                        || lower_dest.starts_with("mailto:")
                        || lower_dest.starts_with("ftp://")
                        || lower_dest.starts_with("obsidian://")
                        || lower_dest.starts_with("data:");
                    if !raw_dest.is_empty() && !is_external {
                        let (
                            target_end,
                            heading_start,
                            heading_end,
                            heading_raw,
                            block_start,
                            block_end,
                            block_id,
                        ) = parse_subpath_offsets(dest_start, raw_dest);
                        let target_raw = line.get(dest_start..target_end).unwrap_or("");
                        let target = percent_decode_utf8(target_raw)
                            .unwrap_or_else(|_| target_raw.to_string());
                        let heading = heading_raw.map(|h| percent_decode_utf8(&h).unwrap_or(h));
                        let label = line.get(label_start..label_start + rel_rb).unwrap_or("");
                        let alias = if label.is_empty() {
                            None
                        } else {
                            Some(label.to_string())
                        };
                        out.push(ScannedLink {
                            line: line_idx,
                            start_byte,
                            end_byte,
                            target_start_byte: dest_start,
                            target_end_byte: target_end,
                            heading_start_byte: heading_start,
                            heading_end_byte: heading_end,
                            block_start_byte: block_start,
                            block_end_byte: block_end,
                            alias_start_byte: None,
                            alias_end_byte: None,
                            is_embed: is_md_embed,
                            kind: LinkKind::Markdown,
                            target,
                            heading,
                            block_id,
                            alias,
                            raw: line.get(start_byte..end_byte).unwrap_or("").to_string(),
                        });
                    }
                    i = end_byte;
                    continue;
                }
            }
        }

        i += 1;
    }
}

#[allow(clippy::type_complexity)]
fn parse_subpath_offsets(
    base_byte: usize,
    section: &str,
) -> (
    usize,
    Option<usize>,
    Option<usize>,
    Option<String>,
    Option<usize>,
    Option<usize>,
    Option<String>,
) {
    if let Some(hash_rel) = section.find('#') {
        let target_end = base_byte + hash_rel;
        let frag = section.get(hash_rel + 1..).unwrap_or("");
        if let Some(bid_raw) = frag.strip_prefix('^') {
            let bid_trimmed = bid_raw.trim();
            let b_start = base_byte + hash_rel + 2;
            let b_end = base_byte + section.len();
            let bid = if bid_trimmed.is_empty() {
                None
            } else {
                Some(bid_trimmed.to_string())
            };
            (
                target_end,
                None,
                None,
                None,
                Some(b_start),
                Some(b_end),
                bid,
            )
        } else {
            let h_trimmed = frag.trim();
            let h_start = base_byte + hash_rel + 1;
            let h_end = base_byte + section.len();
            let h = if h_trimmed.is_empty() {
                None
            } else {
                Some(h_trimmed.to_string())
            };
            (target_end, Some(h_start), Some(h_end), h, None, None, None)
        }
    } else {
        (
            base_byte + section.len(),
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }
}

fn find_link_at_position(text: &str, pos: LspPosition) -> Option<ScannedLink> {
    let spans = line_byte_spans(text);
    let &(ls, le, _) = spans.get(pos.line as usize)?;
    let line_str = text.get(ls..le)?;
    let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);
    let links = scan_document_links(text);
    links.into_iter().find(|l| {
        l.line == pos.line as usize && cursor_byte >= l.start_byte && cursor_byte <= l.end_byte
    })
}

fn compute_inline_excluded_spans(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            let mut ticks = 0usize;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            let close_pat = "`".repeat(ticks);
            if let Some(rel) = line.get(i..).and_then(|s| s.find(&close_pat)) {
                let end = i + rel + ticks;
                spans.push((start, end));
                i = end;
                continue;
            }
        } else if bytes[i] == b'%' && i + 1 < bytes.len() && bytes[i + 1] == b'%' {
            let start = i;
            if let Some(rel) = line.get(i + 2..).and_then(|s| s.find("%%")) {
                let end = i + 2 + rel + 2;
                spans.push((start, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    spans
}

fn is_in_excluded(byte_idx: usize, excluded: &[(usize, usize)]) -> bool {
    excluded.iter().any(|&(s, e)| byte_idx >= s && byte_idx < e)
}

fn frontmatter_end_line(text: &str) -> Option<usize> {
    let spans = line_byte_spans(text);
    let first = spans
        .first()
        .and_then(|&(ls, le, _)| text.get(ls..le))
        .map(str::trim)?;
    if first != "---" {
        return None;
    }
    for (idx, &(ls, le, _)) in spans.iter().enumerate().skip(1) {
        let trimmed = text.get(ls..le).unwrap_or("").trim();
        if trimmed == "---" || trimmed == "..." {
            return Some(idx);
        }
    }
    // Unclosed frontmatter opened at line 0 still puts lines in frontmatter for completion
    Some(spans.len().saturating_sub(1))
}

fn is_in_frontmatter_key_position(text: &str, line_idx: usize, prefix_on_line: &str) -> bool {
    let Some(end_line) = frontmatter_end_line(text) else {
        return false;
    };
    if line_idx == 0 || line_idx >= end_line {
        return false;
    }
    // Must be top-level (no leading indentation, not list item `- `, and no `:` typed yet)
    !prefix_on_line.starts_with(' ')
        && !prefix_on_line.starts_with('\t')
        && !prefix_on_line.starts_with('-')
        && !prefix_on_line.contains(':')
}

fn find_open_wikilink_start(prefix: &str) -> Option<usize> {
    let open = prefix.rfind("[[")?;
    let after = prefix.get(open + 2..)?;
    if after.contains("]]") {
        return None;
    }
    Some(open)
}

fn find_open_tag_start(prefix: &str) -> Option<usize> {
    let bytes = prefix.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if b == b'#' {
            // Ensure `#` is at start of line or preceded by whitespace/punctuation (and not heading `# `)
            let prev_ok =
                i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'(' | b'[' | b',' | b';');
            if !prev_ok {
                return None;
            }
            // If at line start and only `#` followed by space, it's a heading
            let after = prefix.get(i + 1..).unwrap_or("");
            if after.starts_with(' ') || after.starts_with('#') {
                return None;
            }
            return Some(i);
        }
        let valid_tag_char =
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/') || !b.is_ascii();
        if !valid_tag_char {
            return None;
        }
    }
    None
}

fn find_tag_at_byte(line: &str, cursor_byte: usize) -> Option<(usize, usize, String)> {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut start = cursor_byte.min(bytes.len());
    while start > 0 {
        let prev = bytes[start - 1];
        if prev == b'#' {
            start -= 1;
            break;
        }
        if prev.is_ascii_alphanumeric() || matches!(prev, b'_' | b'-' | b'/') || !prev.is_ascii() {
            start -= 1;
        } else {
            return None;
        }
    }
    if bytes.get(start) != Some(&b'#') {
        return None;
    }
    if start > 0 && !matches!(bytes[start - 1], b' ' | b'\t' | b'(' | b'[' | b',' | b';') {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/') || !b.is_ascii() {
            end += 1;
        } else {
            break;
        }
    }
    if end <= start + 1 {
        return None;
    }
    let tag = line.get(start + 1..end)?.to_string();
    Some((start, end, tag))
}

fn parse_heading_line_span(line: &str) -> Option<(usize, usize, &str)> {
    let trimmed_start = line.len() - line.trim_start().len();
    let rest = line.get(trimmed_start..)?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after_hashes = rest.get(hashes..)?;
    if !after_hashes.starts_with(' ') && !after_hashes.starts_with('\t') {
        return None;
    }
    let text_start =
        trimmed_start + hashes + (after_hashes.len() - after_hashes.trim_start().len());
    let raw_text = line.get(text_start..)?.trim_end();
    // Strip optional trailing `#`s in ATX headings
    let clean_text = raw_text.trim_end_matches('#').trim_end();
    if clean_text.is_empty() {
        return None;
    }
    Some((text_start, text_start + clean_text.len(), clean_text))
}

fn find_block_id_def_at_position(text: &str, pos: LspPosition) -> Option<String> {
    let spans = line_byte_spans(text);
    let &(ls, le, _) = spans.get(pos.line as usize)?;
    let line_str = text.get(ls..le)?;
    let cursor_byte = utf16_col_to_byte_offset(line_str, pos.character);
    let trimmed = line_str.trim_end();
    let caret_idx = trimmed.rfind('^')?;
    if caret_idx > 0 && !matches!(trimmed.as_bytes()[caret_idx - 1], b' ' | b'\t') {
        return None;
    }
    let id = trimmed.get(caret_idx + 1..)?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    if cursor_byte >= caret_idx && cursor_byte <= trimmed.len() {
        Some(id.to_string())
    } else {
        None
    }
}

fn find_heading_range(note: &Note, heading: &str) -> Option<LspRange> {
    let target_slug = heading_slug(heading);
    let matched = note
        .headings
        .iter()
        .find(|h| h.text.eq_ignore_ascii_case(heading) || heading_slug(&h.text) == target_slug)?;
    let line0 = matched.line.saturating_sub(1);
    let spans = line_byte_spans(&note.content);
    let line_str = spans
        .get(line0)
        .and_then(|&(ls, le, _)| note.content.get(ls..le))
        .unwrap_or("");
    let end_char = byte_offset_to_utf16_col(line_str, line_str.len());
    Some(LspRange {
        start: LspPosition {
            line: line0 as u32,
            character: 0,
        },
        end: LspPosition {
            line: line0 as u32,
            character: end_char,
        },
    })
}

fn find_block_id_range(note: &Note, block_id: &str) -> Option<LspRange> {
    let matched = note.block_ids.iter().find(|b| b.id == block_id)?;
    let line0 = matched.line.saturating_sub(1);
    let spans = line_byte_spans(&note.content);
    let line_str = spans
        .get(line0)
        .and_then(|&(ls, le, _)| note.content.get(ls..le))
        .unwrap_or("");
    let needle = format!("^{block_id}");
    if let Some(idx) = line_str.rfind(&needle) {
        Some(byte_span_to_lsp_range(
            line0 as u32,
            line_str,
            idx,
            idx + needle.len(),
        ))
    } else {
        Some(byte_span_to_lsp_range(
            line0 as u32,
            line_str,
            0,
            line_str.len(),
        ))
    }
}

fn find_frontmatter_property_line(
    text: &str,
    property: Option<&str>,
    fallback_line_1based: Option<usize>,
) -> usize {
    if let Some(prop) = property {
        if let Some(end_line) = frontmatter_end_line(text) {
            let spans = line_byte_spans(text);
            let needle = format!("{prop}:");
            for (idx, &(ls, le, _)) in spans.iter().enumerate().take(end_line).skip(1) {
                let line_str = text.get(ls..le).unwrap_or("");
                if line_str.trim_start().starts_with(&needle) {
                    return idx;
                }
            }
        }
    }
    fallback_line_1based.unwrap_or(1).saturating_sub(1)
}

fn note_display_title(note: &Note) -> String {
    if let Some(title) = note.frontmatter.get("title") {
        let s = title.display_string();
        if !s.trim().is_empty() {
            return s;
        }
    }
    if let Some(h1) = note.headings.iter().find(|h| h.level == 1) {
        return h1.text.clone();
    }
    note.name.clone()
}

fn extract_note_excerpt(note: &Note, max_lines: usize) -> String {
    let (_, body) = split_frontmatter_and_body(&note.content);
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        lines.push(t);
        if lines.len() >= max_lines {
            break;
        }
    }
    lines.join("\n")
}

fn extract_heading_excerpt(note: &Note, heading: &str, max_lines: usize) -> Option<String> {
    let target_slug = heading_slug(heading);
    let matched = note
        .headings
        .iter()
        .find(|h| h.text.eq_ignore_ascii_case(heading) || heading_slug(&h.text) == target_slug)?;
    let start_line0 = matched.line.saturating_sub(1);
    let mut lines: Vec<&str> = Vec::new();
    for (idx, line) in note.content.lines().enumerate().skip(start_line0) {
        if idx > start_line0 {
            if let Some(next_h) = note
                .headings
                .iter()
                .find(|h| h.line.saturating_sub(1) == idx)
            {
                if next_h.level <= matched.level {
                    break;
                }
            }
        }
        lines.push(line);
        if lines.len() > max_lines {
            break;
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn extract_block_excerpt(note: &Note, block_id: &str) -> Option<String> {
    let matched = note.block_ids.iter().find(|b| b.id == block_id)?;
    let line0 = matched.line.saturating_sub(1);
    note.content
        .lines()
        .nth(line0)
        .map(|l| l.trim().to_string())
}

fn update_fence_state(line: &str, in_fence: &mut bool, fence_char: &mut char) -> bool {
    let trimmed = line.trim_start();
    if !*in_fence {
        if trimmed.starts_with("```") {
            *in_fence = true;
            *fence_char = '`';
            return true;
        }
        if trimmed.starts_with("~~~") {
            *in_fence = true;
            *fence_char = '~';
            return true;
        }
        false
    } else if (*fence_char == '`' && trimmed.starts_with("```"))
        || (*fence_char == '~' && trimmed.starts_with("~~~"))
    {
        *in_fence = false;
        *fence_char = '\0';
        true
    } else {
        false
    }
}

fn path_stem(path: &str) -> &str {
    let basename = path.rsplit('/').next().unwrap_or(path);
    strip_md_extension(basename)
}

fn compute_relative_md_path(from_dir: &str, to_path: &str) -> String {
    let from_parts: Vec<&str> = if from_dir.is_empty() {
        Vec::new()
    } else {
        from_dir.split('/').collect()
    };
    let to_parts: Vec<&str> = to_path.split('/').collect();
    let mut common = 0usize;
    while common < from_parts.len()
        && common < to_parts.len()
        && from_parts[common] == to_parts[common]
    {
        common += 1;
    }
    let mut out = vec![".."; from_parts.len() - common];
    for part in to_parts.iter().skip(common) {
        out.push(part);
    }
    out.join("/")
}

fn discover_vault_schema(vault_root: &Path) -> Result<Option<VaultLintSchema>, VaultError> {
    for filename in DEFAULT_SCHEMA_FILENAMES {
        let candidate = vault_root.join(filename);
        if candidate.is_file() {
            let content = fs::read_to_string(&candidate).map_err(|e| VaultError::Io {
                path: candidate.clone(),
                source: e,
            })?;
            let parsed = parse_lint_schema(&content)?;
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

fn collect_vault_text_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), VaultError> {
    let entries = fs::read_dir(dir).map_err(|e| VaultError::Io {
        path: dir.to_path_buf(),
        source: e,
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| VaultError::Io {
            path: dir.to_path_buf(),
            source: e,
        })?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| VaultError::Io {
            path: path.clone(),
            source: e,
        })?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_vault_text_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| VaultError::InvalidPath(path.display().to_string()))?;
            let norm = normalize_vault_path(&rel.to_string_lossy());
            let lower = norm.to_lowercase();
            if lower.ends_with(".md") || is_canvas_path(&norm) || is_base_path(&norm) {
                if let Ok(text) = fs::read_to_string(&path) {
                    out.insert(norm, text);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint::parse_lint_schema_json;
    use proptest::prelude::*;
    use std::io::Cursor;

    fn sample_vault() -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert(
            "Home.md".to_string(),
            "---\ntitle: Home Base\ntags: [index, pkm/core]\nstatus: active\n---\n# Home\n\nSee [[Architecture#Core Design]] and [[ArchAlias|System Arch]] and [[Architecture#^key-fact]].\nAlso check [[MissingNote]] and #pkm/core.\n"
                .to_string(),
        );
        files.insert(
            "Architecture.md".to_string(),
            "---\ntitle: System Architecture\naliases: [ArchAlias, SysArch]\ntags: [design, rust]\nowner: alice\n---\n# Architecture\n\n## Core Design\nDeterministic indexing in Rust. ^key-fact\n\n## Storage\nSQLite FTS5 WAL cache.\n"
                .to_string(),
        );
        files.insert(
            "Projects/Alpha/Overview.md".to_string(),
            "# Alpha Overview\n\nLinks to [[Architecture]] and [[Overview]].\n".to_string(),
        );
        files.insert(
            "Projects/Beta/Overview.md".to_string(),
            "# Beta Overview\n\nSibling overview.\n".to_string(),
        );
        files
    }

    #[test]
    fn lsp_stdio_framing_roundtrip_and_full_lifecycle() {
        let files = sample_vault();
        let mut server = LspServer::from_in_memory(&files, LspConfig::default());
        let home_uri = server.uri_for_path("Home.md");
        let arch_uri = server.uri_for_path("Architecture.md");

        let requests = vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "rootUri": "file:///vault", "capabilities": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "initialized",
                "params": {}
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": home_uri,
                        "languageId": "markdown",
                        "version": 1,
                        "text": files.get("Home.md").cloned().unwrap_or_default()
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "textDocument/definition",
                "params": {
                    "textDocument": { "uri": home_uri },
                    "position": { "line": 7, "character": 8 }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "textDocument/hover",
                "params": {
                    "textDocument": { "uri": home_uri },
                    "position": { "line": 7, "character": 8 }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "textDocument/references",
                "params": {
                    "textDocument": { "uri": arch_uri },
                    "position": { "line": 0, "character": 0 },
                    "context": { "includeDeclaration": false }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "shutdown",
                "params": null
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "exit",
                "params": null
            }),
        ];

        let mut wire_in = Vec::new();
        for req in &requests {
            wire_in.extend_from_slice(&encode_lsp_frame(req).expect("encode"));
        }

        let mut reader = Cursor::new(wire_in);
        let mut wire_out = Vec::new();
        let exit_code = server
            .serve_io(&mut reader, &mut wire_out)
            .expect("serve_io");
        assert_eq!(exit_code, 0);
        assert!(server.should_exit());

        let responses = decode_lsp_frames(&wire_out).expect("decode");
        // initialize(id=1), publishDiagnostics(didOpen), definition(id=2), hover(id=3), references(id=4), shutdown(id=5)
        assert!(responses.len() >= 6);

        let init_resp = responses
            .iter()
            .find(|m| m.get("id") == Some(&json!(1)))
            .expect("init");
        assert_eq!(
            init_resp["result"]["serverInfo"]["name"].as_str(),
            Some("obsidian-rs")
        );

        let diag_notif = responses
            .iter()
            .find(|m| m.get("method") == Some(&json!("textDocument/publishDiagnostics")))
            .expect("diag");
        let diags = diag_notif["params"]["diagnostics"]
            .as_array()
            .expect("diags array");
        assert!(diags.iter().any(|d| d["code"] == "broken-link"));

        let def_resp = responses
            .iter()
            .find(|m| m.get("id") == Some(&json!(2)))
            .expect("def");
        assert_eq!(def_resp["result"]["uri"].as_str(), Some(arch_uri.as_str()));
        assert_eq!(
            def_resp["result"]["range"]["start"]["line"].as_u64(),
            Some(8)
        );

        let hover_resp = responses
            .iter()
            .find(|m| m.get("id") == Some(&json!(3)))
            .expect("hover");
        let hover_md = hover_resp["result"]["contents"]["value"]
            .as_str()
            .unwrap_or("");
        assert!(hover_md.contains("System Architecture"));
        assert!(hover_md.contains("Backlinks:"));
        assert!(hover_md.contains("#design"));

        let ref_resp = responses
            .iter()
            .find(|m| m.get("id") == Some(&json!(4)))
            .expect("refs");
        let ref_arr = ref_resp["result"].as_array().expect("refs array");
        // 3 links in Home.md + 1 link in Projects/Alpha/Overview.md
        assert_eq!(ref_arr.len(), 4);
    }

    #[test]
    fn lsp_lifecycle_guards_uninitialized_and_post_shutdown() {
        let mut server = LspServer::from_in_memory(&BTreeMap::new(), LspConfig::default());
        let before_init = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "textDocument/hover",
            "params": {}
        }));
        assert_eq!(before_init[0]["error"]["code"].as_i64(), Some(-32002));

        let _ = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": {}
        }));
        let _ = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "shutdown"
        }));
        let after_shutdown = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/hover",
            "params": {}
        }));
        assert_eq!(after_shutdown[0]["error"]["code"].as_i64(), Some(-32600));

        // Exit without shutdown yields exit code 1
        let mut s2 = LspServer::from_in_memory(&BTreeMap::new(), LspConfig::default());
        let _ = s2.handle_message(&json!({ "jsonrpc": "2.0", "method": "exit" }));
        assert_eq!(s2.exit_code(), 1);
    }

    #[test]
    fn lsp_utf16_positions_with_emoji_and_cjk() {
        let mut files = BTreeMap::new();
        files.insert(
            "Emoji.md".to_string(),
            "🚀 🦀 日本語 [[Target#🌟 Highlights]] end\n".to_string(),
        );
        files.insert(
            "Target.md".to_string(),
            "# Target\n\n## 🌟 Highlights\nImportant fact. ^star-1\n".to_string(),
        );
        let server = LspServer::from_in_memory(&files, LspConfig::default());

        // "🚀 " = 2+1 = 3 UTF-16 units; "🦀 " = 2+1 = 3; "日本語 " = 3+1 = 4 -> "[[" starts at col 10!
        let line = files.get("Emoji.md").expect("emoji").trim_end();
        let link_start_byte = line.find("[[").expect("[[");
        let link_start_u16 = byte_offset_to_utf16_col(line, link_start_byte);
        assert_eq!(link_start_u16, 10);

        let def = server
            .goto_definition(
                "Emoji.md",
                LspPosition {
                    line: 0,
                    character: link_start_u16 + 3,
                },
            )
            .expect("definition");
        assert_eq!(def.uri, server.uri_for_path("Target.md"));
        assert_eq!(def.range.start.line, 2);

        let hover = server
            .hover(
                "Emoji.md",
                LspPosition {
                    line: 0,
                    character: link_start_u16 + 3,
                },
            )
            .expect("hover");
        assert_eq!(hover.range.expect("range").start.character, 10);
        assert!(hover.contents.value.contains("Important fact."));
    }

    #[test]
    fn lsp_completion_all_contexts_and_live_diagnostics() {
        let schema_json = r#"{
            "rules": [{
                "name": "all-notes",
                "required": ["status", "owner"],
                "properties": {
                    "status": { "type": "enum", "enum_values": ["draft", "active"] },
                    "owner": { "type": "string" }
                }
            }]
        }"#;
        let schema = parse_lint_schema_json(schema_json).expect("schema");
        let mut files = sample_vault();
        files.insert(
            "Edit.md".to_string(),
            "---\nstatus: invalid_val\nown\n---\n[[Arch\n[[Architecture#Co\n[[Architecture#^key\n#pkm\nLine A ^dup1\nLine B ^dup1\n[[Overview]]\n"
                .to_string(),
        );

        let mut server = LspServer::from_in_memory(
            &files,
            LspConfig {
                schema: Some(schema),
                ..LspConfig::default()
            },
        );

        // 1. Frontmatter key completion on line 2 ("own")
        let fm_items = server.complete(
            "Edit.md",
            LspPosition {
                line: 2,
                character: 3,
            },
        );
        assert!(fm_items.iter().any(|i| i.label == "owner"));

        // 2. Wikilink note & alias completion on line 4 ("[[Arch")
        let wiki_items = server.complete(
            "Edit.md",
            LspPosition {
                line: 4,
                character: 6,
            },
        );
        assert!(wiki_items.iter().any(|i| i.label == "Architecture"));
        assert!(wiki_items.iter().any(|i| i.label == "ArchAlias"
            && i.insert_text.as_deref() == Some("Architecture|ArchAlias")));

        // 3. Heading completion on line 5 ("[[Architecture#Co")
        let h_items = server.complete(
            "Edit.md",
            LspPosition {
                line: 5,
                character: 17,
            },
        );
        assert!(h_items.iter().any(|i| i.label == "Core Design"));

        // 4. Block ID completion on line 6 ("[[Architecture#^key")
        let b_items = server.complete(
            "Edit.md",
            LspPosition {
                line: 6,
                character: 19,
            },
        );
        assert!(b_items.iter().any(|i| i.label == "^key-fact"));

        // 5. Tag completion on line 7 ("#pkm")
        let t_items = server.complete(
            "Edit.md",
            LspPosition {
                line: 7,
                character: 4,
            },
        );
        assert!(t_items.iter().any(|i| i.label == "#pkm/core"));

        // 6. Diagnostics: duplicate block ID, ambiguous link [[Overview]], schema violations
        let diags = server.compute_diagnostics("Edit.md");
        assert!(diags.iter().any(|d| d.code == "duplicate-block-id"));
        assert!(diags.iter().any(|d| d.code == "ambiguous-link"));
        assert!(diags
            .iter()
            .any(|d| d.code.starts_with("schema-violation:")));

        // 7. Live didChange fixing everything clears diagnostics!
        let edit_uri = server.uri_for_path("Edit.md");
        let _ = server.handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let notif = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": edit_uri, "version": 2 },
                "contentChanges": [{
                    "text": "---\nstatus: active\nowner: bob\n---\nClean [[Architecture]] ^unique1\n"
                }]
            }
        }));
        let new_diags = notif[0]["params"]["diagnostics"].as_array().expect("diags");
        assert!(
            new_diags.is_empty(),
            "expected clean diagnostics, got {new_diags:?}"
        );
    }

    #[test]
    fn lsp_rename_note_and_heading_atomic_workspace_edit() {
        let files = sample_vault();
        let server = LspServer::from_in_memory(&files, LspConfig::default());

        // Rename note `Architecture.md` -> `SystemDesign.md` from wikilink in Home.md
        let ws_edit = server
            .rename(
                "Home.md",
                LspPosition {
                    line: 7,
                    character: 8,
                },
                "SystemDesign",
            )
            .expect("rename")
            .expect("some edit");
        let doc_changes = ws_edit["documentChanges"]
            .as_array()
            .expect("documentChanges");
        assert!(doc_changes.iter().any(|op| {
            op.get("kind").and_then(Value::as_str) == Some("rename")
                && op.get("oldUri").and_then(Value::as_str)
                    == Some(server.uri_for_path("Architecture.md").as_str())
                && op.get("newUri").and_then(Value::as_str)
                    == Some(server.uri_for_path("SystemDesign.md").as_str())
        }));
        // Home.md has 3 references to Architecture (including aliased link) + Projects/Alpha/Overview.md has 1
        let changes_map = ws_edit["changes"].as_object().expect("changes");
        assert_eq!(changes_map.len(), 2);

        // Rename heading `Core Design` -> `Engine Architecture`
        let h_edit = server
            .rename(
                "Architecture.md",
                LspPosition {
                    line: 8,
                    character: 5,
                },
                "Engine Architecture",
            )
            .expect("heading rename")
            .expect("some edit");
        let h_changes = h_edit["changes"].as_object().expect("changes");
        assert!(h_changes.contains_key(&server.uri_for_path("Architecture.md")));
        assert!(h_changes.contains_key(&server.uri_for_path("Home.md")));
    }

    proptest! {
        #[test]
        fn prop_utf16_position_roundtrip_and_never_panics(
            text in "[a-zA-Z0-9 \\n\\r\\t🦀🚀日本語éà\\[\\]#^|]{0,160}",
            line in 0u32..16,
            col in 0u32..80,
            offset_seed in 0usize..200
        ) {
            let pos = LspPosition { line, character: col };
            let byte_off = position_to_byte_offset(&text, pos);
            prop_assert!(byte_off <= text.len());
            prop_assert!(text.is_char_boundary(byte_off));

            // Roundtrip from any valid char boundary back to byte offset
            let clamped = offset_seed.min(text.len());
            let mut valid_byte = clamped;
            while valid_byte > 0 && !text.is_char_boundary(valid_byte) {
                valid_byte -= 1;
            }
            let rt_pos = byte_offset_to_position(&text, valid_byte);
            let rt_byte = position_to_byte_offset(&text, rt_pos);
            prop_assert!(rt_byte <= text.len() && text.is_char_boundary(rt_byte));
            // Only the byte strictly between '\r' and '\n' in a CRLF sequence normalizes to '\r'.
            let mid_crlf = valid_byte > 0
                && text.as_bytes().get(valid_byte - 1) == Some(&b'\r')
                && text.as_bytes().get(valid_byte) == Some(&b'\n');
            if !mid_crlf {
                prop_assert_eq!(rt_byte, valid_byte);
            }
        }

        #[test]
        fn prop_apply_text_change_and_lsp_queries_never_panic(
            initial in "[a-zA-Z0-9 \\n🦀\\[\\]#^|:`-]{0,120}",
            insert in "[a-zA-Z0-9 \\n🚀\\[\\]#^|]{0,40}",
            s_line in 0u32..10,
            s_col in 0u32..40,
            e_line in 0u32..10,
            e_col in 0u32..40,
        ) {
            let range = LspRange {
                start: LspPosition { line: s_line, character: s_col },
                end: LspPosition { line: e_line, character: e_col },
            };
            let edited = apply_text_change(&initial, Some(range), &insert);
            let mut files = BTreeMap::new();
            files.insert("Note.md".to_string(), edited);
            let server = LspServer::from_in_memory(&files, LspConfig::default());
            let qpos = LspPosition { line: s_line, character: s_col };
            let _ = server.complete("Note.md", qpos);
            let _ = server.goto_definition("Note.md", qpos);
            let _ = server.hover("Note.md", qpos);
            let _ = server.find_references("Note.md", qpos, true);
            let _ = server.compute_diagnostics("Note.md");
        }

        #[test]
        fn prop_lsp_frame_roundtrip_and_garbage_resilience(
            payload_str in "[a-zA-Z0-9 🦀éà{}\":,\\[\\]]{0,100}",
            garbage in proptest::collection::vec(any::<u8>(), 0..128)
        ) {
            let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "test", "params": { "text": payload_str } });
            let frame = encode_lsp_frame(&msg).expect("encode");
            let decoded = decode_lsp_frames(&frame).expect("decode");
            prop_assert_eq!(decoded, vec![msg]);

            // Arbitrary garbage bytes must never panic read_lsp_frame
            let mut cur = Cursor::new(garbage);
            let _ = read_lsp_frame(&mut cur, 4096);
        }
    }
}
