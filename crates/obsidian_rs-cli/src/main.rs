#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    create_encrypted_snapshot, create_note_from_template, create_or_open_daily_note,
    doctor_directory, export_hugo_vault, export_json_graph, generate_synthetic_vault,
    import_roam_json_to_vault, index_directory, merge_markdown_files, publish_vault,
    refactor_prop_in_vault, refactor_tag_in_vault, rename_note_in_vault, render_base_view_to_html,
    restore_encrypted_snapshot, start_server, start_vault_watch, verify_encrypted_snapshot,
    DailyNoteConfig, GraphAnalyticsConfig, HugoExportConfig, MergeOptions, NewNoteConfig,
    PublishConfig, RenderOptions, RoamImportOptions, ServerConfig, SnapshotCreateOptions,
    SnapshotRestoreOptions, VaultStore, WatchConfig, YamlValue, DEFAULT_KDF_ITERATIONS,
    DEFAULT_MAX_FILES, DEFAULT_MAX_TOTAL_BYTES,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-rs",
    version,
    about = "Native Rust Markdown vault indexer, SQLite FTS5 search, JSON Canvas, Dataview engine & local web companion compatible with Obsidian vaults."
)]
struct Cli {
    /// Print target upstream compatibility info
    #[arg(long)]
    info: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Index a vault directory and print summary statistics, canvases, dead links, orphans, and latency
    Index {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Refresh persistent incremental SQLite FTS5 cache (.obsidian-rs-index.db)
        #[arg(long)]
        cache: bool,
        /// Output structured JSON instead of human-readable summary
        #[arg(long)]
        json: bool,
    },
    /// Search a vault using Obsidian search syntax or instant SQLite FTS5 BM25 ranking
    Search {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Search query string
        query: String,
        /// Use persistent incremental SQLite FTS5 BM25 ranked search
        #[arg(long)]
        fts: bool,
        /// Maximum number of results to return
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Output JSON results
        #[arg(long)]
        json: bool,
    },
    /// Execute a Dataview query (TABLE, LIST, TASK, GROUP BY, FLATTEN) against a vault
    #[command(visible_alias = "dataview")]
    Query {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Dataview query string
        dataview_query: String,
        /// Output JSON instead of Markdown
        #[arg(long)]
        json: bool,
    },
    /// Evaluate Obsidian `.base` database views (filters, computed formulas, table/cards, sort, groupBy, limit)
    Base {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Vault-relative path to a `.base` file (omit or pass --list to list all `.base` files)
        base_file: Option<String>,
        /// Optional view name inside the `.base` file (defaults to the first view)
        #[arg(long)]
        view: Option<String>,
        /// List all `.base` files and their views in the vault
        #[arg(long)]
        list: bool,
        /// Evaluate using the persistent SQLite index cache (.obsidian-rs-index.db)
        #[arg(long)]
        cache: bool,
        /// Render XSS-sanitized HTML instead of Markdown
        #[arg(long)]
        html: bool,
        /// Output structured JSON instead of Markdown
        #[arg(long)]
        json: bool,
    },
    /// Export the vault link graph (DOT/JSON) or run Knowledge Graph analytics (PageRank, clusters, bridges, shortest path)
    Graph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Emit Graphviz DOT format
        #[arg(long)]
        dot: bool,
        /// Compute full Knowledge Graph analytics (PageRank, topic clusters, hubs, bridges, orphans, unresolved links)
        #[arg(long)]
        analytics: bool,
        /// Show top-N PageRank authority notes
        #[arg(long)]
        pagerank: bool,
        /// Show connected components / topic clusters
        #[arg(long)]
        clusters: bool,
        /// Show bridge edges and articulation points
        #[arg(long)]
        bridges: bool,
        /// Number of top entries to return for PageRank & hubs
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// PageRank damping factor (default: 0.85)
        #[arg(long, default_value_t = 0.85)]
        damping: f64,
        /// Maximum PageRank power iterations (default: 50)
        #[arg(long, default_value_t = 50)]
        iterations: usize,
        /// Compute shortest path between two notes (--path FROM TO)
        #[arg(long = "path", num_args = 2, value_names = ["FROM", "TO"])]
        shortest_path: Option<Vec<String>>,
        /// Treat graph links as undirected when computing shortest path
        #[arg(long)]
        undirected: bool,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
        /// Optional graph subcommand (`path <from> <to>`)
        #[command(subcommand)]
        action: Option<GraphSubcommand>,
    },
    /// Run the live incremental OS filesystem watcher daemon syncing .md, .canvas, and .base files into SQLite WAL
    Watch {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Debounce quiet window in milliseconds for filesystem bursts
        #[arg(long, default_value_t = 75)]
        debounce_ms: u64,
        /// Emit newline-delimited JSON events
        #[arg(long)]
        json: bool,
        /// Optional maximum number of change batches before exiting (0 = run indefinitely)
        #[arg(long, default_value_t = 0)]
        max_batches: usize,
    },
    /// Safely rename a note and refactor all wikilinks, embeds, Markdown links, and .canvas references
    Rename {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Current vault-relative path of the note (e.g. Projects/Old.md)
        old_path: String,
        /// New vault-relative path of the note (e.g. Archive/New.md)
        new_path: String,
        /// Preview all rewrites without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Launch the local interactive Obsidian-style web app + JSON API server with live SSE & editor
    Serve {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// TCP port to listen on
        #[arg(long, default_value_t = 4040)]
        port: u16,
        /// Bind host address
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Enable real-time OS filesystem watcher daemon pushing granular SSE events (note_updated, note_deleted, base_updated)
        #[arg(long)]
        watch: bool,
        /// Burst debounce window in milliseconds for OS filesystem watch events
        #[arg(long, default_value_t = 60)]
        debounce_ms: u64,
        /// Incremental watcher polling fallback interval in milliseconds (0 disables polling)
        #[arg(long, default_value_t = 500)]
        watch_ms: u64,
    },
    /// Compile an Obsidian vault into a zero-dependency Obsidian Publish-style static HTML website
    Publish {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output directory for generated static HTML, tags, search-index.json, graph.json & sitemap.xml
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Site title (defaults to vault directory name)
        #[arg(long)]
        title: Option<String>,
        /// Canonical base URL for sitemap.xml (default: https://example.com)
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
        /// Export ONLY notes with frontmatter `publish: true` (always skips `draft: true`)
        #[arg(long)]
        only_publish: bool,
        /// Output structured JSON build report
        #[arg(long)]
        json: bool,
    },
    /// Create or open a daily note with deterministic template expansion ({{date}}, {{time}}, {{title}})
    Daily {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Target ISO date (YYYY-MM-DD); defaults to today UTC
        #[arg(long)]
        date: Option<String>,
        /// Optional vault-relative Markdown template path (e.g. Templates/Daily.md)
        #[arg(long)]
        template: Option<String>,
        /// Vault-relative folder for daily notes (default: Daily)
        #[arg(long, default_value = "Daily")]
        folder: String,
        /// Optional explicit time (HH:MM) for deterministic template expansion
        #[arg(long)]
        time: Option<String>,
        /// Optional custom title override (defaults to YYYY-MM-DD)
        #[arg(long)]
        title: Option<String>,
        /// Output structured JSON result
        #[arg(long)]
        json: bool,
    },
    /// Audit vault health: broken wikilinks, duplicate aliases, invalid YAML, orphaned attachments, circular embeds, unclosed fences/callouts
    Doctor {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output structured JSON report (defaults to Markdown report)
        #[arg(long)]
        json: bool,
        /// Explicitly output Markdown report
        #[arg(long)]
        markdown: bool,
        /// Exit with non-zero status if any issue is detected
        #[arg(long)]
        strict: bool,
    },
    /// Perform a 3-way semantic YAML frontmatter + section-aware Markdown merge
    Merge {
        /// Common ancestor (base) Markdown file
        base: PathBuf,
        /// Local ("ours") Markdown file
        ours: PathBuf,
        /// Remote ("theirs") Markdown file
        theirs: PathBuf,
        /// Optional output file path (writes atomically; prints to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Label for ours conflict markers
        #[arg(long, default_value = "ours")]
        ours_label: String,
        /// Label for theirs conflict markers
        #[arg(long, default_value = "theirs")]
        theirs_label: String,
        /// Include diff3-style `||||||| base` sections inside conflict blocks
        #[arg(long)]
        show_base: bool,
        /// Exit with non-zero status if any conflict remains
        #[arg(long)]
        fail_on_conflict: bool,
        /// Output structured JSON merge report
        #[arg(long)]
        json: bool,
    },
    /// Create, verify, or restore AES-256-GCM encrypted vault snapshots with zip-bomb & path-traversal protection
    Snapshot {
        #[command(subcommand)]
        action: SnapshotSubcommand,
    },
    /// Create a new note from a core/Templater template ({{title}}, {{date:FORMAT}}, <% tp.file.title %>, <% tp.file.folder() %>, <% tp.date.now(...) %>, <% tp.file.cursor() %>)
    New {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Vault-relative path for the new note (e.g. Projects/RFC.md)
        note_path: String,
        /// Optional template name (looked up in Templates/) or vault-relative template path
        #[arg(long)]
        template: Option<String>,
        /// Optional explicit title override (defaults to file stem)
        #[arg(long)]
        title: Option<String>,
        /// Optional explicit ISO date (YYYY-MM-DD); defaults to today UTC
        #[arg(long)]
        date: Option<String>,
        /// Optional explicit time (HH:MM); defaults to current UTC time
        #[arg(long)]
        time: Option<String>,
        /// Merge YAML frontmatter property (`key=value`, repeatable; comma-separated values for `tags`/`aliases`)
        #[arg(long = "prop")]
        props: Vec<String>,
        /// Overwrite existing note at target path
        #[arg(long)]
        overwrite: bool,
        /// Output structured JSON result (including cursor offset/line/col)
        #[arg(long)]
        json: bool,
    },
    /// Atomically refactor tags (#old/nested -> #new/path) or properties (old_key -> new_key) across frontmatter, inline fields, body, Dataview, and .base files
    Refactor {
        #[command(subcommand)]
        action: RefactorSubcommand,
    },
    /// Import a Roam Research JSON export (nested bullets, ((uid)) -> ^uid & [[Note#^uid]], daily pages) into an Obsidian vault
    #[command(name = "import-roam")]
    ImportRoam {
        /// Path to the Roam Research JSON export file
        roam_json: PathBuf,
        /// Target Obsidian vault directory
        target_vault_dir: PathBuf,
        /// Vault-relative folder for converted daily pages (default: Daily)
        #[arg(long, default_value = "Daily")]
        daily_folder: String,
        /// Preview import without writing files to disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON import report
        #[arg(long)]
        json: bool,
    },
    /// Export an Obsidian vault into a Hugo / Astro-compatible Markdown bundle (relative Markdown links + normalized frontmatter)
    #[command(name = "export-hugo")]
    ExportHugo {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output directory for the Hugo/Astro bundle
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Content section under content/ (default: notes; pass "" for root of content/)
        #[arg(long, default_value = "notes")]
        section: String,
        /// Canonical base URL
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
        /// Export ONLY notes with frontmatter `publish: true`
        #[arg(long)]
        only_publish: bool,
        /// Include `draft: true` notes (marked `draft: true` in exported frontmatter)
        #[arg(long)]
        include_drafts: bool,
        /// Output structured JSON export report
        #[arg(long)]
        json: bool,
    },
    /// Export the deterministic vault knowledge graph as JSON (nodes, edges, optional PageRank/clusters/bridges analytics)
    #[command(name = "export-json-graph")]
    ExportJsonGraph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional output JSON file path (prints to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output_file: Option<PathBuf>,
        /// Enrich nodes and edges with PageRank, topic cluster IDs, and Tarjan bridge flags
        #[arg(long)]
        analytics: bool,
    },
    /// Generate a temporary synthetic Obsidian vault and benchmark cold index, FTS5, incremental refresh, Dataview, .base views, PageRank & RSS
    BenchVault {
        /// Number of synthetic Markdown notes to generate and benchmark
        #[arg(long, default_value_t = 100_000)]
        notes: usize,
        /// Output JSON benchmark report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GraphSubcommand {
    /// Compute the shortest path between two notes in the vault knowledge graph
    Path {
        /// Source note path or name
        from: String,
        /// Destination note path or name
        to: String,
        /// Traverse links bidirectionally (undirected)
        #[arg(long)]
        undirected: bool,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SnapshotSubcommand {
    /// Create an authenticated AES-256-GCM encrypted snapshot of a vault
    Create {
        /// Path to the source Obsidian vault directory
        vault_dir: PathBuf,
        /// Destination encrypted snapshot file path (e.g. vault.obrsnap)
        output_file: PathBuf,
        /// Passphrase for PBKDF2-HMAC-SHA256 key derivation
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// PBKDF2-HMAC-SHA256 iterations
        #[arg(long, default_value_t = DEFAULT_KDF_ITERATIONS)]
        iterations: u32,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Decrypt, verify, and restore an encrypted vault snapshot into a confined target directory
    Restore {
        /// Path to the encrypted snapshot file
        snapshot_file: PathBuf,
        /// Target vault directory to restore into
        target_dir: PathBuf,
        /// Passphrase for decryption
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Overwrite existing files in target directory
        #[arg(long)]
        force: bool,
        /// Maximum number of restored files allowed (zip-bomb guard)
        #[arg(long, default_value_t = DEFAULT_MAX_FILES)]
        max_files: usize,
        /// Maximum total uncompressed bytes allowed (zip-bomb guard)
        #[arg(long, default_value_t = DEFAULT_MAX_TOTAL_BYTES)]
        max_bytes: u64,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Authenticate and verify snapshot integrity without extracting files
    Verify {
        /// Path to the encrypted snapshot file
        snapshot_file: PathBuf,
        /// Passphrase for decryption
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Maximum number of files allowed
        #[arg(long, default_value_t = DEFAULT_MAX_FILES)]
        max_files: usize,
        /// Maximum total uncompressed bytes allowed
        #[arg(long, default_value_t = DEFAULT_MAX_TOTAL_BYTES)]
        max_bytes: u64,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum RefactorSubcommand {
    /// Atomically rename a tag (#old/nested -> #new/path) across frontmatter, body, Dataview, and .base files
    Tag {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Existing tag (with or without leading `#`)
        old_tag: String,
        /// Replacement tag (with or without leading `#`)
        new_tag: String,
        /// Preview unified diff without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Atomically rename a property key (old_key -> new_key) across frontmatter, inline fields, Dataview, and .base files
    Prop {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Existing property key name
        old_key: String,
        /// New property key name
        new_key: String,
        /// Preview unified diff without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct IndexSummaryReport {
    vault_dir: String,
    note_count: usize,
    canvas_count: usize,
    resolved_links: usize,
    unresolved_links: Vec<String>,
    resolved_embeds: usize,
    unresolved_embeds: Vec<String>,
    tag_count: usize,
    tags: Vec<String>,
    open_tasks: usize,
    done_tasks: usize,
    in_progress_tasks: usize,
    cancelled_tasks: usize,
    total_tasks: usize,
    orphan_count: usize,
    orphans: Vec<String>,
    cycle_count: usize,
    cycles: Vec<Vec<String>>,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct GraphJsonReport {
    note_count: usize,
    canvas_count: usize,
    outgoing_links: BTreeMap<String, BTreeSet<String>>,
    backlinks: BTreeMap<String, BTreeSet<String>>,
    orphans: Vec<String>,
    cycles: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct BenchVaultReport {
    note_count: usize,
    total_bytes: usize,
    generate_ms: f64,
    cold_index_ms: f64,
    notes_per_sec: f64,
    fts5_cold_build_ms: f64,
    incremental_10_update_ms: f64,
    fts5_search_p50_ms: f64,
    fts5_search_p95_ms: f64,
    dataview_table_ms: f64,
    dataview_task_ms: f64,
    dataview_group_by_ms: f64,
    base_view_ms: f64,
    pagerank_analytics_ms: f64,
    peak_rss_mb: f64,
    resolved_links: usize,
    unresolved_links: usize,
    tags: usize,
    total_tasks: usize,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    if cli.info {
        println!(
            "obsidian-rs {} targeting compatibility with Obsidian (Electron / Markdown Vault Format)",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    let Some(command) = cli.command else {
        println!(
            "obsidian-rs v{} — run `obsidian-rs --help` for subcommands (index, search, query, base, graph, watch, rename, merge, snapshot, new, refactor, import-roam, export-hugo, export-json-graph, serve, publish, daily, doctor, bench-vault).",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    };

    match command {
        Command::Index {
            vault_dir,
            cache,
            json,
        } => {
            let t0 = Instant::now();
            let idx = if cache {
                let mut store = VaultStore::open(&vault_dir)?;
                let _ = store.refresh()?;
                store.load_vault_index()?
            } else {
                index_directory(&vault_dir)?
            };
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let report = IndexSummaryReport {
                vault_dir: vault_dir.display().to_string(),
                note_count: idx.note_count,
                canvas_count: idx.canvases.len(),
                resolved_links: idx.resolved_links,
                unresolved_links: idx.unresolved_links,
                resolved_embeds: idx.resolved_embeds,
                unresolved_embeds: idx.unresolved_embeds,
                tag_count: idx.tags.len(),
                tags: idx.tags,
                open_tasks: idx.open_tasks,
                done_tasks: idx.done_tasks,
                in_progress_tasks: idx.in_progress_tasks,
                cancelled_tasks: idx.cancelled_tasks,
                total_tasks: idx.total_tasks,
                orphan_count: idx.graph.orphans.len(),
                orphans: idx.graph.orphans,
                cycle_count: idx.graph.cycles.len(),
                cycles: idx.graph.cycles,
                elapsed_ms,
            };

            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Vault: {}", report.vault_dir);
                println!(
                    "Notes: {} (Canvases: {})",
                    report.note_count, report.canvas_count
                );
                println!(
                    "Links: {} resolved, {} unresolved",
                    report.resolved_links,
                    report.unresolved_links.len()
                );
                println!(
                    "Embeds: {} resolved, {} unresolved",
                    report.resolved_embeds,
                    report.unresolved_embeds.len()
                );
                println!("Tags: {}", report.tag_count);
                println!(
                    "Tasks: {} total ({} open, {} done, {} in-progress, {} cancelled)",
                    report.total_tasks,
                    report.open_tasks,
                    report.done_tasks,
                    report.in_progress_tasks,
                    report.cancelled_tasks
                );
                println!("Orphans: {}", report.orphan_count);
                println!("Cycles: {}", report.cycle_count);
                println!("Indexed in: {:.2} ms", report.elapsed_ms);

                if !report.unresolved_links.is_empty() {
                    println!("\nUnresolved links:");
                    for link in &report.unresolved_links {
                        println!("  - {link}");
                    }
                }
                if !report.orphans.is_empty() {
                    println!("\nOrphan notes:");
                    for orphan in &report.orphans {
                        println!("  - {orphan}");
                    }
                }
            }
        }

        Command::Search {
            vault_dir,
            query,
            fts,
            limit,
            json,
        } => {
            if fts {
                let mut store = VaultStore::open(&vault_dir)?;
                let _ = store.refresh()?;
                let hits = store.search_fts(&query, limit)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else if hits.is_empty() {
                    println!("No FTS5 matches for query: {query}");
                } else {
                    for hit in &hits {
                        println!("[{:.2}] {} — {}", hit.score, hit.path, hit.snippet);
                    }
                    println!("\n{} matching note(s)", hits.len());
                }
            } else {
                let idx = index_directory(&vault_dir)?;
                let mut hits = idx.search(&query)?;
                hits.truncate(limit);
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else if hits.is_empty() {
                    println!("No matches for query: {query}");
                } else {
                    for hit in &hits {
                        if let Some(snippet) = &hit.snippet {
                            println!("{} — {}", hit.path, snippet);
                        } else {
                            println!("{}", hit.path);
                        }
                    }
                    println!("\n{} matching note(s)", hits.len());
                }
            }
        }

        Command::Query {
            vault_dir,
            dataview_query,
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let result = idx.query_dataview(&dataview_query)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", result.render_markdown());
            }
        }

        Command::Base {
            vault_dir,
            base_file,
            view,
            list,
            cache,
            html,
            json,
        } => {
            if list || base_file.is_none() {
                let idx = if cache {
                    let mut store = VaultStore::open(&vault_dir)?;
                    let _ = store.refresh()?;
                    store.load_vault_index()?
                } else {
                    index_directory(&vault_dir)?
                };
                let items: Vec<serde_json::Value> = idx
                    .bases
                    .values()
                    .map(|b| {
                        serde_json::json!({
                            "path": b.path,
                            "formulas": b.formulas.keys().collect::<Vec<_>>(),
                            "views": b.views.iter().map(|v| serde_json::json!({"name": v.name, "type": v.view_type.as_str()})).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                if json {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else if items.is_empty() {
                    println!("No .base files found in {}", vault_dir.display());
                } else {
                    for b in idx.bases.values() {
                        let vnames: Vec<String> = b
                            .views
                            .iter()
                            .map(|v| format!("{} ({})", v.name, v.view_type.as_str()))
                            .collect();
                        println!(
                            "{} — views: [{}], formulas: {}",
                            b.path,
                            vnames.join(", "),
                            b.formulas.len()
                        );
                    }
                }
            } else if let Some(bfile) = base_file {
                let res = if cache {
                    let mut store = VaultStore::open(&vault_dir)?;
                    let _ = store.refresh()?;
                    store.evaluate_base(&bfile, view.as_deref())?
                } else {
                    let idx = index_directory(&vault_dir)?;
                    idx.evaluate_base(&bfile, view.as_deref())?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if html {
                    println!(
                        "{}",
                        render_base_view_to_html(&res, &RenderOptions::default())
                    );
                } else {
                    print!("{}", res.render_markdown());
                }
            }
        }

        Command::Graph {
            vault_dir,
            dot,
            analytics,
            pagerank,
            clusters,
            bridges,
            top,
            damping,
            iterations,
            shortest_path,
            undirected,
            json,
            action,
        } => {
            let idx = index_directory(&vault_dir)?;
            if let Some(GraphSubcommand::Path {
                from,
                to,
                undirected: sub_undir,
                json: sub_json,
            }) = action
            {
                let res = idx.shortest_path(&from, &to, undirected || sub_undir);
                if json || sub_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.found {
                    println!("{} ({} hop(s))", res.path.join(" -> "), res.hops);
                } else {
                    println!("No path found from '{}' to '{}'", res.from, res.to);
                }
            } else if let Some(pair) = shortest_path {
                let from = pair.first().map(String::as_str).unwrap_or("");
                let to = pair.get(1).map(String::as_str).unwrap_or("");
                let res = idx.shortest_path(from, to, undirected);
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.found {
                    println!("{} ({} hop(s))", res.path.join(" -> "), res.hops);
                } else {
                    println!("No path found from '{}' to '{}'", res.from, res.to);
                }
            } else if analytics || pagerank || clusters || bridges {
                let cfg = GraphAnalyticsConfig {
                    damping,
                    max_iterations: iterations,
                    top_n: top,
                    ..GraphAnalyticsConfig::default()
                };
                let report = idx.graph_analytics(&cfg);
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    print!("{}", report.render_markdown());
                }
            } else if dot {
                print!("{}", idx.to_dot());
            } else {
                let report = GraphJsonReport {
                    note_count: idx.note_count,
                    canvas_count: idx.canvases.len(),
                    outgoing_links: idx.graph.outgoing_links,
                    backlinks: idx.graph.backlinks,
                    orphans: idx.graph.orphans,
                    cycles: idx.graph.cycles,
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
        }

        Command::Watch {
            vault_dir,
            debounce_ms,
            json,
            max_batches,
        } => {
            let mut cfg = WatchConfig::new(&vault_dir);
            cfg.debounce_ms = debounce_ms;
            let daemon = start_vault_watch(cfg)?;
            if !json {
                println!(
                    "Watching {} (notes={}, canvases={}, bases={}, debounce={}ms). Press Ctrl+C to stop.",
                    vault_dir.display(),
                    daemon.initial_stats().total_notes,
                    daemon.initial_stats().total_canvases,
                    daemon.initial_stats().total_bases,
                    debounce_ms
                );
            }
            let mut batches_seen = 0usize;
            loop {
                if let Some(batch) = daemon.recv_timeout(std::time::Duration::from_millis(250)) {
                    if json {
                        println!("{}", serde_json::to_string(&batch)?);
                    } else {
                        for ev in &batch.events {
                            println!(
                                "[{:.2} ms] {} {}",
                                batch.elapsed_ms,
                                ev.event.as_str(),
                                ev.path
                            );
                        }
                    }
                    batches_seen += 1;
                    if max_batches > 0 && batches_seen >= max_batches {
                        break;
                    }
                }
            }
            daemon.shutdown();
        }

        Command::Rename {
            vault_dir,
            old_path,
            new_path,
            dry_run,
            json,
        } => {
            let report = rename_note_in_vault(&vault_dir, &old_path, &new_path, dry_run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                println!("Rename{mode}: {} -> {}", report.old_path, report.new_path);
                println!(
                    "Updated: {} file(s), {} link(s), {} embed(s), {} canvas node(s)",
                    report.files_modified.len(),
                    report.links_updated,
                    report.embeds_updated,
                    report.canvas_nodes_updated
                );
                for rw in &report.rewrites {
                    println!(
                        "  {}:{} [{}] {} => {}",
                        rw.file, rw.line, rw.kind, rw.before, rw.after
                    );
                }
            }
        }

        Command::Serve {
            vault_dir,
            port,
            host,
            watch,
            debounce_ms,
            watch_ms,
        } => {
            let mut cfg = ServerConfig::new(&vault_dir, port);
            cfg.host = host;
            cfg.watch = watch;
            cfg.debounce_ms = debounce_ms;
            cfg.watch_interval_ms = watch_ms;
            let handle = start_server(cfg)?;
            let watch_mode = if watch { " [live watch SSE]" } else { "" };
            println!(
                "obsidian-rs server running at {}{watch_mode} (vault: {})",
                handle.base_url(),
                vault_dir.display()
            );
            println!("Press Ctrl+C to stop.");
            handle.wait();
        }

        Command::Publish {
            vault_dir,
            output_dir,
            title,
            base_url,
            only_publish,
            json,
        } => {
            let site_title = title.unwrap_or_else(|| {
                vault_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "Obsidian Publish".to_string())
            });
            let cfg = PublishConfig {
                site_title,
                base_url,
                only_publish_true: only_publish,
                ..PublishConfig::default()
            };
            let report = publish_vault(&vault_dir, &output_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Published '{}' -> {} in {:.2} ms",
                    report.site_title, report.output_dir, report.elapsed_ms
                );
                println!(
                    "Notes: {} published ({} drafts skipped, {} unpublished skipped)",
                    report.published_notes, report.skipped_drafts, report.skipped_unpublished
                );
                println!(
                    "Generated: {} tag page(s), {} asset(s), {} total file(s) (incl. search-index.json, graph.json, sitemap.xml)",
                    report.tag_pages,
                    report.copied_assets,
                    report.output_files.len()
                );
            }
        }

        Command::Daily {
            vault_dir,
            date,
            template,
            folder,
            time,
            title,
            json,
        } => {
            let cfg = DailyNoteConfig {
                date,
                time,
                folder,
                template_path: template,
                title,
                extra: BTreeMap::new(),
            };
            let res = create_or_open_daily_note(&vault_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                let verb = if res.created {
                    "Created"
                } else {
                    "Opened existing"
                };
                println!(
                    "{verb} daily note: {} ({})",
                    res.path,
                    res.abs_path.display()
                );
            }
        }

        Command::Doctor {
            vault_dir,
            json,
            markdown: _markdown,
            strict,
        } => {
            let report = doctor_directory(&vault_dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.render_markdown());
            }
            if strict && !report.healthy {
                return Err(format!("vault doctor found {} issue(s)", report.total_issues).into());
            }
        }

        Command::Merge {
            base,
            ours,
            theirs,
            output,
            ours_label,
            theirs_label,
            show_base,
            fail_on_conflict,
            json,
        } => {
            let opts = MergeOptions {
                ours_label,
                theirs_label,
                show_base,
                ..MergeOptions::default()
            };
            let res = merge_markdown_files(&base, &ours, &theirs, output.as_deref(), &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if output.is_some() {
                println!(
                    "Merged cleanly={} (frontmatter_conflicts={}, body_conflicts={})",
                    !res.has_conflicts, res.frontmatter_conflicts, res.body_conflicts
                );
            } else {
                print!("{}", res.merged);
            }
            if fail_on_conflict && res.has_conflicts {
                return Err(format!(
                    "merge produced {} conflict(s) ({} frontmatter, {} body)",
                    res.conflicts.len(),
                    res.frontmatter_conflicts,
                    res.body_conflicts
                )
                .into());
            }
        }

        Command::Snapshot { action } => match action {
            SnapshotSubcommand::Create {
                vault_dir,
                output_file,
                passphrase,
                passphrase_env,
                iterations,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotCreateOptions {
                    kdf_iterations: iterations,
                    ..SnapshotCreateOptions::default()
                };
                let report = create_encrypted_snapshot(&vault_dir, &output_file, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Encrypted snapshot created: {} ({} files, {} raw -> {} encrypted bytes, {})",
                        output_file.display(),
                        report.file_count,
                        report.raw_bytes,
                        report.encrypted_bytes,
                        report.cipher
                    );
                }
            }
            SnapshotSubcommand::Restore {
                snapshot_file,
                target_dir,
                passphrase,
                passphrase_env,
                force,
                max_files,
                max_bytes,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotRestoreOptions {
                    max_files,
                    max_total_bytes: max_bytes,
                    overwrite_existing: force,
                    ..SnapshotRestoreOptions::default()
                };
                let report = restore_encrypted_snapshot(&snapshot_file, &target_dir, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Restored {} verified file(s) ({} bytes) -> {}",
                        report.file_count,
                        report.restored_bytes,
                        target_dir.display()
                    );
                }
            }
            SnapshotSubcommand::Verify {
                snapshot_file,
                passphrase,
                passphrase_env,
                max_files,
                max_bytes,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotRestoreOptions {
                    max_files,
                    max_total_bytes: max_bytes,
                    ..SnapshotRestoreOptions::default()
                };
                let report = verify_encrypted_snapshot(&snapshot_file, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Snapshot verified OK: {} file(s), {} uncompressed bytes",
                        report.file_count, report.restored_bytes
                    );
                }
            }
        },

        Command::New {
            vault_dir,
            note_path,
            template,
            title,
            date,
            time,
            props,
            overwrite,
            json,
        } => {
            let mut fm_props = BTreeMap::new();
            for raw in props {
                let Some((k, v)) = raw.split_once('=') else {
                    return Err(format!("invalid --prop '{raw}', expected key=value").into());
                };
                let key = k.trim().to_string();
                let val_str = v.trim();
                let yval = if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "tags" | "aliases" | "cssclasses"
                ) && val_str.contains(',')
                {
                    YamlValue::List(
                        val_str
                            .split(',')
                            .map(|s| YamlValue::String(s.trim().to_string()))
                            .filter(|yv| yv.as_str().is_some_and(|s| !s.is_empty()))
                            .collect(),
                    )
                } else {
                    obsidian_rs_core::yaml::parse_scalar(val_str)
                };
                fm_props.insert(key, yval);
            }
            let cfg = NewNoteConfig {
                note_path,
                template,
                title,
                date,
                time,
                extra: BTreeMap::new(),
                frontmatter_props: fm_props,
                overwrite,
            };
            let res = create_note_from_template(&vault_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("Created note: {} ({})", res.path, res.abs_path.display());
                if let (Some(line), Some(col)) = (res.cursor_line, res.cursor_col) {
                    println!("Cursor position: line {line}, col {col}");
                }
            }
        }

        Command::Refactor { action } => match action {
            RefactorSubcommand::Tag {
                vault_dir,
                old_tag,
                new_tag,
                dry_run,
                json,
            } => {
                let report = refactor_tag_in_vault(&vault_dir, &old_tag, &new_tag, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                    println!(
                        "Refactor tag{mode}: #{} -> #{} ({} file(s), {} replacement(s))",
                        report.old_value,
                        report.new_value,
                        report.files_modified.len(),
                        report.total_replacements
                    );
                    if !report.unified_diff.is_empty() {
                        print!("{}", report.unified_diff);
                    }
                }
            }
            RefactorSubcommand::Prop {
                vault_dir,
                old_key,
                new_key,
                dry_run,
                json,
            } => {
                let report = refactor_prop_in_vault(&vault_dir, &old_key, &new_key, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                    println!(
                        "Refactor prop{mode}: {} -> {} ({} file(s), {} replacement(s))",
                        report.old_value,
                        report.new_value,
                        report.files_modified.len(),
                        report.total_replacements
                    );
                    if !report.unified_diff.is_empty() {
                        print!("{}", report.unified_diff);
                    }
                }
            }
        },

        Command::ImportRoam {
            roam_json,
            target_vault_dir,
            daily_folder,
            dry_run,
            json,
        } => {
            let opts = RoamImportOptions {
                daily_folder,
                dry_run,
                ..RoamImportOptions::default()
            };
            let report = import_roam_json_to_vault(&roam_json, &target_vault_dir, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                println!(
                    "Imported Roam export{mode}: {} page(s) ({} daily), {} block(s), {} block ref(s) resolved",
                    report.pages_imported,
                    report.daily_pages_converted,
                    report.blocks_converted,
                    report.block_refs_resolved
                );
            }
        }

        Command::ExportHugo {
            vault_dir,
            output_dir,
            section,
            base_url,
            only_publish,
            include_drafts,
            json,
        } => {
            let cfg = HugoExportConfig {
                section,
                base_url,
                only_publish_true: only_publish,
                include_drafts,
                ..HugoExportConfig::default()
            };
            let report = export_hugo_vault(&vault_dir, &output_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Exported Hugo/Astro bundle -> {}: {} note(s), {} asset(s), {} link(s) converted ({} drafts skipped)",
                    output_dir.display(),
                    report.exported_notes,
                    report.copied_assets,
                    report.links_converted,
                    report.skipped_drafts
                );
            }
        }

        Command::ExportJsonGraph {
            vault_dir,
            output_file,
            analytics,
        } => {
            let idx = index_directory(&vault_dir)?;
            let graph_export = export_json_graph(&idx, analytics);
            let serialized = serde_json::to_string_pretty(&graph_export)?;
            if let Some(out) = output_file {
                obsidian_rs_core::atomic_write_file(&out, serialized.as_bytes())?;
                println!(
                    "Exported JSON graph ({} nodes, {} edges) -> {}",
                    graph_export.stats.node_count,
                    graph_export.stats.edge_count,
                    out.display()
                );
            } else {
                println!("{serialized}");
            }
        }

        Command::BenchVault { notes, json } => {
            let report = run_scale_benchmark(notes)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Generated {} notes ({:.2} MB) in {:.2} ms",
                    report.note_count,
                    report.total_bytes as f64 / (1024.0 * 1024.0),
                    report.generate_ms
                );
                println!(
                    "Cold in-memory index: {:.2} ms ({:.0} notes/sec)",
                    report.cold_index_ms, report.notes_per_sec
                );
                println!(
                    "SQLite FTS5 cold build: {:.2} ms",
                    report.fts5_cold_build_ms
                );
                println!(
                    "Incremental 10-file update: {:.2} ms",
                    report.incremental_10_update_ms
                );
                println!(
                    "FTS5 BM25 search latency: p50 = {:.3} ms, p95 = {:.3} ms",
                    report.fts5_search_p50_ms, report.fts5_search_p95_ms
                );
                println!(
                    "Dataview query latency: TABLE = {:.2} ms, TASK = {:.2} ms, GROUP BY = {:.2} ms",
                    report.dataview_table_ms, report.dataview_task_ms, report.dataview_group_by_ms
                );
                println!("Obsidian .base view latency: {:.2} ms", report.base_view_ms);
                println!(
                    "Knowledge Graph PageRank + analytics latency: {:.2} ms",
                    report.pagerank_analytics_ms
                );
                println!("Peak RSS: {:.2} MB", report.peak_rss_mb);
                println!(
                    "Graph & metadata: {} resolved links, {} tags, {} tasks",
                    report.resolved_links, report.tags, report.total_tasks
                );
            }
        }
    }

    Ok(())
}

fn run_scale_benchmark(notes: usize) -> Result<BenchVaultReport, Box<dyn std::error::Error>> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "obsidian_rs_bench_{}_{}",
        std::process::id(),
        nonce
    ));

    let gen_t0 = Instant::now();
    let gen_summary = generate_synthetic_vault(&tmp_dir, notes)?;
    let generate_ms = gen_t0.elapsed().as_secs_f64() * 1000.0;

    // 1. Cold parallel in-memory index
    let idx_t0 = Instant::now();
    let idx = index_directory(&tmp_dir)?;
    let cold_index_ms = idx_t0.elapsed().as_secs_f64() * 1000.0;
    let note_count = idx.note_count;
    let resolved_links = idx.resolved_links;
    let unresolved_links = idx.unresolved_links.len();
    let tags = idx.tags.len();
    let total_tasks = idx.total_tasks;

    // 1b. Dataview DQL query latencies over full synthetic vault
    let dv_table_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE status, priority FROM #topic/t3 WHERE status = "active" AND priority <= 2 SORT priority ASC LIMIT 50"#,
    )?;
    let dataview_table_ms = dv_table_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_task_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TASK FROM #topic/t2 WHERE !completed AND due <= "2026-12-15" SORT due ASC LIMIT 50"#,
    )?;
    let dataview_task_ms = dv_task_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_group_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE length(rows) AS count FROM "Projects" GROUP BY status SORT count DESC"#,
    )?;
    let dataview_group_by_ms = dv_group_t0.elapsed().as_secs_f64() * 1000.0;

    // 1c. Obsidian .base view query latency (and/or/not filters + formula + sort + limit)
    let bench_base_yaml = concat!(
        "filters:\n",
        "  and:\n",
        "    - file.inFolder(\"Projects\")\n",
        "    - or:\n",
        "        - status == \"active\"\n",
        "        - priority <= 2\n",
        "    - not:\n",
        "        - status == \"archived\"\n",
        "formulas:\n",
        "  weight: priority * 10 + file.links.length\n",
        "views:\n",
        "  - type: table\n",
        "    name: Top Projects\n",
        "    order:\n",
        "      - file.name\n",
        "      - status\n",
        "      - priority\n",
        "      - formula.weight\n",
        "    sort:\n",
        "      - property: formula.weight\n",
        "        direction: DESC\n",
        "    limit: 50\n",
    );
    let base_t0 = Instant::now();
    let _ = idx.evaluate_base_yaml("Bench.base", bench_base_yaml, None)?;
    let base_view_ms = base_t0.elapsed().as_secs_f64() * 1000.0;

    // 1d. Knowledge Graph PageRank + clusters + bridges analytics latency
    let pr_t0 = Instant::now();
    let gcfg = GraphAnalyticsConfig {
        include_cluster_nodes: false,
        ..GraphAnalyticsConfig::default()
    };
    let _ = idx.graph_analytics(&gcfg);
    let pagerank_analytics_ms = pr_t0.elapsed().as_secs_f64() * 1000.0;

    drop(idx);

    // 2. Cold persistent SQLite FTS5 store build
    let fts_t0 = Instant::now();
    let mut store = VaultStore::open(&tmp_dir)?;
    let _ = store.refresh()?;
    let fts5_cold_build_ms = fts_t0.elapsed().as_secs_f64() * 1000.0;

    // 3. Modify 10 files on disk and measure incremental refresh speed
    let mod_count = notes.min(10);
    let mut modified_rel_paths = Vec::with_capacity(mod_count);
    for i in 0..mod_count {
        let (rel, mut content) = obsidian_rs_core::render_synthetic_note(i, notes);
        content.push_str("\nUpdated sentinel token quantum_benchmark_needle.\n");
        std::fs::write(tmp_dir.join(&rel), content)?;
        modified_rel_paths.push(rel);
    }
    let inc_t0 = Instant::now();
    let inc_stats = store.refresh_paths(&modified_rel_paths)?;
    let incremental_10_update_ms = inc_t0.elapsed().as_secs_f64() * 1000.0;
    if inc_stats.added_or_updated != mod_count {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "expected {} incremental updates, got {}",
            mod_count, inc_stats.added_or_updated
        )
        .into());
    }

    // 4. Measure FTS5 BM25 search p50 / p95 over 50 queries
    let queries = [
        "quantum_benchmark_needle",
        "Synthetic benchmark callout",
        "Note_00042",
        "topic/t3",
        "Open task",
    ];
    let mut latencies_ms: Vec<f64> = Vec::with_capacity(50);
    for run_i in 0..50usize {
        let q = queries[run_i % queries.len()];
        let q_t0 = Instant::now();
        let _ = store.search_fts(q, 20)?;
        latencies_ms.push(q_t0.elapsed().as_secs_f64() * 1000.0);
    }
    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let fts5_search_p50_ms = latencies_ms[latencies_ms.len() / 2];
    let fts5_search_p95_ms = latencies_ms[(latencies_ms.len() * 95) / 100];

    let peak_rss_mb = read_peak_rss_mb();

    drop(store);
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let notes_per_sec = if cold_index_ms > 0.0 {
        (note_count as f64) / (cold_index_ms / 1000.0)
    } else {
        0.0
    };

    Ok(BenchVaultReport {
        note_count,
        total_bytes: gen_summary.total_bytes,
        generate_ms,
        cold_index_ms,
        notes_per_sec,
        fts5_cold_build_ms,
        incremental_10_update_ms,
        fts5_search_p50_ms,
        fts5_search_p95_ms,
        dataview_table_ms,
        dataview_task_ms,
        dataview_group_by_ms,
        base_view_ms,
        pagerank_analytics_ms,
        peak_rss_mb,
        resolved_links,
        unresolved_links,
        tags,
        total_tasks,
    })
}

fn resolve_passphrase(
    direct: Option<String>,
    env_var: Option<String>,
) -> Result<String, Box<dyn std::error::Error>> {
    if let Some(p) = direct {
        if p.is_empty() {
            return Err("passphrase cannot be empty".into());
        }
        return Ok(p);
    }
    if let Some(var) = env_var {
        let val =
            std::env::var(&var).map_err(|_| format!("environment variable '{var}' is not set"))?;
        if val.is_empty() {
            return Err(format!("environment variable '{var}' is empty").into());
        }
        return Ok(val);
    }
    Err("missing passphrase: provide --passphrase <PASS> or --passphrase-env <ENV_VAR>".into())
}

fn read_peak_rss_mb() -> f64 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                if let Some(kb_str) = rest.split_whitespace().next() {
                    if let Ok(kb) = kb_str.parse::<f64>() {
                        return kb / 1024.0;
                    }
                }
            }
        }
    }
    0.0
}
