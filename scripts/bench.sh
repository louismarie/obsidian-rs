#!/usr/bin/env bash
set -euo pipefail

cargo build --release -p obsidian_rs-cli
BIN="./target/release/obsidian-rs"

echo "==> Benchmarking $BIN on 100,000-note synthetic vault (cold index, Dataview DQL, .base view, PageRank analytics, SQLite FTS5, incremental 10-file refresh, BM25 search p50, peak RSS)"
START_NS=$(date +%s%N)
"$BIN" --version
"$BIN" bench-vault --notes 100000
echo "==> Running full parity corpus + 100,000-note scale benchmark"
cargo run --release -p obsidian_rs-parity -- bench --notes 100000
END_NS=$(date +%s%N)
ELAPSED_MS=$(( (END_NS - START_NS) / 1000000 ))
echo "Total harness bench elapsed: ${ELAPSED_MS} ms"
