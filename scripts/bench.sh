#!/usr/bin/env bash
set -euo pipefail

cargo build --locked --release -p obsidian_rs-cli -p obsidian_rs-parity
BIN="${CARGO_TARGET_DIR:-target}/release/obsidian-rs"

echo "==> Benchmarking $BIN on 200,000-note synthetic vault (cold index, Dataview DQL, .base view, PageRank analytics, SQLite FTS5, incremental 10-file refresh, BM25 search p50, peak RSS)"
"$BIN" --version
"$BIN" bench-vault --notes 200000
echo "==> Running full parity corpus + 200,000-note scale benchmark"
"${CARGO_TARGET_DIR:-target}/release/obsidian_rs-parity" bench --notes 200000
