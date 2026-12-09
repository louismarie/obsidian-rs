use crate::error::VaultError;
use crate::parser::normalize_vault_path;
use crate::rename::rename_note_in_vault;
use crate::render::{render_dataview_to_html, render_note_to_html, RenderOptions};
use crate::store::VaultStore;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const EMBEDDED_UI_HTML: &str = include_str!("ui.html");
const MAX_REQUEST_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Configuration for the local `obsidian-rs serve` HTTP web app & JSON API server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub vault_root: PathBuf,
    pub host: String,
    pub port: u16,
    /// Interval in milliseconds for the live incremental filesystem watcher (`0` disables polling).
    pub watch_interval_ms: u64,
}

impl ServerConfig {
    pub fn new(vault_root: impl AsRef<Path>, port: u16) -> Self {
        Self {
            vault_root: vault_root.as_ref().to_path_buf(),
            host: "127.0.0.1".to_string(),
            port,
            watch_interval_ms: 500,
        }
    }
}

struct SharedState {
    vault_root: PathBuf,
    store: Mutex<VaultStore>,
    index: RwLock<VaultIndex>,
}

/// Running server handle exposing the bound address and clean shutdown.
pub struct ServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    watcher_thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Gracefully stop the HTTP server and background watcher threads.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    /// Block the current thread until stopped (used by the CLI `serve` command).
    pub fn wait(mut self) {
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.watcher_thread.take() {
            let _ = handle.join();
        }
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Poke the listener once so accept wakes up promptly
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.watcher_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Start the pure-Rust HTTP server + SQLite FTS5 incremental store + live filesystem watcher.
pub fn start_server(config: ServerConfig) -> Result<ServerHandle, VaultError> {
    if !config.vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(config.vault_root));
    }

    let mut store = VaultStore::open(&config.vault_root)?;
    let _ = store.refresh()?;
    let initial_index = store.load_vault_index()?;

    let bind_addr = format!("{}:{}", config.host, config.port);
    let listener = TcpListener::bind(&bind_addr)
        .map_err(|e| VaultError::Server(format!("failed to bind {bind_addr}: {e}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| VaultError::Server(format!("failed to read local_addr: {e}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| VaultError::Server(format!("failed to set nonblocking: {e}")))?;

    let state = Arc::new(SharedState {
        vault_root: config.vault_root.clone(),
        store: Mutex::new(store),
        index: RwLock::new(initial_index),
    });

    let stop = Arc::new(AtomicBool::new(false));

    // Background incremental watcher thread
    let watcher_thread = if config.watch_interval_ms > 0 {
        let watch_state = Arc::clone(&state);
        let watch_stop = Arc::clone(&stop);
        let interval = Duration::from_millis(config.watch_interval_ms.max(50));
        Some(thread::spawn(move || {
            while !watch_stop.load(Ordering::SeqCst) {
                thread::sleep(interval);
                if watch_stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = refresh_shared_state(&watch_state);
            }
        }))
    } else {
        None
    };

    // Main accept loop thread
    let accept_state = Arc::clone(&state);
    let accept_stop = Arc::clone(&stop);
    let accept_thread = thread::spawn(move || {
        while !accept_stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    if accept_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let req_state = Arc::clone(&accept_state);
                    thread::spawn(move || {
                        let _ = handle_connection(stream, &req_state);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => {
                    if accept_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
    });

    Ok(ServerHandle {
        addr: local_addr,
        stop,
        accept_thread: Some(accept_thread),
        watcher_thread,
    })
}

fn refresh_shared_state(state: &SharedState) -> Result<crate::store::RefreshStats, VaultError> {
    let mut store = state
        .store
        .lock()
        .map_err(|_| VaultError::Server("store mutex poisoned".into()))?;
    let stats = store.refresh()?;
    if stats.added_or_updated > 0
        || stats.deleted > 0
        || stats.canvases_updated > 0
        || stats.canvases_deleted > 0
    {
        let fresh_index = store.load_vault_index()?;
        let mut idx_guard = state
            .index
            .write()
            .map_err(|_| VaultError::Server("index rwlock poisoned".into()))?;
        *idx_guard = fresh_index;
    }
    Ok(stats)
}

struct HttpRequest {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResponse {
    fn html(status: u16, html: &str) -> Self {
        Self {
            status,
            reason: status_reason(status),
            content_type: "text/html; charset=utf-8",
            body: html.as_bytes().to_vec(),
        }
    }

    fn json<T: Serialize>(status: u16, value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(bytes) => Self {
                status,
                reason: status_reason(status),
                content_type: "application/json; charset=utf-8",
                body: bytes,
            },
            Err(e) => Self::error_json(500, &format!("JSON serialization error: {e}")),
        }
    }

    fn error_json(status: u16, msg: &str) -> Self {
        let payload = serde_json::json!({ "error": msg });
        Self {
            status,
            reason: status_reason(status),
            content_type: "application/json; charset=utf-8",
            body: payload.to_string().into_bytes(),
        }
    }

    fn bytes(status: u16, content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            reason: status_reason(status),
            content_type,
            body,
        }
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

fn handle_connection(mut stream: TcpStream, state: &SharedState) -> Result<(), std::io::Error> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let req = match read_http_request(&stream) {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(()),
        Err(resp) => {
            return write_http_response(&mut stream, &resp);
        }
    };

    let resp = route_request(&req, state);
    write_http_response(&mut stream, &resp)
}

fn read_http_request(stream: &TcpStream) -> Result<Option<HttpRequest>, HttpResponse> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|e| HttpResponse::error_json(400, &format!("failed to read request: {e}")))?;
    if n == 0 {
        return Ok(None);
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw_target = parts.next().unwrap_or("/");

    let mut content_length = 0usize;
    loop {
        let mut header_line = String::new();
        let read_n = reader
            .read_line(&mut header_line)
            .map_err(|e| HttpResponse::error_json(400, &format!("failed to read headers: {e}")))?;
        if read_n == 0 {
            break;
        }
        let trimmed = header_line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = v.trim().parse::<usize>() {
                    content_length = len;
                }
            }
        }
    }

    if content_length > MAX_REQUEST_BODY_BYTES {
        return Err(HttpResponse::error_json(413, "request body too large"));
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| HttpResponse::error_json(400, &format!("failed to read body: {e}")))?;
    }

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let path = percent_decode(raw_path);
    let query = raw_query.map(parse_query_string).unwrap_or_default();

    Ok(Some(HttpRequest {
        method,
        path,
        query,
        body,
    }))
}

fn write_http_response(stream: &mut TcpStream, resp: &HttpResponse) -> Result<(), std::io::Error> {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn route_request(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    if req.method == "OPTIONS" {
        return HttpResponse::bytes(204, "text/plain", Vec::new());
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => HttpResponse::html(200, EMBEDDED_UI_HTML),
        ("GET", p) if p.starts_with("/note/") => HttpResponse::html(200, EMBEDDED_UI_HTML),
        ("GET", "/api/health") => handle_health(state),
        ("GET", "/api/notes") => handle_list_notes(state),
        ("GET", p) if p.starts_with("/api/note/") => {
            let note_path = p.strip_prefix("/api/note/").unwrap_or("");
            handle_get_note(note_path, state)
        }
        ("GET", p) if p.starts_with("/api/canvas/") => {
            let canvas_path = p.strip_prefix("/api/canvas/").unwrap_or("");
            handle_get_note(canvas_path, state)
        }
        ("GET", "/api/search") => handle_search(req, state),
        ("GET", "/api/graph") => handle_graph(state),
        ("POST", "/api/dataview") => handle_dataview(req, state),
        ("POST", "/api/rename") => handle_rename(req, state),
        ("POST", "/api/refresh") => handle_refresh(state),
        ("GET", p) if p.starts_with("/raw/") => {
            let rel = p.strip_prefix("/raw/").unwrap_or("");
            handle_raw_file(rel, state)
        }
        _ => HttpResponse::error_json(
            404,
            &format!("route not found: {} {}", req.method, req.path),
        ),
    }
}

fn handle_health(state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    HttpResponse::json(
        200,
        &serde_json::json!({
            "status": "ok",
            "note_count": idx.note_count,
            "canvas_count": idx.canvases.len(),
            "tag_count": idx.tags.len(),
            "resolved_links": idx.resolved_links,
            "unresolved_links": idx.unresolved_links.len(),
        }),
    )
}

#[derive(Serialize)]
struct NoteSummaryItem {
    path: String,
    name: String,
    folder: String,
    tags: Vec<String>,
    aliases: Vec<String>,
    link_count: usize,
    backlink_count: usize,
    task_count: usize,
}

#[derive(Serialize)]
struct CanvasListItem {
    path: String,
    node_count: usize,
    edge_count: usize,
}

fn handle_list_notes(state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let notes: Vec<NoteSummaryItem> = idx
        .notes
        .values()
        .map(|n| NoteSummaryItem {
            path: n.path.clone(),
            name: n.name.clone(),
            folder: n.folder.clone(),
            tags: n.tags.iter().cloned().collect(),
            aliases: n.aliases.clone(),
            link_count: n.links.len(),
            backlink_count: idx
                .graph
                .backlinks
                .get(&n.path)
                .map(BTreeSet::len)
                .unwrap_or(0),
            task_count: n.tasks.len(),
        })
        .collect();

    let canvases: Vec<CanvasListItem> = idx
        .canvases
        .values()
        .map(|c| CanvasListItem {
            path: c.path.clone(),
            node_count: c.nodes.len(),
            edge_count: c.edges.len(),
        })
        .collect();

    HttpResponse::json(
        200,
        &serde_json::json!({
            "notes": notes,
            "canvases": canvases,
            "stats": {
                "note_count": idx.note_count,
                "canvas_count": idx.canvases.len(),
                "tag_count": idx.tags.len(),
                "resolved_links": idx.resolved_links,
                "unresolved_links": idx.unresolved_links.len(),
                "open_tasks": idx.open_tasks,
                "done_tasks": idx.done_tasks,
                "total_tasks": idx.total_tasks,
            }
        }),
    )
}

fn handle_get_note(raw_path: &str, state: &SharedState) -> HttpResponse {
    let norm = normalize_vault_path(raw_path);
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };

    if let Some(canvas) = idx.canvases.get(&norm) {
        let backlinks: Vec<String> = idx
            .graph
            .backlinks
            .get(&canvas.path)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        let outgoing_links: Vec<String> = idx
            .graph
            .outgoing_links
            .get(&canvas.path)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        return HttpResponse::json(
            200,
            &serde_json::json!({
                "kind": "canvas",
                "path": canvas.path,
                "canvas": canvas,
                "backlinks": backlinks,
                "outgoing_links": outgoing_links,
            }),
        );
    }

    let note = idx.notes.get(&norm).or_else(|| {
        let with_md = format!("{norm}.md");
        idx.notes.get(&with_md)
    });

    let Some(note) = note else {
        return HttpResponse::error_json(404, &format!("note not found: {norm}"));
    };

    let html = render_note_to_html(note, Some(&idx), &RenderOptions::default());
    let backlinks: Vec<String> = idx
        .graph
        .backlinks
        .get(&note.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let outgoing_links: Vec<String> = idx
        .graph
        .outgoing_links
        .get(&note.path)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();

    HttpResponse::json(
        200,
        &serde_json::json!({
            "kind": "note",
            "path": note.path,
            "name": note.name,
            "folder": note.folder,
            "html": html,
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
        }),
    )
}

fn handle_search(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let q = req.query.get("q").map(String::as_str).unwrap_or("").trim();
    let limit = req
        .query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let mode = req.query.get("mode").map(String::as_str).unwrap_or("auto");

    if q.is_empty() {
        return HttpResponse::json(
            200,
            &serde_json::json!({ "query": q, "mode": "fts5", "count": 0, "hits": [] }),
        );
    }

    let has_obsidian_ops =
        q.contains("tag:") || q.contains("path:") || q.contains("file:") || q.contains("line:");

    if mode == "obsidian" || (mode == "auto" && has_obsidian_ops) {
        let Ok(idx) = state.index.read() else {
            return HttpResponse::error_json(500, "index lock error");
        };
        match idx.search(q) {
            Ok(mut hits) => {
                hits.truncate(limit);
                let formatted: Vec<serde_json::Value> = hits
                    .into_iter()
                    .map(|h| {
                        serde_json::json!({
                            "path": h.path,
                            "title": h.name,
                            "score": 1.0,
                            "snippet": h.snippet.unwrap_or_default(),
                            "matching_lines": h.matching_lines,
                        })
                    })
                    .collect();
                HttpResponse::json(
                    200,
                    &serde_json::json!({
                        "query": q,
                        "mode": "obsidian",
                        "count": formatted.len(),
                        "hits": formatted,
                    }),
                )
            }
            Err(err) => HttpResponse::error_json(400, &err.to_string()),
        }
    } else {
        let Ok(store) = state.store.lock() else {
            return HttpResponse::error_json(500, "store lock error");
        };
        match store.search_fts(q, limit) {
            Ok(hits) => HttpResponse::json(
                200,
                &serde_json::json!({
                    "query": q,
                    "mode": "fts5",
                    "count": hits.len(),
                    "hits": hits,
                }),
            ),
            Err(err) => HttpResponse::error_json(400, &err.to_string()),
        }
    }
}

#[derive(Serialize)]
struct GraphNodeDto {
    id: String,
    label: String,
    kind: String,
    folder: String,
    degree: usize,
    orphan: bool,
}

#[derive(Serialize)]
struct GraphEdgeDto {
    source: String,
    target: String,
}

fn handle_graph(state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let orphan_set: BTreeSet<&str> = idx.graph.orphans.iter().map(String::as_str).collect();
    let mut nodes = Vec::with_capacity(idx.notes.len() + idx.canvases.len());
    for note in idx.notes.values() {
        let out_deg = idx
            .graph
            .outgoing_links
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let in_deg = idx
            .graph
            .backlinks
            .get(&note.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        nodes.push(GraphNodeDto {
            id: note.path.clone(),
            label: note.name.clone(),
            kind: "note".to_string(),
            folder: note.folder.clone(),
            degree: out_deg + in_deg,
            orphan: orphan_set.contains(note.path.as_str()),
        });
    }
    for canvas in idx.canvases.values() {
        let out_deg = idx
            .graph
            .outgoing_links
            .get(&canvas.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let in_deg = idx
            .graph
            .backlinks
            .get(&canvas.path)
            .map(BTreeSet::len)
            .unwrap_or(0);
        let label = canvas
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&canvas.path)
            .to_string();
        let folder = canvas
            .path
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        nodes.push(GraphNodeDto {
            id: canvas.path.clone(),
            label,
            kind: "canvas".to_string(),
            folder,
            degree: out_deg + in_deg,
            orphan: false,
        });
    }

    let mut edges = Vec::new();
    for (src, targets) in &idx.graph.outgoing_links {
        for dst in targets {
            edges.push(GraphEdgeDto {
                source: src.clone(),
                target: dst.clone(),
            });
        }
    }

    HttpResponse::json(
        200,
        &serde_json::json!({
            "nodes": nodes,
            "edges": edges,
            "orphans": idx.graph.orphans,
            "dead_links": idx.graph.dead_links,
            "cycles": idx.graph.cycles,
        }),
    )
}

#[derive(Deserialize)]
struct DataviewReqBody {
    query: String,
}

fn handle_dataview(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let body_str = String::from_utf8_lossy(&req.body);
    let query = match serde_json::from_str::<DataviewReqBody>(&body_str) {
        Ok(parsed) => parsed.query,
        Err(_) => body_str.trim().to_string(),
    };
    if query.is_empty() {
        return HttpResponse::error_json(400, "empty dataview query");
    }

    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    match idx.query_dataview(&query) {
        Ok(result) => {
            let markdown = result.render_markdown();
            let html = render_dataview_to_html(&result, "/note/");
            HttpResponse::json(
                200,
                &serde_json::json!({
                    "query": query,
                    "result": result,
                    "markdown": markdown,
                    "html": html,
                }),
            )
        }
        Err(err) => HttpResponse::error_json(400, &err.to_string()),
    }
}

#[derive(Deserialize)]
struct RenameReqBody {
    old_path: String,
    new_path: String,
    #[serde(default)]
    dry_run: bool,
}

fn handle_rename(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let body_str = String::from_utf8_lossy(&req.body);
    let parsed: RenameReqBody = match serde_json::from_str(&body_str) {
        Ok(v) => v,
        Err(e) => return HttpResponse::error_json(400, &format!("invalid JSON body: {e}")),
    };

    match rename_note_in_vault(
        &state.vault_root,
        &parsed.old_path,
        &parsed.new_path,
        parsed.dry_run,
    ) {
        Ok(report) => {
            if !parsed.dry_run {
                let _ = refresh_shared_state(state);
            }
            HttpResponse::json(200, &report)
        }
        Err(err) => HttpResponse::error_json(400, &err.to_string()),
    }
}

fn handle_refresh(state: &SharedState) -> HttpResponse {
    match refresh_shared_state(state) {
        Ok(stats) => HttpResponse::json(200, &stats),
        Err(err) => HttpResponse::error_json(500, &err.to_string()),
    }
}

fn handle_raw_file(rel: &str, state: &SharedState) -> HttpResponse {
    let norm = normalize_vault_path(rel);
    if norm.is_empty() || norm.split('/').any(|s| s == ".." || s.starts_with('.')) {
        return HttpResponse::error_json(403, "forbidden path");
    }
    let candidate = state.vault_root.join(&norm);
    let (Ok(canon_root), Ok(canon_file)) = (
        fs::canonicalize(&state.vault_root),
        fs::canonicalize(&candidate),
    ) else {
        return HttpResponse::error_json(404, "file not found");
    };
    if !canon_file.starts_with(&canon_root) || !canon_file.is_file() {
        return HttpResponse::error_json(403, "forbidden path");
    }
    match fs::read(&canon_file) {
        Ok(bytes) => HttpResponse::bytes(200, guess_mime(&norm), bytes),
        Err(_) => HttpResponse::error_json(404, "file unreadable"),
    }
}

fn guess_mime(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".json") || lower.ends_with(".canvas") {
        "application/json; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn parse_query_string(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((a, b)) => (a, b),
            None => (pair, ""),
        };
        let key = percent_decode(&k.replace('+', " "));
        let val = percent_decode(&v.replace('+', " "));
        map.insert(key, val);
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(v1), Some(v2)) = (hex_val(h1), hex_val(h2)) {
                    out.push((v1 << 4) | v2);
                    i += 3;
                    continue;
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
