#!/usr/bin/env bash
set -euo pipefail

cargo build --release -p obsidian_rs-cli
BIN="./target/release/obsidian-rs"

echo "==> Benchmarking $BIN on parity fixtures"
START_NS=$(date +%s%N)
"$BIN" --version
cargo run --release -p obsidian_rs-parity -- bench
END_NS=$(date +%s%N)
ELAPSED_MS=$(( (END_NS - START_NS) / 1000000 ))
echo "Total harness bench elapsed: ${ELAPSED_MS} ms"
