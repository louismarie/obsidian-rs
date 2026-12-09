    # obsidian-rs

    > **Independent clean-room Rust reimplementation targeting compatibility with Obsidian (Electron / Markdown Vault Format).**
    > Not affiliated with or endorsed by the upstream project or trademark holders.

    Native Rust Markdown vault indexer, query engine, and app core compatible with Obsidian vaults.
    **Why:** Obsidian runs on Electron and degrades in RAM usage, startup time, graph rendering, and search on vaults with 10,000+ notes.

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

    ## Parity & Stability Verification Harness

    Every feature in this repository is gated by a **differential parity harness** (`crates/obsidian_rs-parity`) and **property-based stability tests** (`proptest`):

    - **Oracle:** Vault specification & golden graph oracle verifying YAML frontmatter, wikilinks, embeds, aliases, block IDs, nested tags, backlink graph, search, and Dataview queries across 10k+ note vaults
    - **Modes:**
      - `cargo run -p obsidian_rs-parity -- verify` — runs the Rust engine against all recorded fixtures & invariants, regenerates `PARITY.md` and `parity/parity-report.json`.
      - `cargo run -p obsidian_rs-parity -- verify --live-oracle` — runs both the upstream oracle and the Rust binary side-by-side and diffs outputs/side-effects directly.
      - `./scripts/verify-parity.sh` — full local & CI quality gate (`fmt`, `clippy -D warnings`, unit tests, `proptest` fuzzing, parity harness).
      - `./scripts/bench.sh` — reproducible latency and peak-RSS comparison against upstream.

    ### Parity Matrix Targets

    - [ ] Obsidian Flavored Markdown parsing: `[[Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `[[Note#^block-id]]`, `![[Embed]]`, callouts `> [!note]`
- [ ] YAML frontmatter properties (`tags`, `aliases`, `cssclasses`, dates, lists, nested maps) + inline `#nested/tags` (ignoring code blocks)
- [ ] Shortest-path / relative / absolute link resolution + case-insensitive matching + unresolved links tracking
- [ ] Bidirectional backlinks graph, orphan detection, and incremental file-watcher index updates
- [ ] Full-text search (`tag:`, `path:`, `file:`, `line:`, boolean operators) & Dataview-compatible query engine (`TABLE`/`LIST`/`TASK`)
- [ ] Scale benchmark gate: index 10,000 Markdown notes in < 200 ms with < 50 MB RAM

    See [PARITY.md](./PARITY.md) for the live auto-generated scoreboard.

    ## Workspace Layout

    ```text
    obsidian-rs/
    ├── crates/
    │   ├── obsidian_rs-core/     # Pure Rust engine + unit tests + proptest fuzzing
    │   ├── obsidian_rs-cli/      # Drop-in CLI binary (`obsidian-rs`)
    │   └── obsidian_rs-parity/   # Differential oracle runner, normalizers, PARITY.md generator
    ├── parity/
    │   ├── manifest.json          # Fixture registry, categories, tolerances
    │   └── fixtures/              # Real inputs & golden oracle outputs
    ├── scripts/
    │   ├── verify-parity.sh       # Complete verification gate (used by CI & agents)
    │   └── bench.sh               # Upstream vs Rust performance & RSS benchmark
    ├── AGENTS.md                  # Rules & workflow for AI coding agents
    ├── PARITY.md                  # Auto-generated parity scoreboard
    └── .github/workflows/ci.yml   # Automated CI gate
    ```

    ## Quickstart

    ```bash
    cargo test --workspace
    ./scripts/verify-parity.sh
    ```

    ## License

    [MIT](./LICENSE)
