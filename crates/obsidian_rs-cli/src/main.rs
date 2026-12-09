#![forbid(unsafe_code)]

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-rs",
    version,
    about = "Native Rust Markdown vault indexer, query engine, and app core compatible with Obsidian vaults."
)]
struct Cli {
    /// Print target upstream compatibility info
    #[arg(long)]
    info: bool,
}

fn main() {
    let cli = Cli::parse();
    if cli.info {
        println!(
            "obsidian-rs targeting compatibility with Obsidian (Electron / Markdown Vault Format)"
        );
    } else {
        println!("obsidian-rs v0.1.0 — run `cargo run -p obsidian_rs-parity -- verify` for the differential parity harness.");
    }
}
