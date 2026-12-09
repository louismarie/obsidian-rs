# obsidian-rs

> **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
> Not affiliated with or endorsed by the upstream project or trademark holders.

Native Rust Markdown vault engine, persistent incremental SQLite FTS5 search, JSON Canvas 1.0 parser, vault-wide link refactoring (`rename`), Dataview query engine (`GROUP BY`, `FLATTEN`, `contains()`, `date()`), OFM-to-HTML renderer, and local interactive web app server (`serve`) compatible with Obsidian vaults.

**Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on vaults with 10,000–50,000+ notes. `obsidian-rs` indexes **10,000 notes in 127.5 ms (78,434 notes/sec)** and **50,000 notes in 701–960 ms (52,077–71,288 notes/sec)** with **sub-millisecond FTS5 BM25 search (`p50 = 0.33 ms`)** and **464 MB peak RSS at 50k notes** in pure, `#![forbid(unsafe_code)]` Rust.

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

## Measured 50,000-Note & 10,000-Note Scale Benchmarks

Measured with `./scripts/bench.sh` (`cargo build --release`, 8-thread Linux x86_64):

| Workload | Notes | Vault Size | Cold Index | SQLite FTS5 Build | Incremental 10-File Update | FTS5 BM25 p50 | Peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| `obsidian-rs bench-vault --notes 10000` | 10,000 | 3.20 MB | **127.50 ms** (78,434 notes/sec) | **1,135 ms** | **9.00 ms** | **3.04 ms** | **102.6 MB** |
| `obsidian-rs bench-vault --notes 50000` | 50,000 | 16.06 MB | **960.11 ms** (52,077 notes/sec) | **4,329 ms** | **23.17 ms** | **6.68 ms** | **469.5 MB** |
| `obsidian_rs-parity bench --notes 50000` | 50,000 | 16.06 MB | **701.38 ms** (71,288 notes/sec) | **5,578 ms** | **34.98 ms** watch / **86.57 ms** full scan (49,990 skipped) | **0.33 ms** | **464.2 MB** |
| `obsidian_rs-parity verify --strict` (32 fixtures incl. 5,000-note FTS5 gate) | 7,000+ | — | **1,200 ms/run** | — | **32/32 (100.0%)** | — | — |

---

## CLI Usage

```bash
# Build release binary
cargo build --release -p obsidian_rs-cli

# Launch the local interactive Obsidian-style Web App + JSON API server (with live FTS5 watcher)
obsidian-rs serve /path/to/vault --port 4040

# Safely rename a note and refactor EVERY wikilink, embed, Markdown link, and .canvas node across the vault
obsidian-rs rename /path/to/vault Projects/Old.md Archive/New.md --dry-run
obsidian-rs rename /path/to/vault Projects/Old.md Archive/New.md

# Index a vault directory (optional --cache refreshes .obsidian-rs-index.db SQLite FTS5 cache)
obsidian-rs index /path/to/vault [--cache] [--json]

# Instant BM25 ranked SQLite FTS5 full-text search
obsidian-rs search /path/to/vault 'sqlite fts5' --fts

# Structured Obsidian search syntax (tag:, path:, file:, line:(), "phrase", OR, -exclude)
obsidian-rs search /path/to/vault 'tag:#rust path:"Projects/" line:(async runtime) -archived'

# Run Dataview queries (TABLE / LIST / TASK with FROM / WHERE / FLATTEN / GROUP BY / SORT / LIMIT)
obsidian-rs query /path/to/vault 'TABLE length(rows) AS notes, sum(rows.effort) AS total FROM "Projects" FLATTEN tags AS tag GROUP BY tag SORT notes DESC'

# Export resolved link graph (including .canvas backlinks) as Graphviz DOT or JSON
obsidian-rs graph /path/to/vault --dot

# Benchmark cold indexing, SQLite FTS5 build, incremental 10-file updates, BM25 p50, and peak RSS on 50,000 notes
obsidian-rs bench-vault --notes 50000
```

---

## Local Web App & JSON API (`obsidian-rs serve`)

`obsidian-rs serve <vault> --port 4040` boots a zero-dependency pure-Rust HTTP server with a live incremental SQLite FTS5 watcher:

- **Embedded Obsidian-style Web UI (`GET /`)**: Dark/Light theme toggle, collapsible folder & `.canvas` sidebar, instant `Ctrl+K` BM25 FTS5 search with `<mark>` snippets, rendered OFM view (headings with anchors, foldable callouts, clickable wikilinks, embeds, checkboxes, GFM tables, `$...$`/`$$...$$` math, and live inline ` ```dataview ` tables), right-hand backlinks/outline panel, interactive Force-Directed Graph View, interactive JSON Canvas viewer, live Dataview playground, and Safe Vault-Wide Rename modal.
- **JSON API Endpoints**:
  - `GET /api/notes` — all notes, `.canvas` boards, and vault statistics
  - `GET /api/note/<path>` — rendered OFM HTML, raw Markdown, frontmatter, tags, headings, links, embeds, tasks, backlinks (including `.canvas` backlinks), and outgoing links
  - `GET /api/search?q=...` — instant BM25 ranked FTS5 search (or structured Obsidian search when operators like `tag:`/`path:`/`line:` are used)
  - `GET /api/graph` — nodes (notes + canvases), directed edges, orphans, dead links, and cycles
  - `POST /api/dataview` — live Dataview execution returning structured JSON, Markdown, and HTML
  - `POST /api/rename` — live vault-wide link refactoring (`--dry-run` supported) with immediate FTS5 & graph refresh
  - `POST /api/refresh` / `GET /api/health` — manual incremental refresh & health status

---

## Parity & Stability Verification Harness

Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`), **live HTTP & SQLite integration tests**, and **property-based stability tests** (`proptest`):

- **Modes:**
  - `cargo run -p obsidian_rs-parity -- verify --strict` — runs all **32 recorded fixtures & invariants** (OFM, YAML, graph, search, Dataview `GROUP BY`/`FLATTEN`/`date()`, JSON Canvas 1.0, safe rename, OFM-to-HTML rendering, SQLite FTS5 BM25, incremental refresh, live HTTP server API, and 5,000-note scale gate), regenerating `PARITY.md` and `parity/parity-report.json`.
  - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, 43 unit + integration + `proptest` tests, 32-fixture parity harness, release CLI build).
  - `./scripts/bench.sh` — reproducible 50,000-note cold index, SQLite FTS5, incremental refresh, BM25 p50, and peak RSS benchmark.

### Parity Matrix Targets

- [x] Obsidian Flavored Markdown parsing: `[[Note]]`, `[[Folder/Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `[[Note#Heading|Alias]]`, `[[Note#^block-id]]`, Markdown links, embeds `![[Embed]]`, callouts `> [!note]` (including foldable `-`/`+`), footnotes, H1–H6 outline, block IDs, tasks (`[ ]`, `[x]`, `[/]`, `[-]`), inline fields (`[key:: val]`, `key:: val`)
- [x] YAML frontmatter properties (`tags`, `aliases`, `cssclasses`, scalars, dates, inline & multiline lists, nested maps) + inline `#nested/tags` (strictly ignoring fenced code blocks, inline code spans, URLs, and hex colors)
- [x] Persistent incremental SQLite FTS5 vault cache (`.obsidian-rs-index.db`) tracking `(path, mtime, size, sha256, title, frontmatter_json, tags, links, tasks, body)` with skip-unchanged refresh and BM25 ranked full-text search
- [x] Full JSON Canvas 1.0 (`.canvas`) parser, validator (`text`/`file`/`link`/`group` nodes + directed `edges`), and bidirectional `.canvas` backlinks graph integration
- [x] Safe vault-wide note rename & link refactoring (`obsidian-rs rename <vault> <old.md> <new.md> [--dry-run]`) updating wikilinks, aliases, headings, block IDs, embeds, Markdown links, relative links, and `.canvas` nodes while strictly ignoring code blocks
- [x] OFM-to-HTML renderer with heading anchors, foldable callouts, clickable wikilinks, embeds, checkboxes, GFM tables, code fences, `$...$`/`$$...$$` math delimiters, XSS escaping, and live inline ` ```dataview ` execution
- [x] Pure-Rust local interactive Web App & JSON API server (`obsidian-rs serve <vault> --port 4040`) with live incremental filesystem watcher
- [x] Dataview-compatible query engine (`TABLE`/`LIST`/`TASK` with `FROM`/`WHERE`/`FLATTEN`/`GROUP BY`/`SORT`/`LIMIT`, `contains()`, `date()`, `sum()`, `min()`, `max()`, `avg()`, `choice()`)
- [x] 50,000-note scale benchmark: cold index in **701–960 ms**, FTS5 BM25 **p50 = 0.33 ms**, peak RSS **464 MB**

See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard (`32/32` — `100.0%`).

## Workspace Layout

```text
obsidian-rs/
├── crates/
│   ├── obsidian_rs-core/     # OFM parser, YAML, graph, search, Dataview, JSON Canvas, SQLite FTS5 store, rename, HTML renderer, HTTP server + embedded UI
│   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`: serve, rename, index, search, query, graph, bench-vault)
│   └── obsidian_rs-parity/   # 32-fixture differential oracle runner, PARITY.md generator, 50k scale benchmark
├── parity/
│   ├── manifest.json          # Fixture registry (32 cases incl. 5,000-note FTS5 scale gate)
│   └── fixtures/              # Real vault inputs & golden oracle expectations
├── scripts/
│   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
│   └── bench.sh               # 50,000-note cold index, FTS5, incremental refresh & RSS benchmark
├── AGENTS.md                  # Rules & workflow for AI coding agents
├── PARITY.md                  # Auto-generated parity scoreboard (32/32)
└── .github/workflows/
    ├── ci.yml                 # Automated CI & parity gate on ubuntu-latest
    └── release.yml            # Cross-platform tagged release workflow (Linux / macOS / Windows)
```

## Quickstart

```bash
cargo test --workspace
./scripts/verify-parity.sh
./scripts/bench.sh
```

## License

[MIT](./LICENSE)
