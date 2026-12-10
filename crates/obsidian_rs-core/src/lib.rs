#![forbid(unsafe_code)]

pub mod analytics;
pub mod audit;
pub mod backup;
pub mod bases;
pub mod book;
pub mod canvas;
pub mod clip;
pub mod crdt;
pub mod dataview;
pub mod diagrams;
pub mod discovery;
pub mod doctor;
pub mod error;
pub mod federation;
pub mod fix_links;
pub mod flashcards;
pub mod fs;
pub mod fsrs;
pub mod git_merge;
pub mod graph;
pub mod interop;
pub mod lint;
pub mod lsp;
pub mod merge;
pub mod migrate;
pub mod parser;
pub mod publish;
pub mod refactor;
pub mod rename;
pub mod render;
pub mod search;
pub mod semantic;
pub mod serve;
pub mod server;
pub mod snapshot;
pub mod stats;
pub mod store;
pub mod sync_pack;
pub mod templates;
pub mod uri;
pub mod watch;
pub mod yaml;

pub use analytics::{
    compute_graph_analytics, compute_pagerank_scores, find_shortest_path, BridgeEdge,
    GraphAnalyticsConfig, GraphAnalyticsReport, HubNode, PageRankEntry, ShortestPathResult,
    TagFrequency, TopicCluster, UnresolvedLinkReport,
};
pub use audit::{
    audit_directory, audit_index, audit_vault, shannon_entropy_bits, AuditConfig, AuditFinding,
    AuditLevel, AuditRelatedLocation, AuditReport, SarifArtifactLocation, SarifDriver,
    SarifInvocation, SarifLocation, SarifLog, SarifMessage, SarifPhysicalLocation, SarifRegion,
    SarifRelatedLocation, SarifResult, SarifRule, SarifRuleConfiguration, SarifRuleProperties,
    SarifRun, SarifTool, RULE_AMBIGUOUS_WIKILINK, RULE_BROKEN_WIKILINK, RULE_DUPLICATE_BLOCK_ID,
    RULE_FRONTMATTER_SCHEMA, RULE_ORPHAN_ATTACHMENT, RULE_SECRET_EXPOSURE, SARIF_SCHEMA_URI,
    SARIF_VERSION,
};
pub use backup::{
    create_backup, create_backup_from_memory, diff_backup_snapshots, list_backup_snapshots,
    restore_backup, restore_backup_to_memory, verify_backup, BackupChunkRef, BackupCreateReport,
    BackupDiffEntry, BackupDiffModified, BackupDiffReport, BackupFileEntry, BackupOptions,
    BackupRepoMetadata, BackupRestoreOptions, BackupRestoreReport, BackupSnapshotManifest,
    BackupSnapshotSummary, BackupVerifyReport, BACKUP_FORMAT_ID, BACKUP_FORMAT_VERSION,
    DEFAULT_BACKUP_CHUNK_SIZE,
};
pub use bases::{
    evaluate_base_view, evaluate_base_yaml, is_base_path, parse_base, render_base_view_to_html,
    BaseDocument, BaseFilter, BaseGroup, BaseGroupBySpec, BasePropertyMeta, BaseRow, BaseSortSpec,
    BaseViewResult, BaseViewSpec, BaseViewType,
};
pub use book::{
    export_book_from_index, export_book_in_memory, export_book_to_file, BookExportConfig,
    BookExportReport, BookHeadingEntry, BookTocEntry,
};
pub use canvas::{
    auto_layout_canvas, auto_layout_canvas_in_vault, canvas_group_contains_node,
    canvas_overlapping_pairs, detect_dangling_canvas_refs, extract_canvas_file_refs,
    inspect_canvas_graph_sync, is_canvas_path, parse_canvas, render_canvas_to_svg,
    sync_all_canvases_graph, validate_canvas, CanvasBackgroundStyle, CanvasDanglingRef,
    CanvasDocument, CanvasEdge, CanvasEnd, CanvasFileRef, CanvasGraphSyncReport,
    CanvasLayoutAlgorithm, CanvasLayoutConfig, CanvasLayoutDirection, CanvasLayoutResult,
    CanvasNode, CanvasNodeKind, CanvasSide, CanvasSummary,
};
pub use clip::{
    clip_html_file, clip_html_to_ofm, decode_html_entities, ClipFrontmatter, ClipOptions,
    ClipResult,
};
pub use crdt::{
    crdt_merge_files, crdt_merge_notes, CrdtClock, CrdtMergeReport, CrdtNoteDoc, LwwRegister,
    LwwSetEntry, RgaNode,
};
pub use dataview::{
    eval_dataview_query, execute_dataview, parse_dataview_query, DataviewListItem, DataviewQuery,
    DataviewResult, QueryClause,
};
pub use diagrams::{
    compress_excalidraw_lz_base64, extract_excalidraw_json_block, extract_excalidraw_plain_text,
    is_excalidraw_note, is_excalidraw_path, parse_excalidraw_from_markdown, parse_excalidraw_json,
    parse_mermaid, render_excalidraw_markdown_to_svg, render_excalidraw_to_svg,
    render_mermaid_diagram_to_svg, render_mermaid_to_svg, sanitize_svg_color, ExcalidrawDocument,
    ExcalidrawElement, ExcalidrawElementKind, FlowDirection, FlowEdge, FlowEdgeStyle, FlowNode,
    FlowNodeShape, FlowSubgraph, MermaidDiagram, MermaidFlowchart, MermaidSequence, SeqArrowStyle,
    SeqItem, SeqNotePosition, SeqParticipant, SeqParticipantKind,
};
pub use discovery::{
    find_related_notes, fuzzy_subsequence_score, hybrid_search, hybrid_search_with_store,
    quick_switch, resolve_note_path, HybridSearchConfig, HybridSearchHit, QuickSwitchHit,
    RelatedNoteHit, RelatedNotesConfig, RelatedNotesReport,
};
pub use doctor::{
    doctor_directory, doctor_index, doctor_vault, BrokenLinkIssue, DoctorReport,
    DuplicateAliasIssue, InvalidYamlIssue, UnclosedBlockIssue,
};
pub use error::VaultError;
pub use federation::{
    FederatedSearchConfig, FederatedSearchHit, FederatedSearchMode, FederatedSearchReport,
    FederatedVaults,
};
pub use fix_links::{
    apply_fix_links_in_memory, count_ambiguous_links_in_index, fix_links_in_vault,
    plan_fix_links_in_memory, AliasCollisionGroup, AmbiguousLinkFix, DisambiguationReason,
    FixLinksPlan, FixLinksReport, LinkAmbiguityKind, StemCollisionGroup,
};
pub use flashcards::{
    compute_flashcard_id, extract_vault_flashcards, parse_flashcards_from_markdown,
    parse_flashcards_from_note, Flashcard, FlashcardDeckStats, FlashcardDirection, FlashcardKind,
    FlashcardRecord, FlashcardSyncStats, Sm2State,
};
pub use fs::{
    generate_synthetic_vault, generate_synthetic_vault_in_memory, index_directory,
    render_synthetic_note, SyntheticVaultSummary,
};
pub use fsrs::{
    compute_fsrs_deck_stats, extract_fsrs_flashcards, fsrs_initial_difficulty,
    fsrs_initial_stability, fsrs_next_difficulty, fsrs_next_forget_stability, fsrs_next_interval,
    fsrs_next_recall_stability, fsrs_retrievability, parse_fsrs_flashcards_from_markdown,
    parse_fsrs_flashcards_from_note, FsrsCardRecord, FsrsDeckStats, FsrsForecastDay,
    FsrsParameters, FsrsPhase, FsrsRating, FsrsRatingOptions, FsrsReviewLogEntry, FsrsState,
    FSRS_4_5_DECAY, FSRS_4_5_DEFAULT_WEIGHTS, FSRS_4_5_FACTOR, FSRS_DEFAULT_MAX_INTERVAL,
    FSRS_DEFAULT_RETENTION, FSRS_MAX_DIFFICULTY, FSRS_MAX_STABILITY, FSRS_MIN_DIFFICULTY,
    FSRS_MIN_STABILITY,
};
pub use git_merge::{
    git_merge_driver_config_snippet, run_git_merge_driver_files, run_git_merge_driver_in_memory,
    GitMergeDriverOptions, GitMergeDriverReport, GitMergeStrategy,
};
pub use graph::{DeadLink, LinkResolver, VaultGraph};
pub use interop::{
    export_hugo_in_memory, export_hugo_vault, export_json_graph, import_roam_json_in_memory,
    import_roam_json_to_vault, parse_roam_daily_title, HugoExportConfig, HugoExportReport,
    JsonGraphEdge, JsonGraphExport, JsonGraphNode, JsonGraphStats, RoamImportOptions,
    RoamImportReport,
};
pub use lint::{
    lint_directory, lint_index, lint_vault, parse_lint_schema, parse_lint_schema_json,
    parse_lint_schema_yaml, LintReport, LintSeverity, LintViolation, PropertySchema, PropertyType,
    SchemaRule, SimpleRegex, VaultLintSchema, DEFAULT_SCHEMA_FILENAMES,
};
pub use lsp::{
    apply_text_change, byte_offset_to_position, byte_offset_to_utf16_col, decode_lsp_frames,
    encode_lsp_frame, position_to_byte_offset, read_lsp_frame, scan_document_links,
    uri_to_vault_path, utf16_col_to_byte_offset, vault_path_to_uri, write_lsp_frame,
    LspCompletionItem, LspConfig, LspDiagnostic, LspHover, LspLocation, LspMarkupContent,
    LspPosition, LspRange, LspServer, LspTextEdit, ScannedLink, COMPLETION_KIND_FILE,
    COMPLETION_KIND_KEYWORD, COMPLETION_KIND_PROPERTY, COMPLETION_KIND_REFERENCE,
    COMPLETION_KIND_STRUCT, DEFAULT_MAX_LSP_MESSAGE_BYTES, DIAGNOSTIC_SEVERITY_ERROR,
    DIAGNOSTIC_SEVERITY_HINT, DIAGNOSTIC_SEVERITY_INFORMATION, DIAGNOSTIC_SEVERITY_WARNING,
};
pub use merge::{
    merge_markdown_files, merge_markdown_three_way, MergeConflict, MergeConflictKind, MergeOptions,
    MergeResult,
};
pub use migrate::{
    create_unvalidated_zip_for_test, create_zip_bytes, import_logseq_dir_to_vault,
    import_logseq_in_memory, import_notion_zip_bytes, import_notion_zip_to_vault,
    parse_rfc4180_csv, strip_notion_uuids_from_path, LogseqImportOptions, LogseqImportReport,
    NotionImportOptions, NotionImportReport,
};
pub use parser::{
    diagnose_footnotes, heading_slug, normalize_vault_path, parse_note, strip_obsidian_comments,
    BlockId, Callout, Embed, FoldState, FootnoteDef, FootnoteDiagnostics, Heading, Link, LinkKind,
    MarkdownTable, MathExpr, MermaidBlock, Note, TableAlign, TableSortType, Task, TaskStatus,
};
pub use publish::{
    format_rfc2822_date, publish_vault, publish_vault_in_memory, render_local_graph_svg,
    should_publish_note, should_publish_note_filtered, PublishConfig, PublishReport,
};
pub use refactor::{
    apply_refactor_prop_in_memory, apply_refactor_tag_in_memory, build_unified_diff,
    plan_refactor_prop_in_memory, plan_refactor_tag_in_memory, refactor_prop_in_vault,
    refactor_tag_in_vault, RefactorChange, RefactorKind, RefactorPlan, RefactorReport,
};
pub use rename::{
    apply_rename_in_memory, plan_rename_in_memory, rename_note_in_vault, LinkRewrite, RenamePlan,
    RenameReport,
};
pub use render::{
    escape_html, is_safe_url, render_dataview_to_html, render_dataview_to_html_with_opts,
    render_note_to_html, sanitize_html, RenderOptions,
};
pub use search::{execute_search, parse_search_query, SearchExpr, SearchHit};
pub use semantic::{
    apply_link_suggestions_in_memory, find_similar_notes, hybrid_semantic_search,
    hybrid_semantic_search_with_store, suggest_links, suggest_links_in_vault, LinkSuggestion,
    LinkSuggestionKind, NoteVector, SemanticConfig, SemanticIndex, SemanticSearchConfig,
    SemanticSearchHit, SharedConcept, SimilarNoteHit, SimilarNotesConfig, SimilarNotesReport,
    SuggestLinksApplyPlan, SuggestLinksApplyReport, SuggestLinksConfig, SuggestLinksReport,
};
pub use serve::{start_vault_api, start_vault_api_in_memory, VaultApiConfig, VaultApiHandle};
pub use server::{start_server, ServerConfig, ServerHandle};
pub use snapshot::{
    create_encrypted_snapshot, create_encrypted_snapshot_bytes, decrypt_snapshot_bytes,
    encrypt_raw_archive_payload, pack_unvalidated_archive_for_test, restore_encrypted_snapshot,
    verify_encrypted_snapshot, SnapshotCreateOptions, SnapshotCreateReport, SnapshotRestoreOptions,
    SnapshotRestoreReport, DEFAULT_KDF_ITERATIONS, DEFAULT_MAX_COMPRESSION_RATIO,
    DEFAULT_MAX_FILES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_TOTAL_BYTES,
};
pub use stats::{
    compute_vault_stats, compute_vault_stats_from_directory, FlashcardRetentionMetrics,
    FrontmatterMetrics, GraphTopologyMetrics, LinkMetrics, NoteWordCount, TagMetrics, TaskMetrics,
    VaultStatsReport, WordCountDistribution,
};
pub use store::{
    sanitize_fts_query, sha256_hex, FtsSearchHit, RefreshStats, StoredFieldRow, StoredNoteRow,
    StoredTaskRow, VaultStore, DEFAULT_INDEX_DB_NAME,
};
pub use sync_pack::{
    apply_sync_pack, apply_sync_pack_in_memory, build_merkle_manifest,
    build_merkle_manifest_from_memory, create_sync_pack, create_sync_pack_against_manifest,
    create_sync_pack_against_manifest_in_memory, create_sync_pack_from_memory,
    decode_and_verify_sync_pack, DecodedSyncPack, MerkleFileEntry, SyncActionKind, SyncApplyAction,
    SyncApplyOptions, SyncApplyReport, SyncDeltaKind, SyncPackEntryMeta, SyncPackManifest,
    SyncPackOptions, SyncPackReport, SyncTombstone, VaultMerkleManifest, MERKLE_MANIFEST_FORMAT,
    SYNC_PACK_FORMAT, SYNC_PACK_MAGIC, SYNC_PACK_VERSION,
};
pub use templates::{
    add_days_iso_date, atomic_write_file, create_note_from_template, create_or_open_daily_note,
    current_utc_iso_date, days_between_iso_dates, ensure_markdown_ext, expand_template,
    expand_template_with_metadata, merge_frontmatter_properties, parse_hm_time, parse_iso_date,
    resolve_confined_vault_path, validate_safe_vault_rel_path, DailyNoteConfig, DailyNoteResult,
    NewNoteConfig, NewNoteResult, TemplateContext, TemplateRenderResult, DEFAULT_DAILY_TEMPLATE,
};
pub use uri::{
    dispatch_obsidian_uri, dispatch_obsidian_uri_multi_vault, parse_obsidian_uri,
    validate_safe_vault_name, ObsidianUriAction, UriDispatchOptions, UriDispatchResult,
};
pub use watch::{
    classify_refresh_events, is_watched_vault_file, start_vault_watch, DebouncedPathWatcher,
    VaultWatchDaemon, WatchBatch, WatchConfig, WatchEventKind, WatchFileEvent,
};
pub use yaml::{
    format_yaml_scalar_str, parse_frontmatter, parse_yaml_document, serialize_yaml_document,
    serialize_yaml_entry, split_frontmatter_and_body, YamlValue,
};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Complete deterministic index of an Obsidian vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultIndex {
    pub note_count: usize,
    pub resolved_links: usize,
    pub unresolved_links: Vec<String>,
    pub resolved_embeds: usize,
    pub unresolved_embeds: Vec<String>,
    pub tags: Vec<String>,
    pub open_tasks: usize,
    pub done_tasks: usize,
    pub in_progress_tasks: usize,
    pub cancelled_tasks: usize,
    pub total_tasks: usize,
    pub notes: BTreeMap<String, Note>,
    #[serde(default)]
    pub canvases: BTreeMap<String, CanvasDocument>,
    #[serde(default)]
    pub bases: BTreeMap<String, BaseDocument>,
    pub graph: VaultGraph,
}

impl VaultIndex {
    /// Run an Obsidian search query (`tag:`, `path:`, `file:`, `line:(...)`, `"phrase"`, `-exclude`).
    pub fn search(&self, query: &str) -> Result<Vec<SearchHit>, VaultError> {
        execute_search(&self.notes, query)
    }

    /// Run a Dataview query (`TABLE`, `LIST`, or `TASK`, including `GROUP BY` and `FLATTEN`).
    pub fn query_dataview(&self, query: &str) -> Result<DataviewResult, VaultError> {
        execute_dataview(&self.notes, &self.graph, query)
    }

    /// Evaluate a `.base` database view indexed in this vault.
    pub fn evaluate_base(
        &self,
        base_path: &str,
        view_name: Option<&str>,
    ) -> Result<BaseViewResult, VaultError> {
        let norm = normalize_vault_path(base_path);
        let doc = self
            .bases
            .get(&norm)
            .or_else(|| {
                let with_ext = format!("{norm}.base");
                self.bases.get(&with_ext)
            })
            .ok_or_else(|| VaultError::BaseEval(format!("base file not found: {norm}")))?;
        evaluate_base_view(doc, view_name, &self.notes, &self.graph)
    }

    /// Parse and evaluate an ad-hoc `.base` YAML specification against this vault.
    pub fn evaluate_base_yaml(
        &self,
        base_path: &str,
        yaml: &str,
        view_name: Option<&str>,
    ) -> Result<BaseViewResult, VaultError> {
        evaluate_base_yaml(base_path, yaml, view_name, &self.notes, &self.graph)
    }

    /// Compute Knowledge Graph analytics (PageRank, topic clusters, hubs, bridges, orphans, unresolved links).
    pub fn graph_analytics(&self, config: &GraphAnalyticsConfig) -> GraphAnalyticsReport {
        compute_graph_analytics(self, config)
    }

    /// Find the deterministic shortest path between two notes in the knowledge graph.
    pub fn shortest_path(&self, from: &str, to: &str, undirected: bool) -> ShortestPathResult {
        find_shortest_path(self, from, to, undirected)
    }

    /// Render a note in this vault to HTML (including live Dataview blocks and wikilinks).
    pub fn render_note_html(&self, path: &str, opts: &RenderOptions) -> Option<String> {
        let norm = normalize_vault_path(path);
        let note = self.notes.get(&norm)?;
        Some(render_note_to_html(note, Some(self), opts))
    }

    /// Export the resolved link graph as Graphviz DOT.
    pub fn to_dot(&self) -> String {
        self.graph.to_dot()
    }

    /// Run hybrid BM25 + TF-IDF cosine + fuzzy subsequence Reciprocal Rank Fusion search.
    pub fn hybrid_search(&self, query: &str, config: &HybridSearchConfig) -> Vec<HybridSearchHit> {
        discovery::hybrid_search(self, query, config)
    }

    /// Run the sub-5ms fuzzy Quick Switcher across note names, YAML aliases, paths, and headings.
    pub fn quick_switch(&self, query: &str, limit: usize) -> Vec<QuickSwitchHit> {
        discovery::quick_switch(self, query, limit)
    }

    /// Rank related notes combining shared links, 2-hop Jaccard graph similarity, shared tags, and TF-IDF overlap.
    pub fn related_notes(
        &self,
        target: &str,
        config: &RelatedNotesConfig,
    ) -> Result<RelatedNotesReport, VaultError> {
        discovery::find_related_notes(self, target, config)
    }

    /// Extract all inline & multiline flashcards across the vault.
    pub fn flashcards(&self) -> Vec<Flashcard> {
        flashcards::extract_vault_flashcards(self)
    }

    /// Extract all `#flashcards`-scoped FSRS-4.5 flashcards across the vault with source file/line metadata.
    pub fn fsrs_flashcards(&self) -> Vec<Flashcard> {
        fsrs::extract_fsrs_flashcards(self)
    }
}

/// Index an in-memory map of `vault-relative path -> file content`.
/// Automatically parses in parallel on multi-core machines for large vaults while guaranteeing
/// 100% deterministic output.
pub fn index_vault(files: &BTreeMap<String, String>) -> VaultIndex {
    let mut md_pairs: Vec<(&String, &String)> = Vec::new();
    let mut canvases: BTreeMap<String, CanvasDocument> = BTreeMap::new();
    let mut bases: BTreeMap<String, BaseDocument> = BTreeMap::new();
    let mut attachments: BTreeSet<String> = BTreeSet::new();

    for (path, content) in files {
        let norm = normalize_vault_path(path);
        if is_canvas_path(&norm) {
            attachments.insert(norm.clone());
            if let Ok(doc) = parse_canvas(&norm, content) {
                canvases.insert(doc.path.clone(), doc);
            }
        } else if is_base_path(&norm) {
            attachments.insert(norm.clone());
            if let Ok(doc) = parse_base(&norm, content) {
                bases.insert(doc.path.clone(), doc);
            }
        } else if is_attachment_path(&norm) {
            attachments.insert(norm);
        } else {
            md_pairs.push((path, content));
        }
    }

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);

    let parsed: Vec<Note> = if md_pairs.len() < 128 || worker_count <= 1 {
        md_pairs.iter().map(|(p, c)| parse_note(p, c)).collect()
    } else {
        let chunk_size = md_pairs.len().div_ceil(worker_count);
        let mut all = Vec::with_capacity(md_pairs.len());
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in md_pairs.chunks(chunk_size) {
                handles.push(scope.spawn(move || -> Vec<Note> {
                    chunk.iter().map(|(p, c)| parse_note(p, c)).collect()
                }));
            }
            for handle in handles {
                if let Ok(part) = handle.join() {
                    all.extend(part);
                }
            }
        });
        all
    };

    build_vault_index_from_vec(parsed, canvases, bases, &attachments)
}

pub(crate) fn build_vault_index_from_vec(
    mut parsed_notes: Vec<Note>,
    mut canvases: BTreeMap<String, CanvasDocument>,
    bases: BTreeMap<String, BaseDocument>,
    attachments: &BTreeSet<String>,
) -> VaultIndex {
    parsed_notes.sort_by(|a, b| a.path.cmp(&b.path));
    // Deduplicate identical normalized paths keeping the last deterministically
    let mut deduped: Vec<Note> = Vec::with_capacity(parsed_notes.len());
    for note in parsed_notes {
        if deduped.last().is_some_and(|prev| prev.path == note.path) {
            if let Some(last) = deduped.last_mut() {
                *last = note;
            }
        } else {
            deduped.push(note);
        }
    }

    let (graph, resolved_links, unresolved_set, resolved_embeds, unresolved_embed_set) =
        graph::build_graph_from_sorted_notes(&mut deduped, &mut canvases, attachments);

    let mut all_tags: BTreeSet<String> = BTreeSet::new();
    let mut open_tasks = 0usize;
    let mut done_tasks = 0usize;
    let mut in_progress_tasks = 0usize;
    let mut cancelled_tasks = 0usize;
    let mut total_tasks = 0usize;

    for note in &deduped {
        for tag in &note.tags {
            all_tags.insert(tag.clone());
        }
        for task in &note.tasks {
            total_tasks += 1;
            match task.status {
                TaskStatus::Open => open_tasks += 1,
                TaskStatus::Done => done_tasks += 1,
                TaskStatus::InProgress => in_progress_tasks += 1,
                TaskStatus::Cancelled => cancelled_tasks += 1,
                TaskStatus::Other(_) => {}
            }
        }
    }
    let notes: BTreeMap<String, Note> = deduped
        .into_iter()
        .map(|note| (note.path.clone(), note))
        .collect();

    VaultIndex {
        note_count: notes.len(),
        resolved_links,
        unresolved_links: unresolved_set.into_iter().collect(),
        resolved_embeds,
        unresolved_embeds: unresolved_embed_set.into_iter().collect(),
        tags: all_tags.into_iter().collect(),
        open_tasks,
        done_tasks,
        in_progress_tasks,
        cancelled_tasks,
        total_tasks,
        notes,
        canvases,
        bases,
        graph,
    }
}

fn is_attachment_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    if lower.ends_with(".md") {
        return false;
    }
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if let Some((_, ext)) = file_name.rsplit_once('.') {
        matches!(
            ext,
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "svg"
                | "webp"
                | "bmp"
                | "pdf"
                | "mp3"
                | "wav"
                | "ogg"
                | "mp4"
                | "webm"
                | "canvas"
                | "base"
                | "csv"
                | "json"
                | "yaml"
                | "yml"
                | "bin"
                | "zip"
                | "tar"
                | "gz"
        )
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn vault_from(entries: &[(&str, &str)]) -> VaultIndex {
        let mut map = BTreeMap::new();
        for (k, v) in entries {
            map.insert((*k).to_string(), (*v).to_string());
        }
        index_vault(&map)
    }

    #[test]
    fn resolves_aliases_and_ignores_code_tags() {
        let idx = vault_from(&[(
            "A.md",
            "---\naliases: [Alpha]\n---\nLink [[Alpha]] `#fake` #real/tag\n",
        )]);
        assert_eq!(idx.resolved_links, 1);
        assert_eq!(idx.tags, vec!["real/tag"]);
    }

    #[test]
    fn parses_yaml_scalars_lists_and_nested_maps() {
        let note = parse_note(
            "Meta.md",
            concat!(
                "---\n",
                "title: \"Hello: World\"\n",
                "count: 42\n",
                "ratio: 3.5\n",
                "published: true\n",
                "created: 2026-12-09\n",
                "empty_val: null\n",
                "tags:\n",
                "  - #project/rust\n",
                "  - engine\n",
                "aliases:\n",
                "  - Core Spec\n",
                "  - Spec\n",
                "cssclasses: [wide, dark-mode]\n",
                "meta:\n",
                "  owner: Alice\n",
                "  tier: 2\n",
                "---\n",
                "Body text\n",
            ),
        );
        assert_eq!(
            note.get_property("title"),
            Some(&YamlValue::String("Hello: World".into()))
        );
        assert_eq!(note.get_property("count"), Some(&YamlValue::Int(42)));
        assert_eq!(note.get_property("ratio"), Some(&YamlValue::Float(3.5)));
        assert_eq!(note.get_property("published"), Some(&YamlValue::Bool(true)));
        assert_eq!(
            note.get_property("created"),
            Some(&YamlValue::String("2026-12-09".into()))
        );
        assert_eq!(note.get_property("empty_val"), Some(&YamlValue::Null));
        assert_eq!(
            note.get_property("meta.owner"),
            Some(&YamlValue::String("Alice".into()))
        );
        assert_eq!(note.get_property("meta.tier"), Some(&YamlValue::Int(2)));
        assert_eq!(note.frontmatter_tags, vec!["project/rust", "engine"]);
        assert_eq!(note.aliases, vec!["Core Spec", "Spec"]);
        assert_eq!(note.cssclasses, vec!["wide", "dark-mode"]);
    }

    #[test]
    fn parses_yaml_bom_and_crlf() {
        let note = parse_note(
            "Win.md",
            "\u{feff}---\r\ntags: [win, crlf]\r\nstatus: active\r\n---\r\n# Title\r\n",
        );
        assert_eq!(note.frontmatter_tags, vec!["win", "crlf"]);
        assert_eq!(
            note.get_property("status"),
            Some(&YamlValue::String("active".into()))
        );
        assert_eq!(note.headings.len(), 1);
    }

    #[test]
    fn parses_all_wikilink_variants() {
        let note = parse_note(
            "Links.md",
            "[[Note]] [[Folder/Note]] [[Note|Alias]] [[Note#Heading]] \
             [[Note#Heading|Alias]] [[Note#^block-id]] [[#Local]] [[Note\\|TableAlias]]\n",
        );
        assert_eq!(note.links.len(), 8);
        assert_eq!(note.links[0].target, "Note");
        assert_eq!(note.links[1].target, "Folder/Note");
        assert_eq!(note.links[2].alias.as_deref(), Some("Alias"));
        assert_eq!(note.links[3].heading.as_deref(), Some("Heading"));
        assert_eq!(note.links[4].heading.as_deref(), Some("Heading"));
        assert_eq!(note.links[4].alias.as_deref(), Some("Alias"));
        assert_eq!(note.links[5].block_id.as_deref(), Some("block-id"));
        assert_eq!(note.links[6].target, "");
        assert_eq!(note.links[6].heading.as_deref(), Some("Local"));
        assert_eq!(note.links[7].alias.as_deref(), Some("TableAlias"));
    }

    #[test]
    fn parses_markdown_links_and_ignores_external_urls() {
        let note = parse_note(
            "Docs/Index.md",
            "See [Guide](Guide.md), [Space](My%20Note.md#Intro), [Angle](<Sub/File Name.md>), \
             and [Web](https://example.com/#frag) and [Mail](mailto:a@b.com).\n",
        );
        assert_eq!(note.links.len(), 3);
        assert_eq!(note.links[0].target, "Guide.md");
        assert_eq!(note.links[0].kind, LinkKind::Markdown);
        assert_eq!(note.links[1].target, "My Note.md");
        assert_eq!(note.links[1].heading.as_deref(), Some("Intro"));
        assert_eq!(note.links[2].target, "Sub/File Name.md");
    }

    #[test]
    fn parses_embeds_distinct_from_links() {
        let idx = vault_from(&[
            (
                "Home.md",
                "![[Child]] ![[Assets/Pic.png|300]] ![[Child#Sec]] ![[Child#^b1]] [[Child]]\n",
            ),
            ("Child.md", "# Sec\nParagraph ^b1\n"),
            ("Assets/Pic.png", ""),
        ]);
        let home = idx.notes.get("Home.md");
        assert!(home.is_some());
        if let Some(h) = home {
            assert_eq!(h.links.len(), 1);
            assert_eq!(h.embeds.len(), 4);
            assert_eq!(h.embeds[1].alias.as_deref(), Some("300"));
            assert_eq!(h.embeds[1].resolved_path.as_deref(), Some("Assets/Pic.png"));
            assert_eq!(h.embeds[2].heading.as_deref(), Some("Sec"));
            assert_eq!(h.embeds[3].block_id.as_deref(), Some("b1"));
        }
        assert_eq!(idx.resolved_links, 1);
        assert_eq!(idx.resolved_embeds, 4);
        assert_eq!(idx.note_count, 2);
    }

    #[test]
    fn parses_callouts_and_fold_states() {
        let note = parse_note(
            "Callouts.md",
            "> [!note] Overview\n> Line one\n> Line two\n\n\
             > [!WARNING]- Danger Zone\n> Hidden details\n\n\
             > [!tip]+ Expanded Tip\n> Visible\n",
        );
        assert_eq!(note.callouts.len(), 3);
        assert_eq!(note.callouts[0].callout_type, "note");
        assert_eq!(note.callouts[0].title, "Overview");
        assert_eq!(note.callouts[0].foldable, None);
        assert_eq!(note.callouts[0].body, "Line one\nLine two");
        assert_eq!(note.callouts[1].callout_type, "warning");
        assert_eq!(note.callouts[1].foldable, Some(FoldState::Collapsed));
        assert_eq!(note.callouts[2].foldable, Some(FoldState::Expanded));
    }

    #[test]
    fn parses_footnotes_and_block_ids_and_headings() {
        let note = parse_note(
            "Doc.md",
            "# Main Title ^h1-id\n\
             ## Sub Section (2026) ##\n\
             Text with ref[^1] and[^named] ^para-1\n\
             \n\
             [^1]: First footnote\n  continued line\n\
             [^named]: Second footnote\n\
             ^standalone-id\n",
        );
        assert_eq!(note.headings.len(), 2);
        assert_eq!(note.headings[0].level, 1);
        assert_eq!(note.headings[0].text, "Main Title");
        assert_eq!(note.headings[0].slug, "main-title");
        assert_eq!(note.headings[1].level, 2);
        assert_eq!(note.headings[1].text, "Sub Section (2026)");
        assert_eq!(note.headings[1].slug, "sub-section-2026");

        assert_eq!(note.footnote_refs, vec!["1", "named"]);
        assert_eq!(note.footnote_defs.len(), 2);
        assert_eq!(note.footnote_defs[0].text, "First footnote continued line");

        let bids: Vec<&str> = note.block_ids.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(bids, vec!["h1-id", "para-1", "standalone-id"]);
    }

    #[test]
    fn ignores_tags_in_code_blocks_inline_code_urls_and_hex_colors() {
        let note = parse_note(
            "Tags.md",
            "Valid #rust #project/v2 #team_alpha #français\n\
             Ignored: `#inline` ``#multi`` https://example.com/page#anchor \
             http://x.y/#hash #ff00aa #fff #123456 #999\n\
             ```rust\n\
             // #in-backtick-fence [[FakeLink]]\n\
             ```\n\
             ~~~\n\
             #in-tilde-fence\n\
             ~~~\n\
             After #kept/nested\n",
        );
        let tags: Vec<&str> = note.tags.iter().map(String::as_str).collect();
        assert_eq!(
            tags,
            vec![
                "français",
                "kept/nested",
                "project/v2",
                "rust",
                "team_alpha"
            ]
        );
        assert!(note.links.is_empty());
    }

    #[test]
    fn parses_tasks_with_all_statuses_and_inline_fields() {
        let note = parse_note(
            "Tasks.md",
            "owner:: Alice\n\
             - [ ] Open item [due:: 2026-12-31] [priority:: 1] #sprint\n\
             - [x] Done item (effort:: 3)\n\
             - [/] In progress item\n\
             - [-] Cancelled item\n\
             - [>] Forwarded item\n",
        );
        assert_eq!(note.tasks.len(), 5);
        assert_eq!(note.tasks[0].status, TaskStatus::Open);
        assert!(!note.tasks[0].completed);
        assert_eq!(
            note.tasks[0].inline_fields.get("due"),
            Some(&YamlValue::String("2026-12-31".into()))
        );
        assert_eq!(
            note.tasks[0].inline_fields.get("priority"),
            Some(&YamlValue::Int(1))
        );
        assert_eq!(note.tasks[0].tags, vec!["sprint"]);
        assert_eq!(note.tasks[1].status, TaskStatus::Done);
        assert!(note.tasks[1].completed);
        assert_eq!(note.tasks[2].status, TaskStatus::InProgress);
        assert_eq!(note.tasks[3].status, TaskStatus::Cancelled);
        assert_eq!(note.tasks[4].status, TaskStatus::Other('>'));
        assert_eq!(
            note.get_property("owner"),
            Some(&YamlValue::String("Alice".into()))
        );
    }

    #[test]
    fn resolves_shortest_path_and_relative_links() {
        let idx = vault_from(&[
            ("Note.md", "Root note"),
            ("Sub/Note.md", "Sub note"),
            ("Projects/Deep/Target.md", "Deep target"),
            ("Projects/Target.md", "Mid target"),
            (
                "Index.md",
                "[[Note]] [[Sub/Note]] [[Target]] [[Deep/Target]] [[projects/deep/target]]\n",
            ),
            ("Sub/Sibling.md", "[[./Note]] [[../Projects/Target]]\n"),
        ]);

        let index_note = &idx.notes["Index.md"];
        let resolved: Vec<Option<&str>> = index_note
            .links
            .iter()
            .map(|l| l.resolved_path.as_deref())
            .collect();
        assert_eq!(
            resolved,
            vec![
                Some("Note.md"),
                Some("Sub/Note.md"),
                Some("Projects/Target.md"),
                Some("Projects/Deep/Target.md"),
                Some("Projects/Deep/Target.md"),
            ]
        );

        let sib = &idx.notes["Sub/Sibling.md"];
        let sib_res: Vec<Option<&str>> = sib
            .links
            .iter()
            .map(|l| l.resolved_path.as_deref())
            .collect();
        assert_eq!(
            sib_res,
            vec![Some("Sub/Note.md"), Some("Projects/Target.md")]
        );
    }

    #[test]
    fn builds_backlinks_orphans_dead_links_and_cycles() {
        let idx = vault_from(&[
            ("A.md", "[[B]] [[Ghost]]"),
            ("B.md", "[[C]]"),
            ("C.md", "[[A]]"),
            ("Lonely.md", "No links here"),
        ]);

        assert!(idx.graph.backlinks["A.md"].contains("C.md"));
        assert!(idx.graph.backlinks["B.md"].contains("A.md"));
        assert!(idx.graph.backlinks["C.md"].contains("B.md"));
        assert_eq!(idx.graph.orphans, vec!["Lonely.md"]);
        assert_eq!(idx.graph.dead_links.len(), 1);
        assert_eq!(idx.graph.dead_links[0].source, "A.md");
        assert_eq!(idx.graph.dead_links[0].target, "Ghost");
        assert_eq!(
            idx.graph.cycles,
            vec![vec![
                "A.md".to_string(),
                "B.md".to_string(),
                "C.md".to_string(),
                "A.md".to_string()
            ]]
        );
        let dot = idx.to_dot();
        assert!(dot.contains("\"A.md\" -> \"B.md\";"));
    }

    #[test]
    fn detects_self_loop_and_disjoint_cycles() {
        let idx = vault_from(&[
            ("Self.md", "[[Self]]"),
            ("X.md", "[[Y]]"),
            ("Y.md", "[[X]]"),
        ]);
        assert_eq!(
            idx.graph.cycles,
            vec![
                vec!["Self.md".to_string(), "Self.md".to_string()],
                vec!["X.md".to_string(), "Y.md".to_string(), "X.md".to_string()],
            ]
        );
        assert_eq!(idx.graph.orphans, vec!["Self.md"]);
    }

    #[test]
    fn search_tag_path_file_line_phrase_and_exclude() {
        let idx = vault_from(&[
            (
                "Projects/Alpha.md",
                "---\ntags: [rust/core]\n---\nBuilding a fast async runtime in Rust.\nExact target phrase here.\n",
            ),
            (
                "Projects/Beta.md",
                "---\ntags: [rust/cli, archived]\n---\nasync\nruntime on another line\nExact target phrase here.\n",
            ),
            (
                "Areas/Gamma.md",
                "---\ntags: [rust/core]\n---\nBuilding a fast async runtime in Rust.\n",
            ),
        ]);

        let hits = idx
            .search(r#"tag:#rust path:"Projects/" file:Alpha line:(async runtime) "exact target phrase" -archived"#)
            .unwrap_or_default();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "Projects/Alpha.md");

        let or_hits = idx.search("file:Alpha OR file:Gamma").unwrap_or_default();
        assert_eq!(or_hits.len(), 2);

        let not_archived = idx.search("tag:#rust -tag:#archived").unwrap_or_default();
        assert_eq!(not_archived.len(), 2);
    }

    #[test]
    fn dataview_table_from_where_sort_limit() {
        let idx = vault_from(&[
            (
                "Projects/Alpha.md",
                "---\nstatus: active\npriority: 2\ntags: [work]\n---\n",
            ),
            (
                "Projects/Beta.md",
                "---\nstatus: active\npriority: 1\n---\n",
            ),
            (
                "Projects/Gamma.md",
                "---\nstatus: archived\npriority: 1\n---\n",
            ),
            (
                "Areas/Delta.md",
                "---\nstatus: active\npriority: 3\ntags: [work]\n---\n",
            ),
        ]);

        let res = idx
            .query_dataview(
                r#"TABLE status, priority FROM #work OR "Projects" WHERE status = "active" AND priority <= 2 SORT priority ASC LIMIT 50"#,
            )
            .ok();
        assert_eq!(
            res,
            Some(DataviewResult::Table {
                headers: vec!["File".into(), "status".into(), "priority".into()],
                rows: vec![
                    vec![
                        YamlValue::String("Projects/Beta.md".into()),
                        YamlValue::String("active".into()),
                        YamlValue::Int(1),
                    ],
                    vec![
                        YamlValue::String("Projects/Alpha.md".into()),
                        YamlValue::String("active".into()),
                        YamlValue::Int(2),
                    ],
                ],
            })
        );
    }

    #[test]
    fn dataview_table_without_id_and_alias_and_markdown() {
        let idx = vault_from(&[(
            "Projects/Alpha.md",
            "---\nstatus: active\npriority: 1\n---\n",
        )]);
        let res = idx
            .query_dataview(r#"TABLE WITHOUT ID file.name AS "Project", priority FROM "Projects""#)
            .ok();
        assert!(res.is_some());
        if let Some(r) = res {
            let md = r.render_markdown();
            assert!(md.contains("| Project | priority |"));
            assert!(md.contains("| Alpha | 1 |"));
        }
    }

    #[test]
    fn dataview_list_with_negation_and_sort_desc() {
        let idx = vault_from(&[
            ("Areas/A.md", "---\narchived: false\nscore: 10\n---\n"),
            ("Areas/B.md", "---\narchived: true\nscore: 99\n---\n"),
            ("Areas/C.md", "---\narchived: false\nscore: 25\n---\n"),
        ]);
        let res = idx
            .query_dataview(r#"LIST score FROM "Areas" WHERE !archived SORT score DESC"#)
            .ok();
        assert_eq!(
            res,
            Some(DataviewResult::List {
                items: vec![
                    DataviewListItem {
                        file: "Areas/C.md".into(),
                        value: Some(YamlValue::Int(25)),
                    },
                    DataviewListItem {
                        file: "Areas/A.md".into(),
                        value: Some(YamlValue::Int(10)),
                    },
                ],
            })
        );
    }

    #[test]
    fn dataview_task_query_filters_and_sorts_by_inline_due() {
        let idx = vault_from(&[(
            "Sprint.md",
            "---\ntags: [sprint]\n---\n\
             - [x] Finished [due:: 2026-10-01]\n\
             - [ ] Later [due:: 2026-12-31]\n\
             - [ ] Sooner [due:: 2026-11-15]\n",
        )]);
        let res = idx
            .query_dataview("TASK FROM #sprint WHERE !completed SORT due ASC")
            .ok();
        assert!(res.is_some());
        if let Some(DataviewResult::Task { tasks }) = res {
            assert_eq!(tasks.len(), 2);
            assert!(tasks[0].text.contains("Sooner"));
            assert!(tasks[1].text.contains("Later"));
        }
    }

    #[test]
    fn dataview_from_incoming_and_outgoing_links() {
        let idx = vault_from(&[
            ("Hub.md", "[[Leaf1]] [[Leaf2]]"),
            ("Leaf1.md", "Back to [[Hub]]"),
            ("Leaf2.md", "No backlink"),
            ("Other.md", "Links [[Hub]]"),
        ]);
        let incoming = idx.query_dataview("LIST FROM [[Hub]]").ok();
        if let Some(DataviewResult::List { items }) = incoming {
            let paths: Vec<&str> = items.iter().map(|i| i.file.as_str()).collect();
            assert_eq!(paths, vec!["Leaf1.md", "Other.md"]);
        } else {
            panic!("expected list result");
        }

        let outgoing = idx.query_dataview("LIST FROM outgoing([[Hub]])").ok();
        if let Some(DataviewResult::List { items }) = outgoing {
            let paths: Vec<&str> = items.iter().map(|i| i.file.as_str()).collect();
            assert_eq!(paths, vec!["Leaf1.md", "Leaf2.md"]);
        } else {
            panic!("expected list result");
        }
    }

    #[test]
    fn dataview_functions_contains_length_lower_default() {
        let idx = vault_from(&[
            ("A.md", "---\ntags: [rust, core]\nname: Alpha\n---\n"),
            ("B.md", "---\ntags: [python]\n---\n"),
        ]);
        let res = idx
            .query_dataview(
                r#"TABLE lower(default(name, "unnamed")) AS label, length(tags) AS n WHERE contains(tags, "rust")"#,
            )
            .ok();
        assert_eq!(
            res,
            Some(DataviewResult::Table {
                headers: vec!["File".into(), "label".into(), "n".into()],
                rows: vec![vec![
                    YamlValue::String("A.md".into()),
                    YamlValue::String("alpha".into()),
                    YamlValue::Int(2),
                ]],
            })
        );
    }

    #[test]
    fn dataview_rejects_invalid_queries_gracefully() {
        let idx = vault_from(&[("A.md", "hello")]);
        assert!(idx.query_dataview("").is_err());
        assert!(idx.query_dataview("SELECT * FROM notes").is_err());
        assert!(idx.query_dataview("TABLE a LIMIT -5").is_err());
        assert!(idx.query_dataview("TABLE a WHERE \"unclosed").is_err());
    }

    #[test]
    fn search_rejects_unclosed_quote_gracefully() {
        let idx = vault_from(&[("A.md", "hello")]);
        assert!(idx.search("\"unterminated").is_err());
        assert!(idx.search("line:(unterminated").is_err());
    }

    #[test]
    fn unicode_filenames_links_headings_and_tags() {
        let idx = vault_from(&[
            (
                "Idées/Café_Résumé.md",
                "---\ntags: [français/idées]\n---\n# Café & Résumé\nLink [[日本語ノート]] and [url](Id%C3%A9es/Caf%C3%A9_R%C3%A9sum%C3%A9.md)\n",
            ),
            ("日本語ノート.md", "# 日本語\n#タグ/ネスト Back [[Café_Résumé]]\n"),
        ]);
        assert_eq!(idx.note_count, 2);
        assert_eq!(idx.resolved_links, 3);
        assert!(idx.unresolved_links.is_empty());
        assert!(idx.tags.contains(&"français/idées".to_string()));
        assert!(idx.tags.contains(&"タグ/ネスト".to_string()));
    }

    #[test]
    fn filesystem_loader_skips_hidden_dirs_and_resolves_attachments() {
        let unique = format!(
            "obsidian_rs_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let _ = std::fs::create_dir_all(dir.join(".obsidian"));
        let _ = std::fs::create_dir_all(dir.join("Projects"));
        let _ = std::fs::create_dir_all(dir.join("Assets"));
        let _ = std::fs::write(dir.join(".obsidian/workspace.md"), "# Hidden");
        let _ = std::fs::write(
            dir.join("Projects/Alpha.md"),
            "---\nstatus: active\n---\n![[Logo.png|200]] [[Beta]]\n",
        );
        let _ = std::fs::write(dir.join("Projects/Beta.md"), "Back to [[Alpha]]\n");
        let _ = std::fs::write(dir.join("Assets/Logo.png"), b"PNG");

        let idx = index_directory(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(idx.is_ok());
        if let Ok(vault) = idx {
            assert_eq!(vault.note_count, 2);
            assert_eq!(vault.resolved_links, 2);
            assert_eq!(vault.resolved_embeds, 1);
            assert!(!vault.notes.contains_key(".obsidian/workspace.md"));
        }
    }

    #[test]
    fn synthetic_vault_on_disk_matches_in_memory_deterministically() {
        let unique = format!(
            "obsidian_rs_synth_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let gen_res = generate_synthetic_vault(&dir, 200);
        assert!(gen_res.is_ok());
        let disk_idx = index_directory(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(disk_idx.is_ok());

        let mem_files = generate_synthetic_vault_in_memory(200);
        let mem_idx = index_vault(&mem_files);
        if let Ok(disk_idx) = disk_idx {
            assert_eq!(disk_idx.note_count, mem_idx.note_count);
            assert_eq!(disk_idx.resolved_links, mem_idx.resolved_links);
            assert_eq!(disk_idx.tags, mem_idx.tags);
            assert_eq!(disk_idx.open_tasks, mem_idx.open_tasks);
            assert_eq!(disk_idx.done_tasks, mem_idx.done_tasks);
            assert_eq!(disk_idx.graph, mem_idx.graph);
        }
    }

    #[test]
    fn index_directory_returns_typed_error_for_missing_path() {
        let err = index_directory("/nonexistent/path/obsidian-rs-vault-404");
        assert!(matches!(err, Err(VaultError::InvalidVaultDir(_))));
    }

    #[test]
    fn bare_inline_field_ignores_rust_double_colon_paths() {
        let note = parse_note(
            "CodeProse.md",
            "We call std::collections::BTreeMap in Rust.\nauthor:: Bob\n",
        );
        assert_eq!(
            note.get_property("author"),
            Some(&YamlValue::String("Bob".into()))
        );
        assert!(note.get_property("std").is_none());
    }

    #[test]
    fn nested_yaml_sequence_of_maps_parses_cleanly() {
        let note = parse_note(
            "SeqMap.md",
            concat!(
                "---\n",
                "reviewers:\n",
                "  - name: Alice\n",
                "    approved: true\n",
                "  - name: Bob\n",
                "    approved: false\n",
                "---\n",
                "Body\n",
            ),
        );
        let reviewers = note.get_property("reviewers").and_then(YamlValue::as_list);
        assert_eq!(reviewers.map(<[YamlValue]>::len), Some(2));
    }

    proptest! {
        #[test]
        fn never_panics_on_random_markdown(body in ".*") {
            let mut m = BTreeMap::new();
            m.insert("Note.md".into(), body);
            let idx = index_vault(&m);
            prop_assert_eq!(idx.note_count, 1);
        }

        #[test]
        fn never_panics_on_random_frontmatter(fm in ".*", body in ".*") {
            let content = format!("---\n{fm}\n---\n{body}");
            let mut m = BTreeMap::new();
            m.insert("Random.md".into(), content);
            let idx = index_vault(&m);
            prop_assert_eq!(idx.note_count, 1);
        }

        #[test]
        fn never_panics_on_random_dataview_queries(q in ".*") {
            let idx = vault_from(&[
                ("A.md", "---\nstatus: active\npriority: 1\n---\n- [ ] Task\n"),
                ("B.md", "---\nstatus: archived\npriority: 3\n---\n- [x] Done\n"),
            ]);
            let _ = idx.query_dataview(&q);
        }

        #[test]
        fn never_panics_on_random_search_queries(q in ".*") {
            let idx = vault_from(&[
                ("A.md", "---\ntags: [rust]\n---\nHello world\n"),
            ]);
            let _ = idx.search(&q);
        }

        #[test]
        fn backlinks_graph_invariant_holds(
            edges in prop::collection::vec((0usize..8, 0usize..8), 0..32)
        ) {
            let mut files = BTreeMap::new();
            let mut links_per_note: Vec<Vec<usize>> = vec![Vec::new(); 8];
            for (u, v) in edges {
                links_per_note[u].push(v);
            }
            for (i, targets) in links_per_note.iter().enumerate() {
                let mut body = String::new();
                for t in targets {
                    body.push_str(&format!("[[N{t}]] "));
                }
                files.insert(format!("N{i}.md"), body);
            }

            let idx = index_vault(&files);
            // Invariant: A -> B in outgoing_links iff B.backlinks contains A
            for (a, outs) in &idx.graph.outgoing_links {
                for b in outs {
                    prop_assert!(
                        idx.graph.backlinks.get(b).is_some_and(|ins| ins.contains(a)),
                        "missing backlink {} -> {}",
                        a,
                        b
                    );
                }
            }
            for (b, ins) in &idx.graph.backlinks {
                for a in ins {
                    prop_assert!(
                        idx.graph.outgoing_links.get(a).is_some_and(|outs| outs.contains(b)),
                        "missing outgoing link {} -> {}",
                        a,
                        b
                    );
                }
            }
        }
    }
}
