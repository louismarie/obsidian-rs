#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{generate_synthetic_vault, index_directory};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-rs",
    version,
    about = "Native Rust Markdown vault indexer, search & Dataview query engine compatible with Obsidian vaults."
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
    /// Index a vault directory and print summary statistics, dead links, orphans, and latency
    Index {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output structured JSON instead of human-readable summary
        #[arg(long)]
        json: bool,
    },
    /// Search a vault using Obsidian search syntax (tag:, path:, file:, line:(...), "phrase", -exclude)
    Search {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Search query string
        query: String,
        /// Output JSON results
        #[arg(long)]
        json: bool,
    },
    /// Execute a Dataview query (TABLE, LIST, or TASK) against a vault
    Query {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Dataview query string
        dataview_query: String,
        /// Output JSON instead of Markdown
        #[arg(long)]
        json: bool,
    },
    /// Export the vault link graph as Graphviz DOT or JSON adjacency structure
    Graph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Emit Graphviz DOT format (defaults to JSON adjacency graph)
        #[arg(long)]
        dot: bool,
    },
    /// Generate a temporary synthetic Obsidian vault and benchmark indexing latency & throughput
    BenchVault {
        /// Number of synthetic Markdown notes to generate and index
        #[arg(long, default_value_t = 10_000)]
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
    index_ms: f64,
    notes_per_sec: f64,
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
            "obsidian-rs v{} — run `obsidian-rs --help` for subcommands (index, search, query, graph, bench-vault).",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    };

    match command {
        Command::Index { vault_dir, json } => {
            let t0 = Instant::now();
            let idx = index_directory(&vault_dir)?;
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let report = IndexSummaryReport {
                vault_dir: vault_dir.display().to_string(),
                note_count: idx.note_count,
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
                println!("Notes: {}", report.note_count);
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
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let hits = idx.search(&query)?;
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
                    outgoing_links: idx.graph.outgoing_links,
                    backlinks: idx.graph.backlinks,
                    orphans: idx.graph.orphans,
                    cycles: idx.graph.cycles,
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
        }

        Command::BenchVault { notes, json } => {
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

            let idx_t0 = Instant::now();
            let idx_res = index_directory(&tmp_dir);
            let index_ms = idx_t0.elapsed().as_secs_f64() * 1000.0;

            let _ = std::fs::remove_dir_all(&tmp_dir);
            let idx = idx_res?;

            let notes_per_sec = if index_ms > 0.0 {
                (idx.note_count as f64) / (index_ms / 1000.0)
            } else {
                0.0
            };

            let report = BenchVaultReport {
                note_count: idx.note_count,
                total_bytes: gen_summary.total_bytes,
                generate_ms,
                index_ms,
                notes_per_sec,
                resolved_links: idx.resolved_links,
                unresolved_links: idx.unresolved_links.len(),
                tags: idx.tags.len(),
                total_tasks: idx.total_tasks,
            };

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
                    "Indexed {} notes in {:.2} ms ({:.0} notes/sec)",
                    report.note_count, report.index_ms, report.notes_per_sec
                );
                println!(
                    "Graph & metadata: {} resolved links, {} tags, {} tasks",
                    report.resolved_links, report.tags, report.total_tasks
                );
            }
        }
    }

    Ok(())
}
