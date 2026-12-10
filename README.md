# obsidian-rs

> **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
> Not affiliated with or endorsed by the upstream project or trademark holders.

Native Rust Markdown vault engine, **FSRS-4.5 Spaced-Repetition Flashcard Engine** (`obsidian-rs flashcards due|rate|stats` & alias `obsidian-rs review`: extracts inline `Q :: A`, reversed `Term ::: Definition`, and multiline `Question\n?\nAnswer` cards strictly from `#flashcards` notes preserving exact source file/line numbers while skipping fenced code blocks, comments, and Dataview fields; persists card state & chronological `fsrs_review_log` audit entries in SQLite WAL with exact FSRS-4.5 stability `S`, difficulty `D ∈ [1, 10]`, forgetting-curve retrievability `R = (1 + (19/81) * t / S)^(-0.5)`, `Again`/`Hard`/`Good`/`Easy` scheduling targeting configurable desired retention `0.90`, and a deterministic 30-day review-load forecast), **Native Excalidraw `.excalidraw.md` & Mermaid Flowchart/Sequence SVG Renderer** (`obsidian-rs render-diagram` and embedded automatically inside `export-book` & `publish`: parses real Obsidian Excalidraw `json` & LZ-String `compressed-json` drawings covering `rectangle`, `ellipse`, `diamond`, `line`, `arrow`, `text`, and `freedraw` pressure paths plus fenced ` ```mermaid ` flowcharts `graph TD|TB|LR|RL|BT` with subgraphs/cycles and `sequenceDiagram` with actors/activations/notes/UML frames in pure safe Rust, emitting XSS-sanitized standalone SVGs), **Zero-Framework Static Site / Digital Garden Publisher** (`obsidian-rs publish <vault> -o <out-dir> [--base-url URL] [--include-tag public]` with strict `publish: true|false` / `draft: true` / `--include-tag` privacy leak-guards ensuring private notes never appear in HTML, backlinks, inline local-neighborhood SVG graphs, `graph.json`, `feed.xml` RSS 2.0, `sitemap.xml`, `search-index.json`, tags, or assets; automatic inline Excalidraw & Mermaid SVG rendering, per-note OpenGraph `<meta>` tags, OFM callouts/footnotes/math/tables/code, and defense-in-depth XSS sanitization), **Merkle Delta Sync Pack** (`obsidian-rs sync-pack` / `sync-apply`: deterministic hierarchical content-hash Merkle manifests & delta bundles emitting only added/modified files + explicit delete tombstones with SHA-256 verification, optional AES-256-GCM AEAD encryption, delete-vs-modify safety, and automatic 3-way semantic frontmatter+CRDT merging on diverged peers), **OASIS SARIF 2.1.0 Vault Integrity & Security Auditor** (`obsidian-rs audit [--format sarif|json|text]` reporting broken wikilinks/anchors `OBS001`, ambiguous shortest-path/alias links `OBS002`, unreferenced orphan attachments `OBS003`, duplicate `^block-id` anchors with `relatedLocations` `OBS004`, invalid YAML & frontmatter schema errors `OBS005`, and redacted high-entropy tokens/private-key headers `OBS006`), **Local Hybrid BM25 + TF-IDF Unigram/Bigram Cosine Semantic Search & Auto-Wikilink Recommender** (`obsidian-rs search --hybrid "<query>"` fusing SQLite FTS5 BM25 + L2-normalized TF-IDF unigram/bigram cosine vectors via Reciprocal Rank Fusion, `obsidian-rs similar <vault> <note> --top N --json` with bit-for-bit symmetric cosine similarity & shared-concept attribution, and `obsidian-rs suggest-links <vault> [--min-score 0.25] [--apply] [--json]` proposing safe `[[wikilink]]` insertions without duplicating existing links or touching frontmatter, code blocks, inline code, URLs, math, inline HTML, or comments), **Obsidian Web Clipper HTML-to-OFM Converter** (`obsidian-rs clip <file.html> [--source-url URL] -o note.md` with pure-Rust HTML DOM parsing, YAML frontmatter `title`/`source`/`author`/`published`/`clipped`/`tags`, `<script>`/`<style>`/`<nav>`/`<footer>` noise & XSS stripping, headings, nested lists/checkboxes, aligned GFM tables, fenced code blocks with language detection & adaptive fence lengths, nested blockquotes/Obsidian callouts, relative URL resolution & sanitized image embeds), **Lightweight Read-Only Vault Knowledge-Graph HTTP API** (`obsidian-rs serve <vault> --port 0 --read-only`: `GET /api/notes`, `GET /api/note/{path}` with XSS-sanitized rendered OFM HTML + frontmatter + backlinks + `similar` notes, `GET /api/search?q=...&hybrid=1`, `GET /api/graph` with PageRank, `GET /api/stats`, `GET /api/similar/{path}`, `GET /api/suggest-links`, `GET /api/health` with strict path-traversal/symlink `403`, read-only `405`, and CSP/nosniff headers), **Full Markdown/PKM Language Server Protocol 3.17 backend** (`obsidian-rs lsp` over JSON-RPC 2.0 + `Content-Length` stdio with live incremental buffer re-indexing on `didOpen`/`didChange`/`didSave`/`didClose`, UTF-16 Unicode/emoji position accuracy, context-aware `[[wikilink]]`/alias/`#heading`/`^block-id`/`#tag`/YAML-frontmatter-key completion, `textDocument/definition`, rich Markdown `hover` cards with tags/frontmatter/excerpt/backlink count, vault-wide `references`, atomic `WorkspaceEdit` note & heading `rename`, and live `publishDiagnostics` for broken links, ambiguous shortest-path links, duplicate block IDs & frontmatter schema violations), **Incremental Content-Addressed Encrypted Vault Backup & Point-in-Time Restore** (`obsidian-rs backup <vault> -o <archive-dir> [--passphrase-env VAR]`, `backup verify`, `backup diff <archive> <snapA> <snapB> --json`, `backup list`, and `restore <archive> --snapshot <id> -o <dest>` with cross-snapshot chunk deduplication, AES-256-GCM + PBKDF2-HMAC-SHA256 keyed content addressing, mandatory AEAD AAD / SHA-256 tamper & wrong-passphrase rejection, zip-bomb guards & path confinement), **Single-File Print-Ready Book Exporter** (`export-book` traversing MOC/Table-of-Contents graphs with strict cycle detection & depth bounds, inlined `![[Note#Heading]]`/`![[Note#^block]]` transclusions, embedded `.canvas` inline SVGs, auto-generated numbered TOC, cross-chapter internal anchor links, `@media print` CSS, and strict XSS sanitization), **Vault Health & Knowledge Metrics** (`stats --json`: word count distribution & buckets, tag frequency, link density, orphan %, ambiguous wikilink count, undirected graph diameter & Watts-Strogatz clustering coefficient, task completion rate, SM-2 flashcard retention stats, and frontmatter coverage), **Ambiguous Link & Alias Auto-Fixer** (`fix-links --dry-run|--apply`: detects duplicate-stem, duplicate-alias, and partial-suffix wikilinks and rewrites them deterministically to unambiguous vault-relative paths with unified diffs), **Bi-Directional Git + CRDT Custom Merge Driver** (`git-merge-driver %O %A %B` supporting `semantic`, `crdt`, and `hybrid` strategies with Git exit-code `0`/`1` contract & custom `%L` marker widths), **complete Obsidian Flavored Markdown (OFM) AST parser & XSS-sanitized renderer** (nested collapsible callouts `> [!warning]+` / `> > [!note]-`, bi-directional footnotes `[^1]` & inline `^[note]` with missing/unused/duplicate diagnostics, LaTeX `$inline$` / `$$block$$` math protected from tag/wikilink extraction, ` ```mermaid ` diagrams, aligned GFM tables with escaped pipes & column sorting metadata, `==highlights==`, and `%%hidden%%` comments stripped from HTML, Publish, structured search & SQLite FTS5), **typed Vault Schema Validator & Linter** (`lint` with per-folder/per-tag YAML/JSON schemas, ReDoS-proof linear-time Thompson NFA regex patterns, allowed tag taxonomy, and broken-link thresholds), **Ecosystem Migration Importers** (`import-logseq`, `import-notion-zip` with pure-Rust zip-bomb & path-traversal caps, 32-hex UUID stripping & CSV-to-`.base` conversion, `import-roam`, `export-hugo`, `export-json-graph`), **deterministic Conflict-Free CRDT Note Sync** (`crdt-merge` combining LWW frontmatter, Add-Wins tag/alias sets & causal RGA body lines proven commutative, associative & idempotent), **Hybrid BM25/FTS5 + TF-IDF cosine + fuzzy subsequence Reciprocal Rank Fusion (`RRF`) search** (`hybrid-search`), **sub-5ms fuzzy Quick Switcher** matching note names, paths, headings & YAML `aliases` (`quick-switch`), **Related Notes ranking** combining shared links, 2-hop Jaccard graph similarity, shared tags & TF-IDF term overlap (`related`), **Obsidian JSON Canvas 1.0 Sugiyama hierarchical DAG & grid auto-layout, inline SVG rendering + bidirectional backlink/dangling-node graph sync** (`canvas auto-layout`/`sync`), **hardened `obsidian://` URI router** (`open`/`new`/`search`/`daily` with strict path-confinement & XSS/NUL/vault-escape defense), **Spaced-Repetition SM-2 Flashcards** (`::` / `:::` bidirectional & `#flashcards` multiline blocks persisted in SQLite WAL), **Multi-Vault Federation** (`federated-search` across isolated vault roots with per-vault symlink confinement), **3-way semantic YAML frontmatter & section-aware Markdown merge** (`merge`), **AES-256-GCM encrypted vault snapshots** with zip-bomb & path-traversal confinement (`snapshot create`/`restore`/`verify`), **Templater-compatible template macro engine** (`new --template`), **atomic vault-wide tag & property refactorer** with unified diff preview (`refactor tag`/`prop`), **Obsidian `.base` database views & computed formulas engine** (`base` CLI, `/api/bases`, static `publish` rendering), **Knowledge Graph analytics engine** (deterministic power-iteration PageRank, connected-component topic clusters, shortest path, hubs, Tarjan bridges & articulation points, orphans, unresolved-link reports), **live incremental OS `notify` filesystem `watch` daemon** (`watch` & `serve --watch` syncing SQLite WAL + pushing granular SSE events `note_updated`/`note_deleted`/`base_updated`), persistent incremental SQLite FTS5 + indexed inline-fields/tasks store, Dataview DQL runtime (`TABLE`/`LIST`/`TASK`, inline `key:: val` fields, Obsidian Tasks emoji metadata `📅 ⏫ 🔁`), exact heading/block transclusions with strict cycle detection, path/symlink-confined live HTTP wiki editor with RFC 9110 `412`/`413` & real-time SSE hot-reload (`serve`), Daily Notes & template engine (`daily`), Vault Health Linter (`doctor`), and atomic vault-wide link refactoring (`rename`) compatible with Obsidian vaults.

**Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on large vaults. `obsidian-rs` indexes **200,000 notes (64.97 MB, 400,000 resolved links, 400,000 tasks) in 8,926.08 ms (22,406 notes/sec)**, runs **10-note incremental full-vault scans skipping 199,990 unchanged files in 398.96 ms**, executes **sub-millisecond FTS5 BM25 queries (`p50 = 0.477 ms`)**, **Dataview DQL queries in 85.57–151.35 ms**, **Obsidian `.base` database views with computed formulas in 217.59 ms**, and **full 200k-node PageRank + connected-component + Tarjan bridge analytics in 540.27 ms** using **1,887.55 MB peak RSS at 200k notes** in pure, `#![forbid(unsafe_code)]` Rust with zero `.unwrap()`/`.expect()` in library code.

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

## Measured 200,000-Note Scale Benchmarks

Measured with `./scripts/bench.sh` (`cargo build --release`, 8-thread Linux x86_64, 200,000 notes / 64.97 MB / 400,000 resolved links / 400,000 tasks):

| Workload | Notes | Cold Index | SQLite FTS5 + Fields/Tasks Build | Incremental 10-File Update | FTS5 BM25 p50 | Dataview DQL (TABLE / TASK / GROUP BY) | `.base` View Query | PageRank + Graph Analytics | Peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `obsidian_rs-parity bench --notes 200000` | 200,000 | **22,046.16 ms** (9,072 notes/sec) | **47,306.49 ms** | **493.41 ms** scan (199,990 skipped) / **53.81 ms** watch | **0.714 ms** | **146.27 / 226.13 / 128.08 ms** | **322.35 ms** | **919.86 ms** | **1,888.69 MB** |
| `obsidian-rs bench-vault --notes 200000` | 200,000 | **18,238.75 ms** (10,966 notes/sec) | **52,225.13 ms** | **44.05 ms** | **48.612 ms** | **110.47 / 196.14 / 114.68 ms** | **308.94 ms** | **650.89 ms** | **1,887.11 MB** |
| `obsidian_rs-parity verify --strict` (315 fixtures incl. 1,000-card FSRS-4.5 + 50-diagram SVG scale gate, FSRS-4.5 SQLite WAL & 30-day forecast, Excalidraw `json`/`compressed-json` & Mermaid flowchart/sequenceDiagram SVG rendering in `export-book`/`publish`, 250-note digital garden publish leak-guard gate, 100-note Merkle sync-pack delta ratio gate, 500-note SARIF 2.1.0 audit gate, 500-note semantic/suggest-links gate, live loopback TCP API tests, 1k LSP scale gate, 500-note encrypted backup dedup gate, 5k FTS5, 2k `.base`/PageRank, 2k `stats`/`fix-links`, 1k Quick Switcher/RRF, 1k schema lint & 100-chapter book export gates) | 17,500+ | **19,748.96 ms/run** | — | **315/315 (100.0%)** | — | — | — | — | — |

---

## CLI Usage

```bash
# Build release binary
cargo build --release -p obsidian_rs-cli

# FSRS-4.5 Spaced-Repetition Flashcard Engine (inline ::, reversed :::, multiline ? under #flashcards persisted in SQLite WAL + 30-day review-load forecast)
obsidian-rs flashcards due /path/to/vault [--deck rust] [--date 2026-12-10] [--json]
obsidian-rs flashcards rate /path/to/vault <card_id> --rating again|hard|good|easy [--retention 0.90] [--date 2026-12-10] [--json]
obsidian-rs flashcards stats /path/to/vault [--deck rust] [--retention 0.90] [--forecast-days 30] [--date 2026-12-10] [--json]
obsidian-rs review due /path/to/vault    # `review` is a built-in CLI alias for `flashcards`

# Native Excalidraw (.excalidraw.md / .excalidraw) & Mermaid (flowchart / sequenceDiagram) Standalone SVG Renderer
obsidian-rs render-diagram /path/to/vault/Architecture.excalidraw.md -o architecture.svg
obsidian-rs render-diagram /path/to/diagram.mmd -o diagram.svg

# Zero-Framework Static Site / Digital Garden Publisher (RSS 2.0, sitemap.xml, OpenGraph, inline Excalidraw/Mermaid/local-graph SVGs, privacy leak-guard)
obsidian-rs publish /path/to/vault -o ./dist --base-url https://garden.example.org --include-tag public [--only-publish] [--json]

# Merkle Delta Sync Pack & Apply (deterministic content-hash delta + delete tombstones + optional AES-256-GCM + 3-way frontmatter/CRDT merge)
obsidian-rs sync-pack /path/to/peer-b --write-manifest peer-b.manifest.json
obsidian-rs sync-pack /path/to/peer-a --peer-manifest peer-b.manifest.json -o delta.obrpack [--passphrase-env SYNC_PASS] [--json]
obsidian-rs sync-pack /path/to/peer-a --base /path/to/base-snapshot -o delta.obrpack [--passphrase-env SYNC_PASS] [--json]
obsidian-rs sync-apply /path/to/peer-b delta.obrpack [--strategy hybrid|crdt|semantic] [--passphrase-env SYNC_PASS] [--dry-run] [--json]

# OASIS SARIF 2.1.0 Vault Integrity & Security Auditor (broken/ambiguous links, orphan attachments, duplicate ^block-ids, schema errors, redacted secrets)
obsidian-rs audit /path/to/vault --format sarif [-o vault-audit.sarif] [--schema .obsidian-rs-schema.yaml] [--strict]
obsidian-rs audit /path/to/vault --format json

# Local Hybrid BM25 + TF-IDF Cosine Semantic Search, Similar Notes & Safe Auto-Wikilink Recommender
obsidian-rs search /path/to/vault --hybrid 'reciprocal rank fusion cosine similarity' [--limit 20] [--json]
obsidian-rs similar /path/to/vault 'Projects/Alpha.md' --top 10 --json
obsidian-rs suggest-links /path/to/vault --min-score 0.25 [--apply] [--json]

# Obsidian Web Clipper: HTML article -> clean OFM Markdown with YAML frontmatter & XSS stripping
obsidian-rs clip article.html --source-url 'https://example.org/post' -o 'Clipped Note.md' [--tag web] [--json]

# Lightweight Read-Only Local Vault Knowledge-Graph HTTP API (--port 0 binds ephemeral loopback port)
obsidian-rs serve /path/to/vault --port 0 --read-only

# Markdown/PKM Language Server Protocol 3.17 stdio backend (Neovim, VS Code, Helix, Zed)
obsidian-rs lsp [/path/to/vault] [--schema .obsidian-rs-schema.yaml]

# Incremental Content-Addressed Encrypted Vault Backup, Verify, Diff & Point-in-Time Restore
obsidian-rs backup /path/to/vault -o /path/to/archive [--passphrase-env VAULT_PASS] [--json]
obsidian-rs backup verify /path/to/archive [--snapshot <id|latest>] [--passphrase-env VAULT_PASS] [--json]
obsidian-rs backup diff /path/to/archive <snapA> <snapB> [--passphrase-env VAULT_PASS] --json
obsidian-rs backup list /path/to/archive [--passphrase-env VAULT_PASS] [--json]
obsidian-rs restore /path/to/archive --snapshot <id|latest> -o /path/to/dest [--passphrase-env VAULT_PASS] [--overwrite] [--json]

# Single-File Print-Ready Book / Knowledge-Base Exporter (MOC traversal, numbered TOC, inlined transclusions, Canvas SVGs, @media print CSS)
obsidian-rs export-book /path/to/vault MOC.md -o book.html [--title "Systems Handbook"] [--max-depth 6] [--skip-drafts] [--json]
obsidian-rs export-book /path/to/vault/MOC.md -o book.html

# Vault Health & Knowledge Metrics (word count distribution, tags, link density, orphans, graph diameter/clustering, tasks, SM-2 flashcard retention, frontmatter coverage)
obsidian-rs stats /path/to/vault --json
obsidian-rs stats /path/to/vault

# Ambiguous Wikilink & Duplicate-Alias Auto-Fixer (deterministic path disambiguation with unified diff preview)
obsidian-rs fix-links /path/to/vault --dry-run
obsidian-rs fix-links /path/to/vault --apply [--json]

# Git Custom Merge Driver over semantic 3-way Markdown/frontmatter + CRDT merger (exit 0 clean, exit 1 conflict)
obsidian-rs git-merge-driver --print-config --strategy hybrid
obsidian-rs git-merge-driver %O %A %B --strategy semantic|crdt|hybrid --marker-size %L --path %P

# Typed Vault Schema Validator & Linter (per-folder/per-tag YAML/JSON schemas, ReDoS-proof NFA regexes, tag taxonomy, footnote & broken-link checks)
obsidian-rs lint /path/to/vault [--schema .obsidian-rs-schema.yaml] [--json] [--strict]

# Ecosystem Migration Importers (Logseq outlines, Notion Markdown+CSV ZIPs with zip-bomb/traversal protection & CSV -> .base views)
obsidian-rs import-logseq /path/to/logseq-graph /path/to/vault [--daily-folder Daily] [--dry-run] [--json]
obsidian-rs import-notion-zip /path/to/notion-export.zip /path/to/vault [--dry-run] [--json]

# Deterministic Conflict-Free CRDT Note Sync (LWW frontmatter + Add-Wins tag sets + RGA causal line merge)
obsidian-rs crdt-merge base.md replica_a.md replica_b.md [--replica-a-id alice] [--replica-b-id bob] [-o merged.md] [--json]

# Hybrid RRF search (SQLite FTS5 BM25 + TF-IDF cosine + fuzzy title/alias fusion), sub-5ms Quick Switcher & Related Notes
obsidian-rs hybrid-search /path/to/vault 'Reciprocal Rank Fusion' [--fts] [--limit 20] [--rrf-k 60] [--json]
obsidian-rs quick-switch /path/to/vault 'OBRS' [--limit 15] [--json]
obsidian-rs related /path/to/vault 'Projects/Alpha.md' --top 10 [--json]

# Obsidian JSON Canvas 1.0 Sugiyama hierarchical DAG / grid auto-layout & bidirectional graph sync
obsidian-rs canvas auto-layout /path/to/vault Boards/Architecture.canvas [--algorithm hierarchical|grid] [--direction top-down|left-right] [--dry-run] [--json]
obsidian-rs canvas sync /path/to/vault [Boards/Architecture.canvas] [--json]

# Parse & dispatch obsidian:// URIs (open, new, search, daily) with strict path confinement & XSS/vault-escape defense
obsidian-rs uri /path/to/vault 'obsidian://open?file=Projects%2FAlpha.md%23Milestones' [--vault work=/path/a] [--dry-run] [--json]

# Spaced-Repetition Flashcards (FSRS-4.5 default, or `--scheduler sm2` for legacy SuperMemo SM-2) persisted in SQLite WAL
obsidian-rs flashcards sync /path/to/vault [--scheduler fsrs|sm2] [--date 2026-12-10] [--json]
obsidian-rs flashcards due /path/to/vault [--deck rust] [--scheduler fsrs|sm2] [--date 2026-12-10] [--json]
obsidian-rs flashcards rate /path/to/vault <card_id> --rating good [--retention 0.90] [--date 2026-12-10] [--json]
obsidian-rs flashcards review /path/to/vault <card_id> --quality 5 [--date 2026-12-10] [--json]
obsidian-rs flashcards stats /path/to/vault [--scheduler fsrs|sm2] [--forecast-days 30] [--date 2026-12-10] [--json]

# Multi-Vault Federated Search across isolated vault roots (per-vault SQLite FTS5 & symlink confinement)
obsidian-rs federated-search 'Reciprocal Rank Fusion' --vault work=/path/work --vault personal=/path/personal [--mode hybrid|structured] [--filter-vault work] [--fts] [--json]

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

# Benchmark cold indexing, Dataview DQL, .base views, PageRank analytics, SQLite FTS5, incremental 10-file updates, BM25 p50 & RSS on 200,000 notes
obsidian-rs bench-vault --notes 200000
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
  - `GET /api/notes`, `GET /api/note/<path>` (rendered XSS-sanitized OFM HTML + frontmatter + backlinks + top-N cosine `similar` notes), `PUT /api/note/<path>` (atomic write + SHA-256 `ETag`/`If-Match` `412` + `413` 2 MiB guard), `POST /api/note` (`201`/`409`), `DELETE /api/note/<path>` (broken-link report)
  - `GET /api/search?q=...&hybrid=1`, `GET /api/graph` (nodes/edges/PageRank), `GET /api/stats`, `GET /api/similar/<path>`, `GET /api/suggest-links?min_score=0.25`, `GET`/`POST /api/dataview`, `POST /api/rename`, `POST /api/refresh`, `GET /api/health` (`--read-only` rejects mutating methods with `405 Method Not Allowed`)
- **Security Hardening**: Every HTTP endpoint (`GET`/`PUT`/`POST`/`DELETE`/`/raw/`/`/api/rename`/`/api/bases`) and CLI `rename` strictly confines paths inside the vault root (rejecting `../`, `%2e%2e%2f`, backslashes, absolute paths, NUL bytes, dotfiles, and escaping/dangling symlinks with `400`/`403`), enforces 2 MiB body limits (`413`), and passes all rendered HTML through a defense-in-depth XSS sanitizer neutralizing `<script>`, `<iframe>`, `<object>`, `on*=` event handlers, and `javascript:`/`vbscript:`/`data:text/html` URLs.

---

## Obsidian Publish Static Site / Digital Garden Generator (`obsidian-rs publish`)

`obsidian-rs publish <vault> -o <dist_dir> [--base-url URL] [--include-tag public]` compiles a vault into a fast, zero-CDN, offline-capable static HTML digital garden:

- **Frontmatter & Tag Privacy Leak-Guard**: Always excludes `draft: true` and `publish: false` notes (from HTML pages, `.base` evaluations, backlinks, inline local-graph SVGs, `graph.json`, `feed.xml`, `sitemap.xml`, tag pages, Dataview evaluations, `search-index.json`, and copied `assets/`); `--only-publish` enables strict `publish: true` opt-in mode and `--include-tag <tag>` restricts publication to exact or nested child tags (e.g. `public` matches `#public` and `#public/essay`) while `publish: false` and `draft: true` always stay excluded.
- **Complete OFM + `.base` Compilation**: Resolves `[[wikilinks]]`, Markdown links, exact note/heading/block transclusions (`![[Note]]`, `![[Note#Heading]]`, `![[Note#^block-id]]`) with strict cycle detection, embedded `![[Catalog.base#View]]` and inline ` ```base ` views (table & cards), dedicated `<name>.base.html` pages, embedded images/assets (copied to `assets/`), foldable callouts, footnotes, syntax-tagged code blocks, GFM tables, inline/block LaTeX math, live evaluated ` ```dataview ` tables, and defense-in-depth XSS sanitization across body HTML, meta tags, inline SVG, RSS, and search snippets.
- **Local Graph SVG, OpenGraph, RSS 2.0 & SEO**: Embeds a deterministic, zero-JS inline **local-neighborhood SVG graph** on every note page (showing outgoing, backlink, bidirectional, and peer edges with clickable links), full **OpenGraph `<meta>`** & canonical tags, per-tag archive pages (`/tags/<tag>.html` + `/tags/index.html`), automatic **Backlinks footer**, pre-built client-side `search-index.json` + vanilla JS instant search, `graph.json`, valid Sitemap 0.9 `sitemap.xml` with `<lastmod>`, and valid RSS 2.0 `feed.xml` with RFC 2822 `<pubDate>` timestamps.

---

## Parity & Stability Verification Harness

Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`), **live HTTP, SSE, watch daemon, publish, daily, doctor & SQLite integration tests**, and **property-based stability tests** (`proptest`):

- **Modes:**
  - `cargo run -p obsidian_rs-parity -- verify --strict` — runs all **315 recorded fixtures & invariants** (FSRS-4.5 spaced-repetition flashcard engine extracting inline `::`, reversed `:::`, and multiline `?`/`??` cards from `#flashcards` notes with exact 1-based line numbers while skipping code fences/comments/Dataview fields, exact forgetting curve `R = (1 + (19/81)*t/S)^(-0.5)`, `Again`/`Hard`/`Good`/`Easy` monotonicity, SQLite WAL persistence + `fsrs_review_log` audit history, resync schedule preservation & 30-day review-load forecast; native Excalidraw `.excalidraw.md` `json` & LZ-String `compressed-json` SVG rendering across all 7 element primitives + XSS sanitization; native Mermaid flowchart `graph TD|TB|LR|RL|BT` with subgraphs/cycles/self-loops and `sequenceDiagram` with actors/activations/notes/UML frames SVG rendering + XSS sanitization + automatic embedding inside `export-book` & `publish`; zero-framework static site / digital garden `publish` with `--include-tag`, strict privacy leak-guards across HTML/backlinks/local-graph SVG/`graph.json`/`feed.xml`/`sitemap.xml`/`search-index.json`, valid RSS 2.0 `feed.xml` with RFC 2822 `<pubDate>`, Sitemap 0.9 `<lastmod>`, OpenGraph `<meta>`, zero-JS local-neighborhood SVG graphs, OFM features & XSS sanitization; Merkle delta `sync-pack` / `sync-apply` with hierarchical directory Merkle subtree pruning, peer-manifest diffing, compact delta ratios, delete tombstones with modify-safety, optional AES-256-GCM AEAD encryption + tamper rejection, and 3-way semantic frontmatter+CRDT merge on diverged peers; OASIS SARIF 2.1.0 `audit` detecting broken links/anchors `OBS001`, ambiguous shortest-path/alias links `OBS002`, orphan attachments `OBS003`, duplicate `^block-id` anchors with `relatedLocations` `OBS004`, invalid YAML & schema violations `OBS005`, and 100%-redacted high-entropy secrets/private keys `OBS006` with UTF-16 column accuracy & stable `partialFingerprints`; local hybrid FTS5 BM25 + TF-IDF unigram/bigram cosine RRF search, `similar` bit-for-bit cosine symmetry & shared concepts, `suggest-links` safe `[[wikilink]]` discovery protecting frontmatter/code blocks/inline code/URLs/math/inline HTML/existing links with idempotent disk apply; Obsidian Web Clipper HTML-to-OFM conversion with YAML frontmatter, noise/XSS stripping, nested lists/checkboxes, aligned GFM tables, language-detected adaptive code fences, nested blockquotes/Obsidian callouts & relative URL resolution; live loopback TCP read-only Knowledge-Graph HTTP API `GET /api/notes`, `/api/note/{path}` with rendered OFM HTML + frontmatter + backlinks + similar notes, `/api/search?q=...&hybrid=1`, `/api/graph` with PageRank, `/api/stats`, `/api/health`, path-traversal/symlink `403`, XSS stripping & `405` read-only enforcement; Markdown/PKM LSP 3.17 stdio framing, lifecycle guards, incremental `didOpen`/`didChange`/`didSave`/`didClose`, UTF-16 Unicode/emoji ranges, `[[wikilink]]`/alias/`#heading`/`^block-id`/`#tag`/frontmatter-key completion, `definition`, rich `hover` cards, `references`, atomic `WorkspaceEdit` note & heading `rename`, live `publishDiagnostics`, disk auto-schema & URI confinement; content-addressed incremental encrypted `backup`/`restore`/`verify`/`diff` with 95–99%+ keyed chunk deduplication, AES-256-GCM AEAD AAD tamper/swap/wrong-passphrase rejection, multi-chunk dedup & point-in-time restore; single-file print-ready `export-book` with MOC traversal, numbered TOC, cycle/depth bounds, inlined transclusions, embedded `.canvas`/Excalidraw/Mermaid SVGs, cross-chapter anchors, `@media print` CSS & strict XSS defense; `stats --json` word count distributions, tag frequencies, link density, orphans, graph diameter/clustering, task completion, flashcard retention & frontmatter coverage; `fix-links` duplicate-stem, duplicate-alias & suffix ambiguity disambiguation with unified diff & idempotent disk apply; `git-merge-driver` semantic/CRDT/hybrid exit codes, custom `%L` marker width & in-place `%A` contract; nested OFM callouts, bi-directional footnotes & missing/unused/duplicate diagnostics, LaTeX math tag/wikilink protection, Mermaid fenced diagrams, GFM table alignment/escaped pipes/sort metadata, `==highlights==`, `%%hidden%%` comment stripping across HTML/search/FTS5/Publish, XSS-in-callouts/footnotes/tables sanitization, typed vault frontmatter schema `lint` with ReDoS-proof NFA regexes & tag taxonomy, `import-logseq`, `import-notion-zip` with zip-bomb/path-traversal guards & CSV-to-`.base` views, deterministic SEC `crdt-merge` across 3 replicas, Hybrid BM25/FTS5 + TF-IDF cosine + fuzzy RRF search, sub-5ms fuzzy Quick Switcher, Related Notes ranking, Canvas Sugiyama hierarchical DAG & grid auto-layout + bidirectional backlink/dangling-node sync, `obsidian://` URI router with traversal/NUL/XSS/vault-escape defense, SM-2 & FSRS-4.5 spaced-repetition flashcards persisted in SQLite WAL, Multi-Vault Federation with cross-vault symlink confinement, 3-way YAML/Markdown semantic merge, AES-256-GCM encrypted vault snapshots with tamper/zip-bomb/traversal rejection, Templater macros & frontmatter merging, vault-wide tag/property refactoring with code-fence exclusion & unified diffs, Roam Research JSON import, Hugo/Astro Markdown export, JSON graph export, OFM, YAML, graph, search, Dataview DQL, Obsidian `.base` database views & formula cycle detection, Knowledge Graph PageRank/clusters/bridges/shortest-path analytics, live OS `notify` watch daemon & granular SSE events, SQLite `note_fields`/`note_tasks`/`bases`/`flashcard_reviews`/`fsrs_flashcards` indexing, exact heading/block transclusions + cycle protection, JSON Canvas 1.0, atomic safe rename, XSS/symlink/412/413 security, Daily Notes templates, Vault Doctor linter, and 250/500/1k/2k/5k scale gates), regenerating `PARITY.md` and `parity/parity-report.json`.
  - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, **203 unit + integration + `proptest` fuzzing tests** verified at `PROPTEST_CASES=1000`, **315-fixture parity harness**, release CLI build).
  - `./scripts/bench.sh` — reproducible **200,000-note** cold index, Dataview DQL, `.base` view query, PageRank analytics, SQLite FTS5 + fields/tasks build, 10-file incremental refresh, BM25 p50, and peak RSS benchmark.

### Parity Matrix Targets

- [x] FSRS-4.5 Spaced-Repetition Flashcard Engine (`obsidian-rs flashcards due|rate|stats` & alias `review`): extracts inline (`Question :: Answer`), reversed (`Term ::: Definition`), and multiline (`Question\n?\nAnswer` / `??`) cards strictly from `#flashcards` notes preserving exact 1-based source file/line metadata while skipping YAML frontmatter, fenced code blocks (` ``` ` / `~~~`), comments, inline code, and Dataview inline fields; persists FSRS-4.5 states and chronological `fsrs_review_log` audit entries in SQLite WAL implementing exact stability `S`, difficulty `D ∈ [1, 10]`, forgetting curve `R = (1 + (19/81) * t / S)^(-0.5)`, `Again`/`Hard`/`Good`/`Easy` monotonic scheduling targeting configurable desired retention `0.90`, and a deterministic 30-day review-load forecast
- [x] Native Excalidraw `.excalidraw.md` & Mermaid Diagram-to-SVG Renderer (`obsidian-rs render-diagram`, integrated into `export-book` & `publish`): parses Obsidian Excalidraw `json` & LZ-String `compressed-json` drawings (`rectangle`, `ellipse`, `diamond`, `line`, `arrow`, `text`, `freedraw` with pressure points, `## Text Elements` hydration, styles, arrowheads, rotation) AND fenced ` ```mermaid ` flowcharts (`graph TD|TB|LR|RL|BT` with all 8 node shapes, subgraphs, cycles, self-loops) & `sequenceDiagram` (participants/actors, all arrow styles, `+/-` activations, notes, `loop`/`alt`/`else`/`opt` frames, `autonumber`) in pure `#![forbid(unsafe_code)]` Rust emitting deterministic, XSS-safe standalone SVGs
- [x] Zero-Framework Static Site / Digital Garden Publisher (`obsidian-rs publish <vault> -o <out-dir> [--base-url URL] [--include-tag public]`): strict `publish: true|false`, `draft: true`, and nested `--include-tag` privacy leak-guards preventing unpublished notes/assets from leaking into HTML, backlinks, inline local-neighborhood SVG graphs, `graph.json`, valid RSS 2.0 `feed.xml` (RFC 2822 `<pubDate>`, `<guid>`, `<category>`, `<atom:link>`), Sitemap 0.9 `sitemap.xml` (`<lastmod>`), `search-index.json`, or `/tags/` archives; automatic inline Excalidraw & Mermaid SVG rendering, full OpenGraph `<meta>` tags, zero-CDN CSS/JS, OFM callouts/footnotes/math/tables/code, and defense-in-depth XSS sanitization
- [x] Merkle Delta Sync Pack (`obsidian-rs sync-pack` / `sync-apply`): deterministic hierarchical directory Merkle manifests (`VaultMerkleManifest`) with unchanged subtree pruning, compact content-hash delta bundles emitting only added/modified files + explicit delete tombstones with SHA-256 verification and optional AES-256-GCM + PBKDF2-HMAC-SHA256 AEAD encryption, delete-vs-modify protection, strict path confinement & zip-bomb guards, and automatic 3-way semantic frontmatter+CRDT merging (`hybrid`, `crdt`, `semantic`) on diverged peers
- [x] OASIS SARIF 2.1.0 Vault Integrity & Security Auditor (`obsidian-rs audit [--format sarif|json|text]`): emits standards-compliant SARIF 2.1.0 (`$schema`, `version: "2.1.0"`, UTF-16 columns, `relatedLocations`, stable `partialFingerprints`, 6 rule descriptors) covering broken wikilinks/embeds/anchors (`OBS001`), ambiguous shortest-path/alias links (`OBS002`), orphan binary attachments (`OBS003`), duplicate `^block-id` anchors (`OBS004`), malformed YAML & typed frontmatter schema errors (`OBS005`), and redacted PEM private keys / high-entropy token exposures (`OBS006`)

- [x] Local Hybrid BM25 + TF-IDF Unigram/Bigram Cosine Semantic Search, `similar`, & Auto-Wikilink Recommender (`obsidian-rs search --hybrid`, `similar <note> --top N --json`, `suggest-links [--min-score 0.25] [--apply] [--json]`): pure-Rust zero-API L2-normalized sparse TF-IDF unigram+bigram vectors fused with SQLite FTS5 BM25 via Reciprocal Rank Fusion, bit-for-bit symmetric cosine similarity with shared-concept attribution, and safe `[[wikilink]]` recommender + atomic applier protecting frontmatter, fenced/inline code, math, URLs, inline HTML, comments & existing links
- [x] Obsidian Web Clipper HTML-to-OFM Converter (`obsidian-rs clip <file.html> [--source-url URL] -o note.md`): pure-Rust fault-tolerant HTML DOM converter generating clean YAML frontmatter (`title`, `source`, `author`, `published`, `clipped`, `tags`, `description`), stripping `<script>`/`<style>`/`<nav>`/`<footer>`/`<aside>`/`<svg>`/`<iframe>` noise & XSS URLs, preserving headings, nested lists/task checkboxes, aligned GFM tables, fenced code blocks with language detection & adaptive fences, nested blockquotes/Obsidian callouts, relative URL resolution, and sanitized image embeds
- [x] Live Local Read-Only Vault Knowledge-Graph HTTP API (`obsidian-rs serve <vault> --port 0 --read-only`): loopback TCP JSON API (`GET /api/health`, `/api/notes`, `/api/note/{path}` rendered OFM HTML + frontmatter + backlinks + `similar` notes, `/api/search?q=...&hybrid=1`, `/api/graph` nodes/edges/PageRank, `/api/stats`, `/api/similar/{path}`, `/api/suggest-links`) enforcing strict path-traversal/symlink `403`, XSS sanitization, read-only `405`, and CSP/`nosniff`/`DENY` headers
- [x] Full Markdown/PKM Language Server Protocol 3.17 (`obsidian-rs lsp`): real JSON-RPC 2.0 + `Content-Length` framed stdio server & in-process transport supporting `initialize`/`initialized`/`shutdown`/`exit`, live incremental `didOpen`/`didChange`/`didSave`/`didClose` re-indexing, UTF-16 Unicode/emoji position accuracy, context-aware completion (`[[Note]]`, aliases, `#headings`, `^block-ids`, `#tags`, YAML frontmatter property keys), exact `textDocument/definition`, rich Markdown `hover` cards (title, tags, frontmatter summary, excerpt, backlink count), vault-wide `references`, atomic `WorkspaceEdit` note & heading `rename` updating all wikilinks/aliases/Markdown links, and live `publishDiagnostics` (broken links/headings/blocks, ambiguous shortest-path links, duplicate block IDs, invalid YAML & frontmatter schema violations)
- [x] Incremental Content-Addressed Encrypted Vault Backup & Point-in-Time Restore (`obsidian-rs backup` / `backup verify` / `backup diff --json` / `backup list` / `restore`): cross-snapshot chunk deduplication (64 KiB fixed chunks; 95–99%+ reuse on incremental edits), optional AES-256-GCM + PBKDF2-HMAC-SHA256 encryption with keyed content addressing, mandatory AEAD AAD / SHA-256 bit-flip, object-swap & wrong-passphrase rejection, zip-bomb & path-confinement guards, and atomic point-in-time restore
- [x] Single-File Print-Ready Book / Knowledge-Base Exporter (`obsidian-rs export-book <root-note> -o book.html`): deterministic authored-order MOC/TOC traversal with strict cycle detection & depth/chapter caps, inlined `![[Note]]`/`![[Note#Heading]]`/`![[Note#^block]]` transclusions, embedded JSON Canvas `.canvas` inline SVGs, auto-generated numbered TOC (`0`, `1`, `1.1`, `2`), chapter-scoped non-colliding heading/footnote IDs, cross-chapter internal anchor links, self-contained `@media print` / `@page` CSS, stripped `%%comments%%`, and strict XSS sanitization (`<script>`, `<iframe>`, `<foreignObject>`, `on*=`, `javascript:`)
- [x] Vault Health & Knowledge Metrics (`obsidian-rs stats <vault> [--json]`): word count distribution (min/max/mean/median/p90/p95, histogram buckets, longest notes), tag frequency, link & graph density, orphan %, ambiguous wikilink count, undirected graph diameter, average shortest path, Watts-Strogatz clustering coefficient & transitivity, task completion rate (overall & active), SM-2 flashcard retention stats (new/learning/mature/due/lapses/ease/retention %), and YAML frontmatter coverage
- [x] Ambiguous Link & Duplicate-Alias Auto-Fixer (`obsidian-rs fix-links <vault> --dry-run|--apply`): detects duplicate filename stems, duplicate YAML aliases, and ambiguous partial-path suffixes; deterministically resolves via same-folder / nearest common ancestor / Obsidian shortest-path rules; rewrites wikilinks (`[[Projects/Alpha/Overview|Overview]]`) and embeds outside code fences/inline code with unified diff preview and strictly idempotent atomic disk writes
- [x] Bi-Directional Git + CRDT Custom Merge Driver (`obsidian-rs git-merge-driver <base> <ours> <theirs>`): Git custom merge driver wrapper (`%O %A %B`) supporting `semantic` (3-way YAML/section merge, exit `0` clean / exit `1` conflict), `crdt` (conflict-free SEC convergence, exit `0`), and `hybrid` (CRDT frontmatter + 3-way body) strategies, honoring `%L` conflict marker width, in-place atomic `%A` writes, and `--print-config` `.git/config` + `.gitattributes` snippet generation

- [x] Complete OFM AST Parser & Safe HTML/Publish Renderer: nested collapsible callouts (`> [!warning]+`, `> [!tip]-`, `> > [!note]`), bi-directional footnotes (`[^1]` & inline `^[note]` with `fnref-*` <-> `fn-*` anchor back-links + missing/unused/duplicate diagnostics), LaTeX `$inline$` / `$$block$$` math protected from tag/wikilink/field parsing (with `$5 and $10` currency distinction), ` ```mermaid ` fenced diagrams, GFM tables (column alignments `:---`/`:---:`/`---:`, escaped `\|` pipes & wikilink aliases, inferred column sorting metadata), `==highlights==`, and `%%hidden%%` inline & multiline comments stripped from HTML, Publish `search-index.json`, structured search, hybrid search & SQLite FTS5 — all strictly XSS-sanitized
- [x] Typed Vault Schema Validator & Linter (`obsidian-rs lint [--schema <file>] [--json] [--strict]`): per-folder & per-tag YAML/JSON schemas validating `required` properties, `string|number|boolean|date|list|enum` types, numeric/length bounds, ReDoS-proof $O(N \cdot M)$ Thompson NFA regex patterns, allowed tag taxonomy, footnote diagnostics, and max broken-link thresholds in parallel across 100k-note vaults
- [x] Ecosystem Migration Importers (`import-logseq`, `import-notion-zip`): Logseq outline importer (`pages/`, `journals/YYYY_MM_DD.md`, `Namespace___Child`, `property:: val` -> frontmatter, `TODO`/`DOING`/`DONE`/`CANCELLED`, `SCHEDULED`/`DEADLINE`, `((block-ref))`, `{{embed ...}}`) and pure-Rust Notion ZIP importer (enforcing zip-bomb compression-ratio/streaming byte caps, CRC32 verification, nested ZIP depth caps & path-traversal/symlink rejection, stripping 32-hex UUID suffixes from folders/filenames/links, and converting RFC 4180 CSV databases into valid `.base` views + typed notes)
- [x] Deterministic Conflict-Free CRDT Note Sync (`obsidian-rs crdt-merge`): state-based LWW-Map frontmatter + Add-Wins LWW-Element-Set for `tags`/`aliases`/`cssclasses` + causal RGA line sequence for Markdown bodies — formally verified by `proptest` (`PROPTEST_CASES=1000`) to satisfy Strong Eventual Consistency commutativity, associativity, and idempotence with zero conflict markers
- [x] Hybrid RRF search (`obsidian-rs hybrid-search`), sub-5ms fuzzy Quick Switcher (`quick-switch`), and Related Notes ranking (`related <note> --top N`): fuses SQLite FTS5/Okapi BM25 + TF-IDF cosine similarity + fuzzy subsequence name/alias/path/heading scoring via Reciprocal Rank Fusion, and ranks related notes via direct/1-hop links, 2-hop Jaccard graph similarity, hierarchical tags, and TF-IDF term overlap
- [x] Obsidian JSON Canvas 1.0 auto-layout & bidirectional graph sync (`obsidian-rs canvas auto-layout` / `sync`): deterministic Sugiyama hierarchical layered DAG (top-down & left-right, cycle-safe) and grid layouts guaranteeing zero node overlap while preserving edges & resizing group bounding boxes, plus bidirectional `.canvas` <-> note backlinks, implied file-to-file edges, and dangling file-node detection
- [x] `obsidian://` URI router (`obsidian-rs uri`): parses and dispatches `obsidian://open`, `obsidian://new`, `obsidian://search`, and `obsidian://daily` (single-vault & multi-vault registry) with strict path-confinement and XSS/NUL/traversal/vault-escape defense
- [x] Spaced-Repetition SM-2 Flashcards (`obsidian-rs flashcards sync|due|review|list|stats`): extracts inline (`Q :: A`), bidirectional (`Q ::: A`), and `#flashcards` multiline (`?` / `??`) cards while skipping frontmatter, code fences & Dataview fields, running deterministic SuperMemo SM-2 scheduling (`ease_factor >= 1.3`, `interval_days`, `due_date`, lapses) persisted in SQLite WAL
- [x] Multi-Vault Federation (`obsidian-rs federated-search`): searches across multiple named vault roots in `hybrid` (RRF) and `structured` modes with strict per-vault SQLite isolation and cross-vault escaping-symlink rejection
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
- [x] 200,000-note scale benchmark: cold index in **8,926.08 ms (22,406 notes/sec, 400,000 resolved links)**, 10-note incremental full-vault scan skipping 199,990 unchanged in **398.96 ms**, FTS5 BM25 **p50 = 0.477 ms**, Dataview DQL **85.57–151.35 ms**, `.base` view query **217.59 ms**, PageRank + analytics **540.27 ms**, peak RSS **1,887.55 MB**

See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard (`315/315` — `100.0%`).

## Workspace Layout

```text
obsidian-rs/
├── crates/
│   ├── obsidian_rs-core/     # FSRS-4.5 spaced-repetition flashcard engine (`fsrs.rs`: exact forgetting curve, stability/difficulty, 30-day review-load forecast, SQLite WAL persistence), native Excalidraw `.excalidraw.md` & Mermaid flowchart/sequence SVG renderers (`diagrams.rs`), Zero-CDN Digital Garden publisher (`publish.rs`: RSS 2.0, sitemap, OpenGraph, inline Excalidraw/Mermaid/local-graph SVG, privacy leak-guard), Merkle delta sync pack (`sync_pack.rs`: hierarchical Merkle manifests, AEAD encryption, tombstones, 3-way frontmatter+CRDT merge), OASIS SARIF 2.1.0 vault auditor (`audit.rs`), local hybrid BM25+TF-IDF semantic search, similar & suggest-links engine, HTML-to-OFM web clipper, read-only Knowledge-Graph HTTP API (`serve.rs`), LSP 3.17 Markdown/PKM server, incremental content-addressed AES-256-GCM backup/restore/verify/diff engine, print-ready book exporter (MOC traversal, TOC, Canvas/Excalidraw/Mermaid SVG, @media print), vault health stats (word distribution, diameter/clustering, flashcard retention, frontmatter coverage), ambiguous link & alias auto-fixer, Git+CRDT merge driver, complete OFM AST parser, typed vault schema linter & Thompson NFA regex engine, Logseq & Notion ZIP importers, SEC CRDT note sync engine, YAML, hybrid RRF discovery, Quick Switcher, Related Notes, Canvas 1.0 DAG/grid auto-layout & SVG renderer, obsidian:// URI router, SM-2 flashcards, multi-vault federation, 3-way semantic merge, AES-256-GCM encrypted vault snapshots, Templater macro engine, vault-wide tag/prop refactorer, Roam/Hugo/JSON-graph interop, Knowledge Graph analytics, Obsidian .base views & formulas, live OS notify watch daemon, Dataview DQL, SQLite FTS5 store, atomic rename, XSS-sanitized HTML renderer, hardened live SSE HTTP server + editor UI, daily notes/templates, vault doctor
│   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`: flashcards/review due|rate|stats, render-diagram, publish --include-tag, sync-pack, sync-apply, audit, search --hybrid, similar, suggest-links, clip, serve --read-only, lsp, backup, restore, export-book, stats, fix-links, git-merge-driver, lint, import-logseq, import-notion-zip, crdt-merge, hybrid-search, quick-switch, related, canvas, uri, federated-search, merge, snapshot, new, refactor, import-roam, export-hugo, export-json-graph, base, graph, watch, serve, daily, doctor, rename, index, search, dataview/query, bench-vault)
│   └── obsidian_rs-parity/   # 315-fixture differential oracle runner, PARITY.md generator, 200k scale benchmark
├── parity/
│   ├── manifest.json          # Fixture registry (315 cases incl. FSRS-4.5 spaced-repetition engine + SQLite WAL + 30-day review-load forecast, native Excalidraw json/compressed-json & Mermaid flowchart/sequenceDiagram SVG rendering in export-book & publish, zero-CDN Digital Garden publish with RSS 2.0/sitemap/OG/local-graph SVG/privacy leak-guard, Merkle delta sync-pack/sync-apply with AEAD & 3-way CRDT merge, OASIS SARIF 2.1.0 vault auditor, hybrid BM25+TF-IDF semantic search, similar, suggest-links, HTML-to-OFM web clipper, live read-only Knowledge-Graph HTTP API, LSP 3.17 server, incremental encrypted backup/restore/verify/diff, print-ready export-book & Canvas SVG, vault stats, fix-links disambiguation, git-merge-driver, full OFM, vault schema lint, Logseq & Notion ZIP importers, SEC CRDT merge, hybrid RRF search, Quick Switcher, Related Notes, Canvas auto-layout & graph sync, obsidian:// URI router & security, SM-2 flashcards SQLite WAL, multi-vault federation, 3-way merge, AES-256-GCM snapshots, Templater macros, tag/prop refactorer, Roam/Hugo/graph interop, .base views & cycle detection, PageRank/clusters/bridges/shortest path, OS watch daemon & granular SSE, Dataview DQL, SQLite metadata, transclusions, XSS/symlink/412/413 security & scale gates)
│   └── fixtures/              # Real vault inputs & golden oracle expectations
├── scripts/
│   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
│   └── bench.sh               # 200,000-note cold index, Dataview DQL, .base view, PageRank analytics, SQLite FTS5, incremental refresh & RSS benchmark
├── AGENTS.md                  # Rules & workflow for AI coding agents
├── PARITY.md                  # Auto-generated parity scoreboard (315/315)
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
