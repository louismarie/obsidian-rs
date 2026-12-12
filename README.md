# obsidian-rs — Obsidian Markdown vault search and backlinks in Rust

[![CI and parity checks](https://github.com/louismarie/obsidian-rs/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/louismarie/obsidian-rs/actions/workflows/ci.yml) · [CLI reference](REFERENCE.md) · [Compatibility report](PARITY.md) · [MIT license](LICENSE)

Index a folder of Markdown notes, resolve wikilinks and find missing references. Search the vault with SQLite FTS5, inspect backlinks or publish a static digital garden.

**Index 5,000 linked Markdown notes in 37.09 ms** on a GitHub Actions runner. Median of nine runs with the release binary.

[![Markdown vault indexing benchmark. 100 notes in 2.45 ms, 1,000 notes in 8.44 ms, 5,000 notes in 37.09 ms.](benchmarks/latency.svg)](benchmarks/samples.json)

## Inspect a small vault

With stable Rust and Cargo installed, run these commands in a POSIX shell.

```sh
git clone https://github.com/louismarie/obsidian-rs.git
cd obsidian-rs
cargo build --locked --release --bin obsidian-rs
./target/release/obsidian-rs index examples/vault --json
```

The two notes have two resolved links and one missing reference to `Budget`. Add `Budget.md` and rerun to see the change.

[Example inputs](examples/) · [More commands and examples](REFERENCE.md)

## Performance benchmark

The test builds a fresh index from disk without the persistent cache. Each note links to the next one in a ring. The check requires every note and link to resolve.

| Input | Median | Min–max |
|:---|---:|---:|
| 100 notes | 2.45 ms | 2.25–2.53 ms |
| 1,000 notes | 8.44 ms | 8.10–9.92 ms |
| 5,000 notes | 37.09 ms | 36.17–38.10 ms |

[GitHub Actions run](https://github.com/louismarie/obsidian-rs/actions/runs/49000227562) · [Raw timings](benchmarks/samples.json) · [Benchmark script](scripts/benchmark.py) · [Source at measurement](https://github.com/louismarie/obsidian-rs/tree/4468bc968477720e41885c89fba7b5c311167d3e)

Measured on 2026-12-12 with AMD EPYC 9V45 96-Core Processor, Linux x86_64 and Rust 1.100.1. Each size gets one warm-up and nine timed processes. Elapsed time includes CLI startup, file I/O and output. Compilation, input generation and result checks happen outside the timer. Runner load and filesystem caching can affect results.

To repeat after building, use Python 3.9+ or [run the workflow](https://github.com/louismarie/obsidian-rs/actions/workflows/benchmark.yml).

```sh
python3 scripts/benchmark.py
```

The script saves `samples.json` and `latency.svg` under `target/benchmark/`.

## Compatibility and limits

315 recorded cases cover Markdown syntax, frontmatter, graph queries and publishing. Desktop interactions, Obsidian Sync and third-party plugin execution are separate compatibility targets.

[Browse test cases](parity/manifest.json) · [Read the results](PARITY.md) · [Verification script](scripts/verify-parity.sh)

This independent project has no affiliation with the upstream developers or trademark owners.
