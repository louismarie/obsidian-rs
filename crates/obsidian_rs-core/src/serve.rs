use crate::analytics::{compute_pagerank_scores, GraphAnalyticsConfig, PageRankEntry};
use crate::error::VaultError;
use crate::fs::index_directory;
use crate::index_vault;
use crate::render::{render_note_to_html, sanitize_html, RenderOptions};
use crate::semantic::{
    SemanticIndex, SemanticSearchConfig, SimilarNotesConfig, SuggestLinksConfig,
};
use crate::stats::compute_vault_stats;
use crate::store::VaultStore;
use crate::templates::{resolve_confined_vault_path, validate_safe_vault_rel_path};
use crate::VaultIndex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_HEADER_COUNT: usize = 64;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;

/// Configuration for the lightweight read-only local Vault Knowledge-Graph HTTP API server.
#[derive(Debug, Clone)]
pub struct VaultApiConfig {
    /// Vault directory on disk.
    pub vault_root: PathBuf,
    /// Bind host address (defaults to `"127.0.0.1"`).
    pub host: String,
    /// TCP port to bind (`0` assigns an ephemeral OS loopback port).
    pub port: u16,
    /// Maximum number of similar notes attached to `GET /api/note/{path}` responses (default: `5`).
    pub similar_top: usize,
    /// Open SQLite FTS5 store for BM25 ranking when backed by a vault directory (default: `true`).
    pub use_fts_store: bool,
}

impl VaultApiConfig {
    pub fn new(vault_root: impl AsRef<Path>, port: u16) -> Self {
        Self {
            vault_root: vault_root.as_ref().to_path_buf(),
            host: "127.0.0.1".to_string(),
            port,
            similar_top: 5,
            use_fts_store: true,
        }
    }
}

struct ApiState {
    vault_root: Option<PathBuf>,
    index: VaultIndex,
    semantic: SemanticIndex,
    pagerank: Vec<PageRankEntry>,
    pagerank_map: BTreeMap<String, f64>,
    store: Option<Mutex<VaultStore>>,
    similar_top: usize,
}

/// Running handle for the read-only Vault Knowledge-Graph HTTP API server.
pub struct VaultApiHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl VaultApiHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn shutdown(&mut self) {
        if !self.stop.swap(true, Ordering::SeqCst) {
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        }
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }

    pub fn wait(mut self) {
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VaultApiHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start the read-only local Vault Knowledge-Graph HTTP API server for a vault directory on disk.
/// Passing `port = 0` binds an ephemeral loopback port immediately inspectable via `handle.addr()`.
pub fn start_vault_api(config: VaultApiConfig) -> Result<VaultApiHandle, VaultError> {
    if !config.vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(config.vault_root.clone()));
    }
    let (index, store) = if config.use_fts_store {
        let mut st = VaultStore::open(&config.vault_root)?;
        let _ = st.refresh()?;
        let idx = st.load_vault_index()?;
        (idx, Some(Mutex::new(st)))
    } else {
        (index_directory(&config.vault_root)?, None)
    };

    let semantic = SemanticIndex::build(&index);
    let pr_cfg = GraphAnalyticsConfig::default();
    let pagerank_map = compute_pagerank_scores(
        &index,
        pr_cfg.damping,
        pr_cfg.max_iterations,
        pr_cfg.tolerance,
    );
    let pagerank = build_pagerank_entries(&index, &pagerank_map);

    let state = Arc::new(ApiState {
        vault_root: Some(config.vault_root),
        index,
        semantic,
        pagerank,
        pagerank_map,
        store,
        similar_top: config.similar_top,
    });

    bind_and_spawn(&config.host, config.port, state)
}

/// Start the read-only Vault Knowledge-Graph HTTP API server directly over an in-memory vault map.
/// Useful for fast loopback verification without writing a SQLite cache to disk.
pub fn start_vault_api_in_memory(
    files: &BTreeMap<String, String>,
    port: u16,
) -> Result<VaultApiHandle, VaultError> {
    let index = index_vault(files);
    let semantic = SemanticIndex::build(&index);
    let pr_cfg = GraphAnalyticsConfig::default();
    let pagerank_map = compute_pagerank_scores(
        &index,
        pr_cfg.damping,
        pr_cfg.max_iterations,
        pr_cfg.tolerance,
    );
    let pagerank = build_pagerank_entries(&index, &pagerank_map);

    let state = Arc::new(ApiState {
        vault_root: None,
        index,
        semantic,
        pagerank,
        pagerank_map,
        store: None,
        similar_top: 5,
    });

    bind_and_spawn("127.0.0.1", port, state)
}

fn build_pagerank_entries(
    index: &VaultIndex,
    scores: &BTreeMap<String, f64>,
) -> Vec<PageRankEntry> {
    let mut entries: Vec<PageRankEntry> = scores
        .iter()
        .map(|(path, &score)| PageRankEntry {
            path: path.clone(),
            score,
            in_degree: index
                .graph
                .backlinks
                .get(path)
                .map(BTreeSet::len)
                .unwrap_or(0),
            out_degree: index
                .graph
                .outgoing_links
                .get(path)
                .map(BTreeSet::len)
                .unwrap_or(0),
        })
        .collect();
    entries.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}

fn bind_and_spawn(
    host: &str,
    port: u16,
    state: Arc<ApiState>,
) -> Result<VaultApiHandle, VaultError> {
    let bind_addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&bind_addr)
        .map_err(|e| VaultError::Server(format!("failed to bind {bind_addr}: {e}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| VaultError::Server(format!("failed to configure listener: {e}")))?;
    let addr = listener
        .local_addr()
        .map_err(|e| VaultError::Server(format!("failed to read bound address: {e}")))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_loop = Arc::clone(&stop);

    let accept_thread = thread::spawn(move || {
        while !stop_loop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    if stop_loop.load(Ordering::Relaxed) {
                        break;
                    }
                    let st = Arc::clone(&state);
                    thread::spawn(move || {
                        handle_connection(stream, &st);
                    });
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    if stop_loop.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    });

    Ok(VaultApiHandle {
        addr,
        stop,
        accept_thread: Some(accept_thread),
    })
}

struct ParsedRequest {
    method: String,
    raw_target: String,
    path: String,
    query: BTreeMap<String, String>,
}

struct ApiResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ApiResponse {
    fn json(status: u16, payload: &serde_json::Value) -> Self {
        let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
        Self {
            status,
            reason: status_reason(status),
            content_type: "application/json; charset=utf-8",
            extra_headers: Vec::new(),
            body,
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(
            status,
            &serde_json::json!({ "error": message, "status": status }),
        )
    }

    fn with_header(mut self, key: &str, val: &str) -> Self {
        self.extra_headers.push((key.to_string(), val.to_string()));
        self
    }

    fn write_to(self, stream: &mut TcpStream, head_only: bool) {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n",
            self.status,
            self.reason,
            self.content_type,
            self.body.len()
        );
        for (k, v) in self.extra_headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        if !head_only {
            let _ = stream.write_all(&self.body);
        }
        let _ = stream.flush();
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn handle_connection(mut stream: TcpStream, state: &ApiState) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let parsed = match read_request(&stream) {
        Ok(req) => req,
        Err((status, msg)) => {
            ApiResponse::error(status, &msg).write_to(&mut stream, false);
            return;
        }
    };

    let head_only = parsed.method == "HEAD";
    let resp = route_request(&parsed, state);
    resp.write_to(&mut stream, head_only);
}

fn read_request(stream: &TcpStream) -> Result<ParsedRequest, (u16, String)> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|_| (400, "failed to read request line".to_string()))?;
    if n == 0 {
        return Err((400, "empty HTTP request".to_string()));
    }
    if request_line.len() > MAX_HEADER_LINE_BYTES {
        return Err((431, "request line too large".to_string()));
    }
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| (400, "missing HTTP method".to_string()))?
        .to_ascii_uppercase();
    let raw_target = parts
        .next()
        .ok_or_else(|| (400, "missing HTTP request target".to_string()))?
        .to_string();
    let _version = parts
        .next()
        .ok_or_else(|| (400, "missing HTTP version".to_string()))?;

    // Drain headers up to blank line with strict caps
    let mut header_count = 0usize;
    loop {
        let mut line = String::new();
        let bytes_read = reader
            .read_line(&mut line)
            .map_err(|_| (400, "failed to read header".to_string()))?;
        if bytes_read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if line.len() > MAX_HEADER_LINE_BYTES {
            return Err((431, "request header too large".to_string()));
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return Err((431, "too many request headers".to_string()));
        }
    }

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target.as_str(), None),
    };
    let path = percent_decode_strict(raw_path)
        .ok_or_else(|| (400, "malformed percent encoding".to_string()))?;

    let mut query = BTreeMap::new();
    if let Some(q_str) = raw_query {
        for pair in q_str.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = pair.split_once('=').unwrap_or((pair, ""));
            let k = percent_decode_query(k_raw);
            let v = percent_decode_query(v_raw);
            if !k.is_empty() {
                query.insert(k, v);
            }
        }
    }

    Ok(ParsedRequest {
        method,
        raw_target,
        path,
        query,
    })
}

fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == b'%' {
            let h1 = *bytes.get(i + 1)?;
            let h2 = *bytes.get(i + 2)?;
            let v1 = hex_val(h1)?;
            let v2 = hex_val(h2)?;
            let decoded = (v1 << 4) | v2;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            i += 3;
        } else {
            if b == 0 {
                return None;
            }
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn percent_decode_query(input: &str) -> String {
    let replaced = input.replace('+', " ");
    percent_decode_strict(&replaced).unwrap_or(replaced)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Detect sneaky traversal attempts in either raw or decoded path segments (`..`, backslashes,
/// NUL bytes, double-encoded `%2e%2e`, absolute paths).
fn is_suspicious_raw_target(raw_target: &str) -> bool {
    let path_only = raw_target.split('?').next().unwrap_or(raw_target);
    let lower = path_only.to_ascii_lowercase();
    lower.contains("..")
        || lower.contains("%2e%2e")
        || lower.contains("%2e.")
        || lower.contains(".%2e")
        || lower.contains("%252e")
        || lower.contains('\\')
        || lower.contains("%5c")
        || lower.contains("%00")
}

fn validate_api_note_path(
    raw_target: &str,
    rel_path: &str,
    vault_root: Option<&Path>,
) -> Result<String, String> {
    if is_suspicious_raw_target(raw_target) {
        return Err("path traversal rejected".to_string());
    }
    let clean = validate_safe_vault_rel_path(rel_path).map_err(|e| e.to_string())?;
    if let Some(root) = vault_root {
        let (norm, _) = resolve_confined_vault_path(root, &clean).map_err(|e| e.to_string())?;
        if !norm.to_lowercase().ends_with(".md") && !norm.to_lowercase().ends_with(".canvas") {
            let with_md = format!("{norm}.md");
            let _ = resolve_confined_vault_path(root, &with_md).map_err(|e| e.to_string())?;
        }
        Ok(norm)
    } else {
        Ok(clean)
    }
}

fn route_request(req: &ParsedRequest, state: &ApiState) -> ApiResponse {
    if req.method != "GET" && req.method != "HEAD" {
        return ApiResponse::error(405, "read-only vault API only permits GET and HEAD")
            .with_header("Allow", "GET, HEAD");
    }

    match req.path.as_str() {
        "/api/health" => handle_health(state),
        "/api/notes" => handle_notes(state),
        "/api/search" => handle_search(req, state),
        "/api/graph" => handle_graph(state),
        "/api/stats" => handle_stats(state),
        "/api/suggest-links" => handle_suggest_links(req, state),
        p if p.starts_with("/api/note/") => {
            let rel = p.strip_prefix("/api/note/").unwrap_or("");
            handle_get_note(&req.raw_target, rel, state)
        }
        p if p.starts_with("/api/similar/") => {
            let rel = p.strip_prefix("/api/similar/").unwrap_or("");
            handle_similar(&req.raw_target, rel, req, state)
        }
        _ => ApiResponse::error(404, &format!("route not found: GET {}", req.path)),
    }
}

fn handle_health(state: &ApiState) -> ApiResponse {
    ApiResponse::json(
        200,
        &serde_json::json!({
            "status": "ok",
            "read_only": true,
            "note_count": state.index.note_count,
            "canvas_count": state.index.canvases.len(),
            "base_count": state.index.bases.len(),
            "tag_count": state.index.tags.len(),
            "resolved_links": state.index.resolved_links,
            "unresolved_links": state.index.unresolved_links.len(),
        }),
    )
}

#[derive(Serialize)]
struct ApiNoteListItem {
    path: String,
    name: String,
    folder: String,
    tags: Vec<String>,
    aliases: Vec<String>,
    link_count: usize,
    backlink_count: usize,
    task_count: usize,
    word_count: usize,
}

fn handle_notes(state: &ApiState) -> ApiResponse {
    let notes: Vec<ApiNoteListItem> = state
        .index
        .notes
        .values()
        .map(|n| ApiNoteListItem {
            path: n.path.clone(),
            name: n.name.clone(),
            folder: n.folder.clone(),
            tags: n.tags.iter().cloned().collect(),
            aliases: n.aliases.clone(),
            link_count: n.links.len(),
            backlink_count: state
                .index
                .graph
                .backlinks
                .get(&n.path)
                .map(BTreeSet::len)
                .unwrap_or(0),
            task_count: n.tasks.len(),
            word_count: n.content.split_whitespace().count(),
        })
        .collect();

    let canvases: Vec<serde_json::Value> = state
        .index
        .canvases
        .values()
        .map(|c| {
            serde_json::json!({
                "path": c.path,
                "node_count": c.nodes.len(),
                "edge_count": c.edges.len(),
            })
        })
        .collect();

    ApiResponse::json(
        200,
        &serde_json::json!({
            "count": notes.len(),
            "notes": notes,
            "canvases": canvases,
        }),
    )
}

fn handle_get_note(raw_target: &str, rel: &str, state: &ApiState) -> ApiResponse {
    let norm = match validate_api_note_path(raw_target, rel, state.vault_root.as_deref()) {
        Ok(p) => p,
        Err(msg) => return ApiResponse::error(403, &msg),
    };

    let note = state.index.notes.get(&norm).or_else(|| {
        let with_md = format!("{norm}.md");
        state.index.notes.get(&with_md)
    });

    let Some(note) = note else {
        return ApiResponse::error(404, &format!("note not found: {norm}"));
    };

    let rendered = render_note_to_html(note, Some(&state.index), &RenderOptions::default());
    let safe_html = sanitize_html(&rendered);
    let backlinks: Vec<String> = state
        .index
        .graph
        .backlinks
        .get(&note.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let outgoing_links: Vec<String> = state
        .index
        .graph
        .outgoing_links
        .get(&note.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();

    let sim_cfg = SimilarNotesConfig {
        top: state.similar_top,
        ..SimilarNotesConfig::default()
    };
    let similar = state
        .semantic
        .similar_notes(&state.index, &note.path, &sim_cfg)
        .map(|r| r.similar)
        .unwrap_or_default();

    ApiResponse::json(
        200,
        &serde_json::json!({
            "kind": "note",
            "path": note.path,
            "name": note.name,
            "folder": note.folder,
            "html": safe_html,
            "markdown": note.content,
            "frontmatter": note.frontmatter,
            "tags": note.tags,
            "aliases": note.aliases,
            "headings": note.headings,
            "links": note.links,
            "embeds": note.embeds,
            "tasks": note.tasks,
            "backlinks": backlinks,
            "outgoing_links": outgoing_links,
            "similar": similar,
        }),
    )
}

fn handle_similar(
    raw_target: &str,
    rel: &str,
    req: &ParsedRequest,
    state: &ApiState,
) -> ApiResponse {
    let norm = match validate_api_note_path(raw_target, rel, state.vault_root.as_deref()) {
        Ok(p) => p,
        Err(msg) => return ApiResponse::error(403, &msg),
    };
    let top = req
        .query
        .get("top")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(state.similar_top)
        .clamp(1, 100);
    let cfg = SimilarNotesConfig {
        top,
        ..SimilarNotesConfig::default()
    };
    match state.semantic.similar_notes(&state.index, &norm, &cfg) {
        Ok(report) => ApiResponse::json(200, &serde_json::to_value(report).unwrap_or_default()),
        Err(err) => ApiResponse::error(404, &err.to_string()),
    }
}

fn is_truthy_param(val: Option<&String>) -> bool {
    val.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn handle_search(req: &ParsedRequest, state: &ApiState) -> ApiResponse {
    let q = req.query.get("q").map(String::as_str).unwrap_or("").trim();
    let limit = req
        .query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 200);
    let mode = req.query.get("mode").map(String::as_str).unwrap_or("auto");
    let use_hybrid =
        is_truthy_param(req.query.get("hybrid")) || mode.eq_ignore_ascii_case("hybrid");

    if q.is_empty() {
        return ApiResponse::json(
            200,
            &serde_json::json!({
                "query": q,
                "mode": if use_hybrid { "hybrid" } else { "bm25" },
                "hybrid": use_hybrid,
                "count": 0,
                "hits": [],
            }),
        );
    }

    if use_hybrid {
        let cfg = SemanticSearchConfig {
            limit,
            ..SemanticSearchConfig::default()
        };
        let hits_res = match &state.store {
            Some(store_mutex) => match store_mutex.lock() {
                Ok(guard) => state
                    .semantic
                    .hybrid_search(&state.index, Some(&guard), q, &cfg),
                Err(_) => return ApiResponse::error(500, "store lock error"),
            },
            None => state.semantic.hybrid_search(&state.index, None, q, &cfg),
        };
        return match hits_res {
            Ok(hits) => ApiResponse::json(
                200,
                &serde_json::json!({
                    "query": q,
                    "mode": "hybrid",
                    "hybrid": true,
                    "count": hits.len(),
                    "hits": hits,
                }),
            ),
            Err(err) => ApiResponse::error(400, &err.to_string()),
        };
    }

    let has_obsidian_ops =
        q.contains("tag:") || q.contains("path:") || q.contains("file:") || q.contains("line:");
    if mode.eq_ignore_ascii_case("obsidian") || (mode == "auto" && has_obsidian_ops) {
        return match state.index.search(q) {
            Ok(mut hits) => {
                hits.truncate(limit);
                ApiResponse::json(
                    200,
                    &serde_json::json!({
                        "query": q,
                        "mode": "obsidian",
                        "hybrid": false,
                        "count": hits.len(),
                        "hits": hits,
                    }),
                )
            }
            Err(err) => ApiResponse::error(400, &err.to_string()),
        };
    }

    if let Some(store_mutex) = &state.store {
        let Ok(store) = store_mutex.lock() else {
            return ApiResponse::error(500, "store lock error");
        };
        if let Ok(hits) = store.search_fts(q, limit) {
            return ApiResponse::json(
                200,
                &serde_json::json!({
                    "query": q,
                    "mode": "fts5",
                    "hybrid": false,
                    "count": hits.len(),
                    "hits": hits,
                }),
            );
        }
    }

    // Fallback in-memory BM25-only semantic search
    let cfg = SemanticSearchConfig {
        limit,
        tfidf_weight: 0.0,
        bm25_weight: 1.0,
        ..SemanticSearchConfig::default()
    };
    let hits = state
        .semantic
        .hybrid_search(&state.index, None, q, &cfg)
        .unwrap_or_default();
    ApiResponse::json(
        200,
        &serde_json::json!({
            "query": q,
            "mode": "bm25",
            "hybrid": false,
            "count": hits.len(),
            "hits": hits,
        }),
    )
}

#[derive(Serialize)]
struct ApiGraphNode {
    id: String,
    label: String,
    kind: String,
    folder: String,
    degree: usize,
    in_degree: usize,
    out_degree: usize,
    orphan: bool,
    pagerank: f64,
}

#[derive(Serialize)]
struct ApiGraphEdge {
    source: String,
    target: String,
}

fn handle_graph(state: &ApiState) -> ApiResponse {
    let orphan_set: BTreeSet<&str> = state
        .index
        .graph
        .orphans
        .iter()
        .map(String::as_str)
        .collect();

    let mut nodes: Vec<ApiGraphNode> =
        Vec::with_capacity(state.index.notes.len() + state.index.canvases.len());
    for note in state.index.notes.values() {
        let out_deg = state
            .index
            .graph
            .outgoing_links
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let in_deg = state
            .index
            .graph
            .backlinks
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let pr = state.pagerank_map.get(&note.path).copied().unwrap_or(0.0);
        nodes.push(ApiGraphNode {
            id: note.path.clone(),
            label: note.name.clone(),
            kind: "note".to_string(),
            folder: note.folder.clone(),
            degree: out_deg + in_deg,
            in_degree: in_deg,
            out_degree: out_deg,
            orphan: orphan_set.contains(note.path.as_str()),
            pagerank: pr,
        });
    }

    let mut edges: Vec<ApiGraphEdge> = Vec::new();
    for (src, targets) in &state.index.graph.outgoing_links {
        for dst in targets {
            edges.push(ApiGraphEdge {
                source: src.clone(),
                target: dst.clone(),
            });
        }
    }

    ApiResponse::json(
        200,
        &serde_json::json!({
            "nodes": nodes,
            "edges": edges,
            "pagerank": state.pagerank,
            "stats": {
                "node_count": nodes.len(),
                "edge_count": edges.len(),
                "orphan_count": state.index.graph.orphans.len(),
                "unresolved_link_count": state.index.unresolved_links.len(),
                "cycle_count": state.index.graph.cycles.len(),
            }
        }),
    )
}

fn handle_stats(state: &ApiState) -> ApiResponse {
    let stats = compute_vault_stats(&state.index, None, None);
    ApiResponse::json(200, &serde_json::to_value(stats).unwrap_or_default())
}

fn handle_suggest_links(req: &ParsedRequest, state: &ApiState) -> ApiResponse {
    let min_score = req
        .query
        .get("min_score")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.25);
    let cfg = SuggestLinksConfig {
        min_score,
        ..SuggestLinksConfig::default()
    };
    let report = state.semantic.suggest_links(&state.index, &cfg);
    ApiResponse::json(200, &serde_json::to_value(report).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn http_request(addr: SocketAddr, raw: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(addr).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set timeout");
        stream.write_all(raw.as_bytes()).expect("write request");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).expect("read response");
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head.to_string(), body.to_string())
    }

    #[test]
    fn live_loopback_readonly_api_serves_all_endpoints_and_blocks_traversal_xss_and_writes() {
        let mut files = BTreeMap::new();
        files.insert(
            "Rust.md".to_string(),
            "---\ntags: [rust, systems]\n---\n# Rust\nOwnership and borrow checker ensure memory safety.\nSee [[Memory Safety]].\n<script>alert('xss')</script>\n".to_string(),
        );
        files.insert(
            "Memory Safety.md".to_string(),
            "---\ntags: [rust, safety]\n---\n# Memory Safety\nBorrow checker lifetimes prevent dangling pointers in systems programming.\n".to_string(),
        );
        files.insert(
            "Baking.md".to_string(),
            "# Baking\nSourdough starter flour hydration.\n".to_string(),
        );

        let mut handle = start_vault_api_in_memory(&files, 0).expect("start api");
        let addr = handle.addr();

        // 1. GET /api/health
        let (status, headers, body) =
            http_request(addr, "GET /api/health HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(status, 200);
        assert!(headers.contains("X-Content-Type-Options: nosniff"));
        let health: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(health["status"], "ok");
        assert_eq!(health["read_only"], true);
        assert_eq!(health["note_count"], 3);

        // 2. GET /api/notes
        let (status, _, body) =
            http_request(addr, "GET /api/notes HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(status, 200);
        let notes: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(notes["count"], 3);

        // 3. GET /api/note/Rust.md -> rendered OFM HTML (XSS stripped!) + frontmatter + backlinks + similar notes
        let (status, _, body) = http_request(
            addr,
            "GET /api/note/Rust.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert_eq!(status, 200);
        let note: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(note["path"], "Rust.md");
        let html = note["html"].as_str().unwrap_or("");
        assert!(!html.contains("<script"));
        assert!(note["similar"].as_array().is_some_and(|a| !a.is_empty()));
        assert_eq!(note["similar"][0]["path"], "Memory Safety.md");

        // 4. GET /api/search?q=borrow+checker&hybrid=1
        let (status, _, body) = http_request(
            addr,
            "GET /api/search?q=borrow+checker&hybrid=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert_eq!(status, 200);
        let search: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(search["mode"], "hybrid");
        assert_eq!(search["hybrid"], true);
        assert!(search["count"].as_u64().unwrap_or(0) >= 2);

        // 5. GET /api/graph (nodes + edges + PageRank)
        let (status, _, body) =
            http_request(addr, "GET /api/graph HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(status, 200);
        let graph: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(graph["nodes"].as_array().map(Vec::len), Some(3));
        assert_eq!(graph["edges"].as_array().map(Vec::len), Some(1));
        assert!(graph["pagerank"].as_array().is_some_and(|a| a.len() == 3));

        // 6. GET /api/stats
        let (status, _, body) =
            http_request(addr, "GET /api/stats HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(status, 200);
        let stats: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(stats["note_count"], 3);

        // 7. Strict path traversal rejection (raw & encoded)
        for bad in [
            "GET /api/note/../../etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET /api/note/%2e%2e/%2e%2e/etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET /api/note/..%5csecret.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ] {
            let (st, _, _) = http_request(addr, bad);
            assert_eq!(st, 403, "expected 403 for {bad}");
        }

        // 8. Strict read-only enforcement (POST/PUT/DELETE rejected with 405)
        for bad_method in [
            "POST /api/note HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "PUT /api/note/Rust.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "DELETE /api/note/Rust.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ] {
            let (st, _, _) = http_request(addr, bad_method);
            assert_eq!(st, 405, "expected 405 for {bad_method}");
        }

        handle.shutdown();
    }
}
