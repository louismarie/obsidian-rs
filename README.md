# obsidian-rs

> **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
> Not affiliated with or endorsed by the upstream project or trademark holders.

Native Rust Markdown vault engine, persistent incremental SQLite FTS5 search, live HTTP wiki editor with optimistic ETag concurrency & real-time SSE hot-reload (`serve`), Obsidian Publish-style static site generator (`publish`), Daily Notes & template engine (`daily`), Vault Health Linter (`doctor`), JSON Canvas 1.0 parser, vault-wide link refactoring (`rename`), and Dataview query engine (`GROUP BY`, `FLATTEN`, `CHOICE()`, `LINK()`, `LENGTH()`, `date()`, multi-key `SORT`) compatible with Obsidian vaults.

**Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on large vaults. `obsidian-rs` indexes **25,000 notes in 340.7 ms (73,376 notes/sec)**, builds a persistent SQLite FTS5 index in **689.7 ms**, runs **10-note incremental refreshes in 1.98–2.04 ms**, executes **sub-millisecond FTS5 BM25 queries (`p50 = 0.402 ms`)**, and uses **204–228 MB peak RSS at 25k notes** in pure, `#![forbid(unsafe_code)]` Rust with zero `.unwrap()`/`.expect()` in library code.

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

## Measured 25,000-Note & 50,000-Note Scale Benchmarks

Measured with `./scripts/bench.sh` (`cargo build --release`, 8-thread Linux x86_64):

| Workload | Notes | Vault Size | Cold Index | SQLite FTS5 Build | Incremental 10-File Update | FTS5 BM25 p50 | Peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| `obsidian-rs bench-vault --notes 25000` | 25,000 | 8.02 MB | **596.59 ms** (41,905 notes/sec) | **934.34 ms** | **1.98 ms** | **4.30 ms** | **204.0 MB** |
| `obsidian_rs-parity bench --notes 25000` | 25,000 | 8.02 MB | **340.71 ms** (73,376 notes/sec) | **689.72 ms** | **2.04 ms** watch / **49.61 ms** full scan (24,990 skipped) | **0.402 ms** | **227.6 MB** |
| `obsidian_rs-parity verify --strict` (46 fixtures incl. 5k FTS5 gate) | 7,000+ | — | **2,092 ms/run** | — | **46/46 (100.0%)** | — | — |
| `obsidian-rs bench-vault --notes 50000` | 50,000 | 16.06 MB | **701–960 ms** (52,077–71,288 notes/sec) | **4,329 ms** | **< 25 ms** | **0.33 ms** | **464.2 MB** |

---

## CLI Usage

```bash
# Build release binary
cargo build --release -p obsidian_rs-cli

# Launch the local interactive Obsidian-style Web App + Live Editor + SSE Hot-Reload server
obsidian-rs serve /path/to/vault --port 4040

# Compile an Obsidian vault into a zero-dependency static HTML website (Obsidian Publish alternative)
obsidian-rs publish /path/to/vault -o ./dist --title "My Digital Garden" --base-url https://notes.example.com
obsidian-rs publish /path/to/vault -o ./dist --only-publish   # export only notes with `publish: true`

# Create or open a daily note with deterministic template expansion ({{date}}, {{time}}, {{title}}, {{yesterday}}, {{tomorrow}})
obsidian-rs daily /path/to/vault --date 2026-12-09 --template Templates/Daily.md

# Audit vault health: broken wikilinks, duplicate aliases, invalid YAML, orphaned attachments, circular embeds, unclosed fences/callouts
obsidian-rs doctor /path/to/vault
obsidian-rs doctor /path/to/vault --json --strict

# Safely rename a note and refactor EVERY wikilink, embed, Markdown link, and .canvas node across the vault
obsidian-rs rename /path/to/vault Projects/Old.md Archive/New.md --dry-run
obsidian-rs rename /path/to/vault Projects/Old.md Archive/New.md

# Index a vault directory (optional --cache refreshes .obsidian-rs-index.db SQLite FTS5 cache)
obsidian-rs index /path/to/vault [--cache] [--json]

# Instant BM25 ranked SQLite FTS5 full-text search
obsidian-rs search /path/to/vault 'sqlite fts5' --fts

# Structured Obsidian search syntax (tag:, path:, file:, line:(), "phrase", OR, -exclude)
obsidian-rs search /path/to/vault 'tag:#rust path:"Projects/" line:(async runtime) -archived'

# Run Dataview queries (TABLE / LIST / TASK with FROM / WHERE / FLATTEN / GROUP BY / SORT / LIMIT / CHOICE / LINK / LENGTH)
obsidian-rs query /path/to/vault 'TABLE WITHOUT ID link(file.path, file.name) AS "Note", choice(active, "LIVE", "PAUSED") AS "State", length(tags) AS "Tags" FROM "Projects" SORT priority DESC, score DESC'

# Export resolved link graph (including .canvas backlinks) as Graphviz DOT or JSON
obsidian-rs graph /path/to/vault --dot

# Benchmark cold indexing, SQLite FTS5 build, incremental 10-file updates, BM25 p50, and peak RSS on 25,000 notes
obsidian-rs bench-vault --notes 25000
```

---

## Local Live Wiki Editor & Real-Time SSE API (`obsidian-rs serve`)

`obsidian-rs serve <vault> --port 4040` boots a zero-dependency pure-Rust HTTP server with a live incremental SQLite FTS5 watcher and real-time Server-Sent Events (SSE) hub:

- **Embedded Obsidian-style Web UI (`GET /`)**: Dark/Light theme toggle, live SSE connection badge (`● Live`) with automatic reload on external disk or API edits, side-by-side Markdown live editor & preview (`Ctrl+S` save with ETag conflict banner), **+ New Note** modal with template expansion, **Delete** with broken-link warning, collapsible folder & `.canvas` sidebar, instant `Ctrl+K` BM25 FTS5 search with `<mark>` snippets, rendered OFM view (headings with anchors, foldable callouts, clickable wikilinks, embeds, checkboxes, GFM tables, `$...$`/`$$...$$` math, and live inline ` ```dataview ` tables), right-hand backlinks/outline panel, interactive Force-Directed Graph View, interactive JSON Canvas viewer, live Dataview playground, and Safe Vault-Wide Rename modal.
- **JSON & SSE API Endpoints**:
  - `GET /api/events` — Server-Sent Events (`text/event-stream`) broadcasting `connected` and live `vault_change` notifications on API writes (`created`, `updated`, `deleted`, `renamed`) and filesystem watcher `disk_sync` changes
  - `GET /api/notes` — all notes, `.canvas` boards, and vault statistics
  - `GET /api/note/<path>` — rendered OFM HTML, raw Markdown, SHA-256 `ETag` header + JSON field, frontmatter, tags, headings, links, embeds, tasks, backlinks (including `.canvas` backlinks), and outgoing links
  - `PUT /api/note/<path>` — atomic temp-file + rename write with optimistic `If-Match` / SHA-256 ETag concurrency check returning `409 Conflict` on concurrent edits, immediately updating SQLite FTS5, backlinks graph, and Dataview index
  - `POST /api/note` — create a new note (optionally from a vault template with `{{date}}`, `{{time}}`, `{{title}}`, custom variables), returning `201 Created` (or `409 Conflict` if already exists)
  - `DELETE /api/note/<path>` — safe note deletion (with optional `If-Match` ETag check) returning a structured broken-link report (`broken_links`, `broken_link_count`, `affected_files`)
  - `GET /api/search?q=...` — instant BM25 ranked FTS5 search (or structured Obsidian search when operators like `tag:`/`path:`/`line:` are used)
  - `GET /api/graph` — nodes (notes + canvases), directed edges, orphans, dead links, and cycles
  - `POST /api/dataview` — live Dataview execution returning structured JSON, Markdown, and HTML
  - `POST /api/rename` — live vault-wide link refactoring (`--dry-run` supported) with immediate FTS5, graph & SSE refresh
  - `POST /api/refresh` / `GET /api/health` — manual incremental refresh & health status

---

## Obsidian Publish Static Site Generator (`obsidian-rs publish`)

`obsidian-rs publish <vault> -o <dist_dir>` compiles a vault into a fast, zero-dependency, offline-capable static HTML website:

- **Frontmatter Filtering**: Always excludes `draft: true` and `publish: false` notes (from HTML pages, backlinks, tag pages, Dataview evaluations, search index, graph, and sitemap); `--only-publish` enables strict `publish: true` opt-in mode.
- **Complete OFM Compilation**: Resolves `[[wikilinks]]`, Markdown links, transcluded `![[embeds]]`, embedded images/assets (copied to `assets/`), foldable callouts, footnotes, syntax-tagged code blocks, GFM tables, math blocks, and live evaluated ` ```dataview ` tables.
- **Navigation, Discovery & SEO**: Generates per-tag pages (`/tags/<tag>.html` + `/tags/index.html`), automatic **Backlinks footer** on every page, pre-built client-side `search-index.json` + vanilla JS instant search, `graph.json`, and standards-compliant `sitemap.xml`.

---

## Parity & Stability Verification Harness

Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`), **live HTTP, SSE, publish, daily, doctor & SQLite integration tests**, and **property-based stability tests** (`proptest`):

- **Modes:**
  - `cargo run -p obsidian_rs-parity -- verify --strict` — runs all **46 recorded fixtures & invariants** (OFM, YAML, graph, search, Dataview `GROUP BY`/`FLATTEN`/`CHOICE()`/`LINK()`/`LENGTH()`/`date()`/multi-key `SORT`, JSON Canvas 1.0, safe rename, OFM-to-HTML rendering, SQLite FTS5 BM25, incremental refresh, live HTTP `PUT`/`POST`/`DELETE`/ETag `409`/SSE API, Obsidian Publish static site exporter, Daily Notes templates, Vault Doctor linter, and 5,000-note scale gate), regenerating `PARITY.md` and `parity/parity-report.json`.
  - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, 54 unit + integration + `proptest` tests, 46-fixture parity harness, release CLI build).
  - `./scripts/bench.sh` — reproducible 25,000-note cold index, SQLite FTS5, 10-file incremental refresh, BM25 p50, and peak RSS benchmark.

### Parity Matrix Targets

- [x] Obsidian Flavored Markdown parsing: `[[Note]]`, `[[Folder/Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `[[Note#Heading|Alias]]`, `[[Note#^block-id]]`, Markdown links, embeds `![[Embed]]`, callouts `> [!note]` (including foldable `-`/`+`), footnotes, H1–H6 outline, block IDs, tasks (`[ ]`, `[x]`, `[/]`, `[-]`), inline fields (`[key:: val]`, `key:: val`)
- [x] YAML frontmatter properties (`tags`, `aliases`, `cssclasses`, scalars, dates, inline & multiline lists, nested maps) + inline `#nested/tags` (strictly ignoring fenced code blocks, inline code spans, URLs, and hex colors)
- [x] Persistent incremental SQLite FTS5 vault cache (`.obsidian-rs-index.db`) with skip-unchanged refresh (**1.98–2.04 ms** for 10-note updates on a 25k-note vault) and BM25 ranked full-text search (`p50 = 0.402 ms`)
- [x] Live editing & real-time SSE hot-reload (`obsidian-rs serve`): `PUT /api/note/<path>` with atomic write + optimistic ETag/SHA-256 `409 Conflict` protection, `POST /api/note` template creation, `DELETE /api/note/<path>` broken-link report, `GET /api/events` SSE stream, and embedded split-pane live editor UI
- [x] Obsidian Publish-style static site generator (`obsidian-rs publish <vault> -o <dist>`): `publish: true` / `draft: true` filtering, wikilinks, embeds, callouts, footnotes, code blocks, live Dataview tables, `/tags/<tag>.html`, backlinks footers, `search-index.json`, `graph.json`, and `sitemap.xml`
- [x] Daily Notes & Template engine (`obsidian-rs daily <vault> [--date YYYY-MM-DD] [--template path]`): deterministic `{{date}}`, `{{date:FORMAT}}`, `{{time}}`, `{{title}}`, `{{yesterday}}`, `{{tomorrow}}`, and custom variables
- [x] Vault Health Linter (`obsidian-rs doctor <vault>`): broken wikilinks/embeds, duplicate aliases, invalid YAML frontmatter, orphaned attachments, circular embeds, and unclosed code fences/callouts/math blocks in JSON or Markdown
- [x] Full JSON Canvas 1.0 (`.canvas`) parser, validator (`text`/`file`/`link`/`group` nodes + directed `edges`), and bidirectional `.canvas` backlinks graph integration
- [x] Safe vault-wide note rename & link refactoring (`obsidian-rs rename <vault> <old.md> <new.md> [--dry-run]`)
- [x] Dataview-compatible query engine (`TABLE`/`LIST`/`TASK` with `FROM`/`WHERE`/`FLATTEN`/`GROUP BY`/`SORT` multi-key/`LIMIT`, `contains()`, `date()`, `sum()`, `min()`, `max()`, `avg()`, `choice()`, `link()`, `file.link`, `length()`)
- [x] 25,000-note scale benchmark: cold index in **340.7 ms (73,376 notes/sec)**, 10-note incremental refresh in **1.98–2.04 ms**, FTS5 BM25 **p50 = 0.402 ms**, peak RSS **204–228 MB**

See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard (`46/46` — `100.0%`).

## Workspace Layout

```text
obsidian-rs/
├── crates/
│   ├── obsidian_rs-core/     # OFM parser, YAML, graph, search, Dataview, JSON Canvas, SQLite FTS5 store, rename, HTML renderer, live SSE HTTP server + editor UI, Obsidian Publish static site exporter, daily notes/templates, vault doctor
│   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`: serve, publish, daily, doctor, rename, index, search, query, graph, bench-vault)
│   └── obsidian_rs-parity/   # 46-fixture differential oracle runner, PARITY.md generator, 25k scale benchmark
├── parity/
│   ├── manifest.json          # Fixture registry (46 cases incl. live SSE/ETag, publish, daily, doctor & 5,000-note FTS5 gate)
│   └── fixtures/              # Real vault inputs & golden oracle expectations
├── scripts/
│   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
│   └── bench.sh               # 25,000-note cold index, SQLite FTS5, incremental refresh & RSS benchmark
├── AGENTS.md                  # Rules & workflow for AI coding agents
├── PARITY.md                  # Auto-generated parity scoreboard (46/46)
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
