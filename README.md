# obsidian-rs

> **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
> Not affiliated with or endorsed by the upstream project or trademark holders.

Native Rust Markdown vault engine, **3-way semantic YAML frontmatter & section-aware Markdown merge** (`merge`), **AES-256-GCM encrypted vault snapshots** with zip-bomb & path-traversal confinement (`snapshot create`/`restore`/`verify`), **Templater-compatible template macro engine** (`new --template`), **atomic vault-wide tag & property refactorer** with unified diff preview (`refactor tag`/`prop`), **ecosystem interop** (`import-roam`, `export-hugo`, `export-json-graph`), **Obsidian `.base` database views & computed formulas engine** (`base` CLI, `/api/bases`, static `publish` rendering), **Knowledge Graph analytics engine** (deterministic power-iteration PageRank, connected-component topic clusters, shortest path, hubs, Tarjan bridges & articulation points, orphans, unresolved-link reports), **live incremental OS `notify` filesystem `watch` daemon** (`watch` & `serve --watch` syncing SQLite WAL + pushing granular SSE events `note_updated`/`note_deleted`/`base_updated`), persistent incremental SQLite FTS5 + indexed inline-fields/tasks store, Dataview DQL runtime (`TABLE`/`LIST`/`TASK`, inline `key:: val` fields, Obsidian Tasks emoji metadata `📅 ⏫ 🔁`), exact heading/block transclusions with strict cycle detection, XSS-sanitized HTML & Obsidian Publish static site generator (`publish`), path/symlink-confined live HTTP wiki editor with RFC 9110 `412`/`413` & real-time SSE hot-reload (`serve`), Daily Notes & template engine (`daily`), Vault Health Linter (`doctor`), JSON Canvas 1.0 parser, and atomic vault-wide link refactoring (`rename`) compatible with Obsidian vaults.

**Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on large vaults. `obsidian-rs` indexes **100,000 notes (200,000 links, 200,000 tasks) in 3,417.97–3,671.13 ms (27,240–29,257 notes/sec)**, runs **10-note incremental watch updates in 26.03 ms**, executes **sub-millisecond FTS5 BM25 queries (`p50 = 0.366 ms`)**, **Dataview DQL queries in 54.17–117.32 ms**, **Obsidian `.base` database views with computed formulas in 134.62–177.37 ms**, and **full 100k-node PageRank + connected-component + Tarjan bridge analytics in 262.27–363.05 ms** using **943.6–1,041.7 MB peak RSS at 100k notes** in pure, `#![forbid(unsafe_code)]` Rust with zero `.unwrap()`/`.expect()` in library code.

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

## Measured 100,000-Note Scale Benchmarks

Measured with `./scripts/bench.sh` (`cargo build --release`, 8-thread Linux x86_64, 100,000 notes / 32.14 MB / 200,000 resolved links / 200,000 tasks):

| Workload | Notes | Cold Index | SQLite FTS5 + Fields/Tasks Build | Incremental 10-File Update | FTS5 BM25 p50 | Dataview DQL (TABLE / TASK / GROUP BY) | `.base` View Query | PageRank + Graph Analytics | Peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `obsidian-rs bench-vault --notes 100000` | 100,000 | **3,671.13 ms** (27,240 notes/sec) | **20,726.80 ms** | **280.73 ms** | **18.743 ms** | **63.90 / 94.52 / 54.17 ms** | **134.62 ms** | **262.27 ms** | **1,041.65 MB** |
| `obsidian_rs-parity bench --notes 100000` | 100,000 | **3,417.97 ms** (29,257 notes/sec) | **21,020.42 ms** | **26.03 ms** watch / **290.87 ms** full scan (99,990 skipped) | **0.366 ms** | **64.06 / 117.32 / 60.69 ms** | **177.37 ms** | **363.05 ms** | **943.61 MB** |
| `obsidian_rs-parity verify --strict` (102 fixtures incl. 5k FTS5, 2k `.base`/PageRank & 500-note refactor/snapshot gates) | 9,500+ | **9,043.15 ms/run** | — | **102/102 (100.0%)** | — | — | — | — | — |

---

## CLI Usage

```bash
# Build release binary
cargo build --release -p obsidian_rs-cli

# 3-way semantic YAML frontmatter + section-aware Markdown merge
obsidian-rs merge base.md ours.md theirs.md -o merged.md [--show-base] [--fail-on-conflict] [--json]

# Authenticated AES-256-GCM encrypted vault snapshots (with zip-bomb & path-traversal confinement)
obsidian-rs snapshot create /path/to/vault backup.obrsnap --passphrase-env VAULT_PASS [--json]
obsidian-rs snapshot verify backup.obrsnap --passphrase-env VAULT_PASS [--json]
obsidian-rs snapshot restore backup.obrsnap /path/to/restored --passphrase-env VAULT_PASS [--force] [--json]

# Create a new note from a core/Templater template ({{title}}, {{date:YYYY-MM-DD}}, <% tp.file.title %>, <% tp.file.folder() %>, <% tp.date.now("YYYY-MM-DD", 7) %>, <% tp.file.cursor() %>)
obsidian-rs new /path/to/vault Projects/RFC.md --template RFC --prop status=active --prop tags=rust,spec [--json]

# Atomically refactor tags or properties across frontmatter, inline fields, body, Dataview, and .base files
obsidian-rs refactor tag /path/to/vault '#old/nested' '#new/path' --dry-run
obsidian-rs refactor prop /path/to/vault old_key new_key --dry-run

# Ecosystem interop: import Roam Research JSON exports, export Hugo/Astro Markdown bundles & JSON knowledge graphs
obsidian-rs import-roam roam-export.json /path/to/vault [--daily-folder Daily] [--dry-run] [--json]
obsidian-rs export-hugo /path/to/vault -o ./hugo-site --section notes [--only-publish] [--json]
obsidian-rs export-json-graph /path/to/vault -o graph.json --analytics

# Evaluate Obsidian `.base` database views (and/or/not filters, computed formulas, table/cards, sort, groupBy, limit)
obsidian-rs base /path/to/vault --list
obsidian-rs base /path/to/vault Inventory.base --view "Active Inventory" [--cache] [--html] [--json]

# Knowledge Graph analytics (PageRank authority, connected-component topic clusters, hubs, Tarjan bridges, shortest path)
obsidian-rs graph /path/to/vault --analytics --top 20 [--json]
obsidian-rs graph /path/to/vault path "Projects/Alpha" "Areas/Omega" [--undirected] [--json]
obsidian-rs graph /path/to/vault --dot

# Run the live incremental OS filesystem watcher daemon syncing .md, .canvas, and .base files into SQLite WAL
obsidian-rs watch /path/to/vault --debounce-ms 75 [--json]

# Launch the local interactive Obsidian-style Web App + Live Editor + live OS watch SSE Hot-Reload server
obsidian-rs serve /path/to/vault --port 4040 --watch

# Compile an Obsidian vault into a zero-dependency static HTML website (incl. .base pages, embedded views & transclusions)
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

# Run Dataview queries (TABLE / LIST / TASK with FROM / WHERE / FLATTEN / GROUP BY / SORT / LIMIT / file.mtime / inline fields / Tasks emoji metadata)
obsidian-rs dataview /path/to/vault 'TASK FROM #release WHERE !completed AND priority = "high" AND due <= "2026-12-15" SORT due ASC'
obsidian-rs query /path/to/vault 'TABLE WITHOUT ID link(file.path, file.name) AS "Note", choice(active, "LIVE", "PAUSED") AS "State", length(tags) AS "Tags" FROM "Projects" SORT priority DESC, score DESC'

# Benchmark cold indexing, Dataview DQL, .base views, PageRank analytics, SQLite FTS5, incremental 10-file updates, BM25 p50 & RSS on 100,000 notes
obsidian-rs bench-vault --notes 100000
```

---

## Obsidian `.base` Database Views Engine (`obsidian-rs base`, `/api/bases`, `publish`)

- **Real `.base` YAML Specifications**: Parses top-level & view-level recursive `filters` (`and`/`or`/`not`, property comparisons, `file.hasTag(...)`, `file.inFolder(...)`, `file.hasLink(...)`, `file.hasProperty(...)`, string/list methods), computed `formulas` (`price * qty`, chained `formula.*`, `file.name`, `file.links.length`, `file.backlinks.length`, `round()`, `if()`, `default()`), `properties` display names, and `views` (`type: table | cards`, `order`, `sort`, `groupBy`, `limit`, `image`).
- **Strict Cycle Detection**: Validates the formula dependency graph via deterministic 3-color DFS before evaluation, rejecting direct (`a -> a`) and indirect (`a -> b -> c -> a`) cycles with a typed `BaseFormulaCycle` error (`400 Bad Request` over HTTP).
- **Full Stack Integration**: Cached in SQLite WAL (`bases` table), evaluated via CLI (`obsidian-rs base`), live HTTP (`GET /api/bases`, `GET /api/bases/<path>?view=...`, `POST /api/bases/eval`), embedded `![[Catalog.base#View]]` & inline ` ```base ` code blocks in OFM rendering, and dedicated `.base.html` static pages in `publish`.

---

## Knowledge Graph Analytics Engine (`obsidian-rs graph`, `/api/graph/analytics`)

- **Power-Iteration PageRank**: Deterministic convergence (`d = 0.85`, configurable damping/iterations/tolerance) with proper dangling-node probability mass redistribution (`sum == 1.0`) over the combined wikilink, embed, and `.canvas` graph.
- **Connected Components / Topic Clusters**: Weakly-connected components ranked by size with automatic highest-PageRank hub selection and top-tag topic summaries.
- **Shortest Path (`graph <vault> path <from> <to>`)**: Deterministic directed and `--undirected` BFS shortest paths with flexible shortest-path/alias note lookup.
- **Structural Health**: Top-N hubs (in/out/total degree), iterative $O(V + E)$ Tarjan **bridges** and **articulation points** (stack-safe on 100k-node graphs), orphans, and frequency-ranked unresolved-link reports.

---

## Live Incremental `watch` Daemon & Local Wiki Server (`obsidian-rs watch` / `serve --watch`)

`obsidian-rs serve <vault> --port 4040 --watch` boots a pure-Rust HTTP server with a real OS `notify` filesystem watcher + burst debouncer syncing `.md`, `.canvas`, and `.base` files incrementally into SQLite WAL and broadcasting real-time Server-Sent Events (SSE):

- **Embedded Obsidian-style Web UI (`GET /`)**: Dark/Light theme toggle, live SSE connection badge (`● Live`) with automatic reload on external disk or API edits, side-by-side Markdown live editor & preview (`Ctrl+S` save with ETag conflict banner), **+ New Note** modal with template expansion, **Delete** with broken-link warning, collapsible folder & `.canvas` sidebar, instant `Ctrl+K` BM25 FTS5 search with `<mark>` snippets, rendered OFM view (headings with anchors, foldable callouts, clickable wikilinks, embeds, checkboxes, GFM tables, `$...$`/`$$...$$` math, and live inline ` ```dataview ` & ` ```base ` blocks), right-hand backlinks/outline panel, interactive Force-Directed Graph View, interactive JSON Canvas viewer, live Dataview playground, and Safe Vault-Wide Rename modal.
- **JSON & SSE API Endpoints**:
  - `GET /api/events` — Server-Sent Events (`text/event-stream`) pushing `connected` and live `note_updated`, `note_deleted`, `base_updated`, `base_deleted`, `canvas_updated`, `canvas_deleted` events in `--watch` mode (or `?events=granular`) as well as legacy `vault_change` notifications
  - `GET /api/bases`, `GET /api/bases/<path>?view=...`, `POST /api/bases/eval` — list, evaluate, and render `.base` database views (JSON, Markdown, sanitized HTML) with strict cycle rejection (`400`) and path confinement (`403`)
  - `GET /api/graph/analytics` & `GET /api/graph/path?from=...&to=...` — PageRank authority rankings, topic clusters, hubs, Tarjan bridges, articulation points, orphans, unresolved-link report, and directed/undirected shortest paths
  - `GET /api/notes`, `GET /api/note/<path>`, `PUT /api/note/<path>` (atomic write + SHA-256 `ETag`/`If-Match` `412` + `413` 2 MiB guard), `POST /api/note` (`201`/`409`), `DELETE /api/note/<path>` (broken-link report)
  - `GET /api/search?q=...`, `GET /api/graph`, `GET`/`POST /api/dataview`, `POST /api/rename`, `POST /api/refresh`, `GET /api/health`
- **Security Hardening**: Every HTTP endpoint (`GET`/`PUT`/`POST`/`DELETE`/`/raw/`/`/api/rename`/`/api/bases`) and CLI `rename` strictly confines paths inside the vault root (rejecting `../`, `%2e%2e%2f`, backslashes, absolute paths, NUL bytes, dotfiles, and escaping/dangling symlinks with `400`/`403`), enforces 2 MiB body limits (`413`), and passes all rendered HTML through a defense-in-depth XSS sanitizer neutralizing `<script>`, `<iframe>`, `<object>`, `on*=` event handlers, and `javascript:`/`vbscript:`/`data:text/html` URLs.

---

## Obsidian Publish Static Site Generator (`obsidian-rs publish`)

`obsidian-rs publish <vault> -o <dist_dir>` compiles a vault into a fast, zero-dependency, offline-capable static HTML website:

- **Frontmatter Filtering**: Always excludes `draft: true` and `publish: false` notes (from HTML pages, `.base` evaluations, backlinks, tag pages, Dataview evaluations, search index, graph, and sitemap); `--only-publish` enables strict `publish: true` opt-in mode.
- **Complete OFM + `.base` Compilation**: Resolves `[[wikilinks]]`, Markdown links, exact note/heading/block transclusions (`![[Note]]`, `![[Note#Heading]]`, `![[Note#^block-id]]`) with strict cycle detection, embedded `![[Catalog.base#View]]` and inline ` ```base ` views (table & cards), dedicated `<name>.base.html` pages, embedded images/assets (copied to `assets/`), foldable callouts, footnotes, syntax-tagged code blocks, GFM tables, math blocks, live evaluated ` ```dataview ` tables, and defense-in-depth XSS sanitization.
- **Navigation, Discovery & SEO**: Generates per-tag pages (`/tags/<tag>.html` + `/tags/index.html`), automatic **Backlinks footer** on every page, pre-built client-side `search-index.json` + vanilla JS instant search, `graph.json`, and standards-compliant `sitemap.xml`.

---

## Parity & Stability Verification Harness

Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`), **live HTTP, SSE, watch daemon, publish, daily, doctor & SQLite integration tests**, and **property-based stability tests** (`proptest`):

- **Modes:**
  - `cargo run -p obsidian_rs-parity -- verify --strict` — runs all **102 recorded fixtures & invariants** (3-way YAML/Markdown semantic merge, AES-256-GCM encrypted vault snapshots with tamper/zip-bomb/traversal rejection, Templater macros & frontmatter merging, vault-wide tag/property refactoring with code-fence exclusion & unified diffs, Roam Research JSON import, Hugo/Astro Markdown export, JSON graph export, OFM, YAML, graph, search, Dataview DQL, Obsidian `.base` database views & formula cycle detection, Knowledge Graph PageRank/clusters/bridges/shortest-path analytics, live OS `notify` watch daemon & granular SSE events, SQLite `note_fields`/`note_tasks`/`bases` indexing, exact heading/block transclusions + cycle protection, JSON Canvas 1.0, atomic safe rename, XSS/symlink/412/413 security, Obsidian Publish static site exporter, Daily Notes templates, Vault Doctor linter, and 500/2k/5k scale gates), regenerating `PARITY.md` and `parity/parity-report.json`.
  - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, **90 unit + integration + `proptest` fuzzing tests** verified up to `PROPTEST_CASES=1000`, **102-fixture parity harness**, release CLI build).
  - `./scripts/bench.sh` — reproducible **100,000-note** cold index, Dataview DQL, `.base` view query, PageRank analytics, SQLite FTS5 + fields/tasks build, 10-file incremental refresh, BM25 p50, and peak RSS benchmark.

### Parity Matrix Targets

- [x] 3-way semantic Markdown & YAML frontmatter merge (`obsidian-rs merge <base> <ours> <theirs>`): key-level frontmatter merge (disjoint additions, recursive nested maps, set-style `tags`/`aliases` lists) + section-aware Markdown body diff3 merge emitting clean `<<<<<<< / ======= / >>>>>>>` conflict blocks only on true overlapping edits
- [x] Authenticated AES-256-GCM encrypted vault snapshots (`obsidian-rs snapshot create` / `verify` / `restore`): PBKDF2-HMAC-SHA256 key derivation, zeroized key material, header AAD authentication, per-file SHA-256 verification, streaming zip-bomb size/ratio guards, and strict path-traversal & escaping-symlink confinement
- [x] Templater-compatible template macro engine (`obsidian-rs new --template <name>`): `{{title}}`, `{{date:YYYY-MM-DD}}`, `{{time:HH:mm}}`, `<% tp.file.title %>`, `<% tp.file.folder() %>`, `<% tp.file.folder(true) %>`, `<% tp.date.now("YYYY-MM-DD", offset_days) %>`, `<% tp.file.cursor() %>`, YAML frontmatter property merging, and strict path confinement
- [x] Vault-wide tag & property refactorer (`obsidian-rs refactor tag` / `prop [--dry-run]`): atomic rewrites across YAML frontmatter, inline `key:: val` fields, body `#tags` (skipping fenced code blocks, inline code, and URLs), Dataview `FROM`/`WHERE` queries, and `.base` filter/formula/view specs with deterministic unified diff previews and property collision guards
- [x] Ecosystem interop (`import-roam`, `export-hugo`, `export-json-graph`): Roam Research JSON import (nested bullet blocks, `((uid))` -> `^uid` & `[[Note#^uid]]`, daily page titles, tasks, strict path/depth/size limits), Hugo/Astro static Markdown export (wikilinks -> relative Markdown links, normalized frontmatter, draft filtering, assets), and deterministic JSON graph export with optional PageRank/clusters/bridges analytics
- [x] Obsidian `.base` database views engine (`obsidian-rs base`, `/api/bases`, `publish`): YAML `filters` (`and`/`or`/`not`, property/tag/folder/link predicates), computed `formulas` with strict DFS cycle rejection, `table`/`cards` views, `order`, `sort`, `groupBy`, `limit`, SQLite backing, embedded `![[View.base]]` & inline ` ```base ` rendering
- [x] Knowledge Graph Analytics (`obsidian-rs graph --analytics` / `path <from> <to>`, `/api/graph/analytics`, `/api/graph/path`): deterministic power-iteration PageRank, connected-component topic clusters, directed & undirected shortest path, hubs, iterative Tarjan bridges & articulation points, orphans, and grouped unresolved-link reports
- [x] Live incremental OS filesystem `watch` daemon (`obsidian-rs watch`, `serve --watch`): `notify` + burst debouncer syncing created/modified/renamed/deleted `.md`, `.canvas`, and `.base` files into SQLite WAL and pushing granular SSE events (`note_updated`, `note_deleted`, `base_updated`, `base_deleted`, `canvas_updated`, `canvas_deleted`)
- [x] Obsidian Flavored Markdown parsing: `[[Note]]`, `[[Folder/Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `[[Note#Heading|Alias]]`, `[[Note#^block-id]]`, Markdown links, embeds `![[Embed]]`, callouts `> [!note]` (including foldable `-`/`+`), footnotes, H1–H6 outline, block IDs, tasks (`[ ]`, `[x]`, `[/]`, `[-]`), inline fields (`status:: done`, `[priority:: high]`, `(owner:: alice)`, `**stage**:: beta`), and Obsidian Tasks emoji metadata (`📅`, `⏳`, `🛫`, `➕`, `✅`, `❌`, `🔺`/`⏫`/`🔼`/`🔽`/`⏬`, `🔁`)
- [x] Exact heading & block transclusions (`![[Note]]`, `![[Note#Heading]]`, `![[Note#^block-id]]`) in both `serve` HTML and `publish` static sites with strict cycle detection (`embed-cycle`)
- [x] YAML frontmatter properties (`tags`, `aliases`, `cssclasses`, scalars, dates, inline & multiline lists, nested maps) + inline `#nested/tags` (strictly ignoring fenced code blocks, inline code spans, URLs, and hex colors)
- [x] Persistent incremental SQLite FTS5 + indexed `note_fields`, `note_tasks` & `bases` vault cache (`.obsidian-rs-index.db`) with skip-unchanged refresh (**26.03 ms** for 10-note watch updates on a 100k-note vault) and BM25 ranked full-text search (`p50 = 0.366 ms` at 100k notes)
- [x] Live editing & real-time SSE hot-reload (`obsidian-rs serve`): `PUT /api/note/<path>` with atomic write + optimistic ETag/SHA-256 `412 Precondition Failed` protection + `413 Payload Too Large` limit, `POST /api/note` template creation, `DELETE /api/note/<path>` broken-link report, `GET /api/events` SSE stream, and embedded split-pane live editor UI
- [x] Adversarial security hardening: strict HTTP & CLI path/symlink confinement (`400`/`403` on traversal, absolute paths, NUL bytes, escaping/dangling symlinks) and defense-in-depth HTML XSS sanitizer (`<script>`, `<iframe>`, `<object>`, `on*=`, `javascript:`/`vbscript:`/`data:text/html`)
- [x] Obsidian Publish-style static site generator (`obsidian-rs publish <vault> -o <dist>`): `publish: true` / `draft: true` filtering, wikilinks, heading/block transclusions, `.base` views, callouts, footnotes, code blocks, live Dataview tables, `/tags/<tag>.html`, backlinks footers, `search-index.json`, `graph.json`, and `sitemap.xml`
- [x] Daily Notes & Template engine (`obsidian-rs daily <vault> [--date YYYY-MM-DD] [--template path]`): deterministic `{{date}}`, `{{date:FORMAT}}`, `{{time}}`, `{{title}}`, `{{yesterday}}`, `{{tomorrow}}`, and custom variables
- [x] Vault Health Linter (`obsidian-rs doctor <vault>`): broken wikilinks/embeds, duplicate aliases, invalid YAML frontmatter, orphaned attachments, circular embeds, and unclosed code fences/callouts/math blocks in JSON or Markdown
- [x] Full JSON Canvas 1.0 (`.canvas`) parser, validator (`text`/`file`/`link`/`group` nodes + directed `edges`), and bidirectional `.canvas` backlinks graph integration
- [x] Atomic vault-wide note rename & link refactoring (`obsidian-rs rename <vault> <old.md> <new.md> [--dry-run]`) updating heading/block links, embeds, Markdown links, and `.canvas` file/text nodes
- [x] Dataview-compatible DQL query engine (`obsidian-rs dataview` / `query` + `GET`/`POST /api/dataview`): `TABLE`/`LIST`/`TASK` with `FROM` (`#tag`, `"folder"`, `[[Note]]`, `outgoing(...)`, `AND`, `OR`, `-`), `WHERE` (`file.name`, `file.folder`, `file.tags`, `file.mtime`, `contains()`, comparisons, boolean ops), `FLATTEN`, `GROUP BY`, multi-key `SORT`, `LIMIT`
- [x] 100,000-note scale benchmark: cold index in **3,417.97–3,671.13 ms (27,240–29,257 notes/sec)**, 10-note incremental watch refresh in **26.03 ms**, FTS5 BM25 **p50 = 0.366 ms**, Dataview DQL **54.17–117.32 ms**, `.base` view query **134.62–177.37 ms**, PageRank + analytics **262.27–363.05 ms**, peak RSS **943.6–1,041.7 MB**

See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard (`102/102` — `100.0%`).

## Workspace Layout

```text
obsidian-rs/
├── crates/
│   ├── obsidian_rs-core/     # OFM parser, YAML, 3-way semantic merge, AES-256-GCM encrypted vault snapshots, Templater macro engine, vault-wide tag/prop refactorer, Roam/Hugo/JSON-graph interop, graph, Knowledge Graph analytics (PageRank/clusters/bridges/shortest path), Obsidian .base database views & formulas, live OS notify watch daemon, search, Dataview DQL, JSON Canvas, SQLite FTS5/fields/tasks/bases store, atomic rename, transclusion & XSS-sanitized HTML renderer, hardened live SSE HTTP server + editor UI, Obsidian Publish exporter, daily notes/templates, vault doctor
│   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`: merge, snapshot, new, refactor, import-roam, export-hugo, export-json-graph, base, graph, watch, serve, publish, daily, doctor, rename, index, search, dataview/query, bench-vault)
│   └── obsidian_rs-parity/   # 102-fixture differential oracle runner, PARITY.md generator, 100k scale benchmark
├── parity/
│   ├── manifest.json          # Fixture registry (102 cases incl. 3-way merge, AES-256-GCM snapshots, Templater macros, tag/prop refactorer, Roam/Hugo/graph interop, .base views & cycle detection, PageRank/clusters/bridges/shortest path, OS watch daemon & granular SSE, Dataview DQL, SQLite metadata, transclusions, XSS/symlink/412/413 security & scale gates)
│   └── fixtures/              # Real vault inputs & golden oracle expectations
├── scripts/
│   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
│   └── bench.sh               # 100,000-note cold index, Dataview DQL, .base view, PageRank analytics, SQLite FTS5, incremental refresh & RSS benchmark
├── AGENTS.md                  # Rules & workflow for AI coding agents
├── PARITY.md                  # Auto-generated parity scoreboard (102/102)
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
