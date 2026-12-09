#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    create_or_open_daily_note, doctor_directory, generate_synthetic_vault, index_directory,
    publish_vault, rename_note_in_vault, start_server, DailyNoteConfig, PublishConfig,
    ServerConfig, VaultStore,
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
    /// Export the vault link graph (including .canvas backlinks) as Graphviz DOT or JSON
    Graph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Emit Graphviz DOT format (defaults to JSON adjacency graph)
        #[arg(long)]
        dot: bool,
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
        /// Incremental watcher polling interval in milliseconds (0 disables polling)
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
    /// Generate a temporary synthetic Obsidian vault and benchmark cold index, FTS5, incremental refresh, Dataview & RSS
    BenchVault {
        /// Number of synthetic Markdown notes to generate and benchmark
        #[arg(long, default_value_t = 50_000)]
        notes: usize,
        /// Output JSON benchmark report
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
            "obsidian-rs v{} — run `obsidian-rs --help` for subcommands (index, search, query, graph, rename, serve, publish, daily, doctor, bench-vault).",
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

        Command::Graph { vault_dir, dot } => {
            let idx = index_directory(&vault_dir)?;
            if dot {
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
            watch_ms,
        } => {
            let mut cfg = ServerConfig::new(&vault_dir, port);
            cfg.host = host;
            cfg.watch_interval_ms = watch_ms;
            let handle = start_server(cfg)?;
            println!(
                "obsidian-rs server running at {} (vault: {})",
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
        peak_rss_mb,
        resolved_links,
        unresolved_links,
        tags,
        total_tasks,
    })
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
