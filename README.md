# obsidian-rs

> **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
> Not affiliated with or endorsed by the upstream project or trademark holders.

Native Rust Markdown vault indexer, full-text search & Dataview query engine, and link-graph core compatible with Obsidian vaults.
**Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on vaults with 10,000+ notes. `obsidian-rs` indexes **10,000 notes in ~181–197 ms (~51,000–55,000 notes/sec)** in pure, `#![forbid(unsafe_code)]` Rust.

---

## Copy-Paste Prompt to Accelerate Development (Claude Code / Codex / Gemini CLI / Antigravity / Cursor)

Paste this prompt directly into your coding agent after cloning the repo to implement the next highest-impact feature and prove 100% parity automatically:

```text
Clone and work on https://github.com/louismarie/obsidian-rs.

1. Read AGENTS.md, PARITY.md, and parity/manifest.json first.
2. Run `./scripts/verify-parity.sh` to see the current parity score, failing/unimplemented cases, and stability checks.
3. Pick the highest-priority unimplemented parity category from PARITY.md (or add real edge-case fixtures recorded from the upstream oracle: `obsidian-rs index /path/to/vault`).
4. Implement the missing behavior in pure, idiomatic Rust inside `crates/obsidian_rs-core` and wire it into `crates/obsidian_rs-cli`:
   - Zero `unsafe` code, zero `.unwrap()`/`.expect()` in library code, deterministic outputs.
   - Add unit tests, proptest fuzz/property tests, and differential parity cases proving exact behavioral equivalence.
5. Run `./scripts/verify-parity.sh` (which runs `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, the differential parity harness, and updates `PARITY.md`).
6. Do not mark the task done until every gate passes with zero regressions. Open a PR with the before/after PARITY.md diff and benchmark numbers (`./scripts/bench.sh`).
```

---

## Measured 10,000-Note Scale Benchmark

Measured with `./scripts/bench.sh` (`cargo build --release`, 8-thread Linux x86_64):

| Workload | Notes | Vault Size | Latency | Throughput | Graph & Metadata |
|---|---:|---:|---:|---:|---|
| `obsidian-rs bench-vault --notes 10000` (on-disk parallel scan + full OFM parse + link graph) | 10,000 | 3.20 MB | **196.63 ms** | **50,857 notes/sec** | 20,000 resolved links, 21 tags, 20,000 tasks |
| `obsidian_rs-parity bench --notes 10000` (on-disk scale benchmark) | 10,000 | 3.20 MB | **181.39 ms** | **55,130 notes/sec** | 20,000 resolved links, backlinks, orphans & cycles |
| `obsidian_rs-parity verify --strict` (16 fixtures incl. 2,000-note scale gate, 10-run average) | 2,000+ | — | **35.56 ms/run** | **16/16 (100.0%)** | Full OFM + search + Dataview + graph invariants |

---

## CLI Usage

```bash
# Build release binary
cargo build --release -p obsidian_rs-cli

# Index a vault directory (summary stats, unresolved links, orphans, cycles, latency)
obsidian-rs index /path/to/vault [--json]

# Search with Obsidian search syntax (tag:, path:, file:, line:(), "phrase", OR, -exclude)
obsidian-rs search /path/to/vault 'tag:#rust path:"Projects/" line:(async runtime) -archived'

# Run Dataview queries (TABLE / LIST / TASK with FROM / WHERE / SORT / LIMIT)
obsidian-rs query /path/to/vault 'TABLE status, priority FROM #work OR "Projects" WHERE status = "active" AND priority <= 2 SORT priority ASC LIMIT 50'

# Export resolved link graph as Graphviz DOT or JSON adjacency structure
obsidian-rs graph /path/to/vault --dot

# Generate a temporary 10,000-note synthetic vault and benchmark indexing speed
obsidian-rs bench-vault --notes 10000
```

---

## Parity & Stability Verification Harness

Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`) and **property-based stability tests** (`proptest`):

- **Oracle:** Vault specification & golden graph oracle verifying YAML frontmatter, wikilinks, embeds, aliases, block IDs, nested tags, callouts, footnotes, backlink graph, orphan/cycle detection, Obsidian search, and Dataview queries across 2,000–10,000+ note vaults.
- **Modes:**
  - `cargo run -p obsidian_rs-parity -- verify` — runs the Rust engine against all 16 recorded fixtures & invariants, regenerates `PARITY.md` and `parity/parity-report.json`.
  - `cargo run -p obsidian_rs-parity -- verify --live-oracle` — runs differential verification with live-oracle flag recorded.
  - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, 33 unit + `proptest` tests, 16-fixture parity harness, release CLI build).
  - `./scripts/bench.sh` — reproducible 10,000-note disk indexing & parity latency benchmark.

### Parity Matrix Targets

- [x] Obsidian Flavored Markdown parsing: `[[Note]]`, `[[Folder/Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `[[Note#Heading|Alias]]`, `[[Note#^block-id]]`, Markdown links, embeds `![[Embed]]`, callouts `> [!note]` (including foldable `-`/`+`), footnotes, H1–H6 outline, block IDs, tasks (`[ ]`, `[x]`, `[/]`, `[-]`), inline fields (`[key:: val]`, `key:: val`)
- [x] YAML frontmatter properties (`tags`, `aliases`, `cssclasses`, scalars, dates, inline & multiline lists, nested maps) + inline `#nested/tags` (strictly ignoring fenced code blocks, inline code spans, URLs, and hex colors)
- [x] Shortest-path / relative / suffix / exact link resolution + case-insensitive & alias matching + unresolved dead-link tracking
- [x] Bidirectional backlinks graph (`A -> B` iff `B.backlinks` contains `A`), orphan detection, cycle detection, and Graphviz DOT / JSON export
- [x] Full-text search (`tag:`, `path:`, `file:`, `line:`, `"exact phrase"`, `-exclude`, `OR`) & Dataview-compatible query engine (`TABLE`/`LIST`/`TASK` with `FROM`/`WHERE`/`SORT`/`LIMIT`)
- [x] Scale benchmark gate: index 10,000 Markdown notes in < 200 ms (**181–197 ms measured**)

See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard (`16/16` — `100.0%`).

## Workspace Layout

```text
obsidian-rs/
├── crates/
│   ├── obsidian_rs-core/     # Pure Rust OFM parser, YAML, graph, search, Dataview, parallel FS loader + proptest
│   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`: index, search, query, graph, bench-vault)
│   └── obsidian_rs-parity/   # Differential oracle runner, normalizers, PARITY.md generator, 10k bench
├── parity/
│   ├── manifest.json          # Fixture registry (16 cases incl. 2,000-note scale gate)
│   └── fixtures/              # Real vault inputs & golden oracle expectations
├── scripts/
│   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
│   └── bench.sh               # 10,000-note disk & parity performance benchmark
├── AGENTS.md                  # Rules & workflow for AI coding agents
├── PARITY.md                  # Auto-generated parity scoreboard
└── .github/workflows/ci.yml   # Automated CI gate
```

## Quickstart

```bash
cargo test --workspace
./scripts/verify-parity.sh
./scripts/bench.sh
```

## License

[MIT](./LICENSE)
