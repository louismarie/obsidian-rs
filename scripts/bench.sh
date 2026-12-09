#!/usr/bin/env bash
set -euo pipefail

cargo build --release -p obsidian_rs-cli
BIN="./target/release/obsidian-rs"

echo "==> Benchmarking $BIN on 10,000-note synthetic vault"
START_NS=$(date +%s%N)
"$BIN" --version
"$BIN" bench-vault --notes 10000
echo "==> Running parity corpus + disk scale benchmark"
cargo run --release -p obsidian_rs-parity -- bench --notes 10000
END_NS=$(date +%s%N)
ELAPSED_MS=$(( (END_NS - START_NS) / 1000000 ))
echo "Total harness bench elapsed: ${ELAPSED_MS} ms"
