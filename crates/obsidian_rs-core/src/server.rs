use crate::analytics::{compute_pagerank_scores, GraphAnalyticsConfig};
use crate::bases::{is_base_path, parse_base, render_base_view_to_html};
use crate::error::VaultError;
use crate::parser::LinkKind;
use crate::rename::rename_note_in_vault;
use crate::render::{render_dataview_to_html, render_note_to_html, RenderOptions};
use crate::semantic::{
    find_similar_notes, hybrid_semantic_search_with_store, suggest_links, SemanticSearchConfig,
    SimilarNotesConfig, SuggestLinksConfig,
};
use crate::stats::compute_vault_stats;
use crate::store::{sha256_hex, VaultStore};
use crate::templates::{
    atomic_write_file, current_utc_ymdhms, ensure_markdown_ext, expand_template, parse_hm_time,
    parse_iso_date, resolve_confined_vault_path, validate_safe_vault_rel_path, TemplateContext,
};
use crate::watch::{classify_refresh_events, DebouncedPathWatcher};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const EMBEDDED_UI_HTML: &str = include_str!("ui.html");
const MAX_REQUEST_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_HEADER_COUNT: usize = 128;
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const SSE_CHANNEL_CAPACITY: usize = 64;

/// Configuration for the local `obsidian-rs serve` HTTP web app & JSON API server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub vault_root: PathBuf,
    pub host: String,
    pub port: u16,
    /// Interval in milliseconds for the live incremental filesystem watcher (`0` disables polling).
    pub watch_interval_ms: u64,
    /// Enable live OS `notify` watcher daemon mode (`serve --watch`), emitting granular SSE events
    /// (`note_updated`, `note_deleted`, `base_updated`, `base_deleted`, `canvas_updated`, `canvas_deleted`).
    pub watch: bool,
    /// Burst debounce window in milliseconds for the OS filesystem watcher (default: `60`).
    pub debounce_ms: u64,
    /// Enforce strict read-only HTTP API mode (rejects mutating POST/PUT/DELETE with `405`).
    pub read_only: bool,
}

impl ServerConfig {
    pub fn new(vault_root: impl AsRef<Path>, port: u16) -> Self {
        Self {
            vault_root: vault_root.as_ref().to_path_buf(),
            host: "127.0.0.1".to_string(),
            port,
            watch_interval_ms: 500,
            watch: false,
            debounce_ms: 60,
            read_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SseChannelMode {
    Legacy,
    Granular,
    All,
}

#[derive(Debug, Clone)]
struct SseEvent {
    id: u64,
    event: String,
    data: String,
}

struct EventHub {
    next_id: AtomicU64,
    subscribers: Mutex<Vec<(SyncSender<SseEvent>, SseChannelMode)>>,
}

impl EventHub {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    fn subscribe(&self, mode: SseChannelMode) -> mpsc::Receiver<SseEvent> {
        let (tx, rx) = mpsc::sync_channel(SSE_CHANNEL_CAPACITY);
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push((tx, mode));
        }
        rx
    }

    fn publish_with_kind(&self, event_name: &str, payload: &serde_json::Value, granular: bool) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let ev = SseEvent {
            id,
            event: event_name.to_string(),
            data: payload.to_string(),
        };
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|(tx, mode)| {
                let deliver = match mode {
                    SseChannelMode::All => true,
                    SseChannelMode::Granular => granular,
                    SseChannelMode::Legacy => !granular,
                };
                if !deliver {
                    return true;
                }
                match tx.try_send(ev.clone()) {
                    Ok(()) | Err(TrySendError::Full(_)) => true,
                    Err(TrySendError::Disconnected(_)) => false,
                }
            });
        }
    }

    fn publish(&self, event_name: &str, payload: &serde_json::Value) {
        self.publish_with_kind(event_name, payload, false);
    }

    fn publish_granular(&self, event_name: &str, payload: &serde_json::Value) {
        self.publish_with_kind(event_name, payload, true);
    }

    fn clear(&self) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.clear();
        }
    }
}

struct SharedState {
    vault_root: PathBuf,
    store: Mutex<VaultStore>,
    index: RwLock<VaultIndex>,
    write_lock: Mutex<()>,
    events: EventHub,
    default_granular_sse: bool,
    read_only: bool,
    stop: Arc<AtomicBool>,
}

/// Running server handle exposing the bound address and clean shutdown.
pub struct ServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    state: Arc<SharedState>,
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

    /// Gracefully stop the HTTP server, SSE streams, and background watcher threads.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    /// Block the current thread until stopped (used by the CLI `serve` command).
    pub fn wait(mut self) {
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        self.stop.store(true, Ordering::SeqCst);
        self.state.events.clear();
        if let Some(handle) = self.watcher_thread.take() {
            let _ = handle.join();
        }
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.state.events.clear();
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

/// Start the pure-Rust HTTP server + SQLite FTS5 incremental store + live filesystem watcher + SSE hub.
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

    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(SharedState {
        vault_root: config.vault_root.clone(),
        store: Mutex::new(store),
        index: RwLock::new(initial_index),
        write_lock: Mutex::new(()),
        events: EventHub::new(),
        default_granular_sse: config.watch,
        read_only: config.read_only,
        stop: Arc::clone(&stop),
    });

    // Background incremental watcher thread using real OS `notify` + burst debouncer
    // (with graceful fallback to polling if OS watcher initialization is unavailable).
    let watcher_thread = if config.watch || config.watch_interval_ms > 0 {
        let watch_state = Arc::clone(&state);
        let watch_stop = Arc::clone(&stop);
        let debounce_ms = if config.watch {
            config.debounce_ms.clamp(15, 2000)
        } else {
            config
                .debounce_ms
                .min(config.watch_interval_ms.max(25))
                .clamp(15, 500)
        };
        let poll_interval = Duration::from_millis(config.watch_interval_ms.max(50));
        let os_watcher = DebouncedPathWatcher::start(&config.vault_root, debounce_ms).ok();
        Some(thread::spawn(move || {
            if let Some(watcher) = os_watcher {
                while !watch_stop.load(Ordering::SeqCst) {
                    match watcher.recv_timeout(Duration::from_millis(40)) {
                        Ok(paths) if !paths.is_empty() => {
                            if let Ok(stats) = refresh_paths_and_index(&watch_state, &paths) {
                                publish_disk_sync_events(&watch_state, &stats);
                            }
                        }
                        Ok(_) => {}
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                watcher.shutdown();
            } else {
                while !watch_stop.load(Ordering::SeqCst) {
                    thread::sleep(poll_interval);
                    if watch_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stats) = refresh_shared_state(&watch_state) {
                        publish_disk_sync_events(&watch_state, &stats);
                    }
                }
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
        state,
        accept_thread: Some(accept_thread),
        watcher_thread,
    })
}

fn publish_disk_sync_events(state: &SharedState, stats: &crate::store::RefreshStats) {
    if stats.added_or_updated == 0
        && stats.deleted == 0
        && stats.canvases_updated == 0
        && stats.canvases_deleted == 0
        && stats.bases_updated == 0
        && stats.bases_deleted == 0
    {
        return;
    }

    let ts = now_epoch_ms();
    let granular_events = classify_refresh_events(stats, ts);
    for ev in &granular_events {
        state.events.publish_granular(
            ev.event.as_str(),
            &serde_json::json!({
                "event": ev.event.as_str(),
                "path": ev.path,
                "total_notes": stats.total_notes,
                "total_bases": stats.total_bases,
                "timestamp_ms": ts,
            }),
        );
    }

    state.events.publish(
        "vault_change",
        &serde_json::json!({
            "action": "disk_sync",
            "changed_paths": stats.changed_paths,
            "deleted_paths": stats.deleted_paths,
            "total_notes": stats.total_notes,
            "total_bases": stats.total_bases,
            "timestamp_ms": ts,
        }),
    );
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
        || stats.bases_updated > 0
        || stats.bases_deleted > 0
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

fn refresh_paths_and_index(
    state: &SharedState,
    rel_paths: &[String],
) -> Result<crate::store::RefreshStats, VaultError> {
    let mut store = state
        .store
        .lock()
        .map_err(|_| VaultError::Server("store mutex poisoned".into()))?;
    let stats = store.refresh_paths(rel_paths)?;
    if stats.added_or_updated > 0
        || stats.deleted > 0
        || stats.canvases_updated > 0
        || stats.canvases_deleted > 0
        || stats.bases_updated > 0
        || stats.bases_deleted > 0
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
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn html(status: u16, html: &str) -> Self {
        Self {
            status,
            reason: status_reason(status),
            content_type: "text/html; charset=utf-8",
            extra_headers: Vec::new(),
            body: html.as_bytes().to_vec(),
        }
    }

    fn json<T: Serialize>(status: u16, value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(bytes) => Self {
                status,
                reason: status_reason(status),
                content_type: "application/json; charset=utf-8",
                extra_headers: Vec::new(),
                body: bytes,
            },
            Err(e) => Self::error_json(500, &format!("JSON serialization error: {e}")),
        }
    }

    fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    fn with_etag(self, etag: &str) -> Self {
        self.with_header("ETag", format!("\"{etag}\""))
    }

    fn error_json(status: u16, msg: &str) -> Self {
        let payload = serde_json::json!({ "error": msg });
        Self {
            status,
            reason: status_reason(status),
            content_type: "application/json; charset=utf-8",
            extra_headers: Vec::new(),
            body: payload.to_string().into_bytes(),
        }
    }

    fn bytes(status: u16, content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            reason: status_reason(status),
            content_type,
            extra_headers: Vec::new(),
            body,
        }
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        412 => "Precondition Failed",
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

    if req.method == "GET" && req.path == "/api/events" {
        return handle_sse_stream(&mut stream, &req, state);
    }

    let resp = route_request(&req, state);
    write_http_response(&mut stream, &resp)
}

fn handle_sse_stream(
    stream: &mut TcpStream,
    req: &HttpRequest,
    state: &SharedState,
) -> Result<(), std::io::Error> {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let headers = "HTTP/1.1 200 OK\r\n\
Content-Type: text/event-stream; charset=utf-8\r\n\
Cache-Control: no-cache\r\n\
Connection: keep-alive\r\n\
Access-Control-Allow-Origin: *\r\n\
X-Accel-Buffering: no\r\n\r\n";
    stream.write_all(headers.as_bytes())?;

    let note_count = state.index.read().map(|i| i.note_count).unwrap_or(0);
    let sse_mode = match req.query.get("events").map(String::as_str) {
        Some("granular") => SseChannelMode::Granular,
        Some("legacy") => SseChannelMode::Legacy,
        Some("all") => SseChannelMode::All,
        _ if state.default_granular_sse => SseChannelMode::Granular,
        _ => SseChannelMode::Legacy,
    };
    let rx = state.events.subscribe(sse_mode);

    let init_payload = serde_json::json!({
        "status": "connected",
        "note_count": note_count,
        "timestamp_ms": now_epoch_ms(),
    });
    let init_msg = format!("event: connected\ndata: {init_payload}\n\n");
    stream.write_all(init_msg.as_bytes())?;
    stream.flush()?;

    if req.query.contains_key("once") {
        return Ok(());
    }

    let max_events = req
        .query
        .get("max_events")
        .and_then(|s| s.parse::<usize>().ok());
    let mut delivered = 0usize;
    let mut idle_ticks = 0u32;

    while !state.stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(ev) => {
                idle_ticks = 0;
                let frame = format!("id: {}\nevent: {}\ndata: {}\n\n", ev.id, ev.event, ev.data);
                if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
                delivered += 1;
                if max_events.is_some_and(|limit| delivered >= limit) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                idle_ticks += 1;
                if idle_ticks >= 120 {
                    idle_ticks = 0;
                    if stream.write_all(b": heartbeat\n\n").is_err() || stream.flush().is_err() {
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    Ok(())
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

    if request_line.len() > MAX_HEADER_LINE_BYTES {
        return Err(HttpResponse::error_json(400, "request line too long"));
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw_target = parts.next().unwrap_or("/");

    let mut content_length = 0usize;
    let mut headers = BTreeMap::new();
    let mut header_count = 0usize;
    loop {
        let mut header_line = String::new();
        let read_n = reader
            .read_line(&mut header_line)
            .map_err(|e| HttpResponse::error_json(400, &format!("failed to read headers: {e}")))?;
        if read_n == 0 {
            break;
        }
        if header_line.len() > MAX_HEADER_LINE_BYTES {
            return Err(HttpResponse::error_json(400, "header line too long"));
        }
        let trimmed = header_line.trim();
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return Err(HttpResponse::error_json(400, "too many headers"));
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key_lower = k.trim().to_ascii_lowercase();
            let val_trimmed = v.trim().to_string();
            if key_lower == "content-length" {
                match val_trimmed.parse::<u128>() {
                    Ok(len) if len > MAX_REQUEST_BODY_BYTES as u128 => {
                        return Err(HttpResponse::error_json(413, "request body too large"));
                    }
                    Ok(len) => {
                        content_length = len as usize;
                    }
                    Err(_) => {
                        return Err(HttpResponse::error_json(
                            400,
                            "invalid Content-Length header",
                        ));
                    }
                }
            }
            headers.insert(key_lower, val_trimmed);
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
    if raw_path.contains('\0') || raw_path.to_ascii_lowercase().contains("%00") {
        return Err(HttpResponse::error_json(400, "NUL byte forbidden in path"));
    }
    let path = percent_decode(raw_path);
    let query = raw_query.map(parse_query_string).unwrap_or_default();

    Ok(Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    }))
}

fn write_http_response(stream: &mut TcpStream, resp: &HttpResponse) -> Result<(), std::io::Error> {
    let mut extra = String::new();
    for (k, v) in &resp.extra_headers {
        extra.push_str(&format!("{k}: {v}\r\n"));
    }
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, If-Match, If-None-Match\r\nAccess-Control-Expose-Headers: ETag\r\nCache-Control: no-cache\r\n{}Connection: close\r\n\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len(),
        extra
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn route_request(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    if req.method == "OPTIONS" {
        return HttpResponse::bytes(204, "text/plain", Vec::new());
    }
    if state.read_only && req.method != "GET" && req.method != "HEAD" {
        return HttpResponse::error_json(405, "server is running in read-only mode");
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => HttpResponse::html(200, EMBEDDED_UI_HTML),
        ("GET", p) if p.starts_with("/note/") => {
            let rel = p.strip_prefix("/note/").unwrap_or("");
            if !rel.is_empty() && validate_safe_vault_rel_path(rel).is_err() {
                return HttpResponse::error_json(403, "forbidden note path");
            }
            HttpResponse::html(200, EMBEDDED_UI_HTML)
        }
        ("GET", "/api/health") => handle_health(state),
        ("GET", "/api/notes") => handle_list_notes(state),
        ("POST", "/api/note") => handle_create_note(req, state),
        ("GET", p) if p.starts_with("/api/note/") => {
            let note_path = p.strip_prefix("/api/note/").unwrap_or("");
            handle_get_note(note_path, state)
        }
        ("PUT", p) if p.starts_with("/api/note/") => {
            let note_path = p.strip_prefix("/api/note/").unwrap_or("");
            handle_put_note(note_path, req, state)
        }
        ("DELETE", p) if p.starts_with("/api/note/") => {
            let note_path = p.strip_prefix("/api/note/").unwrap_or("");
            handle_delete_note(note_path, req, state)
        }
        ("GET", p) if p.starts_with("/api/canvas/") => {
            let canvas_path = p.strip_prefix("/api/canvas/").unwrap_or("");
            handle_get_note(canvas_path, state)
        }
        ("GET", "/api/search") => handle_search(req, state),
        ("GET", "/api/graph") => handle_graph(state),
        ("GET", "/api/graph/analytics") => handle_graph_analytics(req, state),
        ("GET", "/api/graph/path") => handle_graph_path(req, state),
        ("GET", "/api/stats") => handle_stats(state),
        ("GET", "/api/suggest-links") => handle_suggest_links(req, state),
        ("GET", p) if p.starts_with("/api/similar/") => {
            let note_path = p.strip_prefix("/api/similar/").unwrap_or("");
            handle_similar_note(note_path, req, state)
        }
        ("GET", "/api/bases") => handle_list_bases(state),
        ("POST", "/api/bases/eval") => handle_eval_base(req, state),
        ("GET", p) if p.starts_with("/api/bases/") => {
            let base_path = p.strip_prefix("/api/bases/").unwrap_or("");
            handle_get_base(base_path, req, state)
        }
        ("GET", "/api/dataview") | ("POST", "/api/dataview") => handle_dataview(req, state),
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
            "base_count": idx.bases.len(),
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
    let (norm, _) = match resolve_confined_vault_path(&state.vault_root, raw_path) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    // Also check `.md` variant for escaping symlinks when extension is omitted
    if !norm.to_lowercase().ends_with(".md") && !norm.to_lowercase().ends_with(".canvas") {
        let with_md = format!("{norm}.md");
        if let Err(err) = resolve_confined_vault_path(&state.vault_root, &with_md) {
            return HttpResponse::error_json(403, &err.to_string());
        }
    }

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

    let etag = sha256_hex(note.content.as_bytes());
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
    let similar = find_similar_notes(
        &idx,
        &note.path,
        &SimilarNotesConfig {
            top: 5,
            ..SimilarNotesConfig::default()
        },
    )
    .map(|r| r.similar)
    .unwrap_or_default();

    HttpResponse::json(
        200,
        &serde_json::json!({
            "kind": "note",
            "path": note.path,
            "name": note.name,
            "folder": note.folder,
            "etag": etag,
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
            "similar": similar,
        }),
    )
    .with_etag(&etag)
}

#[derive(Deserialize)]
struct PutNoteReqBody {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    markdown: Option<String>,
    #[serde(default)]
    etag: Option<String>,
}

fn clean_etag(raw: &str) -> String {
    let trimmed = raw.trim();
    let no_weak = trimmed
        .strip_prefix("W/")
        .or_else(|| trimmed.strip_prefix("w/"))
        .unwrap_or(trimmed);
    no_weak.trim().trim_matches('"').to_string()
}

fn handle_put_note(raw_path: &str, req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let Ok(_write_guard) = state.write_lock.lock() else {
        return HttpResponse::error_json(500, "write lock poisoned");
    };

    let safe_rel = match validate_safe_vault_rel_path(raw_path) {
        Ok(p) => ensure_markdown_ext(&p),
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    let (safe_rel, abs_path) = match resolve_confined_vault_path(&state.vault_root, &safe_rel) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };

    let body_str = String::from_utf8_lossy(&req.body);
    let (new_content, body_etag) =
        if let Ok(parsed) = serde_json::from_str::<PutNoteReqBody>(&body_str) {
            match parsed.content.or(parsed.markdown) {
                Some(c) => (c, parsed.etag),
                None => {
                    return HttpResponse::error_json(
                        400,
                        "PUT /api/note JSON body must include 'content' or 'markdown'",
                    )
                }
            }
        } else {
            (body_str.into_owned(), None)
        };

    let expected_etag = req
        .headers
        .get("if-match")
        .map(|v| clean_etag(v))
        .or_else(|| body_etag.map(|v| clean_etag(&v)))
        .filter(|s| !s.is_empty());

    let if_none_match = req
        .headers
        .get("if-none-match")
        .map(|v| clean_etag(v))
        .filter(|s| !s.is_empty());

    let existed = abs_path.is_file();

    if existed {
        let existing_bytes = match fs::read(&abs_path) {
            Ok(b) => b,
            Err(e) => return HttpResponse::error_json(500, &format!("failed to read note: {e}")),
        };
        let current_etag = sha256_hex(&existing_bytes);
        if if_none_match.as_deref() == Some("*")
            || if_none_match.as_deref() == Some(current_etag.as_str())
        {
            return HttpResponse::json(
                412,
                &serde_json::json!({
                    "error": "precondition failed: note already exists (If-None-Match)",
                    "path": safe_rel,
                    "current_etag": current_etag,
                }),
            )
            .with_etag(&current_etag);
        }
        if let Some(exp) = &expected_etag {
            if exp != "*" && exp != &current_etag {
                return HttpResponse::json(
                    412,
                    &serde_json::json!({
                        "error": "precondition failed: note was modified concurrently (ETag mismatch)",
                        "path": safe_rel,
                        "current_etag": current_etag,
                        "expected_etag": exp,
                    }),
                )
                .with_etag(&current_etag);
            }
        }
    } else if let Some(exp) = &expected_etag {
        if exp != "*" {
            return HttpResponse::json(
                412,
                &serde_json::json!({
                    "error": "precondition failed: target note does not exist for If-Match",
                    "path": safe_rel,
                    "expected_etag": exp,
                }),
            );
        }
    }

    if let Err(err) = atomic_write_file(&abs_path, new_content.as_bytes()) {
        return HttpResponse::error_json(500, &err.to_string());
    }

    if let Err(err) = refresh_paths_and_index(state, std::slice::from_ref(&safe_rel)) {
        return HttpResponse::error_json(500, &err.to_string());
    }

    let new_etag = sha256_hex(new_content.as_bytes());
    let action = if existed { "updated" } else { "created" };
    let ts = now_epoch_ms();
    state.events.publish_granular(
        "note_updated",
        &serde_json::json!({
            "event": "note_updated",
            "action": action,
            "path": safe_rel,
            "etag": new_etag,
            "timestamp_ms": ts,
        }),
    );
    state.events.publish(
        "vault_change",
        &serde_json::json!({
            "action": action,
            "path": safe_rel,
            "etag": new_etag,
            "timestamp_ms": ts,
        }),
    );

    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let Some(note) = idx.notes.get(&safe_rel) else {
        return HttpResponse::error_json(500, "note missing after refresh");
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
            "created": !existed,
            "etag": new_etag,
            "html": html,
            "markdown": note.content,
            "frontmatter": note.frontmatter,
            "tags": note.tags,
            "aliases": note.aliases,
            "headings": note.headings,
            "backlinks": backlinks,
            "outgoing_links": outgoing_links,
        }),
    )
    .with_etag(&new_etag)
}

#[derive(Deserialize)]
struct CreateNoteReqBody {
    path: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    variables: BTreeMap<String, String>,
}

fn handle_create_note(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let Ok(_write_guard) = state.write_lock.lock() else {
        return HttpResponse::error_json(500, "write lock poisoned");
    };

    let body_str = String::from_utf8_lossy(&req.body);
    let parsed: CreateNoteReqBody = match serde_json::from_str(&body_str) {
        Ok(v) => v,
        Err(e) => return HttpResponse::error_json(400, &format!("invalid JSON body: {e}")),
    };

    let safe_rel = match validate_safe_vault_rel_path(&parsed.path) {
        Ok(p) => ensure_markdown_ext(&p),
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    let (safe_rel, abs_path) = match resolve_confined_vault_path(&state.vault_root, &safe_rel) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    if abs_path.exists() {
        return HttpResponse::json(
            409,
            &serde_json::json!({
                "error": format!("note already exists: {safe_rel}"),
                "path": safe_rel,
            }),
        );
    }

    let raw_template = if let Some(tpl_raw) = &parsed.template {
        let (tpl_safe, tpl_abs) = match resolve_confined_vault_path(&state.vault_root, tpl_raw) {
            Ok(v) => v,
            Err(err) => return HttpResponse::error_json(403, &err.to_string()),
        };
        if !tpl_abs.is_file() {
            return HttpResponse::error_json(404, &format!("template not found: {tpl_safe}"));
        }
        match fs::read_to_string(&tpl_abs) {
            Ok(s) => s,
            Err(e) => {
                return HttpResponse::error_json(500, &format!("failed to read template: {e}"))
            }
        }
    } else if let Some(c) = parsed.content {
        c
    } else {
        "# {{title}}\n\n".to_string()
    };

    let (cur_y, cur_m, cur_d, cur_hh, cur_mm) = current_utc_ymdhms();
    let date_str = match &parsed.date {
        Some(raw) => match parse_iso_date(raw) {
            Ok((y, m, d)) => format!("{y:04}-{m:02}-{d:02}"),
            Err(err) => return HttpResponse::error_json(400, &err.to_string()),
        },
        None => format!("{cur_y:04}-{cur_m:02}-{cur_d:02}"),
    };
    let time_str = match &parsed.time {
        Some(raw) => match parse_hm_time(raw) {
            Ok((hh, mm)) => format!("{hh:02}:{mm:02}"),
            Err(err) => return HttpResponse::error_json(400, &err.to_string()),
        },
        None => format!("{cur_hh:02}:{cur_mm:02}"),
    };

    let default_title = safe_rel
        .rsplit('/')
        .next()
        .unwrap_or(&safe_rel)
        .trim_end_matches(".md")
        .to_string();
    let title = parsed
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(default_title);

    let mut ctx = TemplateContext::new(title, date_str, time_str);
    ctx.extra = parsed.variables;
    let final_content = expand_template(&raw_template, &ctx);

    if let Err(err) = atomic_write_file(&abs_path, final_content.as_bytes()) {
        return HttpResponse::error_json(500, &err.to_string());
    }

    if let Err(err) = refresh_paths_and_index(state, std::slice::from_ref(&safe_rel)) {
        return HttpResponse::error_json(500, &err.to_string());
    }

    let etag = sha256_hex(final_content.as_bytes());
    let ts = now_epoch_ms();
    state.events.publish_granular(
        "note_updated",
        &serde_json::json!({
            "event": "note_updated",
            "action": "created",
            "path": safe_rel,
            "etag": etag,
            "timestamp_ms": ts,
        }),
    );
    state.events.publish(
        "vault_change",
        &serde_json::json!({
            "action": "created",
            "path": safe_rel,
            "etag": etag,
            "timestamp_ms": ts,
        }),
    );

    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let Some(note) = idx.notes.get(&safe_rel) else {
        return HttpResponse::error_json(500, "note missing after create");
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
        201,
        &serde_json::json!({
            "kind": "note",
            "created": true,
            "path": note.path,
            "name": note.name,
            "folder": note.folder,
            "etag": etag,
            "html": html,
            "markdown": note.content,
            "tags": note.tags,
            "backlinks": backlinks,
            "outgoing_links": outgoing_links,
        }),
    )
    .with_etag(&etag)
}

#[derive(Serialize)]
struct DeleteBrokenLinkItem {
    source: String,
    line: usize,
    raw: String,
    kind: String,
}

fn handle_delete_note(raw_path: &str, req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let Ok(_write_guard) = state.write_lock.lock() else {
        return HttpResponse::error_json(500, "write lock poisoned");
    };

    let safe_rel = match validate_safe_vault_rel_path(raw_path) {
        Ok(p) => ensure_markdown_ext(&p),
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    let (safe_rel, abs_path) = match resolve_confined_vault_path(&state.vault_root, &safe_rel) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    if !abs_path.is_file() {
        return HttpResponse::error_json(404, &format!("note not found: {safe_rel}"));
    }

    if let Some(if_match) = req.headers.get("if-match") {
        let exp = clean_etag(if_match);
        if !exp.is_empty() && exp != "*" {
            let existing_bytes = match fs::read(&abs_path) {
                Ok(b) => b,
                Err(e) => {
                    return HttpResponse::error_json(500, &format!("failed to read note: {e}"))
                }
            };
            let current_etag = sha256_hex(&existing_bytes);
            if exp != current_etag {
                return HttpResponse::json(
                    412,
                    &serde_json::json!({
                        "error": "precondition failed: note modified concurrently before delete",
                        "path": safe_rel,
                        "current_etag": current_etag,
                        "expected_etag": exp,
                    }),
                )
                .with_etag(&current_etag);
            }
        }
    }

    // Collect safe broken-link report before deleting the note
    let (broken_links, affected_files): (Vec<DeleteBrokenLinkItem>, Vec<String>) = {
        let Ok(idx) = state.index.read() else {
            return HttpResponse::error_json(500, "index lock error");
        };
        let mut broken = Vec::new();
        let mut affected = BTreeSet::new();

        for note in idx.notes.values() {
            if note.path == safe_rel {
                continue;
            }
            for link in &note.links {
                if link.resolved_path.as_deref() == Some(safe_rel.as_str()) {
                    affected.insert(note.path.clone());
                    broken.push(DeleteBrokenLinkItem {
                        source: note.path.clone(),
                        line: link.line,
                        raw: link.raw.clone(),
                        kind: match link.kind {
                            LinkKind::Wikilink => "wikilink".to_string(),
                            LinkKind::Markdown => "markdown_link".to_string(),
                        },
                    });
                }
            }
            for embed in &note.embeds {
                if embed.resolved_path.as_deref() == Some(safe_rel.as_str()) {
                    affected.insert(note.path.clone());
                    broken.push(DeleteBrokenLinkItem {
                        source: note.path.clone(),
                        line: embed.line,
                        raw: embed.raw.clone(),
                        kind: "embed".to_string(),
                    });
                }
            }
        }
        for canvas in idx.canvases.values() {
            for fref in &canvas.file_refs {
                if fref.resolved_path.as_deref() == Some(safe_rel.as_str()) {
                    affected.insert(canvas.path.clone());
                    broken.push(DeleteBrokenLinkItem {
                        source: canvas.path.clone(),
                        line: 1,
                        raw: fref.raw_target.clone(),
                        kind: "canvas_file".to_string(),
                    });
                }
            }
        }
        broken.sort_by(|a, b| a.source.cmp(&b.source).then(a.line.cmp(&b.line)));
        (broken, affected.into_iter().collect())
    };

    {
        let Ok(mut store) = state.store.lock() else {
            return HttpResponse::error_json(500, "store mutex poisoned");
        };
        if let Err(e) = fs::remove_file(&abs_path) {
            return HttpResponse::error_json(500, &format!("failed to delete note: {e}"));
        }
        let stats = match store.refresh_paths(std::slice::from_ref(&safe_rel)) {
            Ok(s) => s,
            Err(err) => return HttpResponse::error_json(500, &err.to_string()),
        };
        if stats.added_or_updated > 0
            || stats.deleted > 0
            || stats.canvases_updated > 0
            || stats.canvases_deleted > 0
            || stats.bases_updated > 0
            || stats.bases_deleted > 0
        {
            match store.load_vault_index() {
                Ok(fresh_index) => {
                    let Ok(mut idx_guard) = state.index.write() else {
                        return HttpResponse::error_json(500, "index rwlock poisoned");
                    };
                    *idx_guard = fresh_index;
                }
                Err(err) => return HttpResponse::error_json(500, &err.to_string()),
            }
        }
    }

    let ts = now_epoch_ms();
    state.events.publish_granular(
        "note_deleted",
        &serde_json::json!({
            "event": "note_deleted",
            "path": safe_rel,
            "broken_link_count": broken_links.len(),
            "affected_files": affected_files,
            "timestamp_ms": ts,
        }),
    );
    state.events.publish(
        "vault_change",
        &serde_json::json!({
            "action": "deleted",
            "path": safe_rel,
            "broken_link_count": broken_links.len(),
            "affected_files": affected_files,
            "timestamp_ms": ts,
        }),
    );

    HttpResponse::json(
        200,
        &serde_json::json!({
            "deleted": true,
            "path": safe_rel,
            "broken_links": broken_links,
            "broken_link_count": broken_links.len(),
            "affected_files": affected_files,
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
    let use_hybrid = req.query.get("hybrid").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    }) || mode.eq_ignore_ascii_case("hybrid");

    if q.is_empty() {
        return HttpResponse::json(
            200,
            &serde_json::json!({
                "query": q,
                "mode": if use_hybrid { "hybrid" } else { "fts5" },
                "hybrid": use_hybrid,
                "count": 0,
                "hits": []
            }),
        );
    }

    if use_hybrid {
        let Ok(idx) = state.index.read() else {
            return HttpResponse::error_json(500, "index lock error");
        };
        let Ok(store) = state.store.lock() else {
            return HttpResponse::error_json(500, "store lock error");
        };
        let cfg = SemanticSearchConfig {
            limit,
            ..SemanticSearchConfig::default()
        };
        return match hybrid_semantic_search_with_store(&idx, Some(&store), q, &cfg) {
            Ok(hits) => HttpResponse::json(
                200,
                &serde_json::json!({
                    "query": q,
                    "mode": "hybrid",
                    "hybrid": true,
                    "count": hits.len(),
                    "hits": hits,
                }),
            ),
            Err(err) => HttpResponse::error_json(400, &err.to_string()),
        };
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
    pagerank: f64,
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
    let pr_cfg = GraphAnalyticsConfig::default();
    let pagerank_map = compute_pagerank_scores(
        &idx,
        pr_cfg.damping,
        pr_cfg.max_iterations,
        pr_cfg.tolerance,
    );
    let mut pagerank: Vec<crate::analytics::PageRankEntry> = pagerank_map
        .iter()
        .map(|(path, &score)| crate::analytics::PageRankEntry {
            path: path.clone(),
            score,
            in_degree: idx
                .graph
                .backlinks
                .get(path)
                .map(BTreeSet::len)
                .unwrap_or(0),
            out_degree: idx
                .graph
                .outgoing_links
                .get(path)
                .map(BTreeSet::len)
                .unwrap_or(0),
        })
        .collect();
    pagerank.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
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
            pagerank: pagerank_map.get(&note.path).copied().unwrap_or(0.0),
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
            pagerank: 0.0,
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
            "pagerank": pagerank,
            "orphans": idx.graph.orphans,
            "dead_links": idx.graph.dead_links,
            "cycles": idx.graph.cycles,
        }),
    )
}

fn handle_stats(state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let stats = compute_vault_stats(&idx, None, None);
    HttpResponse::json(200, &serde_json::to_value(stats).unwrap_or_default())
}

fn handle_similar_note(raw_path: &str, req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let (norm, _) = match resolve_confined_vault_path(&state.vault_root, raw_path) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    let top = req
        .query
        .get("top")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(5)
        .clamp(1, 100);
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let cfg = SimilarNotesConfig {
        top,
        ..SimilarNotesConfig::default()
    };
    match find_similar_notes(&idx, &norm, &cfg) {
        Ok(report) => HttpResponse::json(200, &serde_json::to_value(report).unwrap_or_default()),
        Err(err) => HttpResponse::error_json(404, &err.to_string()),
    }
}

fn handle_suggest_links(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let min_score = req
        .query
        .get("min_score")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.25);
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let cfg = SuggestLinksConfig {
        min_score,
        ..SuggestLinksConfig::default()
    };
    let report = suggest_links(&idx, &cfg);
    HttpResponse::json(200, &serde_json::to_value(report).unwrap_or_default())
}

fn handle_graph_analytics(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let mut cfg = GraphAnalyticsConfig::default();
    if let Some(top) = req.query.get("top").and_then(|s| s.parse::<usize>().ok()) {
        cfg.top_n = top.clamp(1, 500);
    }
    if let Some(d) = req.query.get("damping").and_then(|s| s.parse::<f64>().ok()) {
        cfg.damping = d;
    }
    if let Some(it) = req
        .query
        .get("iterations")
        .and_then(|s| s.parse::<usize>().ok())
    {
        cfg.max_iterations = it;
    }
    if let Some(inc) = req.query.get("include_nodes") {
        cfg.include_cluster_nodes = !inc.eq_ignore_ascii_case("false") && inc != "0";
    }
    let report = idx.graph_analytics(&cfg);
    let markdown = report.render_markdown();
    HttpResponse::json(
        200,
        &serde_json::json!({
            "analytics": report,
            "markdown": markdown,
        }),
    )
}

fn handle_graph_path(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let from = req.query.get("from").map(|s| s.trim()).unwrap_or("");
    let to = req.query.get("to").map(|s| s.trim()).unwrap_or("");
    if from.is_empty() || to.is_empty() {
        return HttpResponse::error_json(
            400,
            "GET /api/graph/path requires 'from' and 'to' query parameters",
        );
    }
    let undirected = req
        .query
        .get("undirected")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let res = idx.shortest_path(from, to, undirected);
    HttpResponse::json(200, &res)
}

fn handle_list_bases(state: &SharedState) -> HttpResponse {
    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };
    let bases: Vec<serde_json::Value> = idx
        .bases
        .values()
        .map(|b| {
            let views: Vec<serde_json::Value> = b
                .views
                .iter()
                .map(|v| {
                    serde_json::json!({
                        "name": v.name,
                        "type": v.view_type.as_str(),
                        "limit": v.limit,
                    })
                })
                .collect();
            serde_json::json!({
                "path": b.path,
                "formula_count": b.formulas.len(),
                "views": views,
            })
        })
        .collect();
    HttpResponse::json(
        200,
        &serde_json::json!({
            "count": bases.len(),
            "bases": bases,
        }),
    )
}

fn handle_get_base(raw_path: &str, req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let (norm, abs_path) = match resolve_confined_vault_path(&state.vault_root, raw_path) {
        Ok(v) => v,
        Err(err) => return HttpResponse::error_json(403, &err.to_string()),
    };
    if !is_base_path(&norm) {
        let with_ext = format!("{norm}.base");
        if let Err(err) = resolve_confined_vault_path(&state.vault_root, &with_ext) {
            return HttpResponse::error_json(403, &err.to_string());
        }
    }

    let view_name = req
        .query
        .get("view")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };

    let result = if idx.bases.contains_key(&norm) || idx.bases.contains_key(&format!("{norm}.base"))
    {
        idx.evaluate_base(&norm, view_name)
    } else if abs_path.is_file() {
        match fs::read_to_string(&abs_path) {
            Ok(yaml) => match parse_base(&norm, &yaml) {
                Ok(doc) => {
                    crate::bases::evaluate_base_view(&doc, view_name, &idx.notes, &idx.graph)
                }
                Err(err) => Err(err),
            },
            Err(e) => return HttpResponse::error_json(500, &format!("failed to read base: {e}")),
        }
    } else {
        return HttpResponse::error_json(404, &format!("base not found: {norm}"));
    };

    match result {
        Ok(res) => {
            let markdown = res.render_markdown();
            let html = render_base_view_to_html(&res, &RenderOptions::default());
            HttpResponse::json(
                200,
                &serde_json::json!({
                    "base_path": res.base_path,
                    "view_name": res.view_name,
                    "view_type": res.view_type.as_str(),
                    "result": res,
                    "markdown": markdown,
                    "html": html,
                }),
            )
        }
        Err(err) => HttpResponse::error_json(400, &err.to_string()),
    }
}

#[derive(Deserialize)]
struct BaseEvalReqBody {
    yaml: String,
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

fn handle_eval_base(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let body_str = String::from_utf8_lossy(&req.body);
    let (base_path, yaml, view_name) =
        if let Ok(parsed) = serde_json::from_str::<BaseEvalReqBody>(&body_str) {
            (
                parsed.path.unwrap_or_else(|| "inline.base".to_string()),
                parsed.yaml,
                parsed.view,
            )
        } else {
            (
                "inline.base".to_string(),
                body_str.into_owned(),
                req.query.get("view").cloned(),
            )
        };

    if yaml.trim().is_empty() {
        return HttpResponse::error_json(400, "empty .base YAML specification");
    }

    let Ok(idx) = state.index.read() else {
        return HttpResponse::error_json(500, "index lock error");
    };

    match idx.evaluate_base_yaml(&base_path, &yaml, view_name.as_deref()) {
        Ok(res) => {
            let markdown = res.render_markdown();
            let html = render_base_view_to_html(&res, &RenderOptions::default());
            HttpResponse::json(
                200,
                &serde_json::json!({
                    "base_path": res.base_path,
                    "view_name": res.view_name,
                    "view_type": res.view_type.as_str(),
                    "result": res,
                    "markdown": markdown,
                    "html": html,
                }),
            )
        }
        Err(err) => HttpResponse::error_json(400, &err.to_string()),
    }
}

#[derive(Deserialize)]
struct DataviewReqBody {
    query: String,
}

fn handle_dataview(req: &HttpRequest, state: &SharedState) -> HttpResponse {
    let query = if req.method == "GET" {
        req.query
            .get("q")
            .or_else(|| req.query.get("query"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        let body_str = String::from_utf8_lossy(&req.body);
        match serde_json::from_str::<DataviewReqBody>(&body_str) {
            Ok(parsed) => parsed.query,
            Err(_) => body_str.trim().to_string(),
        }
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
    let Ok(_write_guard) = state.write_lock.lock() else {
        return HttpResponse::error_json(500, "write lock poisoned");
    };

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
                state.events.publish(
                    "vault_change",
                    &serde_json::json!({
                        "action": "renamed",
                        "old_path": report.old_path,
                        "new_path": report.new_path,
                        "files_modified": report.files_modified,
                        "timestamp_ms": now_epoch_ms(),
                    }),
                );
            }
            HttpResponse::json(200, &report)
        }
        Err(err @ VaultError::InvalidPath(_)) => HttpResponse::error_json(403, &err.to_string()),
        Err(err) => HttpResponse::error_json(400, &err.to_string()),
    }
}

fn handle_refresh(state: &SharedState) -> HttpResponse {
    match refresh_shared_state(state) {
        Ok(stats) => {
            if stats.added_or_updated > 0 || stats.deleted > 0 {
                state.events.publish(
                    "vault_change",
                    &serde_json::json!({
                        "action": "refresh",
                        "changed_paths": stats.changed_paths,
                        "deleted_paths": stats.deleted_paths,
                        "total_notes": stats.total_notes,
                        "timestamp_ms": now_epoch_ms(),
                    }),
                );
            }
            HttpResponse::json(200, &stats)
        }
        Err(err) => HttpResponse::error_json(500, &err.to_string()),
    }
}

fn handle_raw_file(rel: &str, state: &SharedState) -> HttpResponse {
    let (norm, candidate) = match resolve_confined_vault_path(&state.vault_root, rel) {
        Ok(v) => v,
        Err(_) => return HttpResponse::error_json(403, "forbidden path"),
    };
    if !candidate.is_file() {
        return HttpResponse::error_json(404, "file not found");
    }
    match fs::read(&candidate) {
        Ok(bytes) => HttpResponse::bytes(200, guess_mime(&norm), bytes),
        Err(_) => HttpResponse::error_json(404, "file unreadable"),
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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
