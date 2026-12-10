#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    apply_sync_pack, audit_directory, auto_layout_canvas_in_vault, build_merkle_manifest,
    clip_html_file, compute_vault_stats_from_directory, crdt_merge_files, create_backup,
    create_encrypted_snapshot, create_note_from_template, create_or_open_daily_note,
    create_sync_pack, create_sync_pack_against_manifest, current_utc_iso_date,
    decode_and_verify_sync_pack, diff_backup_snapshots, dispatch_obsidian_uri,
    dispatch_obsidian_uri_multi_vault, doctor_directory, export_book_to_file, export_hugo_vault,
    export_json_graph, find_related_notes, find_similar_notes, fix_links_in_vault,
    generate_synthetic_vault, git_merge_driver_config_snippet, hybrid_search,
    hybrid_search_with_store, hybrid_semantic_search_with_store, import_logseq_dir_to_vault,
    import_notion_zip_to_vault, import_roam_json_to_vault, index_directory,
    inspect_canvas_graph_sync, lint_directory, list_backup_snapshots, merge_markdown_files,
    parse_lint_schema, publish_vault, quick_switch, refactor_prop_in_vault, refactor_tag_in_vault,
    rename_note_in_vault, render_base_view_to_html, render_excalidraw_markdown_to_svg,
    render_mermaid_to_svg, restore_backup, restore_encrypted_snapshot, run_git_merge_driver_files,
    start_server, start_vault_api, start_vault_watch, suggest_links_in_vault,
    sync_all_canvases_graph, verify_backup, verify_encrypted_snapshot, AuditConfig, BackupOptions,
    BackupRestoreOptions, BookExportConfig, CanvasLayoutAlgorithm, CanvasLayoutConfig,
    CanvasLayoutDirection, ClipOptions, DailyNoteConfig, FederatedSearchConfig,
    FederatedSearchMode, FederatedVaults, FsrsParameters, FsrsRating, GitMergeDriverOptions,
    GitMergeStrategy, GraphAnalyticsConfig, HugoExportConfig, HybridSearchConfig,
    LogseqImportOptions, LspConfig, LspServer, MergeOptions, NewNoteConfig, NotionImportOptions,
    PublishConfig, RelatedNotesConfig, RenderOptions, RoamImportOptions, SemanticSearchConfig,
    ServerConfig, SimilarNotesConfig, SnapshotCreateOptions, SnapshotRestoreOptions,
    SuggestLinksConfig, SyncApplyOptions, SyncPackOptions, UriDispatchOptions, VaultApiConfig,
    VaultMerkleManifest, VaultStore, WatchConfig, YamlValue, DEFAULT_BACKUP_CHUNK_SIZE,
    DEFAULT_KDF_ITERATIONS, DEFAULT_MAX_FILES, DEFAULT_MAX_TOTAL_BYTES, FSRS_DEFAULT_RETENTION,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-rs",
    version,
    about = "Native Rust Markdown vault indexer, SQLite FTS5 search, JSON Canvas, Dataview engine & local web companion compatible with Obsidian vaults."
)]
struct Cli {
    /// Print target upstream compatibility info
    #[arg(long)]
    info: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Index a vault directory and print summary statistics, canvases, dead links, orphans, and latency
    Index {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Refresh persistent incremental SQLite FTS5 cache (.obsidian-rs-index.db)
        #[arg(long)]
        cache: bool,
        /// Output structured JSON instead of human-readable summary
        #[arg(long)]
        json: bool,
    },
    /// Search a vault using Obsidian search syntax, SQLite FTS5 BM25, or hybrid BM25 + TF-IDF cosine RRF
    Search {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Search query string
        query: String,
        /// Use persistent incremental SQLite FTS5 BM25 ranked search
        #[arg(long)]
        fts: bool,
        /// Use hybrid BM25 (SQLite FTS5) + normalized TF-IDF unigram/bigram cosine Reciprocal Rank Fusion
        #[arg(long)]
        hybrid: bool,
        /// Maximum number of results to return
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Output JSON results
        #[arg(long)]
        json: bool,
    },
    /// Execute a Dataview query (TABLE, LIST, TASK, GROUP BY, FLATTEN) against a vault
    #[command(visible_alias = "dataview")]
    Query {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Dataview query string
        dataview_query: String,
        /// Output JSON instead of Markdown
        #[arg(long)]
        json: bool,
    },
    /// Evaluate Obsidian `.base` database views (filters, computed formulas, table/cards, sort, groupBy, limit)
    Base {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Vault-relative path to a `.base` file (omit or pass --list to list all `.base` files)
        base_file: Option<String>,
        /// Optional view name inside the `.base` file (defaults to the first view)
        #[arg(long)]
        view: Option<String>,
        /// List all `.base` files and their views in the vault
        #[arg(long)]
        list: bool,
        /// Evaluate using the persistent SQLite index cache (.obsidian-rs-index.db)
        #[arg(long)]
        cache: bool,
        /// Render XSS-sanitized HTML instead of Markdown
        #[arg(long)]
        html: bool,
        /// Output structured JSON instead of Markdown
        #[arg(long)]
        json: bool,
    },
    /// Export the vault link graph (DOT/JSON) or run Knowledge Graph analytics (PageRank, clusters, bridges, shortest path)
    Graph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Emit Graphviz DOT format
        #[arg(long)]
        dot: bool,
        /// Compute full Knowledge Graph analytics (PageRank, topic clusters, hubs, bridges, orphans, unresolved links)
        #[arg(long)]
        analytics: bool,
        /// Show top-N PageRank authority notes
        #[arg(long)]
        pagerank: bool,
        /// Show connected components / topic clusters
        #[arg(long)]
        clusters: bool,
        /// Show bridge edges and articulation points
        #[arg(long)]
        bridges: bool,
        /// Number of top entries to return for PageRank & hubs
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// PageRank damping factor (default: 0.85)
        #[arg(long, default_value_t = 0.85)]
        damping: f64,
        /// Maximum PageRank power iterations (default: 50)
        #[arg(long, default_value_t = 50)]
        iterations: usize,
        /// Compute shortest path between two notes (--path FROM TO)
        #[arg(long = "path", num_args = 2, value_names = ["FROM", "TO"])]
        shortest_path: Option<Vec<String>>,
        /// Treat graph links as undirected when computing shortest path
        #[arg(long)]
        undirected: bool,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
        /// Optional graph subcommand (`path <from> <to>`)
        #[command(subcommand)]
        action: Option<GraphSubcommand>,
    },
    /// Run the live incremental OS filesystem watcher daemon syncing .md, .canvas, and .base files into SQLite WAL
    Watch {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Debounce quiet window in milliseconds for filesystem bursts
        #[arg(long, default_value_t = 75)]
        debounce_ms: u64,
        /// Emit newline-delimited JSON events
        #[arg(long)]
        json: bool,
        /// Optional maximum number of change batches before exiting (0 = run indefinitely)
        #[arg(long, default_value_t = 0)]
        max_batches: usize,
    },
    /// Safely rename a note and refactor all wikilinks, embeds, Markdown links, and .canvas references
    Rename {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Current vault-relative path of the note (e.g. Projects/Old.md)
        old_path: String,
        /// New vault-relative path of the note (e.g. Archive/New.md)
        new_path: String,
        /// Preview all rewrites without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Launch the local interactive Obsidian-style web app + JSON API server (or lightweight --read-only Knowledge-Graph API)
    Serve {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// TCP port to listen on (`0` assigns an ephemeral loopback port)
        #[arg(long, default_value_t = 4040)]
        port: u16,
        /// Bind host address
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Serve the lightweight read-only Knowledge-Graph HTTP API (rejects writes with 405)
        #[arg(long)]
        read_only: bool,
        /// Enable real-time OS filesystem watcher daemon pushing granular SSE events (note_updated, note_deleted, base_updated)
        #[arg(long)]
        watch: bool,
        /// Burst debounce window in milliseconds for OS filesystem watch events
        #[arg(long, default_value_t = 60)]
        debounce_ms: u64,
        /// Incremental watcher polling fallback interval in milliseconds (0 disables polling)
        #[arg(long, default_value_t = 500)]
        watch_ms: u64,
    },
    /// Compile an Obsidian vault into a zero-dependency Obsidian Publish-style static HTML digital garden
    Publish {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output directory for generated static HTML, tags, search-index.json, graph.json, sitemap.xml & feed.xml
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Site title (defaults to vault directory name)
        #[arg(long)]
        title: Option<String>,
        /// Canonical base URL for sitemap.xml, feed.xml & OpenGraph tags (default: https://example.com)
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
        /// Export ONLY notes with frontmatter `publish: true` (always skips `draft: true` and `publish: false`)
        #[arg(long)]
        only_publish: bool,
        /// Only publish notes carrying at least one matching tag (repeatable; matches nested tags like `public/blog`; `publish: false` & `draft: true` always stay excluded)
        #[arg(long = "include-tag")]
        include_tags: Vec<String>,
        /// Site description for OpenGraph fallback metadata & RSS 2.0 channel description
        #[arg(long)]
        site_description: Option<String>,
        /// Maximum items emitted into RSS 2.0 `feed.xml` (default: 50)
        #[arg(long, default_value_t = 50)]
        rss_max_items: usize,
        /// Disable inline local-neighborhood SVG graphs on note pages
        #[arg(long)]
        no_local_graph: bool,
        /// Output structured JSON build report
        #[arg(long)]
        json: bool,
    },
    /// Create or open a daily note with deterministic template expansion ({{date}}, {{time}}, {{title}})
    Daily {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Target ISO date (YYYY-MM-DD); defaults to today UTC
        #[arg(long)]
        date: Option<String>,
        /// Optional vault-relative Markdown template path (e.g. Templates/Daily.md)
        #[arg(long)]
        template: Option<String>,
        /// Vault-relative folder for daily notes (default: Daily)
        #[arg(long, default_value = "Daily")]
        folder: String,
        /// Optional explicit time (HH:MM) for deterministic template expansion
        #[arg(long)]
        time: Option<String>,
        /// Optional custom title override (defaults to YYYY-MM-DD)
        #[arg(long)]
        title: Option<String>,
        /// Output structured JSON result
        #[arg(long)]
        json: bool,
    },
    /// Audit vault health: broken wikilinks, duplicate aliases, invalid YAML, orphaned attachments, circular embeds, unclosed fences/callouts
    Doctor {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output structured JSON report (defaults to Markdown report)
        #[arg(long)]
        json: bool,
        /// Explicitly output Markdown report
        #[arg(long)]
        markdown: bool,
        /// Exit with non-zero status if any issue is detected
        #[arg(long)]
        strict: bool,
    },
    /// Perform a 3-way semantic YAML frontmatter + section-aware Markdown merge
    Merge {
        /// Common ancestor (base) Markdown file
        base: PathBuf,
        /// Local ("ours") Markdown file
        ours: PathBuf,
        /// Remote ("theirs") Markdown file
        theirs: PathBuf,
        /// Optional output file path (writes atomically; prints to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Label for ours conflict markers
        #[arg(long, default_value = "ours")]
        ours_label: String,
        /// Label for theirs conflict markers
        #[arg(long, default_value = "theirs")]
        theirs_label: String,
        /// Include diff3-style `||||||| base` sections inside conflict blocks
        #[arg(long)]
        show_base: bool,
        /// Exit with non-zero status if any conflict remains
        #[arg(long)]
        fail_on_conflict: bool,
        /// Output structured JSON merge report
        #[arg(long)]
        json: bool,
    },
    /// Create, verify, or restore AES-256-GCM encrypted vault snapshots with zip-bomb & path-traversal protection
    Snapshot {
        #[command(subcommand)]
        action: SnapshotSubcommand,
    },
    /// Create a new note from a core/Templater template ({{title}}, {{date:FORMAT}}, <% tp.file.title %>, <% tp.file.folder() %>, <% tp.date.now(...) %>, <% tp.file.cursor() %>)
    New {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Vault-relative path for the new note (e.g. Projects/RFC.md)
        note_path: String,
        /// Optional template name (looked up in Templates/) or vault-relative template path
        #[arg(long)]
        template: Option<String>,
        /// Optional explicit title override (defaults to file stem)
        #[arg(long)]
        title: Option<String>,
        /// Optional explicit ISO date (YYYY-MM-DD); defaults to today UTC
        #[arg(long)]
        date: Option<String>,
        /// Optional explicit time (HH:MM); defaults to current UTC time
        #[arg(long)]
        time: Option<String>,
        /// Merge YAML frontmatter property (`key=value`, repeatable; comma-separated values for `tags`/`aliases`)
        #[arg(long = "prop")]
        props: Vec<String>,
        /// Overwrite existing note at target path
        #[arg(long)]
        overwrite: bool,
        /// Output structured JSON result (including cursor offset/line/col)
        #[arg(long)]
        json: bool,
    },
    /// Atomically refactor tags (#old/nested -> #new/path) or properties (old_key -> new_key) across frontmatter, inline fields, body, Dataview, and .base files
    Refactor {
        #[command(subcommand)]
        action: RefactorSubcommand,
    },
    /// Import a Roam Research JSON export (nested bullets, ((uid)) -> ^uid & [[Note#^uid]], daily pages) into an Obsidian vault
    #[command(name = "import-roam")]
    ImportRoam {
        /// Path to the Roam Research JSON export file
        roam_json: PathBuf,
        /// Target Obsidian vault directory
        target_vault_dir: PathBuf,
        /// Vault-relative folder for converted daily pages (default: Daily)
        #[arg(long, default_value = "Daily")]
        daily_folder: String,
        /// Preview import without writing files to disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON import report
        #[arg(long)]
        json: bool,
    },
    /// Export an Obsidian vault into a Hugo / Astro-compatible Markdown bundle (relative Markdown links + normalized frontmatter)
    #[command(name = "export-hugo")]
    ExportHugo {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output directory for the Hugo/Astro bundle
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Content section under content/ (default: notes; pass "" for root of content/)
        #[arg(long, default_value = "notes")]
        section: String,
        /// Canonical base URL
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
        /// Export ONLY notes with frontmatter `publish: true`
        #[arg(long)]
        only_publish: bool,
        /// Include `draft: true` notes (marked `draft: true` in exported frontmatter)
        #[arg(long)]
        include_drafts: bool,
        /// Output structured JSON export report
        #[arg(long)]
        json: bool,
    },
    /// Export the deterministic vault knowledge graph as JSON (nodes, edges, optional PageRank/clusters/bridges analytics)
    #[command(name = "export-json-graph")]
    ExportJsonGraph {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional output JSON file path (prints to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output_file: Option<PathBuf>,
        /// Enrich nodes and edges with PageRank, topic cluster IDs, and Tarjan bridge flags
        #[arg(long)]
        analytics: bool,
    },
    /// Hybrid Reciprocal Rank Fusion search combining BM25/FTS5 + TF-IDF cosine + fuzzy title/alias scoring
    #[command(name = "hybrid-search")]
    HybridSearch {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Search query string
        query: String,
        /// Use SQLite FTS5 BM25 cache (.obsidian-rs-index.db) for the BM25 ranker
        #[arg(long)]
        fts: bool,
        /// Maximum number of fused hits to return
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Reciprocal Rank Fusion smoothing constant k (default: 60.0)
        #[arg(long, default_value_t = 60.0)]
        rrf_k: f64,
        /// Output structured JSON results
        #[arg(long)]
        json: bool,
    },
    /// Sub-5ms fuzzy Quick Switcher matching note names, YAML aliases, paths, and headings
    #[command(name = "quick-switch")]
    QuickSwitch {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Fuzzy subsequence query (e.g. "prre", "OBRS", "Architecture")
        query: String,
        /// Maximum number of matches to return
        #[arg(long, default_value_t = 15)]
        limit: usize,
        /// Output structured JSON results
        #[arg(long)]
        json: bool,
    },
    /// Rank related notes combining shared links, 2-hop Jaccard graph similarity, shared tags, and TF-IDF overlap
    Related {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Target note path, name, or alias
        note: String,
        /// Maximum number of related notes to return
        #[arg(long, default_value_t = 10)]
        top: usize,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Obsidian JSON Canvas 1.0 auto-layout (Sugiyama hierarchical DAG & grid) and bidirectional graph sync
    Canvas {
        #[command(subcommand)]
        action: CanvasSubcommand,
    },
    /// Parse and dispatch obsidian:// URIs (open, new, search, daily) with strict path confinement & XSS defense
    Uri {
        /// Default vault directory (used when URI omits vault= or when no --vault mappings are passed)
        vault_dir: PathBuf,
        /// Raw obsidian:// URI string
        uri: String,
        /// Optional named vault mapping (`name=/path/to/vault`, repeatable) for multi-vault URI routing
        #[arg(long = "vault")]
        vaults: Vec<String>,
        /// Optional default date (YYYY-MM-DD) for daily/new URIs
        #[arg(long)]
        date: Option<String>,
        /// Optional default time (HH:MM) for template expansion
        #[arg(long)]
        time: Option<String>,
        /// Preview write actions without modifying files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON dispatch result
        #[arg(long)]
        json: bool,
    },
    /// Spaced-repetition FSRS-4.5 (default) & SM-2 flashcards (`::`, `:::`, multiline `?` under `#flashcards`) persisted in SQLite WAL
    #[command(visible_alias = "review")]
    Flashcards {
        #[command(subcommand)]
        action: FlashcardsSubcommand,
    },
    /// Multi-vault federated search across isolated vault roots with strict per-vault confinement
    #[command(name = "federated-search")]
    FederatedSearch {
        /// Search query string
        query: String,
        /// Named vault root (`name=/path/to/vault`, repeatable, at least one required)
        #[arg(long = "vault", required = true)]
        vaults: Vec<String>,
        /// Search mode: `hybrid` (RRF BM25+TF-IDF+fuzzy) or `structured` (Obsidian search syntax)
        #[arg(long, default_value = "hybrid")]
        mode: String,
        /// Optional subset of vault names to search (repeatable)
        #[arg(long = "filter-vault")]
        filter_vaults: Vec<String>,
        /// Maximum total hits to return across all vaults
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Use each vault's isolated SQLite WAL FTS5 cache for BM25 ranking
        #[arg(long)]
        fts: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Validate vault YAML frontmatter schemas, tag taxonomy, footnote integrity, and broken-link thresholds in CI
    Lint {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional path to a JSON or YAML vault schema file (auto-discovers .obsidian-rs-schema.{json,yaml,yml} if omitted)
        #[arg(long)]
        schema: Option<PathBuf>,
        /// Output structured JSON report (defaults to Markdown report)
        #[arg(long)]
        json: bool,
        /// Fail with non-zero exit code on warnings in addition to errors
        #[arg(long)]
        strict: bool,
    },
    /// Import a Logseq graph directory (pages/, journals/, property:: val, TODO/DONE, ((block-ref)), {{embed ...}}) into an Obsidian vault
    #[command(name = "import-logseq")]
    ImportLogseq {
        /// Path to the source Logseq graph directory
        logseq_dir: PathBuf,
        /// Target Obsidian vault directory
        target_vault_dir: PathBuf,
        /// Vault-relative folder for converted Logseq journals (default: Daily)
        #[arg(long, default_value = "Daily")]
        daily_folder: String,
        /// Preview import without writing files to disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON import report
        #[arg(long)]
        json: bool,
    },
    /// Safely ingest a Notion Markdown + CSV export ZIP (zip-bomb & traversal protected, UUID suffix stripping, CSV -> .base + notes)
    #[command(name = "import-notion-zip")]
    ImportNotionZip {
        /// Path to the Notion export .zip file
        notion_zip: PathBuf,
        /// Target Obsidian vault directory
        target_vault_dir: PathBuf,
        /// Preview import without writing files to disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON import report
        #[arg(long)]
        json: bool,
    },
    /// Perform a deterministic, conflict-free CRDT note sync merge across concurrent replica edits (LWW frontmatter + add-wins tags + RGA body)
    #[command(name = "crdt-merge")]
    CrdtMerge {
        /// Common ancestor (base) Markdown file
        base: PathBuf,
        /// First concurrent replica Markdown file
        replica_a: PathBuf,
        /// Second concurrent replica Markdown file
        replica_b: PathBuf,
        /// Replica ID label for replica_a (default: replica-a)
        #[arg(long, default_value = "replica-a")]
        replica_a_id: String,
        /// Replica ID label for replica_b (default: replica-b)
        #[arg(long, default_value = "replica-b")]
        replica_b_id: String,
        /// Optional output file path (writes atomically; prints merged Markdown to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Output structured JSON CRDT merge report
        #[arg(long)]
        json: bool,
    },
    /// Export a MOC / Table-of-Contents note graph into a single self-contained print-ready HTML book with TOC, inlined transclusions & Canvas SVGs
    #[command(name = "export-book")]
    ExportBook {
        /// Vault directory OR direct path to the root MOC Markdown file
        target: PathBuf,
        /// Root note path relative to the vault (when first argument is a vault directory)
        root_note: Option<String>,
        /// Explicit vault root directory (used when passing a root note path)
        #[arg(long = "vault")]
        vault: Option<PathBuf>,
        /// Output HTML file path (writes atomically; prints HTML to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Book title override (defaults to root note YAML title, H1 heading, or filename)
        #[arg(long)]
        title: Option<String>,
        /// Author line displayed on the book cover
        #[arg(long)]
        author: Option<String>,
        /// Maximum MOC link traversal depth from root note (default: 6)
        #[arg(long, default_value_t = 6)]
        max_depth: usize,
        /// Maximum number of chapters included in the book (default: 250)
        #[arg(long, default_value_t = 250)]
        max_chapters: usize,
        /// Maximum recursive transclusion depth for embeds (default: 4)
        #[arg(long, default_value_t = 4)]
        max_embed_depth: usize,
        /// Include YAML frontmatter property tables inside chapters
        #[arg(long)]
        include_frontmatter: bool,
        /// Skip notes marked `draft: true` or `publish: false`
        #[arg(long)]
        skip_drafts: bool,
        /// Output structured JSON export report instead of printing HTML to stdout
        #[arg(long)]
        json: bool,
    },
    /// Compute vault health & knowledge metrics (word counts, tags, link density, orphans, diameter, clustering, tasks, flashcards, frontmatter coverage)
    Stats {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional ISO date (YYYY-MM-DD) for deterministic flashcard due-date calculation
        #[arg(long)]
        date: Option<String>,
        /// Output structured JSON metrics report
        #[arg(long)]
        json: bool,
    },
    /// Detect ambiguous shortest-path & duplicate-alias wikilinks and rewrite them deterministically to unambiguous vault-relative paths
    #[command(name = "fix-links")]
    FixLinks {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Preview unified diff without modifying files on disk (default unless --apply is passed)
        #[arg(long)]
        dry_run: bool,
        /// Atomically apply disambiguated wikilink rewrites to disk
        #[arg(long)]
        apply: bool,
        /// Output structured JSON report (including unified diff)
        #[arg(long)]
        json: bool,
    },
    /// Git custom merge driver wrapper (`%O %A %B`) over semantic 3-way Markdown/frontmatter + CRDT merger (exit 0 clean, exit 1 conflict)
    #[command(name = "git-merge-driver")]
    GitMergeDriver {
        /// Ancestor (base, `%O`) Markdown file (optional if `--print-config` is used)
        base: Option<PathBuf>,
        /// Local (ours, `%A`) Markdown file (overwritten in place unless `-o` is given)
        ours: Option<PathBuf>,
        /// Remote (theirs, `%B`) Markdown file
        theirs: Option<PathBuf>,
        /// Merge strategy: `semantic` (3-way, exit 1 on true conflict), `crdt` (conflict-free SEC, exit 0), or `hybrid` (CRDT frontmatter + 3-way body)
        #[arg(long, default_value = "semantic")]
        strategy: String,
        /// Conflict marker width (`%L` passed by Git, default: 7)
        #[arg(long, default_value_t = 7)]
        marker_size: usize,
        /// Logical repository pathname (`%P` passed by Git)
        #[arg(long)]
        path: Option<String>,
        /// Label for ours conflict markers / CRDT replica ID
        #[arg(long, default_value = "ours")]
        ours_label: String,
        /// Label for theirs conflict markers / CRDT replica ID
        #[arg(long, default_value = "theirs")]
        theirs_label: String,
        /// Emit diff3-style `||||||| base` sections inside conflict markers
        #[arg(long)]
        show_base: bool,
        /// Optional output path override (defaults to overwriting `%A` in place per Git contract)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Print `.git/config` + `.gitattributes` setup snippet and exit 0
        #[arg(long)]
        print_config: bool,
        /// Output structured JSON merge report
        #[arg(long)]
        json: bool,
    },
    /// Run the Markdown/PKM Language Server Protocol 3.17 server over stdio (JSON-RPC 2.0 + Content-Length)
    Lsp {
        /// Optional path to the Obsidian vault directory (falls back to LSP initialize rootUri/rootPath)
        vault_dir: Option<PathBuf>,
        /// Optional path to a JSON or YAML frontmatter lint schema file
        #[arg(long)]
        schema: Option<PathBuf>,
    },
    /// Create, verify, list, or diff content-addressed incremental (optionally AES-256-GCM encrypted) vault backups
    #[command(args_conflicts_with_subcommands = true)]
    Backup {
        /// Path to the Obsidian vault directory to back up
        vault_dir: Option<PathBuf>,
        /// Destination content-addressed backup archive directory
        #[arg(short = 'o', long = "output")]
        output_dir: Option<PathBuf>,
        /// Environment variable containing the encryption passphrase (optional; omit for unencrypted backup)
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Direct encryption passphrase (prefer --passphrase-env in production)
        #[arg(long)]
        passphrase: Option<String>,
        /// PBKDF2-HMAC-SHA256 iterations when initializing an encrypted archive
        #[arg(long, default_value_t = DEFAULT_KDF_ITERATIONS)]
        iterations: u32,
        /// Fixed deduplication chunk size in bytes (default: 65536)
        #[arg(long, default_value_t = DEFAULT_BACKUP_CHUNK_SIZE)]
        chunk_size: usize,
        /// Optional explicit snapshot ID
        #[arg(long)]
        snapshot_id: Option<String>,
        /// Optional ISO-8601 UTC timestamp override
        #[arg(long)]
        timestamp: Option<String>,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
        /// Backup management subcommand (`verify`, `diff`, `list`)
        #[command(subcommand)]
        action: Option<BackupSubcommand>,
    },
    /// Authenticate, verify, and restore a point-in-time snapshot from an incremental backup archive
    Restore {
        /// Path to the backup archive directory
        archive_dir: PathBuf,
        /// Snapshot ID to restore (or `latest`)
        #[arg(long, default_value = "latest")]
        snapshot: String,
        /// Destination directory to restore the vault into
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Environment variable containing the decryption passphrase (required for encrypted archives)
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Direct decryption passphrase
        #[arg(long)]
        passphrase: Option<String>,
        /// Allow overwriting existing files in the destination directory
        #[arg(long)]
        overwrite: bool,
        /// Output structured JSON restore report
        #[arg(long)]
        json: bool,
    },
    /// Find top-N semantically similar notes via local TF-IDF unigram+bigram cosine similarity with shared-concept explanation
    Similar {
        /// Path to the Obsidian vault directory (or direct path to a note inside a vault)
        vault_dir: PathBuf,
        /// Target note vault-relative path, name, or alias (optional if first argument is a direct note file)
        note: Option<String>,
        /// Maximum number of similar notes to return
        #[arg(long, default_value_t = 10)]
        top: usize,
        /// Minimum cosine similarity score threshold
        #[arg(long, default_value_t = 0.0001)]
        min_score: f64,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Discover unlinked notes mentioning or closely relating to existing notes/aliases and propose safe [[wikilink]] insertions
    #[command(name = "suggest-links")]
    SuggestLinks {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Minimum cosine similarity threshold for semantic link recommendations (default: 0.25)
        #[arg(long, default_value_t = 0.25)]
        min_score: f64,
        /// Maximum suggestions emitted per source note
        #[arg(long, default_value_t = 10)]
        max_per_note: usize,
        /// Apply safe inline unlinked-mention [[wikilink]] insertions directly on disk
        #[arg(long)]
        apply: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Obsidian Web Clipper: convert a raw HTML article into clean OFM Markdown with YAML frontmatter & XSS stripping
    Clip {
        /// Path to the input HTML file
        html_file: PathBuf,
        /// Canonical source URL (saved in frontmatter `source:` and used to resolve relative links/images)
        #[arg(long)]
        source_url: Option<String>,
        /// Output Markdown file path (writes to stdout if omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Optional explicit clipped date (YYYY-MM-DD); defaults to today UTC
        #[arg(long)]
        clipped_date: Option<String>,
        /// Optional title override
        #[arg(long)]
        title: Option<String>,
        /// Optional author override
        #[arg(long)]
        author: Option<String>,
        /// Extra Obsidian tags to merge into frontmatter (repeatable)
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Output structured JSON report (including frontmatter, metrics, and markdown)
        #[arg(long)]
        json: bool,
    },
    /// Compute a deterministic Merkle delta sync pack (or peer manifest) between two vault snapshots or against a peer manifest
    SyncPack {
        /// Path to the current/source Obsidian vault directory
        vault_dir: PathBuf,
        /// Output path for the Merkle delta sync pack bundle (`.obrpack`)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Base vault directory snapshot to diff against (enables embedded ancestor base bytes for 3-way merges)
        #[arg(long)]
        base: Option<PathBuf>,
        /// Saved peer Merkle manifest JSON file to diff against
        #[arg(long)]
        peer_manifest: Option<PathBuf>,
        /// Write the deterministic VaultMerkleManifest JSON of `vault_dir` to this path
        #[arg(long)]
        write_manifest: Option<PathBuf>,
        /// Optional encryption passphrase for AES-256-GCM AEAD protection (prefer --passphrase-env)
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the AES-256-GCM encryption passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// PBKDF2-HMAC-SHA256 iterations when encrypted (default: 100000)
        #[arg(long, default_value_t = DEFAULT_KDF_ITERATIONS)]
        kdf_iterations: u32,
        /// Omit ancestor base text for modified Markdown notes
        #[arg(long)]
        no_base_merge: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Verify and apply a Merkle delta sync pack onto a target vault using semantic 3-way frontmatter+CRDT merging
    SyncApply {
        /// Path to the target Obsidian vault directory
        target_vault: PathBuf,
        /// Path to the Merkle delta sync pack file
        pack_file: PathBuf,
        /// Merge strategy for concurrently modified Markdown notes (`hybrid`, `crdt`, `semantic`)
        #[arg(long, default_value = "hybrid")]
        strategy: String,
        /// Optional decryption passphrase for AEAD-encrypted sync packs (prefer --passphrase-env)
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the decryption passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Preview apply actions without mutating the target vault
        #[arg(long)]
        dry_run: bool,
        /// Force deletion of tombstoned files even when modified locally since base
        #[arg(long)]
        force_delete: bool,
        /// Only authenticate and verify pack manifest/payload SHA-256 without applying
        #[arg(long)]
        verify_only: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Run a vault integrity & security audit emitting OASIS SARIF 2.1.0, JSON, or text reports
    Audit {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Output format: `sarif` (OASIS SARIF 2.1.0 JSON), `json` (structured report), or `text`
        #[arg(long, default_value = "sarif")]
        format: String,
        /// Optional path to a JSON or YAML frontmatter lint schema (auto-discovers `.obsidian-rs-schema.{json,yaml,yml}` if omitted)
        #[arg(long)]
        schema: Option<PathBuf>,
        /// Minimum Shannon entropy (bits/char) for generic secret-assignment detection (default: 3.5)
        #[arg(long, default_value_t = 3.5)]
        min_entropy: f64,
        /// Disable accidental secret/private-key scanning
        #[arg(long)]
        no_secrets: bool,
        /// Disable unresolved `#heading` / `^block-id` anchor checks on resolved notes
        #[arg(long)]
        no_anchors: bool,
        /// Write the audit output to a file instead of stdout
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Exit with non-zero status if any audit finding is reported
        #[arg(long)]
        strict: bool,
    },
    /// Render an Excalidraw (`.excalidraw.md`/`.excalidraw`) or Mermaid (`.mmd`/flowchart/sequenceDiagram) file directly to a standalone XSS-safe SVG
    #[command(name = "render-diagram")]
    RenderDiagram {
        /// Input `.excalidraw.md`, `.excalidraw`, or Mermaid diagram file
        input: PathBuf,
        /// Optional output `.svg` file path (prints SVG to stdout when omitted)
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Optional explicit format override (`excalidraw` or `mermaid`; auto-detected when omitted)
        #[arg(long)]
        kind: Option<String>,
    },
    /// Generate a temporary synthetic Obsidian vault and benchmark cold index, FTS5, incremental refresh, Dataview, .base views, PageRank & RSS
    BenchVault {
        /// Number of synthetic Markdown notes to generate and benchmark
        #[arg(long, default_value_t = 200_000)]
        notes: usize,
        /// Output JSON benchmark report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum BackupSubcommand {
    /// Cryptographically verify AEAD MACs / SHA-256 hashes and object completeness across snapshots
    Verify {
        /// Path to the backup archive directory
        archive_dir: PathBuf,
        /// Optional single snapshot ID (or `latest`) to verify; verifies all snapshots if omitted
        #[arg(long)]
        snapshot: Option<String>,
        /// Environment variable containing the decryption passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Direct decryption passphrase
        #[arg(long)]
        passphrase: Option<String>,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Compute a structured file diff between two point-in-time snapshots
    Diff {
        /// Path to the backup archive directory
        archive_dir: PathBuf,
        /// First (older) snapshot ID or `latest`
        snap_a: String,
        /// Second (newer) snapshot ID or `latest`
        snap_b: String,
        /// Environment variable containing the decryption passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Direct decryption passphrase
        #[arg(long)]
        passphrase: Option<String>,
        /// Output structured JSON diff
        #[arg(long)]
        json: bool,
    },
    /// List all snapshots recorded in a backup archive
    List {
        /// Path to the backup archive directory
        archive_dir: PathBuf,
        /// Environment variable containing the decryption passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Direct decryption passphrase
        #[arg(long)]
        passphrase: Option<String>,
        /// Output structured JSON list
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GraphSubcommand {
    /// Compute the shortest path between two notes in the vault knowledge graph
    Path {
        /// Source note path or name
        from: String,
        /// Destination note path or name
        to: String,
        /// Traverse links bidirectionally (undirected)
        #[arg(long)]
        undirected: bool,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SnapshotSubcommand {
    /// Create an authenticated AES-256-GCM encrypted snapshot of a vault
    Create {
        /// Path to the source Obsidian vault directory
        vault_dir: PathBuf,
        /// Destination encrypted snapshot file path (e.g. vault.obrsnap)
        output_file: PathBuf,
        /// Passphrase for PBKDF2-HMAC-SHA256 key derivation
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// PBKDF2-HMAC-SHA256 iterations
        #[arg(long, default_value_t = DEFAULT_KDF_ITERATIONS)]
        iterations: u32,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Decrypt, verify, and restore an encrypted vault snapshot into a confined target directory
    Restore {
        /// Path to the encrypted snapshot file
        snapshot_file: PathBuf,
        /// Target vault directory to restore into
        target_dir: PathBuf,
        /// Passphrase for decryption
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Overwrite existing files in target directory
        #[arg(long)]
        force: bool,
        /// Maximum number of restored files allowed (zip-bomb guard)
        #[arg(long, default_value_t = DEFAULT_MAX_FILES)]
        max_files: usize,
        /// Maximum total uncompressed bytes allowed (zip-bomb guard)
        #[arg(long, default_value_t = DEFAULT_MAX_TOTAL_BYTES)]
        max_bytes: u64,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Authenticate and verify snapshot integrity without extracting files
    Verify {
        /// Path to the encrypted snapshot file
        snapshot_file: PathBuf,
        /// Passphrase for decryption
        #[arg(long)]
        passphrase: Option<String>,
        /// Environment variable containing the passphrase
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Maximum number of files allowed
        #[arg(long, default_value_t = DEFAULT_MAX_FILES)]
        max_files: usize,
        /// Maximum total uncompressed bytes allowed
        #[arg(long, default_value_t = DEFAULT_MAX_TOTAL_BYTES)]
        max_bytes: u64,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum RefactorSubcommand {
    /// Atomically rename a tag (#old/nested -> #new/path) across frontmatter, body, Dataview, and .base files
    Tag {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Existing tag (with or without leading `#`)
        old_tag: String,
        /// Replacement tag (with or without leading `#`)
        new_tag: String,
        /// Preview unified diff without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
    /// Atomically rename a property key (old_key -> new_key) across frontmatter, inline fields, Dataview, and .base files
    Prop {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Existing property key name
        old_key: String,
        /// New property key name
        new_key: String,
        /// Preview unified diff without modifying any files on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum CanvasSubcommand {
    /// Deterministically auto-layout a .canvas file using Sugiyama hierarchical DAG or grid layout
    #[command(name = "auto-layout")]
    AutoLayout {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Vault-relative path to the .canvas file
        canvas_path: String,
        /// Layout algorithm: `hierarchical` (Sugiyama layered DAG) or `grid`
        #[arg(long, default_value = "hierarchical")]
        algorithm: String,
        /// Hierarchical flow direction: `top-down` or `left-right`
        #[arg(long, default_value = "top-down")]
        direction: String,
        /// Horizontal gap between sibling nodes (pixels)
        #[arg(long, default_value_t = 80.0)]
        h_gap: f64,
        /// Vertical gap between layers/rows (pixels)
        #[arg(long, default_value_t = 100.0)]
        v_gap: f64,
        /// Padding around member nodes inside group bounding boxes (pixels)
        #[arg(long, default_value_t = 40.0)]
        padding: f64,
        /// Explicit column count for grid layout
        #[arg(long)]
        columns: Option<usize>,
        /// Preview layout without modifying the .canvas file on disk
        #[arg(long)]
        dry_run: bool,
        /// Output structured JSON result
        #[arg(long)]
        json: bool,
    },
    /// Inspect bidirectional .canvas <-> note backlink sync and detect dangling file nodes
    Sync {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional vault-relative .canvas path (omit to inspect all canvases in vault)
        canvas_path: Option<String>,
        /// Output structured JSON report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum FlashcardsSubcommand {
    /// Sync parsed vault flashcards into persistent SQLite WAL storage (FSRS-4.5 default or legacy SM-2)
    Sync {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Initial due date (YYYY-MM-DD) for newly discovered cards (defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Scheduler backend (`fsrs` for FSRS-4.5 [default] or `sm2`)
        #[arg(long, default_value = "fsrs")]
        scheduler: String,
        /// Output structured JSON stats
        #[arg(long)]
        json: bool,
    },
    /// List flashcards due on or before the target date
    Due {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Cutoff ISO date (YYYY-MM-DD; defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Optional deck filter (e.g. "rust")
        #[arg(long)]
        deck: Option<String>,
        /// Maximum number of due cards to return
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Scheduler backend (`fsrs` for FSRS-4.5 [default] or `sm2`)
        #[arg(long, default_value = "fsrs")]
        scheduler: String,
        /// Output structured JSON records
        #[arg(long)]
        json: bool,
    },
    /// Rate a flashcard with FSRS-4.5 (`again`, `hard`, `good`, `easy` or `1..4`) and persist next due date in SQLite WAL
    Rate {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Flashcard ID (from `flashcards due` or `flashcards list`)
        card_id: String,
        /// FSRS-4.5 recall rating (`again` | `hard` | `good` | `easy` or `1..4`)
        #[arg(long)]
        rating: String,
        /// Desired retention target in (0, 1) (default: 0.90)
        #[arg(long, default_value_t = FSRS_DEFAULT_RETENTION)]
        retention: f64,
        /// Review date (YYYY-MM-DD; defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Output structured JSON updated record & review log entry
        #[arg(long)]
        json: bool,
    },
    /// Record a flashcard review (SM-2 `--quality 0..=5` or FSRS-4.5 `--rating again|hard|good|easy`) in SQLite WAL
    Review {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Flashcard ID (from `flashcards due` or `flashcards list`)
        card_id: String,
        /// Legacy SM-2 recall quality rating (0 = complete blackout .. 5 = perfect recall)
        #[arg(long)]
        quality: Option<u8>,
        /// FSRS-4.5 recall rating (`again` | `hard` | `good` | `easy` or `1..4`)
        #[arg(long)]
        rating: Option<String>,
        /// Desired retention target for FSRS-4.5 in (0, 1) (default: 0.90)
        #[arg(long, default_value_t = FSRS_DEFAULT_RETENTION)]
        retention: f64,
        /// Review date (YYYY-MM-DD; defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Output structured JSON updated record
        #[arg(long)]
        json: bool,
    },
    /// List all persisted flashcards in SQLite WAL storage
    List {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Optional deck filter
        #[arg(long)]
        deck: Option<String>,
        /// Reference date for FSRS retrievability calculation (YYYY-MM-DD; defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Scheduler backend (`fsrs` for FSRS-4.5 [default] or `sm2`)
        #[arg(long, default_value = "fsrs")]
        scheduler: String,
        /// Output structured JSON records
        #[arg(long)]
        json: bool,
    },
    /// Show aggregate spaced-repetition statistics and 30-day review-load forecast
    Stats {
        /// Path to the Obsidian vault directory
        vault_dir: PathBuf,
        /// Reference ISO date (YYYY-MM-DD; defaults to today UTC)
        #[arg(long)]
        date: Option<String>,
        /// Optional deck filter
        #[arg(long)]
        deck: Option<String>,
        /// Scheduler backend (`fsrs` for FSRS-4.5 [default] or `sm2`)
        #[arg(long, default_value = "fsrs")]
        scheduler: String,
        /// Desired retention target for FSRS-4.5 in (0, 1) (default: 0.90)
        #[arg(long, default_value_t = FSRS_DEFAULT_RETENTION)]
        retention: f64,
        /// Number of days in the review-load forecast (default: 30)
        #[arg(long = "forecast-days", default_value_t = 30)]
        forecast_days: u32,
        /// Output structured JSON stats
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct IndexSummaryReport {
    vault_dir: String,
    note_count: usize,
    canvas_count: usize,
    resolved_links: usize,
    unresolved_links: Vec<String>,
    resolved_embeds: usize,
    unresolved_embeds: Vec<String>,
    tag_count: usize,
    tags: Vec<String>,
    open_tasks: usize,
    done_tasks: usize,
    in_progress_tasks: usize,
    cancelled_tasks: usize,
    total_tasks: usize,
    orphan_count: usize,
    orphans: Vec<String>,
    cycle_count: usize,
    cycles: Vec<Vec<String>>,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct GraphJsonReport {
    note_count: usize,
    canvas_count: usize,
    outgoing_links: BTreeMap<String, BTreeSet<String>>,
    backlinks: BTreeMap<String, BTreeSet<String>>,
    orphans: Vec<String>,
    cycles: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct BenchVaultReport {
    note_count: usize,
    total_bytes: usize,
    generate_ms: f64,
    cold_index_ms: f64,
    notes_per_sec: f64,
    fts5_cold_build_ms: f64,
    incremental_10_update_ms: f64,
    fts5_search_p50_ms: f64,
    fts5_search_p95_ms: f64,
    dataview_table_ms: f64,
    dataview_task_ms: f64,
    dataview_group_by_ms: f64,
    base_view_ms: f64,
    pagerank_analytics_ms: f64,
    peak_rss_mb: f64,
    resolved_links: usize,
    unresolved_links: usize,
    tags: usize,
    total_tasks: usize,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    if cli.info {
        println!(
            "obsidian-rs {} targeting compatibility with Obsidian (Electron / Markdown Vault Format)",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    let Some(command) = cli.command else {
        println!(
            "obsidian-rs v{} — run `obsidian-rs --help` for subcommands (index, search, query, base, graph, watch, rename, merge, snapshot, new, refactor, import-roam, export-hugo, export-json-graph, serve, publish, daily, doctor, bench-vault).",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    };

    match command {
        Command::Index {
            vault_dir,
            cache,
            json,
        } => {
            let t0 = Instant::now();
            let idx = if cache {
                let mut store = VaultStore::open(&vault_dir)?;
                let _ = store.refresh()?;
                store.load_vault_index()?
            } else {
                index_directory(&vault_dir)?
            };
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let report = IndexSummaryReport {
                vault_dir: vault_dir.display().to_string(),
                note_count: idx.note_count,
                canvas_count: idx.canvases.len(),
                resolved_links: idx.resolved_links,
                unresolved_links: idx.unresolved_links,
                resolved_embeds: idx.resolved_embeds,
                unresolved_embeds: idx.unresolved_embeds,
                tag_count: idx.tags.len(),
                tags: idx.tags,
                open_tasks: idx.open_tasks,
                done_tasks: idx.done_tasks,
                in_progress_tasks: idx.in_progress_tasks,
                cancelled_tasks: idx.cancelled_tasks,
                total_tasks: idx.total_tasks,
                orphan_count: idx.graph.orphans.len(),
                orphans: idx.graph.orphans,
                cycle_count: idx.graph.cycles.len(),
                cycles: idx.graph.cycles,
                elapsed_ms,
            };

            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Vault: {}", report.vault_dir);
                println!(
                    "Notes: {} (Canvases: {})",
                    report.note_count, report.canvas_count
                );
                println!(
                    "Links: {} resolved, {} unresolved",
                    report.resolved_links,
                    report.unresolved_links.len()
                );
                println!(
                    "Embeds: {} resolved, {} unresolved",
                    report.resolved_embeds,
                    report.unresolved_embeds.len()
                );
                println!("Tags: {}", report.tag_count);
                println!(
                    "Tasks: {} total ({} open, {} done, {} in-progress, {} cancelled)",
                    report.total_tasks,
                    report.open_tasks,
                    report.done_tasks,
                    report.in_progress_tasks,
                    report.cancelled_tasks
                );
                println!("Orphans: {}", report.orphan_count);
                println!("Cycles: {}", report.cycle_count);
                println!("Indexed in: {:.2} ms", report.elapsed_ms);

                if !report.unresolved_links.is_empty() {
                    println!("\nUnresolved links:");
                    for link in &report.unresolved_links {
                        println!("  - {link}");
                    }
                }
                if !report.orphans.is_empty() {
                    println!("\nOrphan notes:");
                    for orphan in &report.orphans {
                        println!("  - {orphan}");
                    }
                }
            }
        }

        Command::Search {
            vault_dir,
            query,
            fts,
            hybrid,
            limit,
            json,
        } => {
            if hybrid {
                let mut store = VaultStore::open(&vault_dir)?;
                let _ = store.refresh()?;
                let idx = store.load_vault_index()?;
                let cfg = SemanticSearchConfig {
                    limit,
                    ..SemanticSearchConfig::default()
                };
                let hits = hybrid_semantic_search_with_store(&idx, Some(&store), &query, &cfg)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else if hits.is_empty() {
                    println!("No hybrid matches for query: {query}");
                } else {
                    for hit in &hits {
                        let concepts = if hit.shared_concepts.is_empty() {
                            String::new()
                        } else {
                            format!(" [concepts: {}]", hit.shared_concepts.join(", "))
                        };
                        println!(
                            "[rrf={:.4} cos={:.3}] {}{concepts}",
                            hit.rrf_score,
                            hit.tfidf_cosine.unwrap_or(0.0),
                            hit.path
                        );
                    }
                }
            } else if fts {
                let mut store = VaultStore::open(&vault_dir)?;
                let _ = store.refresh()?;
                let hits = store.search_fts(&query, limit)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else if hits.is_empty() {
                    println!("No FTS5 matches for query: {query}");
                } else {
                    for hit in &hits {
                        println!("[{:.2}] {} — {}", hit.score, hit.path, hit.snippet);
                    }
                    println!("\n{} matching note(s)", hits.len());
                }
            } else {
                let idx = index_directory(&vault_dir)?;
                let mut hits = idx.search(&query)?;
                hits.truncate(limit);
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else if hits.is_empty() {
                    println!("No matches for query: {query}");
                } else {
                    for hit in &hits {
                        if let Some(snippet) = &hit.snippet {
                            println!("{} — {}", hit.path, snippet);
                        } else {
                            println!("{}", hit.path);
                        }
                    }
                    println!("\n{} matching note(s)", hits.len());
                }
            }
        }

        Command::Query {
            vault_dir,
            dataview_query,
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let result = idx.query_dataview(&dataview_query)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", result.render_markdown());
            }
        }

        Command::Base {
            vault_dir,
            base_file,
            view,
            list,
            cache,
            html,
            json,
        } => {
            if list || base_file.is_none() {
                let idx = if cache {
                    let mut store = VaultStore::open(&vault_dir)?;
                    let _ = store.refresh()?;
                    store.load_vault_index()?
                } else {
                    index_directory(&vault_dir)?
                };
                let items: Vec<serde_json::Value> = idx
                    .bases
                    .values()
                    .map(|b| {
                        serde_json::json!({
                            "path": b.path,
                            "formulas": b.formulas.keys().collect::<Vec<_>>(),
                            "views": b.views.iter().map(|v| serde_json::json!({"name": v.name, "type": v.view_type.as_str()})).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                if json {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else if items.is_empty() {
                    println!("No .base files found in {}", vault_dir.display());
                } else {
                    for b in idx.bases.values() {
                        let vnames: Vec<String> = b
                            .views
                            .iter()
                            .map(|v| format!("{} ({})", v.name, v.view_type.as_str()))
                            .collect();
                        println!(
                            "{} — views: [{}], formulas: {}",
                            b.path,
                            vnames.join(", "),
                            b.formulas.len()
                        );
                    }
                }
            } else if let Some(bfile) = base_file {
                let res = if cache {
                    let mut store = VaultStore::open(&vault_dir)?;
                    let _ = store.refresh()?;
                    store.evaluate_base(&bfile, view.as_deref())?
                } else {
                    let idx = index_directory(&vault_dir)?;
                    idx.evaluate_base(&bfile, view.as_deref())?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if html {
                    println!(
                        "{}",
                        render_base_view_to_html(&res, &RenderOptions::default())
                    );
                } else {
                    print!("{}", res.render_markdown());
                }
            }
        }

        Command::Graph {
            vault_dir,
            dot,
            analytics,
            pagerank,
            clusters,
            bridges,
            top,
            damping,
            iterations,
            shortest_path,
            undirected,
            json,
            action,
        } => {
            let idx = index_directory(&vault_dir)?;
            if let Some(GraphSubcommand::Path {
                from,
                to,
                undirected: sub_undir,
                json: sub_json,
            }) = action
            {
                let res = idx.shortest_path(&from, &to, undirected || sub_undir);
                if json || sub_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.found {
                    println!("{} ({} hop(s))", res.path.join(" -> "), res.hops);
                } else {
                    println!("No path found from '{}' to '{}'", res.from, res.to);
                }
            } else if let Some(pair) = shortest_path {
                let from = pair.first().map(String::as_str).unwrap_or("");
                let to = pair.get(1).map(String::as_str).unwrap_or("");
                let res = idx.shortest_path(from, to, undirected);
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.found {
                    println!("{} ({} hop(s))", res.path.join(" -> "), res.hops);
                } else {
                    println!("No path found from '{}' to '{}'", res.from, res.to);
                }
            } else if analytics || pagerank || clusters || bridges {
                let cfg = GraphAnalyticsConfig {
                    damping,
                    max_iterations: iterations,
                    top_n: top,
                    ..GraphAnalyticsConfig::default()
                };
                let report = idx.graph_analytics(&cfg);
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    print!("{}", report.render_markdown());
                }
            } else if dot {
                print!("{}", idx.to_dot());
            } else {
                let report = GraphJsonReport {
                    note_count: idx.note_count,
                    canvas_count: idx.canvases.len(),
                    outgoing_links: idx.graph.outgoing_links,
                    backlinks: idx.graph.backlinks,
                    orphans: idx.graph.orphans,
                    cycles: idx.graph.cycles,
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
        }

        Command::Watch {
            vault_dir,
            debounce_ms,
            json,
            max_batches,
        } => {
            let mut cfg = WatchConfig::new(&vault_dir);
            cfg.debounce_ms = debounce_ms;
            let daemon = start_vault_watch(cfg)?;
            if !json {
                println!(
                    "Watching {} (notes={}, canvases={}, bases={}, debounce={}ms). Press Ctrl+C to stop.",
                    vault_dir.display(),
                    daemon.initial_stats().total_notes,
                    daemon.initial_stats().total_canvases,
                    daemon.initial_stats().total_bases,
                    debounce_ms
                );
            }
            let mut batches_seen = 0usize;
            loop {
                if let Some(batch) = daemon.recv_timeout(std::time::Duration::from_millis(250)) {
                    if json {
                        println!("{}", serde_json::to_string(&batch)?);
                    } else {
                        for ev in &batch.events {
                            println!(
                                "[{:.2} ms] {} {}",
                                batch.elapsed_ms,
                                ev.event.as_str(),
                                ev.path
                            );
                        }
                    }
                    batches_seen += 1;
                    if max_batches > 0 && batches_seen >= max_batches {
                        break;
                    }
                }
            }
            daemon.shutdown();
        }

        Command::Rename {
            vault_dir,
            old_path,
            new_path,
            dry_run,
            json,
        } => {
            let report = rename_note_in_vault(&vault_dir, &old_path, &new_path, dry_run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                println!("Rename{mode}: {} -> {}", report.old_path, report.new_path);
                println!(
                    "Updated: {} file(s), {} link(s), {} embed(s), {} canvas node(s)",
                    report.files_modified.len(),
                    report.links_updated,
                    report.embeds_updated,
                    report.canvas_nodes_updated
                );
                for rw in &report.rewrites {
                    println!(
                        "  {}:{} [{}] {} => {}",
                        rw.file, rw.line, rw.kind, rw.before, rw.after
                    );
                }
            }
        }

        Command::Serve {
            vault_dir,
            port,
            host,
            read_only,
            watch,
            debounce_ms,
            watch_ms,
        } => {
            if read_only {
                let mut cfg = VaultApiConfig::new(&vault_dir, port);
                cfg.host = host;
                let handle = start_vault_api(cfg)?;
                println!(
                    "obsidian-rs read-only vault API running at {} (vault: {})",
                    handle.base_url(),
                    vault_dir.display()
                );
                println!("Press Ctrl+C to stop.");
                handle.wait();
            } else {
                let mut cfg = ServerConfig::new(&vault_dir, port);
                cfg.host = host;
                cfg.watch = watch;
                cfg.debounce_ms = debounce_ms;
                cfg.watch_interval_ms = watch_ms;
                let handle = start_server(cfg)?;
                let watch_mode = if watch { " [live watch SSE]" } else { "" };
                println!(
                    "obsidian-rs server running at {}{watch_mode} (vault: {})",
                    handle.base_url(),
                    vault_dir.display()
                );
                println!("Press Ctrl+C to stop.");
                handle.wait();
            }
        }

        Command::Publish {
            vault_dir,
            output_dir,
            title,
            base_url,
            only_publish,
            include_tags,
            site_description,
            rss_max_items,
            no_local_graph,
            json,
        } => {
            let site_title = title.unwrap_or_else(|| {
                vault_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "Obsidian Publish".to_string())
            });
            let mut cfg = PublishConfig {
                site_title,
                base_url,
                only_publish_true: only_publish,
                include_tags,
                rss_max_items,
                include_local_graph: !no_local_graph,
                ..PublishConfig::default()
            };
            if let Some(desc) = site_description {
                cfg.site_description = desc;
            }
            let report = publish_vault(&vault_dir, &output_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Published '{}' -> {} in {:.2} ms",
                    report.site_title, report.output_dir, report.elapsed_ms
                );
                println!(
                    "Notes: {} published ({} drafts skipped, {} unpublished skipped)",
                    report.published_notes, report.skipped_drafts, report.skipped_unpublished
                );
                println!(
                    "Generated: {} tag page(s), {} RSS item(s), {} asset(s), {} total file(s) (incl. search-index.json, graph.json, sitemap.xml, feed.xml)",
                    report.tag_pages,
                    report.rss_items,
                    report.copied_assets,
                    report.output_files.len()
                );
            }
        }

        Command::Daily {
            vault_dir,
            date,
            template,
            folder,
            time,
            title,
            json,
        } => {
            let cfg = DailyNoteConfig {
                date,
                time,
                folder,
                template_path: template,
                title,
                extra: BTreeMap::new(),
            };
            let res = create_or_open_daily_note(&vault_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                let verb = if res.created {
                    "Created"
                } else {
                    "Opened existing"
                };
                println!(
                    "{verb} daily note: {} ({})",
                    res.path,
                    res.abs_path.display()
                );
            }
        }

        Command::Doctor {
            vault_dir,
            json,
            markdown: _markdown,
            strict,
        } => {
            let report = doctor_directory(&vault_dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.render_markdown());
            }
            if strict && !report.healthy {
                return Err(format!("vault doctor found {} issue(s)", report.total_issues).into());
            }
        }

        Command::Merge {
            base,
            ours,
            theirs,
            output,
            ours_label,
            theirs_label,
            show_base,
            fail_on_conflict,
            json,
        } => {
            let opts = MergeOptions {
                ours_label,
                theirs_label,
                show_base,
                ..MergeOptions::default()
            };
            let res = merge_markdown_files(&base, &ours, &theirs, output.as_deref(), &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if output.is_some() {
                println!(
                    "Merged cleanly={} (frontmatter_conflicts={}, body_conflicts={})",
                    !res.has_conflicts, res.frontmatter_conflicts, res.body_conflicts
                );
            } else {
                print!("{}", res.merged);
            }
            if fail_on_conflict && res.has_conflicts {
                return Err(format!(
                    "merge produced {} conflict(s) ({} frontmatter, {} body)",
                    res.conflicts.len(),
                    res.frontmatter_conflicts,
                    res.body_conflicts
                )
                .into());
            }
        }

        Command::Snapshot { action } => match action {
            SnapshotSubcommand::Create {
                vault_dir,
                output_file,
                passphrase,
                passphrase_env,
                iterations,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotCreateOptions {
                    kdf_iterations: iterations,
                    ..SnapshotCreateOptions::default()
                };
                let report = create_encrypted_snapshot(&vault_dir, &output_file, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Encrypted snapshot created: {} ({} files, {} raw -> {} encrypted bytes, {})",
                        output_file.display(),
                        report.file_count,
                        report.raw_bytes,
                        report.encrypted_bytes,
                        report.cipher
                    );
                }
            }
            SnapshotSubcommand::Restore {
                snapshot_file,
                target_dir,
                passphrase,
                passphrase_env,
                force,
                max_files,
                max_bytes,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotRestoreOptions {
                    max_files,
                    max_total_bytes: max_bytes,
                    overwrite_existing: force,
                    ..SnapshotRestoreOptions::default()
                };
                let report = restore_encrypted_snapshot(&snapshot_file, &target_dir, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Restored {} verified file(s) ({} bytes) -> {}",
                        report.file_count,
                        report.restored_bytes,
                        target_dir.display()
                    );
                }
            }
            SnapshotSubcommand::Verify {
                snapshot_file,
                passphrase,
                passphrase_env,
                max_files,
                max_bytes,
                json,
            } => {
                let pass = resolve_passphrase(passphrase, passphrase_env)?;
                let opts = SnapshotRestoreOptions {
                    max_files,
                    max_total_bytes: max_bytes,
                    ..SnapshotRestoreOptions::default()
                };
                let report = verify_encrypted_snapshot(&snapshot_file, &pass, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Snapshot verified OK: {} file(s), {} uncompressed bytes",
                        report.file_count, report.restored_bytes
                    );
                }
            }
        },

        Command::New {
            vault_dir,
            note_path,
            template,
            title,
            date,
            time,
            props,
            overwrite,
            json,
        } => {
            let mut fm_props = BTreeMap::new();
            for raw in props {
                let Some((k, v)) = raw.split_once('=') else {
                    return Err(format!("invalid --prop '{raw}', expected key=value").into());
                };
                let key = k.trim().to_string();
                let val_str = v.trim();
                let yval = if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "tags" | "aliases" | "cssclasses"
                ) && val_str.contains(',')
                {
                    YamlValue::List(
                        val_str
                            .split(',')
                            .map(|s| YamlValue::String(s.trim().to_string()))
                            .filter(|yv| yv.as_str().is_some_and(|s| !s.is_empty()))
                            .collect(),
                    )
                } else {
                    obsidian_rs_core::yaml::parse_scalar(val_str)
                };
                fm_props.insert(key, yval);
            }
            let cfg = NewNoteConfig {
                note_path,
                template,
                title,
                date,
                time,
                extra: BTreeMap::new(),
                frontmatter_props: fm_props,
                overwrite,
            };
            let res = create_note_from_template(&vault_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("Created note: {} ({})", res.path, res.abs_path.display());
                if let (Some(line), Some(col)) = (res.cursor_line, res.cursor_col) {
                    println!("Cursor position: line {line}, col {col}");
                }
            }
        }

        Command::Refactor { action } => match action {
            RefactorSubcommand::Tag {
                vault_dir,
                old_tag,
                new_tag,
                dry_run,
                json,
            } => {
                let report = refactor_tag_in_vault(&vault_dir, &old_tag, &new_tag, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                    println!(
                        "Refactor tag{mode}: #{} -> #{} ({} file(s), {} replacement(s))",
                        report.old_value,
                        report.new_value,
                        report.files_modified.len(),
                        report.total_replacements
                    );
                    if !report.unified_diff.is_empty() {
                        print!("{}", report.unified_diff);
                    }
                }
            }
            RefactorSubcommand::Prop {
                vault_dir,
                old_key,
                new_key,
                dry_run,
                json,
            } => {
                let report = refactor_prop_in_vault(&vault_dir, &old_key, &new_key, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                    println!(
                        "Refactor prop{mode}: {} -> {} ({} file(s), {} replacement(s))",
                        report.old_value,
                        report.new_value,
                        report.files_modified.len(),
                        report.total_replacements
                    );
                    if !report.unified_diff.is_empty() {
                        print!("{}", report.unified_diff);
                    }
                }
            }
        },

        Command::ImportRoam {
            roam_json,
            target_vault_dir,
            daily_folder,
            dry_run,
            json,
        } => {
            let opts = RoamImportOptions {
                daily_folder,
                dry_run,
                ..RoamImportOptions::default()
            };
            let report = import_roam_json_to_vault(&roam_json, &target_vault_dir, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let mode = if report.dry_run { " [DRY RUN]" } else { "" };
                println!(
                    "Imported Roam export{mode}: {} page(s) ({} daily), {} block(s), {} block ref(s) resolved",
                    report.pages_imported,
                    report.daily_pages_converted,
                    report.blocks_converted,
                    report.block_refs_resolved
                );
            }
        }

        Command::ExportHugo {
            vault_dir,
            output_dir,
            section,
            base_url,
            only_publish,
            include_drafts,
            json,
        } => {
            let cfg = HugoExportConfig {
                section,
                base_url,
                only_publish_true: only_publish,
                include_drafts,
                ..HugoExportConfig::default()
            };
            let report = export_hugo_vault(&vault_dir, &output_dir, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Exported Hugo/Astro bundle -> {}: {} note(s), {} asset(s), {} link(s) converted ({} drafts skipped)",
                    output_dir.display(),
                    report.exported_notes,
                    report.copied_assets,
                    report.links_converted,
                    report.skipped_drafts
                );
            }
        }

        Command::ExportJsonGraph {
            vault_dir,
            output_file,
            analytics,
        } => {
            let idx = index_directory(&vault_dir)?;
            let graph_export = export_json_graph(&idx, analytics);
            let serialized = serde_json::to_string_pretty(&graph_export)?;
            if let Some(out) = output_file {
                obsidian_rs_core::atomic_write_file(&out, serialized.as_bytes())?;
                println!(
                    "Exported JSON graph ({} nodes, {} edges) -> {}",
                    graph_export.stats.node_count,
                    graph_export.stats.edge_count,
                    out.display()
                );
            } else {
                println!("{serialized}");
            }
        }

        Command::HybridSearch {
            vault_dir,
            query,
            fts,
            limit,
            rrf_k,
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let cfg = HybridSearchConfig {
                limit,
                rrf_k,
                ..HybridSearchConfig::default()
            };
            let hits = if fts {
                let mut store = VaultStore::open(&vault_dir)?;
                store.refresh()?;
                hybrid_search_with_store(&idx, &store, &query, &cfg)?
            } else {
                hybrid_search(&idx, &query, &cfg)
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for (i, hit) in hits.iter().enumerate() {
                    println!(
                        "{}. [rrf={:.4}] {} (bm25={:?}, tfidf={:?}, fuzzy={:?})",
                        i + 1,
                        hit.rrf_score,
                        hit.path,
                        hit.bm25_rank,
                        hit.tfidf_rank,
                        hit.fuzzy_rank
                    );
                }
            }
        }

        Command::QuickSwitch {
            vault_dir,
            query,
            limit,
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let t0 = Instant::now();
            let hits = quick_switch(&idx, &query, limit);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                println!(
                    "Quick Switcher ({} hits in {:.3} ms):",
                    hits.len(),
                    elapsed_ms
                );
                for (i, hit) in hits.iter().enumerate() {
                    println!(
                        "  {}. {} [{}: {}] (score={:.2})",
                        i + 1,
                        hit.path,
                        hit.matched_field,
                        hit.matched_text,
                        hit.score
                    );
                }
            }
        }

        Command::Related {
            vault_dir,
            note,
            top,
            json,
        } => {
            let idx = index_directory(&vault_dir)?;
            let cfg = RelatedNotesConfig {
                top,
                ..RelatedNotesConfig::default()
            };
            let report = find_related_notes(&idx, &note, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Related notes for {} (evaluated {} candidates):",
                    report.source_path, report.candidates_evaluated
                );
                for (i, item) in report.related.iter().enumerate() {
                    println!(
                        "  {}. {} [score={:.4}, link={}, 2hop={:.3}, tags={:.3}, tfidf={:.3}]",
                        i + 1,
                        item.path,
                        item.score,
                        item.direct_link,
                        item.two_hop_jaccard,
                        item.tag_score,
                        item.tfidf_cosine
                    );
                }
            }
        }

        Command::Canvas { action } => match action {
            CanvasSubcommand::AutoLayout {
                vault_dir,
                canvas_path,
                algorithm,
                direction,
                h_gap,
                v_gap,
                padding,
                columns,
                dry_run,
                json,
            } => {
                let algo = match algorithm.to_lowercase().as_str() {
                    "hierarchical" | "sugiyama" | "dag" => CanvasLayoutAlgorithm::Hierarchical,
                    "grid" => CanvasLayoutAlgorithm::Grid,
                    other => {
                        return Err(format!(
                            "unsupported canvas layout algorithm '{other}' (expected hierarchical or grid)"
                        )
                        .into())
                    }
                };
                let dir = match direction.to_lowercase().as_str() {
                    "top-down" | "td" | "vertical" => CanvasLayoutDirection::TopDown,
                    "left-right" | "lr" | "horizontal" => CanvasLayoutDirection::LeftRight,
                    other => {
                        return Err(format!(
                            "unsupported canvas layout direction '{other}' (expected top-down or left-right)"
                        )
                        .into())
                    }
                };
                let cfg = CanvasLayoutConfig {
                    algorithm: algo,
                    direction: dir,
                    horizontal_gap: h_gap,
                    vertical_gap: v_gap,
                    group_padding: padding,
                    grid_columns: columns,
                    ..CanvasLayoutConfig::default()
                };
                let res = auto_layout_canvas_in_vault(&vault_dir, &canvas_path, &cfg, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Canvas auto-layout ({:?}/{:?}, dry_run={}): {} nodes repositioned, {} groups resized, {} edges preserved, overlaps {} -> {}",
                        res.algorithm,
                        res.direction,
                        dry_run,
                        res.nodes_repositioned,
                        res.groups_resized,
                        res.edges_preserved,
                        res.overlap_pairs_before,
                        res.overlap_pairs_after
                    );
                }
            }
            CanvasSubcommand::Sync {
                vault_dir,
                canvas_path,
                json,
            } => {
                let idx = index_directory(&vault_dir)?;
                let reports = if let Some(cpath) = canvas_path {
                    vec![inspect_canvas_graph_sync(&idx, &cpath)?]
                } else {
                    sync_all_canvases_graph(&idx)
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&reports)?);
                } else {
                    for rep in &reports {
                        println!(
                            "Canvas {}: {} nodes ({} file), {} resolved refs, {} dangling refs, {} outgoing notes, {} backlinks",
                            rep.canvas_path,
                            rep.total_nodes,
                            rep.file_node_count,
                            rep.resolved_refs.len(),
                            rep.dangling_refs.len(),
                            rep.outgoing_notes.len(),
                            rep.incoming_notes.len()
                        );
                    }
                }
            }
        },

        Command::Uri {
            vault_dir,
            uri,
            vaults,
            date,
            time,
            dry_run,
            json,
        } => {
            let opts = UriDispatchOptions {
                dry_run,
                default_date: date,
                default_time: time,
                default_daily_folder: None,
            };
            let result = if vaults.is_empty() {
                dispatch_obsidian_uri(&vault_dir, &uri, &opts)?
            } else {
                let mut registry: BTreeMap<String, PathBuf> = BTreeMap::new();
                for spec in &vaults {
                    let (name, path_str) = spec.split_once('=').ok_or_else(|| {
                        format!("invalid --vault mapping '{spec}', expected name=/path/to/vault")
                    })?;
                    registry.insert(name.to_string(), PathBuf::from(path_str));
                }
                let default_name = vaults
                    .first()
                    .and_then(|s| s.split_once('=').map(|(n, _)| n));
                dispatch_obsidian_uri_multi_vault(&registry, default_name, &uri, &opts)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                match &result {
                    obsidian_rs_core::UriDispatchResult::Open {
                        path,
                        title,
                        matched_line,
                        backlink_count,
                        ..
                    } => {
                        println!(
                            "Opened {} ('{}', backlinks={}, line={:?})",
                            path, title, backlink_count, matched_line
                        );
                    }
                    obsidian_rs_core::UriDispatchResult::New {
                        path,
                        mode,
                        dry_run,
                        ..
                    } => {
                        println!("URI new -> {} ({}, dry_run={})", path, mode, dry_run);
                    }
                    obsidian_rs_core::UriDispatchResult::Search {
                        query,
                        mode,
                        total_hits,
                        ..
                    } => {
                        println!("URI search '{}' ({}): {} hits", query, mode, total_hits);
                    }
                    obsidian_rs_core::UriDispatchResult::Daily {
                        path,
                        date,
                        created,
                        appended,
                        dry_run,
                        ..
                    } => {
                        println!(
                            "URI daily {} -> {} (created={}, appended={}, dry_run={})",
                            date, path, created, appended, dry_run
                        );
                    }
                }
            }
        }

        Command::Flashcards { action } => match action {
            FlashcardsSubcommand::Sync {
                vault_dir,
                date,
                scheduler,
                json,
            } => {
                let today = date.unwrap_or_else(current_utc_iso_date);
                let mut store = VaultStore::open(&vault_dir)?;
                store.refresh()?;
                let use_sm2 = scheduler.eq_ignore_ascii_case("sm2");
                let stats = if use_sm2 {
                    store.sync_flashcards(&today)?
                } else {
                    store.sync_fsrs_flashcards(&today)?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&stats)?);
                } else {
                    let label = if use_sm2 { "SM-2" } else { "FSRS-4.5" };
                    println!(
                        "Synced {} {label} flashcards (added={}, updated={}, pruned={}, decks={:?})",
                        stats.total_cards, stats.added, stats.updated, stats.pruned, stats.decks
                    );
                }
            }
            FlashcardsSubcommand::Due {
                vault_dir,
                date,
                deck,
                limit,
                scheduler,
                json,
            } => {
                let as_of = date.unwrap_or_else(current_utc_iso_date);
                let mut store = VaultStore::open(&vault_dir)?;
                store.refresh()?;
                if scheduler.eq_ignore_ascii_case("sm2") {
                    store.sync_flashcards(&as_of)?;
                    let due = store.due_flashcards(&as_of, deck.as_deref(), limit)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&due)?);
                    } else {
                        println!("Due SM-2 flashcards as of {as_of} ({} cards):", due.len());
                        for card in &due {
                            println!(
                                "  [{}] ({}) {} :: {} (due={}, ef={:.2}, interval={}d)",
                                card.card_id,
                                card.deck,
                                card.front,
                                card.back,
                                card.state.due_date,
                                card.state.ease_factor,
                                card.state.interval_days
                            );
                        }
                    }
                } else {
                    store.sync_fsrs_flashcards(&as_of)?;
                    let due = store.due_fsrs_flashcards(&as_of, deck.as_deref(), limit)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&due)?);
                    } else {
                        println!(
                            "Due FSRS-4.5 flashcards as of {as_of} ({} cards):",
                            due.len()
                        );
                        for card in &due {
                            println!(
                                "  [{}] ({} {}:{}) {} :: {} (due={}, S={:.2}d, D={:.2}, R={:.1}%)",
                                card.card_id,
                                card.deck,
                                card.note_path,
                                card.line,
                                card.front,
                                card.back,
                                card.state.due_date,
                                card.state.stability,
                                card.state.difficulty,
                                card.retrievability.unwrap_or(1.0) * 100.0
                            );
                        }
                    }
                }
            }
            FlashcardsSubcommand::Rate {
                vault_dir,
                card_id,
                rating,
                retention,
                date,
                json,
            } => {
                let review_date = date.unwrap_or_else(current_utc_iso_date);
                let parsed_rating = FsrsRating::parse_str(&rating)?;
                let params = FsrsParameters::with_retention(retention)?;
                let mut store = VaultStore::open(&vault_dir)?;
                let (updated, log) =
                    store.rate_fsrs_flashcard(&card_id, parsed_rating, &review_date, &params)?;
                if json {
                    let payload = serde_json::json!({
                        "card": updated,
                        "review_log": log,
                    });
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                } else {
                    println!(
                        "Rated [{}] {} -> phase={}, S={:.4}d, D={:.4}, interval={}d, next_due={}",
                        updated.card_id,
                        parsed_rating.as_str(),
                        updated.state.phase.as_str(),
                        updated.state.stability,
                        updated.state.difficulty,
                        updated.state.scheduled_days,
                        updated.state.due_date
                    );
                }
            }
            FlashcardsSubcommand::Review {
                vault_dir,
                card_id,
                quality,
                rating,
                retention,
                date,
                json,
            } => {
                let review_date = date.unwrap_or_else(current_utc_iso_date);
                let mut store = VaultStore::open(&vault_dir)?;
                if let Some(r_str) = rating {
                    let parsed_rating = FsrsRating::parse_str(&r_str)?;
                    let params = FsrsParameters::with_retention(retention)?;
                    let (updated, log) = store.rate_fsrs_flashcard(
                        &card_id,
                        parsed_rating,
                        &review_date,
                        &params,
                    )?;
                    if json {
                        let payload = serde_json::json!({
                            "card": updated,
                            "review_log": log,
                        });
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                    } else {
                        println!(
                            "Reviewed [{}] FSRS {} -> phase={}, S={:.4}d, D={:.4}, interval={}d, next_due={}",
                            updated.card_id,
                            parsed_rating.as_str(),
                            updated.state.phase.as_str(),
                            updated.state.stability,
                            updated.state.difficulty,
                            updated.state.scheduled_days,
                            updated.state.due_date
                        );
                    }
                } else if let Some(q) = quality {
                    let updated = store.review_flashcard(&card_id, q, &review_date)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&updated)?);
                    } else {
                        println!(
                            "Reviewed [{}] quality={} -> reps={}, interval={}d, ef={:.4}, next_due={}",
                            updated.card_id,
                            q,
                            updated.state.repetitions,
                            updated.state.interval_days,
                            updated.state.ease_factor,
                            updated.state.due_date
                        );
                    }
                } else {
                    return Err(
                        "provide either --rating <again|hard|good|easy> (FSRS-4.5) or --quality <0..=5> (SM-2)"
                            .into(),
                    );
                }
            }
            FlashcardsSubcommand::List {
                vault_dir,
                deck,
                date,
                scheduler,
                json,
            } => {
                let store = VaultStore::open(&vault_dir)?;
                if scheduler.eq_ignore_ascii_case("sm2") {
                    let cards = store.list_flashcards(deck.as_deref())?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&cards)?);
                    } else {
                        for card in &cards {
                            println!(
                                "[{}] ({}, {}) {} :: {} (due={})",
                                card.card_id,
                                card.deck,
                                card.direction.as_str(),
                                card.front,
                                card.back,
                                card.state.due_date
                            );
                        }
                    }
                } else {
                    let as_of = date.unwrap_or_else(current_utc_iso_date);
                    let cards = store.list_fsrs_flashcards(deck.as_deref(), Some(&as_of))?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&cards)?);
                    } else {
                        for card in &cards {
                            println!(
                                "[{}] ({}, {}:{}, {}) {} :: {} (due={}, S={:.2}d, D={:.2})",
                                card.card_id,
                                card.deck,
                                card.note_path,
                                card.line,
                                card.direction.as_str(),
                                card.front,
                                card.back,
                                card.state.due_date,
                                card.state.stability,
                                card.state.difficulty
                            );
                        }
                    }
                }
            }
            FlashcardsSubcommand::Stats {
                vault_dir,
                date,
                deck,
                scheduler,
                retention,
                forecast_days,
                json,
            } => {
                let as_of = date.unwrap_or_else(current_utc_iso_date);
                let store = VaultStore::open(&vault_dir)?;
                if scheduler.eq_ignore_ascii_case("sm2") {
                    let stats = store.flashcard_stats(&as_of)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&stats)?);
                    } else {
                        println!(
                            "SM-2 Flashcards ({}): total={}, due={}, new={}, mature={}, avg_ef={:.4}",
                            stats.as_of_date,
                            stats.total_cards,
                            stats.due_cards,
                            stats.new_cards,
                            stats.mature_cards,
                            stats.average_ease_factor
                        );
                    }
                } else {
                    let stats = store.fsrs_flashcard_stats(
                        &as_of,
                        deck.as_deref(),
                        retention,
                        forecast_days,
                    )?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&stats)?);
                    } else {
                        println!(
                            "FSRS-4.5 Flashcards ({}, target R={:.0}%): total={}, due={} (overdue={}), new={}, learning={}, review={}, mature={}, avg_S={:.2}d, avg_D={:.2}, avg_R={:.1}%",
                            stats.as_of_date,
                            stats.desired_retention * 100.0,
                            stats.total_cards,
                            stats.due_cards,
                            stats.overdue_cards,
                            stats.new_cards,
                            stats.learning_cards,
                            stats.review_cards,
                            stats.mature_cards,
                            stats.average_stability,
                            stats.average_difficulty,
                            stats.average_retrievability * 100.0
                        );
                        println!("{}-day review-load forecast:", stats.forecast_30d.len());
                        for day in stats.forecast_30d.iter().take(7) {
                            println!(
                                "  +{}d ({}): due={} (new={}, review={}, overdue={}, cum={})",
                                day.day_offset,
                                day.date,
                                day.due_count,
                                day.new_count,
                                day.review_count,
                                day.overdue_count,
                                day.cumulative_due
                            );
                        }
                    }
                }
            }
        },

        Command::FederatedSearch {
            query,
            vaults,
            mode,
            filter_vaults,
            limit,
            fts,
            json,
        } => {
            let mut specs: Vec<(String, PathBuf)> = Vec::with_capacity(vaults.len());
            for spec in &vaults {
                let (name, path_str) = spec.split_once('=').ok_or_else(|| {
                    format!("invalid --vault '{spec}', expected name=/path/to/vault")
                })?;
                specs.push((name.to_string(), PathBuf::from(path_str)));
            }
            let search_mode = match mode.to_lowercase().as_str() {
                "hybrid" => FederatedSearchMode::Hybrid,
                "structured" | "obsidian" => FederatedSearchMode::Structured,
                other => {
                    return Err(format!(
                    "unsupported federated-search mode '{other}' (expected hybrid or structured)"
                )
                    .into())
                }
            };
            let fed = FederatedVaults::open_dirs(&specs)?;
            let cfg = FederatedSearchConfig {
                mode: search_mode,
                limit,
                vault_filter: filter_vaults.into_iter().collect(),
                ..FederatedSearchConfig::default()
            };
            let report = if fts {
                fed.search_with_fts_stores(&query, &cfg)?
            } else {
                fed.search(&query, &cfg)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Federated search '{}' across {:?} ({} total hits):",
                    report.query, report.vaults_searched, report.total_hits
                );
                for (i, hit) in report.hits.iter().enumerate() {
                    println!(
                        "  {}. [{}] {} (score={:.4})",
                        i + 1,
                        hit.vault,
                        hit.path,
                        hit.score
                    );
                }
            }
        }

        Command::Lint {
            vault_dir,
            schema,
            json,
            strict,
        } => {
            let report = lint_directory(&vault_dir, schema.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.render_markdown());
            }
            if !report.passed || (strict && report.warning_count > 0) {
                std::process::exit(1);
            }
        }

        Command::ImportLogseq {
            logseq_dir,
            target_vault_dir,
            daily_folder,
            dry_run,
            json,
        } => {
            let opts = LogseqImportOptions {
                daily_folder,
                dry_run,
                ..LogseqImportOptions::default()
            };
            let report = import_logseq_dir_to_vault(&logseq_dir, &target_vault_dir, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Logseq import{}: {} pages ({} journals), {} properties lifted, {} tasks converted, {} block refs resolved, {} embeds converted",
                    if report.dry_run { " (dry-run)" } else { "" },
                    report.pages_imported,
                    report.journals_converted,
                    report.properties_lifted,
                    report.tasks_converted,
                    report.block_refs_resolved,
                    report.embeds_converted
                );
            }
        }

        Command::ImportNotionZip {
            notion_zip,
            target_vault_dir,
            dry_run,
            json,
        } => {
            let opts = NotionImportOptions {
                dry_run,
                ..NotionImportOptions::default()
            };
            let report = import_notion_zip_to_vault(&notion_zip, &target_vault_dir, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Notion ZIP import{}: {} notes, {} CSV databases ({} rows, {} .base views), {} assets, {} links rewritten",
                    if report.dry_run { " (dry-run)" } else { "" },
                    report.notes_imported,
                    report.csv_databases_converted,
                    report.csv_rows_imported,
                    report.base_views_generated,
                    report.assets_imported,
                    report.links_rewritten
                );
            }
        }

        Command::CrdtMerge {
            base,
            replica_a,
            replica_b,
            replica_a_id,
            replica_b_id,
            output,
            json,
        } => {
            let pairs: Vec<(String, &std::path::Path)> = vec![
                (replica_a_id, replica_a.as_path()),
                (replica_b_id, replica_b.as_path()),
            ];
            let report = crdt_merge_files(&base, &pairs, output.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if output.is_some() {
                println!(
                    "CRDT merge converged cleanly (lamport={}, visible_lines={}, tombstoned={}, fm_keys={})",
                    report.final_lamport,
                    report.visible_lines,
                    report.tombstoned_lines,
                    report.frontmatter_keys.len()
                );
            } else {
                print!("{}", report.merged);
            }
        }

        Command::ExportBook {
            target,
            root_note,
            vault,
            output,
            title,
            author,
            max_depth,
            max_chapters,
            max_embed_depth,
            include_frontmatter,
            skip_drafts,
            json,
        } => {
            let (vault_dir, resolved_root) = if let Some(explicit_vault) = vault {
                let rn = root_note.unwrap_or_else(|| target.to_string_lossy().to_string());
                (explicit_vault, rn)
            } else if target.is_dir() {
                let rn = root_note.ok_or(
                    "export-book requires <root-note> when first argument is a vault directory",
                )?;
                (target, rn)
            } else if target.is_file() {
                let parent = target
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."));
                let file_name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .ok_or("invalid root note path")?;
                (parent, file_name)
            } else {
                let parent = target
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."));
                let rel = target
                    .strip_prefix(&parent)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| target.to_string_lossy().to_string());
                (parent, rel)
            };

            let cfg = BookExportConfig {
                title,
                author,
                max_depth,
                max_chapters,
                max_embed_depth,
                include_frontmatter,
                skip_drafts,
            };
            let (html, report) =
                export_book_to_file(&vault_dir, &resolved_root, output.as_deref(), &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if let Some(out_path) = output {
                println!(
                    "Exported book '{}' ({} chapters, {} words, {} canvases, {} cycles guarded, {} bytes) -> {} in {:.2} ms",
                    report.title,
                    report.chapter_count,
                    report.total_words,
                    report.embedded_canvases,
                    report.cycles_detected.len(),
                    report.html_bytes,
                    out_path.display(),
                    report.elapsed_ms
                );
            } else {
                print!("{html}");
            }
        }

        Command::Stats {
            vault_dir,
            date,
            json,
        } => {
            let report = compute_vault_stats_from_directory(&vault_dir, date.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.render_markdown());
            }
        }

        Command::FixLinks {
            vault_dir,
            dry_run,
            apply,
            json,
        } => {
            if dry_run && apply {
                return Err("cannot specify both --dry-run and --apply".into());
            }
            let effective_dry_run = !apply;
            let report = fix_links_in_vault(&vault_dir, effective_dry_run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "fix-links{}: {} ambiguous stem(s), {} duplicate alias(es), {} link(s) across {} file(s)",
                    if report.dry_run { " (dry-run)" } else { " (applied)" },
                    report.ambiguous_stems.len(),
                    report.duplicate_aliases.len(),
                    report.total_ambiguous_links,
                    report.files_modified.len()
                );
                if !report.unified_diff.is_empty() {
                    println!("\n{}", report.unified_diff);
                }
            }
        }

        Command::GitMergeDriver {
            base,
            ours,
            theirs,
            strategy,
            marker_size,
            path,
            ours_label,
            theirs_label,
            show_base,
            output,
            print_config,
            json,
        } => {
            let strat = GitMergeStrategy::parse_str(&strategy)?;
            if print_config {
                print!("{}", git_merge_driver_config_snippet(strat));
                return Ok(());
            }
            let bp = base.ok_or("missing <base> (%O) file path")?;
            let op = ours.ok_or("missing <ours> (%A) file path")?;
            let tp = theirs.ok_or("missing <theirs> (%B) file path")?;
            let opts = GitMergeDriverOptions {
                strategy: strat,
                ours_label,
                theirs_label,
                base_label: "base".to_string(),
                marker_size,
                show_base,
                logical_path: path,
                write_in_place: true,
            };
            let report = run_git_merge_driver_files(&bp, &op, &tp, output.as_deref(), &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            if report.exit_code != 0 {
                std::process::exit(report.exit_code);
            }
        }

        Command::Lsp { vault_dir, schema } => {
            let loaded_schema = match schema {
                Some(path) => {
                    let raw = std::fs::read_to_string(&path)?;
                    Some(parse_lint_schema(&raw)?)
                }
                None => None,
            };
            let mut server = match vault_dir {
                Some(dir) => LspServer::from_vault_dir(&dir, loaded_schema)?,
                None => LspServer::from_in_memory(
                    &BTreeMap::new(),
                    LspConfig {
                        schema: loaded_schema,
                        ..LspConfig::default()
                    },
                ),
            };
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            let mut reader = std::io::BufReader::new(stdin.lock());
            let mut writer = stdout.lock();
            let exit_code = server.serve_io(&mut reader, &mut writer)?;
            if exit_code != 0 {
                std::process::exit(exit_code);
            }
        }

        Command::Backup {
            vault_dir,
            output_dir,
            passphrase_env,
            passphrase,
            iterations,
            chunk_size,
            snapshot_id,
            timestamp,
            json,
            action,
        } => match action {
            Some(BackupSubcommand::Verify {
                archive_dir,
                snapshot,
                passphrase_env,
                passphrase,
                json,
            }) => {
                let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
                let opts = BackupRestoreOptions {
                    passphrase: pass.clone(),
                    ..BackupRestoreOptions::default()
                };
                let report =
                    verify_backup(&archive_dir, snapshot.as_deref(), pass.as_deref(), &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Backup verify: {} (encrypted={}, snapshots={}, objects={}, dedup_ratio={:.2}x)",
                        if report.valid { "VALID" } else { "FAILED" },
                        report.encrypted,
                        report.snapshots_verified,
                        report.objects_verified,
                        report.dedup_ratio
                    );
                    for err in &report.errors {
                        eprintln!("  error: {err}");
                    }
                }
                if !report.valid {
                    std::process::exit(1);
                }
            }
            Some(BackupSubcommand::Diff {
                archive_dir,
                snap_a,
                snap_b,
                passphrase_env,
                passphrase,
                json,
            }) => {
                let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
                let report =
                    diff_backup_snapshots(&archive_dir, &snap_a, &snap_b, pass.as_deref())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Diff {} -> {}: +{} added, -{} removed, ~{} modified, {} unchanged (delta {} bytes)",
                        report.from_snapshot,
                        report.to_snapshot,
                        report.added.len(),
                        report.removed.len(),
                        report.modified.len(),
                        report.unchanged_count,
                        report.total_bytes_delta
                    );
                    for a in &report.added {
                        println!("  + {} ({} bytes)", a.path, a.size);
                    }
                    for r in &report.removed {
                        println!("  - {} ({} bytes)", r.path, r.size);
                    }
                    for m in &report.modified {
                        println!(
                            "  ~ {} ({} -> {} bytes, delta {:+})",
                            m.path, m.old_size, m.new_size, m.bytes_delta
                        );
                    }
                }
            }
            Some(BackupSubcommand::List {
                archive_dir,
                passphrase_env,
                passphrase,
                json,
            }) => {
                let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
                let list = list_backup_snapshots(&archive_dir, pass.as_deref())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    for s in &list {
                        println!(
                            "{}  {}  files={}  raw={}B  new_chunks={}  reused_chunks={}",
                            s.id,
                            s.created_at,
                            s.file_count,
                            s.total_raw_bytes,
                            s.new_chunks_stored,
                            s.reused_chunks
                        );
                    }
                }
            }
            None => {
                let vdir = vault_dir.ok_or(
                    "missing <vault_dir> (or use `backup verify`, `backup diff`, `backup list`)",
                )?;
                let odir = output_dir.ok_or("missing -o/--output <archive_dir>")?;
                let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
                let opts = BackupOptions {
                    passphrase: pass,
                    kdf_iterations: iterations,
                    chunk_size,
                    snapshot_id,
                    timestamp,
                    ..BackupOptions::default()
                };
                let report = create_backup(&vdir, &odir, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Backup snapshot {} created (encrypted={}, files={}, raw={}B, chunks={}/{} reused, dedup={:.1}%)",
                        report.snapshot_id,
                        report.encrypted,
                        report.file_count,
                        report.total_raw_bytes,
                        report.reused_chunks,
                        report.total_chunks,
                        report.dedup_ratio_pct
                    );
                }
            }
        },

        Command::Restore {
            archive_dir,
            snapshot,
            output_dir,
            passphrase_env,
            passphrase,
            overwrite,
            json,
        } => {
            let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
            let opts = BackupRestoreOptions {
                passphrase: pass,
                overwrite_existing: overwrite,
                ..BackupRestoreOptions::default()
            };
            let report = restore_backup(&archive_dir, &snapshot, &output_dir, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Restored snapshot {} into {} ({} files, {} bytes, encrypted={})",
                    report.snapshot_id,
                    output_dir.display(),
                    report.file_count,
                    report.restored_bytes,
                    report.encrypted
                );
            }
        }

        Command::Similar {
            vault_dir,
            note,
            top,
            min_score,
            json,
        } => {
            let (resolved_vault, target_note) = match note {
                Some(n) => (vault_dir, n),
                None => {
                    let parent = vault_dir
                        .parent()
                        .ok_or("cannot determine vault directory from note path")?
                        .to_path_buf();
                    let fname = vault_dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or("invalid UTF-8 note filename")?
                        .to_string();
                    (parent, fname)
                }
            };
            let idx = index_directory(&resolved_vault)?;
            let cfg = SimilarNotesConfig {
                top,
                min_score,
                ..SimilarNotesConfig::default()
            };
            let report = find_similar_notes(&idx, &target_note, &cfg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if report.similar.is_empty() {
                println!("No similar notes found for {}", report.source_path);
            } else {
                println!(
                    "Top {} notes similar to {} (evaluated {} candidates):",
                    report.similar.len(),
                    report.source_path,
                    report.candidates_evaluated
                );
                for hit in &report.similar {
                    let concepts: Vec<&str> = hit
                        .shared_concepts
                        .iter()
                        .map(|c| c.term.as_str())
                        .collect();
                    let linked_tag = if hit.already_linked { " [linked]" } else { "" };
                    println!(
                        "  [{:.4}] {}{} — shared: {}",
                        hit.cosine_similarity,
                        hit.path,
                        linked_tag,
                        concepts.join(", ")
                    );
                }
            }
        }

        Command::SuggestLinks {
            vault_dir,
            min_score,
            max_per_note,
            apply,
            json,
        } => {
            let cfg = SuggestLinksConfig {
                min_score,
                max_suggestions_per_note: max_per_note,
                ..SuggestLinksConfig::default()
            };
            let result = suggest_links_in_vault(&vault_dir, &cfg, apply)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "Analyzed {} notes (min_score={:.2}): {} suggestions ({} unlinked mentions, {} semantic)",
                    result.report.notes_analyzed,
                    result.report.min_score,
                    result.report.total_suggestions,
                    result.report.mention_suggestions,
                    result.report.semantic_suggestions
                );
                for sug in &result.report.suggestions {
                    let loc = sug.line.map(|l| format!(":{l}")).unwrap_or_default();
                    println!(
                        "  [{:.3}] {}{} -> {} ({:?})",
                        sug.score, sug.source_path, loc, sug.proposed_wikilink, sug.kind
                    );
                }
                if apply {
                    println!(
                        "Applied {} inline wikilink insertions across {} file(s).",
                        result.applied_count,
                        result.files_modified.len()
                    );
                }
            }
        }

        Command::Clip {
            html_file,
            source_url,
            output,
            clipped_date,
            title,
            author,
            tags,
            json,
        } => {
            let opts = ClipOptions {
                source_url,
                clipped_date,
                title_override: title,
                author_override: author,
                extra_tags: tags,
            };
            let result = clip_html_file(&html_file, output.as_deref(), &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if let Some(out_path) = output {
                println!(
                    "Clipped '{}' -> {} ({} headings, {} links, {} images, {} code blocks, {} tables)",
                    result.frontmatter.title,
                    out_path.display(),
                    result.headings_count,
                    result.links_count,
                    result.images_count,
                    result.code_blocks_count,
                    result.tables_count
                );
            } else {
                print!("{}", result.markdown);
            }
        }

        Command::SyncPack {
            vault_dir,
            output,
            base,
            peer_manifest,
            write_manifest,
            passphrase,
            passphrase_env,
            kdf_iterations,
            no_base_merge,
            json,
        } => {
            if let Some(mpath) = &write_manifest {
                let manifest = build_merkle_manifest(&vault_dir, None)?;
                let rendered = serde_json::to_string_pretty(&manifest)?;
                std::fs::write(mpath, rendered)?;
                if output.is_none() {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&manifest)?);
                    } else {
                        println!(
                            "Merkle manifest written to {} (files={}, bytes={}, root={})",
                            mpath.display(),
                            manifest.file_count,
                            manifest.total_bytes,
                            manifest.merkle_root
                        );
                    }
                    return Ok(());
                }
            }

            let out_pack = output.ok_or(
                "missing -o/--output <pack_file> (or pass --write-manifest <manifest.json> to emit a peer manifest)",
            )?;
            let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
            let opts = SyncPackOptions {
                passphrase: pass,
                kdf_iterations,
                include_base_for_merge: !no_base_merge,
                ..SyncPackOptions::default()
            };

            let report = if let Some(base_dir) = base {
                create_sync_pack(&base_dir, &vault_dir, &out_pack, &opts)?
            } else if let Some(pm_path) = peer_manifest {
                let raw = std::fs::read_to_string(&pm_path)?;
                let pm: VaultMerkleManifest = serde_json::from_str(&raw)?;
                create_sync_pack_against_manifest(&pm, &vault_dir, &out_pack, &opts)?
            } else {
                let empty_manifest =
                    obsidian_rs_core::build_merkle_manifest_from_memory(&BTreeMap::new(), None)?;
                create_sync_pack_against_manifest(&empty_manifest, &vault_dir, &out_pack, &opts)?
            };

            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Sync pack written to {} (encrypted={}, +{} ~{} -{} files, {} unchanged, pack={}B / vault={}B = {:.1}%)",
                    out_pack.display(),
                    report.encrypted,
                    report.added_files,
                    report.modified_files,
                    report.deleted_tombstones,
                    report.unchanged_files,
                    report.pack_bytes,
                    report.full_vault_bytes,
                    report.delta_ratio * 100.0
                );
            }
        }

        Command::SyncApply {
            target_vault,
            pack_file,
            strategy,
            passphrase,
            passphrase_env,
            dry_run,
            force_delete,
            verify_only,
            json,
        } => {
            let merge_strategy = GitMergeStrategy::parse_str(&strategy)?;
            let pass = resolve_optional_passphrase(passphrase, passphrase_env)?;
            let opts = SyncApplyOptions {
                passphrase: pass,
                merge_strategy,
                dry_run,
                force_delete,
                ..SyncApplyOptions::default()
            };

            if verify_only {
                let bytes = std::fs::read(&pack_file)?;
                let decoded = decode_and_verify_sync_pack(&bytes, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&decoded.manifest)?);
                } else {
                    println!(
                        "Sync pack verified: {} entries, {} tombstones, encrypted={}, root={}",
                        decoded.manifest.entries.len(),
                        decoded.manifest.tombstones.len(),
                        decoded.encrypted,
                        decoded.manifest.target_merkle_root
                    );
                }
            } else {
                let report = apply_sync_pack(&target_vault, &pack_file, &opts)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Sync apply{} ({}): +{} added, ~{} updated, ⑂{} merged, -{} deleted, {} unchanged, {} conflicts",
                        if report.dry_run { " [dry-run]" } else { "" },
                        report.strategy.as_str(),
                        report.added,
                        report.updated,
                        report.merged,
                        report.deleted,
                        report.unchanged,
                        report.conflict_files.len()
                    );
                }
            }
        }

        Command::Audit {
            vault_dir,
            format,
            schema,
            min_entropy,
            no_secrets,
            no_anchors,
            output,
            strict,
        } => {
            let cfg = AuditConfig {
                schema: None,
                check_secrets: !no_secrets,
                min_secret_entropy: min_entropy,
                check_anchors: !no_anchors,
                ..AuditConfig::default()
            };
            let report = audit_directory(&vault_dir, schema.as_deref(), &cfg)?;
            let rendered = match format.trim().to_ascii_lowercase().as_str() {
                "sarif" => report.to_sarif_json()?,
                "json" => serde_json::to_string_pretty(&report)?,
                "text" => report.render_text(),
                other => {
                    return Err(format!(
                        "unknown audit format '{other}' (expected sarif, json, or text)"
                    )
                    .into());
                }
            };
            if let Some(out_path) = output {
                std::fs::write(&out_path, rendered.as_bytes())?;
            } else {
                print!("{rendered}");
                if !rendered.ends_with('\n') {
                    println!();
                }
            }
            if strict && !report.healthy {
                return Err(
                    format!("vault audit found {} finding(s)", report.total_findings).into(),
                );
            }
        }

        Command::RenderDiagram {
            input,
            output,
            kind,
        } => {
            let content = std::fs::read_to_string(&input)?;
            let name = input.to_string_lossy();
            let is_exc = match kind.as_deref() {
                Some(k) if k.eq_ignore_ascii_case("excalidraw") => true,
                Some(k) if k.eq_ignore_ascii_case("mermaid") => false,
                Some(other) => {
                    return Err(format!(
                        "unsupported diagram --kind '{other}' (expected excalidraw or mermaid)"
                    )
                    .into())
                }
                None => {
                    let lower = name.to_ascii_lowercase();
                    lower.ends_with(".excalidraw.md")
                        || lower.ends_with(".excalidraw")
                        || content.contains("excalidraw-plugin:")
                }
            };
            let svg = if is_exc {
                render_excalidraw_markdown_to_svg(&name, &content)?
            } else {
                render_mermaid_to_svg(&content)?
            };
            if let Some(out_path) = output {
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                std::fs::write(&out_path, svg.as_bytes())?;
                println!(
                    "Rendered SVG ({} bytes) -> {}",
                    svg.len(),
                    out_path.display()
                );
            } else {
                println!("{svg}");
            }
        }

        Command::BenchVault { notes, json } => {
            let report = run_scale_benchmark(notes)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Generated {} notes ({:.2} MB) in {:.2} ms",
                    report.note_count,
                    report.total_bytes as f64 / (1024.0 * 1024.0),
                    report.generate_ms
                );
                println!(
                    "Cold in-memory index: {:.2} ms ({:.0} notes/sec)",
                    report.cold_index_ms, report.notes_per_sec
                );
                println!(
                    "SQLite FTS5 cold build: {:.2} ms",
                    report.fts5_cold_build_ms
                );
                println!(
                    "Incremental 10-file update: {:.2} ms",
                    report.incremental_10_update_ms
                );
                println!(
                    "FTS5 BM25 search latency: p50 = {:.3} ms, p95 = {:.3} ms",
                    report.fts5_search_p50_ms, report.fts5_search_p95_ms
                );
                println!(
                    "Dataview query latency: TABLE = {:.2} ms, TASK = {:.2} ms, GROUP BY = {:.2} ms",
                    report.dataview_table_ms, report.dataview_task_ms, report.dataview_group_by_ms
                );
                println!("Obsidian .base view latency: {:.2} ms", report.base_view_ms);
                println!(
                    "Knowledge Graph PageRank + analytics latency: {:.2} ms",
                    report.pagerank_analytics_ms
                );
                println!("Peak RSS: {:.2} MB", report.peak_rss_mb);
                println!(
                    "Graph & metadata: {} resolved links, {} tags, {} tasks",
                    report.resolved_links, report.tags, report.total_tasks
                );
            }
        }
    }

    Ok(())
}

fn run_scale_benchmark(notes: usize) -> Result<BenchVaultReport, Box<dyn std::error::Error>> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "obsidian_rs_bench_{}_{}",
        std::process::id(),
        nonce
    ));

    let gen_t0 = Instant::now();
    let gen_summary = generate_synthetic_vault(&tmp_dir, notes)?;
    let generate_ms = gen_t0.elapsed().as_secs_f64() * 1000.0;

    // 1. Cold parallel in-memory index
    let idx_t0 = Instant::now();
    let idx = index_directory(&tmp_dir)?;
    let cold_index_ms = idx_t0.elapsed().as_secs_f64() * 1000.0;
    let note_count = idx.note_count;
    let resolved_links = idx.resolved_links;
    let unresolved_links = idx.unresolved_links.len();
    let tags = idx.tags.len();
    let total_tasks = idx.total_tasks;

    // 1b. Dataview DQL query latencies over full synthetic vault
    let dv_table_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE status, priority FROM #topic/t3 WHERE status = "active" AND priority <= 2 SORT priority ASC LIMIT 50"#,
    )?;
    let dataview_table_ms = dv_table_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_task_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TASK FROM #topic/t2 WHERE !completed AND due <= "2026-12-15" SORT due ASC LIMIT 50"#,
    )?;
    let dataview_task_ms = dv_task_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_group_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE length(rows) AS count FROM "Projects" GROUP BY status SORT count DESC"#,
    )?;
    let dataview_group_by_ms = dv_group_t0.elapsed().as_secs_f64() * 1000.0;

    // 1c. Obsidian .base view query latency (and/or/not filters + formula + sort + limit)
    let bench_base_yaml = concat!(
        "filters:\n",
        "  and:\n",
        "    - file.inFolder(\"Projects\")\n",
        "    - or:\n",
        "        - status == \"active\"\n",
        "        - priority <= 2\n",
        "    - not:\n",
        "        - status == \"archived\"\n",
        "formulas:\n",
        "  weight: priority * 10 + file.links.length\n",
        "views:\n",
        "  - type: table\n",
        "    name: Top Projects\n",
        "    order:\n",
        "      - file.name\n",
        "      - status\n",
        "      - priority\n",
        "      - formula.weight\n",
        "    sort:\n",
        "      - property: formula.weight\n",
        "        direction: DESC\n",
        "    limit: 50\n",
    );
    let base_t0 = Instant::now();
    let _ = idx.evaluate_base_yaml("Bench.base", bench_base_yaml, None)?;
    let base_view_ms = base_t0.elapsed().as_secs_f64() * 1000.0;

    // 1d. Knowledge Graph PageRank + clusters + bridges analytics latency
    let pr_t0 = Instant::now();
    let gcfg = GraphAnalyticsConfig {
        include_cluster_nodes: false,
        ..GraphAnalyticsConfig::default()
    };
    let _ = idx.graph_analytics(&gcfg);
    let pagerank_analytics_ms = pr_t0.elapsed().as_secs_f64() * 1000.0;

    drop(idx);

    // 2. Cold persistent SQLite FTS5 store build
    let fts_t0 = Instant::now();
    let mut store = VaultStore::open(&tmp_dir)?;
    let _ = store.refresh()?;
    let fts5_cold_build_ms = fts_t0.elapsed().as_secs_f64() * 1000.0;

    // 3. Modify 10 files on disk and measure incremental refresh speed
    let mod_count = notes.min(10);
    let mut modified_rel_paths = Vec::with_capacity(mod_count);
    for i in 0..mod_count {
        let (rel, mut content) = obsidian_rs_core::render_synthetic_note(i, notes);
        content.push_str("\nUpdated sentinel token quantum_benchmark_needle.\n");
        std::fs::write(tmp_dir.join(&rel), content)?;
        modified_rel_paths.push(rel);
    }
    let inc_t0 = Instant::now();
    let inc_stats = store.refresh_paths(&modified_rel_paths)?;
    let incremental_10_update_ms = inc_t0.elapsed().as_secs_f64() * 1000.0;
    if inc_stats.added_or_updated != mod_count {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "expected {} incremental updates, got {}",
            mod_count, inc_stats.added_or_updated
        )
        .into());
    }

    // 4. Measure FTS5 BM25 search p50 / p95 over 50 queries
    let queries = [
        "quantum_benchmark_needle",
        "Synthetic benchmark callout",
        "Note_00042",
        "topic/t3",
        "Open task",
    ];
    let mut latencies_ms: Vec<f64> = Vec::with_capacity(50);
    for run_i in 0..50usize {
        let q = queries[run_i % queries.len()];
        let q_t0 = Instant::now();
        let _ = store.search_fts(q, 20)?;
        latencies_ms.push(q_t0.elapsed().as_secs_f64() * 1000.0);
    }
    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let fts5_search_p50_ms = latencies_ms[latencies_ms.len() / 2];
    let fts5_search_p95_ms = latencies_ms[(latencies_ms.len() * 95) / 100];

    let peak_rss_mb = read_peak_rss_mb();

    drop(store);
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let notes_per_sec = if cold_index_ms > 0.0 {
        (note_count as f64) / (cold_index_ms / 1000.0)
    } else {
        0.0
    };

    Ok(BenchVaultReport {
        note_count,
        total_bytes: gen_summary.total_bytes,
        generate_ms,
        cold_index_ms,
        notes_per_sec,
        fts5_cold_build_ms,
        incremental_10_update_ms,
        fts5_search_p50_ms,
        fts5_search_p95_ms,
        dataview_table_ms,
        dataview_task_ms,
        dataview_group_by_ms,
        base_view_ms,
        pagerank_analytics_ms,
        peak_rss_mb,
        resolved_links,
        unresolved_links,
        tags,
        total_tasks,
    })
}

fn resolve_optional_passphrase(
    direct: Option<String>,
    env_var: Option<String>,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    if direct.is_none() && env_var.is_none() {
        return Ok(None);
    }
    resolve_passphrase(direct, env_var).map(Some)
}

fn resolve_passphrase(
    direct: Option<String>,
    env_var: Option<String>,
) -> Result<String, Box<dyn std::error::Error>> {
    if let Some(p) = direct {
        if p.is_empty() {
            return Err("passphrase cannot be empty".into());
        }
        return Ok(p);
    }
    if let Some(var) = env_var {
        let val =
            std::env::var(&var).map_err(|_| format!("environment variable '{var}' is not set"))?;
        if val.is_empty() {
            return Err(format!("environment variable '{var}' is empty").into());
        }
        return Ok(val);
    }
    Err("missing passphrase: provide --passphrase <PASS> or --passphrase-env <ENV_VAR>".into())
}

fn read_peak_rss_mb() -> f64 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                if let Some(kb_str) = rest.split_whitespace().next() {
                    if let Ok(kb) = kb_str.parse::<f64>() {
                        return kb / 1024.0;
                    }
                }
            }
        }
    }
    0.0
}
