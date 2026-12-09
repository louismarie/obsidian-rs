use crate::bases::is_base_path;
use crate::canvas::is_canvas_path;
use crate::error::VaultError;
use crate::parser::normalize_vault_path;
use crate::store::{RefreshStats, VaultStore};
use notify::{Config as NotifyConfig, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Granular event classification emitted by the live filesystem watcher and SSE stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    NoteUpdated,
    NoteDeleted,
    BaseUpdated,
    BaseDeleted,
    CanvasUpdated,
    CanvasDeleted,
}

impl WatchEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            WatchEventKind::NoteUpdated => "note_updated",
            WatchEventKind::NoteDeleted => "note_deleted",
            WatchEventKind::BaseUpdated => "base_updated",
            WatchEventKind::BaseDeleted => "base_deleted",
            WatchEventKind::CanvasUpdated => "canvas_updated",
            WatchEventKind::CanvasDeleted => "canvas_deleted",
        }
    }
}

/// Single classified file update event produced after incremental SQLite WAL synchronization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFileEvent {
    pub event: WatchEventKind,
    pub path: String,
    pub timestamp_ms: u64,
}

/// Debounced batch of incremental watcher updates synchronized into SQLite WAL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchBatch {
    pub events: Vec<WatchFileEvent>,
    pub stats: RefreshStats,
    pub elapsed_ms: f64,
}

/// Configuration for the live incremental OS filesystem watcher daemon.
#[derive(Debug, Clone)]
pub struct WatchConfig {
    pub vault_root: PathBuf,
    /// Burst debounce quiet window in milliseconds (default: `75`).
    pub debounce_ms: u64,
    /// Optional custom SQLite database path (defaults to `<vault>/.obsidian-rs-index.db`).
    pub db_path: Option<PathBuf>,
}

impl WatchConfig {
    pub fn new(vault_root: impl AsRef<Path>) -> Self {
        Self {
            vault_root: vault_root.as_ref().to_path_buf(),
            debounce_ms: 75,
            db_path: None,
        }
    }
}

/// Classify all changed and deleted paths from a `RefreshStats` into deterministic granular events.
pub fn classify_refresh_events(stats: &RefreshStats, timestamp_ms: u64) -> Vec<WatchFileEvent> {
    let mut events = Vec::with_capacity(stats.changed_paths.len() + stats.deleted_paths.len());

    for path in &stats.changed_paths {
        let kind = if is_base_path(path) {
            WatchEventKind::BaseUpdated
        } else if is_canvas_path(path) {
            WatchEventKind::CanvasUpdated
        } else {
            WatchEventKind::NoteUpdated
        };
        events.push(WatchFileEvent {
            event: kind,
            path: path.clone(),
            timestamp_ms,
        });
    }

    for path in &stats.deleted_paths {
        let kind = if is_base_path(path) {
            WatchEventKind::BaseDeleted
        } else if is_canvas_path(path) {
            WatchEventKind::CanvasDeleted
        } else {
            WatchEventKind::NoteDeleted
        };
        events.push(WatchFileEvent {
            event: kind,
            path: path.clone(),
            timestamp_ms,
        });
    }

    events
}

/// Low-level OS filesystem watcher (`notify`) with burst debouncer emitting deduplicated
/// vault-relative `.md`, `.canvas`, and `.base` path batches.
pub struct DebouncedPathWatcher {
    stop: Arc<AtomicBool>,
    _watcher: Option<RecommendedWatcher>,
    debouncer_thread: Option<JoinHandle<()>>,
    rx: Receiver<Vec<String>>,
}

impl DebouncedPathWatcher {
    /// Start an OS-level recursive filesystem watcher on `vault_root` with burst debouncing.
    pub fn start(vault_root: &Path, debounce_ms: u64) -> Result<Self, VaultError> {
        if !vault_root.is_dir() {
            return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
        }
        let canon_root = fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.to_path_buf());
        let raw_root = vault_root.to_path_buf();

        let (raw_tx, raw_rx) = mpsc::channel::<Result<Event, notify::Error>>();
        let mut watcher = RecommendedWatcher::new(
            move |res| {
                let _ = raw_tx.send(res);
            },
            NotifyConfig::default(),
        )
        .map_err(|e| VaultError::Watch(format!("failed to create OS watcher: {e}")))?;

        watcher
            .watch(&canon_root, RecursiveMode::Recursive)
            .map_err(|e| {
                VaultError::Watch(format!(
                    "failed to watch vault {}: {e}",
                    canon_root.display()
                ))
            })?;

        let (batch_tx, batch_rx) = mpsc::channel::<Vec<String>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let debounce = Duration::from_millis(debounce_ms.clamp(15, 2000));
        let max_burst_wait = debounce.saturating_mul(4).max(Duration::from_millis(200));

        let debouncer_thread = thread::spawn(move || {
            let mut pending: BTreeSet<String> = BTreeSet::new();
            let mut first_event_at: Option<Instant> = None;

            while !stop_flag.load(Ordering::SeqCst) {
                let wait = if pending.is_empty() {
                    Duration::from_millis(40)
                } else {
                    debounce
                };

                match raw_rx.recv_timeout(wait) {
                    Ok(Ok(event)) => {
                        let mut added_any = false;
                        for p in &event.paths {
                            if let Some(rel) = extract_watched_rel_path(&canon_root, &raw_root, p) {
                                pending.insert(rel);
                                added_any = true;
                            } else if p.is_dir() && !has_hidden_component(p, &canon_root) {
                                // Directory created or moved into vault: scan watched files inside
                                collect_watched_files_in_dir(&canon_root, p, &mut pending);
                                added_any = !pending.is_empty();
                            }
                        }
                        if added_any && first_event_at.is_none() {
                            first_event_at = Some(Instant::now());
                        }
                        if let Some(start) = first_event_at {
                            if !pending.is_empty() && start.elapsed() >= max_burst_wait {
                                let batch: Vec<String> = pending.iter().cloned().collect();
                                pending.clear();
                                first_event_at = None;
                                if batch_tx.send(batch).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(RecvTimeoutError::Timeout) => {
                        if !pending.is_empty() {
                            let batch: Vec<String> = pending.iter().cloned().collect();
                            pending.clear();
                            first_event_at = None;
                            if batch_tx.send(batch).is_err() {
                                break;
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        if !pending.is_empty() {
                            let batch: Vec<String> = pending.iter().cloned().collect();
                            let _ = batch_tx.send(batch);
                        }
                        break;
                    }
                }
            }
        });

        Ok(Self {
            stop,
            _watcher: Some(watcher),
            debouncer_thread: Some(debouncer_thread),
            rx: batch_rx,
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Vec<String>, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self._watcher.take();
        if let Some(handle) = self.debouncer_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DebouncedPathWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Running live incremental vault watcher daemon backed by SQLite WAL (`VaultStore`) + `notify`.
pub struct VaultWatchDaemon {
    stop: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
    batch_rx: Receiver<WatchBatch>,
    initial_stats: RefreshStats,
}

impl VaultWatchDaemon {
    /// Initial synchronization statistics collected when the daemon booted.
    pub fn initial_stats(&self) -> &RefreshStats {
        &self.initial_stats
    }

    /// Wait up to `timeout` for the next debounced incremental watch batch.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<WatchBatch> {
        self.batch_rx.recv_timeout(timeout).ok()
    }

    /// Non-blocking poll for the next debounced watch batch.
    pub fn try_recv(&self) -> Option<WatchBatch> {
        self.batch_rx.try_recv().ok()
    }

    /// Gracefully stop the OS watcher and background SQLite updater thread.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VaultWatchDaemon {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Start a standalone live incremental filesystem `watch` daemon that synchronizes `.md`,
/// `.canvas`, and `.base` file changes into SQLite WAL and yields classified `WatchBatch` events.
pub fn start_vault_watch(config: WatchConfig) -> Result<VaultWatchDaemon, VaultError> {
    if !config.vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(config.vault_root));
    }

    let mut store = match &config.db_path {
        Some(db) => VaultStore::open_with_db_path(&config.vault_root, db)?,
        None => VaultStore::open(&config.vault_root)?,
    };
    let initial_stats = store.refresh()?;

    let path_watcher = DebouncedPathWatcher::start(&config.vault_root, config.debounce_ms)?;
    let (batch_tx, batch_rx) = mpsc::channel::<WatchBatch>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let worker_thread = thread::spawn(move || {
        while !stop_flag.load(Ordering::SeqCst) {
            match path_watcher.recv_timeout(Duration::from_millis(50)) {
                Ok(paths) if !paths.is_empty() => {
                    let t0 = Instant::now();
                    if let Ok(stats) = store.refresh_paths(&paths) {
                        let ts = now_epoch_ms();
                        let events = classify_refresh_events(&stats, ts);
                        if !events.is_empty() {
                            let batch = WatchBatch {
                                events,
                                stats,
                                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                            };
                            if batch_tx.send(batch).is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        path_watcher.shutdown();
    });

    Ok(VaultWatchDaemon {
        stop,
        worker_thread: Some(worker_thread),
        batch_rx,
        initial_stats,
    })
}

fn extract_watched_rel_path(canon_root: &Path, raw_root: &Path, abs: &Path) -> Option<String> {
    let rel_path = abs
        .strip_prefix(canon_root)
        .or_else(|_| abs.strip_prefix(raw_root))
        .ok()?;

    // Reject hidden dotfiles/directories (.obsidian, .git, .obsidian-rs-index.db*, temp files)
    for comp in rel_path.components() {
        if let Component::Normal(os) = comp {
            if os.to_string_lossy().starts_with('.') {
                return None;
            }
        }
    }

    let rel_str = normalize_vault_path(&rel_path.to_string_lossy());
    if rel_str.is_empty() {
        return None;
    }

    if is_watched_vault_file(&rel_str) {
        Some(rel_str)
    } else {
        None
    }
}

fn has_hidden_component(abs: &Path, canon_root: &Path) -> bool {
    let Ok(rel) = abs.strip_prefix(canon_root) else {
        return true;
    };
    rel.components().any(|c| match c {
        Component::Normal(os) => os.to_string_lossy().starts_with('.'),
        _ => false,
    })
}

fn collect_watched_files_in_dir(canon_root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_watched_files_in_dir(canon_root, &path, out);
        } else if path.is_file() {
            if let Some(rel) = extract_watched_rel_path(canon_root, canon_root, &path) {
                out.insert(rel);
            }
        }
    }
}

/// Returns `true` for `.md`, `.canvas`, and `.base` vault files tracked by the live watcher.
pub fn is_watched_vault_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".canvas") || lower.ends_with(".base")
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
