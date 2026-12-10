#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    apply_fix_links_in_memory, apply_link_suggestions_in_memory, apply_refactor_prop_in_memory,
    apply_refactor_tag_in_memory, apply_rename_in_memory, apply_sync_pack,
    apply_sync_pack_in_memory, apply_text_change, audit_directory, audit_vault, auto_layout_canvas,
    auto_layout_canvas_in_vault, build_merkle_manifest, build_merkle_manifest_from_memory,
    byte_offset_to_utf16_col, canvas_group_contains_node, clip_html_file, clip_html_to_ofm,
    compress_excalidraw_lz_base64, compute_vault_stats, compute_vault_stats_from_directory,
    crdt_merge_notes, create_backup, create_backup_from_memory, create_encrypted_snapshot,
    create_encrypted_snapshot_bytes, create_note_from_template, create_or_open_daily_note,
    create_sync_pack, create_sync_pack_against_manifest_in_memory, create_sync_pack_from_memory,
    create_unvalidated_zip_for_test, create_zip_bytes, decode_and_verify_sync_pack,
    decode_lsp_frames, decrypt_snapshot_bytes, detect_dangling_canvas_refs, diagnose_footnotes,
    diff_backup_snapshots, dispatch_obsidian_uri, dispatch_obsidian_uri_multi_vault, doctor_vault,
    encode_lsp_frame, encrypt_raw_archive_payload, expand_template_with_metadata,
    export_book_in_memory, export_book_to_file, export_hugo_in_memory, export_json_graph,
    extract_excalidraw_plain_text, extract_fsrs_flashcards, extract_vault_flashcards,
    find_related_notes, find_similar_notes, fix_links_in_vault, fsrs_next_interval,
    fsrs_retrievability, generate_synthetic_vault, generate_synthetic_vault_in_memory,
    git_merge_driver_config_snippet, hybrid_search, hybrid_search_with_store,
    hybrid_semantic_search, hybrid_semantic_search_with_store, import_logseq_in_memory,
    import_notion_zip_bytes, import_roam_json_in_memory, index_directory, index_vault,
    inspect_canvas_graph_sync, lint_directory, lint_index, lint_vault, list_backup_snapshots,
    merge_markdown_three_way, pack_unvalidated_archive_for_test, parse_base, parse_canvas,
    parse_excalidraw_from_markdown, parse_lint_schema, parse_mermaid, parse_note,
    parse_obsidian_uri, plan_fix_links_in_memory, publish_vault, publish_vault_in_memory,
    quick_switch, refactor_prop_in_vault, refactor_tag_in_vault, rename_note_in_vault,
    render_base_view_to_html, render_canvas_to_svg, render_excalidraw_to_svg,
    render_mermaid_diagram_to_svg, render_mermaid_to_svg, render_note_to_html,
    render_synthetic_note, restore_backup, restore_backup_to_memory, restore_encrypted_snapshot,
    run_git_merge_driver_files, run_git_merge_driver_in_memory, sanitize_html, start_server,
    start_vault_api, start_vault_api_in_memory, start_vault_watch, strip_obsidian_comments,
    suggest_links_in_vault, uri_to_vault_path, validate_safe_vault_rel_path, verify_backup,
    verify_encrypted_snapshot, AuditConfig, BackupOptions, BackupRestoreOptions, BookExportConfig,
    CanvasLayoutAlgorithm, CanvasLayoutConfig, CanvasLayoutDirection, CanvasNodeKind, ClipOptions,
    CrdtNoteDoc, DailyNoteConfig, DataviewResult, FederatedSearchConfig, FederatedSearchMode,
    FederatedVaults, FlashcardDirection, FoldState, FsrsParameters, FsrsRating, FsrsState,
    GitMergeDriverOptions, GitMergeStrategy, GraphAnalyticsConfig, HugoExportConfig,
    HybridSearchConfig, LinkSuggestionKind, LogseqImportOptions, LspConfig, LspPosition, LspServer,
    LspTextEdit, MergeOptions, MermaidDiagram, NewNoteConfig, NotionImportOptions, PublishConfig,
    RelatedNotesConfig, RenderOptions, RoamImportOptions, SemanticIndex, SemanticSearchConfig,
    ServerConfig, SimilarNotesConfig, SnapshotCreateOptions, SnapshotRestoreOptions,
    SuggestLinksConfig, SyncApplyOptions, SyncPackOptions, TableAlign, TableSortType,
    TemplateContext, UriDispatchOptions, UriDispatchResult, VaultApiConfig, VaultIndex,
    VaultLintSchema, VaultMerkleManifest, VaultStore, WatchConfig, YamlValue,
    FSRS_DEFAULT_MAX_INTERVAL, FSRS_DEFAULT_RETENTION, FSRS_MAX_DIFFICULTY, FSRS_MIN_DIFFICULTY,
    FSRS_MIN_STABILITY, RULE_SECRET_EXPOSURE, SARIF_SCHEMA_URI, SARIF_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Parser)]
#[command(name = "obsidian_rs-parity")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Verify {
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        live_oracle: bool,
    },
    Bench {
        /// Number of notes for the full-scale disk + FTS5 + Dataview + .base + PageRank benchmark
        #[arg(long, default_value_t = 200_000)]
        notes: usize,
    },
}

#[derive(Debug, Deserialize)]
struct Manifest {
    repo: String,
    upstream: String,
    cases: Vec<ManifestCase>,
}

#[derive(Debug, Deserialize)]
struct ManifestCase {
    id: String,
    description: String,
    fixture: String,
}

#[derive(Debug, Serialize)]
struct CaseReport {
    id: String,
    description: String,
    passed: bool,
    elapsed_us: u128,
    detail: String,
}

#[derive(Debug, Serialize)]
struct ParityReport {
    repo: String,
    upstream: String,
    passed: usize,
    total: usize,
    pass_rate_pct: f64,
    live_oracle: bool,
    cases: Vec<CaseReport>,
}

fn sorted_string_array(val: &serde_json::Value) -> Option<Vec<String>> {
    let arr = val.as_array()?;
    let mut items: Vec<String> = arr
        .iter()
        .filter_map(|v| v.as_str().map(ToString::to_string))
        .collect();
    items.sort();
    Some(items)
}

fn eval_fixture(
    fixture: &serde_json::Value,
) -> Result<(bool, u128, String), Box<dyn std::error::Error>> {
    let files: BTreeMap<String, String> = if let Some(synth) = fixture.get("synthetic") {
        let count = synth
            .get("note_count")
            .and_then(serde_json::Value::as_u64)
            .ok_or("synthetic fixture missing note_count")? as usize;
        generate_synthetic_vault_in_memory(count)
    } else {
        serde_json::from_value(
            fixture
                .get("files")
                .cloned()
                .ok_or("fixture missing 'files' or 'synthetic'")?,
        )?
    };

    let t0 = Instant::now();
    let idx = index_vault(&files);
    let elapsed_us = t0.elapsed().as_micros();
    let elapsed_ms = elapsed_us as f64 / 1000.0;

    let mut failures: Vec<String> = Vec::new();
    let mut checks_run = 0usize;

    // Basic counts
    if let Some(exp) = fixture
        .get("expected_notes")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.note_count != exp as usize {
            failures.push(format!("notes: got {}, expected {exp}", idx.note_count));
        }
    }
    if let Some(exp) = fixture
        .get("expected_resolved_links")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.resolved_links != exp as usize {
            failures.push(format!(
                "resolved_links: got {}, expected {exp}",
                idx.resolved_links
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_unresolved_links")
        .and_then(sorted_string_array)
    {
        checks_run += 1;
        let mut got = idx.unresolved_links.clone();
        got.sort();
        if got != exp {
            failures.push(format!("unresolved_links: got {got:?}, expected {exp:?}"));
        }
    }
    if let Some(exp) = fixture
        .get("expected_resolved_embeds")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.resolved_embeds != exp as usize {
            failures.push(format!(
                "resolved_embeds: got {}, expected {exp}",
                idx.resolved_embeds
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_unresolved_embeds")
        .and_then(sorted_string_array)
    {
        checks_run += 1;
        let mut got = idx.unresolved_embeds.clone();
        got.sort();
        if got != exp {
            failures.push(format!("unresolved_embeds: got {got:?}, expected {exp:?}"));
        }
    }
    if let Some(exp) = fixture.get("expected_tags").and_then(sorted_string_array) {
        checks_run += 1;
        let mut got = idx.tags.clone();
        got.sort();
        if got != exp {
            failures.push(format!("tags: got {got:?}, expected {exp:?}"));
        }
    }
    if let Some(exp) = fixture
        .get("expected_open_tasks")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.open_tasks != exp as usize {
            failures.push(format!(
                "open_tasks: got {}, expected {exp}",
                idx.open_tasks
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_done_tasks")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.done_tasks != exp as usize {
            failures.push(format!(
                "done_tasks: got {}, expected {exp}",
                idx.done_tasks
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_in_progress_tasks")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.in_progress_tasks != exp as usize {
            failures.push(format!(
                "in_progress_tasks: got {}, expected {exp}",
                idx.in_progress_tasks
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_cancelled_tasks")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.cancelled_tasks != exp as usize {
            failures.push(format!(
                "cancelled_tasks: got {}, expected {exp}",
                idx.cancelled_tasks
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_total_tasks")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.total_tasks != exp as usize {
            failures.push(format!(
                "total_tasks: got {}, expected {exp}",
                idx.total_tasks
            ));
        }
    }
    if let Some(exp) = fixture
        .get("expected_orphans")
        .and_then(sorted_string_array)
    {
        checks_run += 1;
        let mut got = idx.graph.orphans.clone();
        got.sort();
        if got != exp {
            failures.push(format!("orphans: got {got:?}, expected {exp:?}"));
        }
    }
    if let Some(exp_val) = fixture.get("expected_cycles") {
        checks_run += 1;
        let exp: Vec<Vec<String>> = serde_json::from_value(exp_val.clone())?;
        if idx.graph.cycles != exp {
            failures.push(format!(
                "cycles: got {:?}, expected {exp:?}",
                idx.graph.cycles
            ));
        }
    }

    // Backlinks & outgoing link maps
    if let Some(map) = fixture
        .get("expected_backlinks")
        .and_then(serde_json::Value::as_object)
    {
        for (target, exp_arr) in map {
            checks_run += 1;
            let exp: BTreeSet<String> = sorted_string_array(exp_arr)
                .unwrap_or_default()
                .into_iter()
                .collect();
            let got = idx.graph.backlinks.get(target).cloned().unwrap_or_default();
            if got != exp {
                failures.push(format!(
                    "backlinks[{target}]: got {got:?}, expected {exp:?}"
                ));
            }
        }
    }
    if let Some(map) = fixture
        .get("expected_outgoing")
        .and_then(serde_json::Value::as_object)
    {
        for (src, exp_arr) in map {
            checks_run += 1;
            let exp: BTreeSet<String> = sorted_string_array(exp_arr)
                .unwrap_or_default()
                .into_iter()
                .collect();
            let got = idx
                .graph
                .outgoing_links
                .get(src)
                .cloned()
                .unwrap_or_default();
            if got != exp {
                failures.push(format!("outgoing[{src}]: got {got:?}, expected {exp:?}"));
            }
        }
    }
    if let Some(map) = fixture
        .get("expected_resolved_link_targets")
        .and_then(serde_json::Value::as_object)
    {
        for (src, exp_arr) in map {
            checks_run += 1;
            let exp: Vec<Option<String>> = serde_json::from_value(exp_arr.clone())?;
            let got: Vec<Option<String>> = idx
                .notes
                .get(src)
                .map(|n| n.links.iter().map(|l| l.resolved_path.clone()).collect())
                .unwrap_or_default();
            if got != exp {
                failures.push(format!(
                    "resolved_link_targets[{src}]: got {got:?}, expected {exp:?}"
                ));
            }
        }
    }

    // Per-note metadata checks (headings, block_ids, callouts, footnotes, properties, cssclasses, aliases)
    check_note_details(&idx, fixture, &mut checks_run, &mut failures)?;

    // Search checks
    if let Some(checks) = fixture
        .get("search_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            checks_run += 1;
            let query = check
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("search_check missing query")?;
            let hits = idx.search(query)?;
            let got_paths: Vec<String> = hits.into_iter().map(|h| h.path).collect();
            if let Some(exp_paths) = check.get("expected_paths").and_then(sorted_string_array) {
                let mut sorted_got = got_paths.clone();
                sorted_got.sort();
                if sorted_got != exp_paths {
                    failures.push(format!(
                        "search({query}): got {sorted_got:?}, expected {exp_paths:?}"
                    ));
                }
            }
            if let Some(exp_count) = check
                .get("expected_count")
                .and_then(serde_json::Value::as_u64)
            {
                if got_paths.len() != exp_count as usize {
                    failures.push(format!(
                        "search({query}): got {} hits, expected {exp_count}",
                        got_paths.len()
                    ));
                }
            }
        }
    }

    // Dataview checks
    if let Some(checks) = fixture
        .get("dataview_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            checks_run += 1;
            let query = check
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("dataview_check missing query")?;
            let result = idx.query_dataview(query)?;
            verify_dataview_check(query, &result, check, &mut failures)?;
        }
    }

    // Canvas count + detailed checks
    if let Some(exp) = fixture
        .get("expected_canvases")
        .and_then(serde_json::Value::as_u64)
    {
        checks_run += 1;
        if idx.canvases.len() != exp as usize {
            failures.push(format!(
                "canvases: got {}, expected {exp}",
                idx.canvases.len()
            ));
        }
    }
    check_canvas_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_rename_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_render_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_fts5_and_incremental_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_server_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_publish_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_daily_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_doctor_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_sqlite_metadata_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_symlink_security_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_disk_dataview_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_disk_rename_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_sanitize_html_cases(fixture, &mut checks_run, &mut failures)?;
    check_base_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_graph_analytics_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_watch_daemon_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_merge_cases(fixture, &mut checks_run, &mut failures)?;
    check_snapshot_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_templater_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_refactor_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_interop_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_pass6_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_hybrid_search_and_quick_switch_cases(
        &idx,
        &files,
        fixture,
        &mut checks_run,
        &mut failures,
    )?;
    check_related_notes_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_canvas_layout_and_sync_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_uri_router_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_flashcard_sm2_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_federation_cases(fixture, &mut checks_run, &mut failures)?;
    check_pass7_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_ofm_ast_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_lint_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_logseq_import_cases(fixture, &mut checks_run, &mut failures)?;
    check_notion_zip_import_cases(fixture, &mut checks_run, &mut failures)?;
    check_crdt_merge_cases(fixture, &mut checks_run, &mut failures)?;
    check_pass8_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_book_export_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_canvas_svg_cases(&idx, fixture, &mut checks_run, &mut failures)?;
    check_vault_stats_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_fix_links_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_git_merge_driver_cases(fixture, &mut checks_run, &mut failures)?;
    check_pass9_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_lsp_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_backup_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_pass10_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_semantic_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_clip_cases(fixture, &mut checks_run, &mut failures)?;
    check_serve_api_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_pass11_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_sync_pack_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_audit_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_pass12_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;
    check_fsrs_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_diagram_cases(&idx, &files, fixture, &mut checks_run, &mut failures)?;
    check_pass13_e2e_cases(&files, fixture, &mut checks_run, &mut failures)?;

    // Optional latency gate (debug builds get 5x headroom vs release threshold)
    if let Some(max_ms) = fixture
        .get("max_latency_ms")
        .and_then(serde_json::Value::as_f64)
    {
        checks_run += 1;
        let effective_limit = if cfg!(debug_assertions) {
            max_ms * 5.0
        } else {
            max_ms
        };
        if elapsed_ms > effective_limit {
            failures.push(format!(
                "latency: {:.2}ms exceeded {:.2}ms gate",
                elapsed_ms, effective_limit
            ));
        }
    }

    // Always verify fundamental backlinks graph symmetry invariant on every fixture
    checks_run += 1;
    for (a, outs) in &idx.graph.outgoing_links {
        for b in outs {
            if !idx
                .graph
                .backlinks
                .get(b)
                .is_some_and(|ins| ins.contains(a))
            {
                failures.push(format!("backlinks invariant broken: {a} -> {b}"));
            }
        }
    }

    let passed = failures.is_empty();
    let detail = if passed {
        format!(
            "notes={} links={} tags={} tasks={} checks={}",
            idx.note_count,
            idx.resolved_links,
            idx.tags.len(),
            idx.total_tasks,
            checks_run
        )
    } else {
        failures.join("; ")
    };

    Ok((passed, elapsed_us, detail))
}

fn check_note_details(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(map) = fixture
        .get("expected_headings")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_arr) in map {
            *checks_run += 1;
            let Some(note) = idx.notes.get(path) else {
                failures.push(format!("headings: missing note {path}"));
                continue;
            };
            let arr = exp_arr
                .as_array()
                .ok_or("expected_headings must be array")?;
            if note.headings.len() != arr.len() {
                failures.push(format!(
                    "headings[{path}]: got {}, expected {}",
                    note.headings.len(),
                    arr.len()
                ));
                continue;
            }
            for (h, exp) in note.headings.iter().zip(arr.iter()) {
                if let Some(lvl) = exp.get("level").and_then(serde_json::Value::as_u64) {
                    if h.level as u64 != lvl {
                        failures.push(format!(
                            "heading level[{path}]: got {}, expected {lvl}",
                            h.level
                        ));
                    }
                }
                if let Some(txt) = exp.get("text").and_then(serde_json::Value::as_str) {
                    if h.text != txt {
                        failures.push(format!(
                            "heading text[{path}]: got {:?}, expected {:?}",
                            h.text, txt
                        ));
                    }
                }
                if let Some(slug) = exp.get("slug").and_then(serde_json::Value::as_str) {
                    if h.slug != slug {
                        failures.push(format!(
                            "heading slug[{path}]: got {:?}, expected {:?}",
                            h.slug, slug
                        ));
                    }
                }
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_block_ids")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_arr) in map {
            *checks_run += 1;
            let exp: Vec<String> = serde_json::from_value(exp_arr.clone())?;
            let got: Vec<String> = idx
                .notes
                .get(path)
                .map(|n| n.block_ids.iter().map(|b| b.id.clone()).collect())
                .unwrap_or_default();
            if got != exp {
                failures.push(format!("block_ids[{path}]: got {got:?}, expected {exp:?}"));
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_callouts")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_arr) in map {
            *checks_run += 1;
            let Some(note) = idx.notes.get(path) else {
                failures.push(format!("callouts: missing note {path}"));
                continue;
            };
            let arr = exp_arr
                .as_array()
                .ok_or("expected_callouts must be array")?;
            if note.callouts.len() != arr.len() {
                failures.push(format!(
                    "callouts[{path}]: got {}, expected {}",
                    note.callouts.len(),
                    arr.len()
                ));
                continue;
            }
            for (c, exp) in note.callouts.iter().zip(arr.iter()) {
                if let Some(t) = exp.get("type").and_then(serde_json::Value::as_str) {
                    if c.callout_type != t {
                        failures.push(format!(
                            "callout type[{path}]: got {}, expected {t}",
                            c.callout_type
                        ));
                    }
                }
                if let Some(title) = exp.get("title").and_then(serde_json::Value::as_str) {
                    if c.title != title {
                        failures.push(format!(
                            "callout title[{path}]: got {:?}, expected {:?}",
                            c.title, title
                        ));
                    }
                }
                if let Some(fold) = exp.get("foldable") {
                    let got_fold = match c.foldable {
                        Some(FoldState::Collapsed) => serde_json::Value::String("collapsed".into()),
                        Some(FoldState::Expanded) => serde_json::Value::String("expanded".into()),
                        None => serde_json::Value::Null,
                    };
                    if &got_fold != fold {
                        failures.push(format!(
                            "callout foldable[{path}]: got {got_fold:?}, expected {fold:?}"
                        ));
                    }
                }
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_footnotes")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_obj) in map {
            *checks_run += 1;
            let Some(note) = idx.notes.get(path) else {
                failures.push(format!("footnotes: missing note {path}"));
                continue;
            };
            if let Some(exp_refs) = exp_obj.get("refs") {
                let exp: Vec<String> = serde_json::from_value(exp_refs.clone())?;
                if note.footnote_refs != exp {
                    failures.push(format!(
                        "footnote_refs[{path}]: got {:?}, expected {exp:?}",
                        note.footnote_refs
                    ));
                }
            }
            if let Some(exp_defs) = exp_obj.get("defs") {
                let exp: Vec<String> = serde_json::from_value(exp_defs.clone())?;
                let got: Vec<String> = note.footnote_defs.iter().map(|d| d.id.clone()).collect();
                if got != exp {
                    failures.push(format!(
                        "footnote_defs[{path}]: got {got:?}, expected {exp:?}"
                    ));
                }
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_properties")
        .and_then(serde_json::Value::as_object)
    {
        for (path, props_obj) in map {
            let Some(note) = idx.notes.get(path) else {
                failures.push(format!("properties: missing note {path}"));
                continue;
            };
            if let Some(props) = props_obj.as_object() {
                for (key, exp_val) in props {
                    *checks_run += 1;
                    let got_json = note
                        .get_property(key)
                        .and_then(|v| serde_json::to_value(v).ok())
                        .unwrap_or(serde_json::Value::Null);
                    if &got_json != exp_val {
                        failures.push(format!(
                            "property[{path}.{key}]: got {got_json}, expected {exp_val}"
                        ));
                    }
                }
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_cssclasses")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_arr) in map {
            *checks_run += 1;
            let exp: Vec<String> = serde_json::from_value(exp_arr.clone())?;
            let got = idx
                .notes
                .get(path)
                .map(|n| n.cssclasses.clone())
                .unwrap_or_default();
            if got != exp {
                failures.push(format!("cssclasses[{path}]: got {got:?}, expected {exp:?}"));
            }
        }
    }

    if let Some(map) = fixture
        .get("expected_aliases")
        .and_then(serde_json::Value::as_object)
    {
        for (path, exp_arr) in map {
            *checks_run += 1;
            let exp: Vec<String> = serde_json::from_value(exp_arr.clone())?;
            let got = idx
                .notes
                .get(path)
                .map(|n| n.aliases.clone())
                .unwrap_or_default();
            if got != exp {
                failures.push(format!("aliases[{path}]: got {got:?}, expected {exp:?}"));
            }
        }
    }

    Ok(())
}

fn verify_dataview_check(
    query: &str,
    result: &DataviewResult,
    check: &serde_json::Value,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    match result {
        DataviewResult::Table { headers, rows } => {
            if let Some(kind) = check
                .get("expected_kind")
                .and_then(serde_json::Value::as_str)
            {
                if kind != "table" {
                    failures.push(format!("dataview({query}): got table, expected {kind}"));
                }
            }
            if let Some(exp_h) = check.get("expected_headers") {
                let exp: Vec<String> = serde_json::from_value(exp_h.clone())?;
                if headers != &exp {
                    failures.push(format!(
                        "dataview({query}) headers: got {headers:?}, expected {exp:?}"
                    ));
                }
            }
            if let Some(exp_r) = check.get("expected_rows") {
                let got_json = serde_json::to_value(rows)?;
                if &got_json != exp_r {
                    failures.push(format!(
                        "dataview({query}) rows: got {got_json}, expected {exp_r}"
                    ));
                }
            }
            if let Some(exp_c) = check
                .get("expected_count")
                .and_then(serde_json::Value::as_u64)
            {
                if rows.len() != exp_c as usize {
                    failures.push(format!(
                        "dataview({query}) row count: got {}, expected {exp_c}",
                        rows.len()
                    ));
                }
            }
        }
        DataviewResult::List { items } => {
            if let Some(kind) = check
                .get("expected_kind")
                .and_then(serde_json::Value::as_str)
            {
                if kind != "list" {
                    failures.push(format!("dataview({query}): got list, expected {kind}"));
                }
            }
            if let Some(exp_files) = check.get("expected_files") {
                let exp: Vec<String> = serde_json::from_value(exp_files.clone())?;
                let got: Vec<String> = items.iter().map(|i| i.file.clone()).collect();
                if got != exp {
                    failures.push(format!(
                        "dataview({query}) files: got {got:?}, expected {exp:?}"
                    ));
                }
            }
            if let Some(exp_c) = check
                .get("expected_count")
                .and_then(serde_json::Value::as_u64)
            {
                if items.len() != exp_c as usize {
                    failures.push(format!(
                        "dataview({query}) list count: got {}, expected {exp_c}",
                        items.len()
                    ));
                }
            }
        }
        DataviewResult::Task { tasks } => {
            if let Some(kind) = check
                .get("expected_kind")
                .and_then(serde_json::Value::as_str)
            {
                if kind != "task" {
                    failures.push(format!("dataview({query}): got task, expected {kind}"));
                }
            }
            if let Some(exp_texts) = check.get("expected_task_texts") {
                let exp: Vec<String> = serde_json::from_value(exp_texts.clone())?;
                let got: Vec<String> = tasks.iter().map(|t| t.text.clone()).collect();
                if got != exp {
                    failures.push(format!(
                        "dataview({query}) tasks: got {got:?}, expected {exp:?}"
                    ));
                }
            }
            if let Some(exp_c) = check
                .get("expected_count")
                .and_then(serde_json::Value::as_u64)
            {
                if tasks.len() != exp_c as usize {
                    failures.push(format!(
                        "dataview({query}) task count: got {}, expected {exp_c}",
                        tasks.len()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn run_verify(strict: bool, live_oracle: bool) -> Result<(), Box<dyn std::error::Error>> {
    let manifest_path = PathBuf::from("parity/manifest.json");
    let manifest: Manifest = serde_json::from_str(&fs::read_to_string(&manifest_path)?)?;
    let mut results = Vec::new();
    let mut passed = 0usize;

    for c in &manifest.cases {
        let fixture_str = fs::read_to_string(PathBuf::from("parity").join(&c.fixture))?;
        let fixture: serde_json::Value = serde_json::from_str(&fixture_str)?;
        let (ok, elapsed_us, detail) = eval_fixture(&fixture)?;
        if ok {
            passed += 1;
        }
        results.push(CaseReport {
            id: c.id.clone(),
            description: c.description.clone(),
            passed: ok,
            elapsed_us,
            detail,
        });
    }

    let total = results.len();
    let pass_rate_pct = if total == 0 {
        100.0
    } else {
        (passed as f64) * 100.0 / (total as f64)
    };
    let report = ParityReport {
        repo: manifest.repo.clone(),
        upstream: manifest.upstream.clone(),
        passed,
        total,
        pass_rate_pct,
        live_oracle,
        cases: results,
    };

    fs::write(
        "parity/parity-report.json",
        serde_json::to_string_pretty(&report)?,
    )?;

    let mut md = format!(
        "# Parity Scoreboard — {}\n\nUpstream target: `{}`\n\n**Recorded Corpus Score:** `{}/{}` ({:.1}%)\n\n| Case | Status | Time (us) | Detail |\n|---|---|---:|---|\n",
        report.repo, report.upstream, report.passed, report.total, report.pass_rate_pct
    );
    for c in &report.cases {
        let icon = if c.passed { "PASS" } else { "FAIL" };
        md.push_str(&format!(
            "| `{}` | {icon} | {} | {} |\n",
            c.id,
            c.elapsed_us,
            c.detail.replace('|', "\\|")
        ));
    }
    fs::write("PARITY.md", md)?;
    println!(
        "Parity: {}/{} ({:.1}%)",
        report.passed, report.total, report.pass_rate_pct
    );

    if strict && passed != total {
        for c in &report.cases {
            if !c.passed {
                eprintln!("FAIL {}: {}", c.id, c.detail);
            }
        }
        return Err(format!("parity gate failed: {}/{}", passed, total).into());
    }
    Ok(())
}

fn make_temp_dir(prefix: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_parity_{prefix}_{}_{}_{}",
        std::process::id(),
        nonce,
        seq
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write_vault_files(
    root: &Path,
    files: &BTreeMap<String, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (rel, content) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(full, content)?;
    }
    Ok(())
}

fn check_canvas_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("canvas_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        if let Some(raw_json) = check.get("raw_json").and_then(serde_json::Value::as_str) {
            let res = parse_canvas("Invalid.canvas", raw_json);
            if let Some(exp_err) = check
                .get("expected_error_contains")
                .and_then(serde_json::Value::as_str)
            {
                match res {
                    Ok(_) => failures.push(format!(
                        "canvas validation expected error containing '{exp_err}', got Ok"
                    )),
                    Err(e) => {
                        let msg = e.to_string();
                        if !msg.contains(exp_err) {
                            failures
                                .push(format!("canvas error '{msg}' did not contain '{exp_err}'"));
                        }
                    }
                }
            } else if let Err(e) = res {
                failures.push(format!("canvas parse failed unexpectedly: {e}"));
            }
            continue;
        }
        let path = check
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or("canvas_check missing path")?;
        let Some(doc) = idx.canvases.get(path) else {
            failures.push(format!("canvas_check missing canvas {path}"));
            continue;
        };
        if let Some(exp_nodes) = check
            .get("expected_nodes")
            .and_then(serde_json::Value::as_u64)
        {
            if doc.nodes.len() != exp_nodes as usize {
                failures.push(format!(
                    "canvas[{path}] nodes: got {}, expected {exp_nodes}",
                    doc.nodes.len()
                ));
            }
        }
        if let Some(exp_edges) = check
            .get("expected_edges")
            .and_then(serde_json::Value::as_u64)
        {
            if doc.edges.len() != exp_edges as usize {
                failures.push(format!(
                    "canvas[{path}] edges: got {}, expected {exp_edges}",
                    doc.edges.len()
                ));
            }
        }
        if let Some(exp_refs) = check
            .get("expected_resolved_refs")
            .and_then(sorted_string_array)
        {
            let mut got: Vec<String> = doc
                .file_refs
                .iter()
                .filter_map(|r| r.resolved_path.clone())
                .collect();
            got.sort();
            if got != exp_refs {
                failures.push(format!(
                    "canvas[{path}] resolved_refs: got {got:?}, expected {exp_refs:?}"
                ));
            }
        }
    }
    Ok(())
}

fn check_rename_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("rename_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let old_path = check
            .get("old_path")
            .and_then(serde_json::Value::as_str)
            .ok_or("rename_check missing old_path")?;
        let new_path = check
            .get("new_path")
            .and_then(serde_json::Value::as_str)
            .ok_or("rename_check missing new_path")?;
        let dry_run = check
            .get("dry_run")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let mut working = files.clone();
        let res = apply_rename_in_memory(&mut working, old_path, new_path, dry_run);

        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "rename({old_path}->{new_path}) expected error '{exp_err}', got Ok"
                )),
                Err(e) => {
                    if !e.to_string().contains(exp_err) {
                        failures.push(format!("rename error '{}' missing '{exp_err}'", e));
                    }
                }
            }
            continue;
        }

        let report = match res {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("rename({old_path}->{new_path}) failed: {e}"));
                continue;
            }
        };

        if let Some(exp_mod) = check
            .get("expected_files_modified")
            .and_then(sorted_string_array)
        {
            let mut got = report.files_modified.clone();
            got.sort();
            if got != exp_mod {
                failures.push(format!(
                    "rename files_modified: got {got:?}, expected {exp_mod:?}"
                ));
            }
        }
        if let Some(exp_links) = check
            .get("expected_links_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.links_updated != exp_links as usize {
                failures.push(format!(
                    "rename links_updated: got {}, expected {exp_links}",
                    report.links_updated
                ));
            }
        }
        if let Some(exp_emb) = check
            .get("expected_embeds_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.embeds_updated != exp_emb as usize {
                failures.push(format!(
                    "rename embeds_updated: got {}, expected {exp_emb}",
                    report.embeds_updated
                ));
            }
        }
        if let Some(exp_can) = check
            .get("expected_canvas_nodes_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.canvas_nodes_updated != exp_can as usize {
                failures.push(format!(
                    "rename canvas_nodes_updated: got {}, expected {exp_can}",
                    report.canvas_nodes_updated
                ));
            }
        }
        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = working.get(fpath) else {
                    failures.push(format!("rename post-file missing: {fpath}"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for n in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(n) {
                            failures
                                .push(format!("rename[{fpath}] missing expected substring '{n}'"));
                        }
                    }
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = working.get(fpath) else {
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for n in arr.iter().filter_map(serde_json::Value::as_str) {
                        if content.contains(n) {
                            failures
                                .push(format!("rename[{fpath}] unexpectedly still contains '{n}'"));
                        }
                    }
                }
            }
        }
        if check.get("expected_post_resolved_links").is_some()
            || check.get("expected_post_unresolved_links").is_some()
        {
            let post_idx = index_vault(&working);
            if let Some(exp) = check
                .get("expected_post_resolved_links")
                .and_then(serde_json::Value::as_u64)
            {
                if post_idx.resolved_links != exp as usize {
                    failures.push(format!(
                        "rename post resolved_links: got {}, expected {exp}",
                        post_idx.resolved_links
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_post_unresolved_links")
                .and_then(sorted_string_array)
            {
                let mut got = post_idx.unresolved_links;
                got.sort();
                if got != exp {
                    failures.push(format!(
                        "rename post unresolved_links: got {got:?}, expected {exp:?}"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_render_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("render_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let path = check
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or("render_check missing path")?;
        let Some(note) = idx.notes.get(path) else {
            failures.push(format!("render_check missing note {path}"));
            continue;
        };
        let include_table_sort_meta = check
            .get("include_table_sort_meta")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let opts = RenderOptions {
            include_table_sort_meta,
            ..RenderOptions::default()
        };
        let html = render_note_to_html(note, Some(idx), &opts);
        if let Some(arr) = check
            .get("expected_html_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !html.contains(sub) {
                    failures.push(format!("render[{path}] missing '{sub}'"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_html_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if html.contains(sub) {
                    failures.push(format!("render[{path}] unexpectedly contained '{sub}'"));
                }
            }
        }
    }
    Ok(())
}

fn check_fts5_and_incremental_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let has_fts = fixture.get("fts5_checks").is_some();
    let has_inc = fixture.get("incremental_store_checks").is_some();
    if !has_fts && !has_inc {
        return Ok(());
    }

    let dir = make_temp_dir("store")?;
    write_vault_files(&dir, files)?;

    let mut store = VaultStore::open(&dir)?;
    let _ = store.refresh()?;
    if let Err(e) = store.verify_fts_integrity() {
        failures.push(format!("FTS5 cold integrity failed: {e}"));
    }

    if let Some(checks) = fixture
        .get("fts5_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            verify_fts5_query(&store, check, failures)?;
        }
    }

    if let Some(inc) = fixture.get("incremental_store_checks") {
        *checks_run += 1;
        // Untouched pass must skip all files
        let untouched = store.refresh()?;
        if untouched.added_or_updated != 0 || untouched.deleted != 0 {
            failures.push(format!(
                "untouched refresh unexpectedly modified {} / deleted {}",
                untouched.added_or_updated, untouched.deleted
            ));
        }

        std::thread::sleep(Duration::from_millis(12));
        let mut touched_paths: Vec<String> = Vec::new();
        if let Some(mods) = inc.get("modify").and_then(serde_json::Value::as_object) {
            for (rel, body) in mods {
                if let Some(s) = body.as_str() {
                    let full = dir.join(rel);
                    if let Some(p) = full.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::write(&full, s)?;
                    touched_paths.push(rel.clone());
                }
            }
        }
        if let Some(adds) = inc.get("add").and_then(serde_json::Value::as_object) {
            for (rel, body) in adds {
                if let Some(s) = body.as_str() {
                    let full = dir.join(rel);
                    if let Some(p) = full.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::write(&full, s)?;
                    touched_paths.push(rel.clone());
                }
            }
        }
        if let Some(dels) = inc.get("delete").and_then(serde_json::Value::as_array) {
            for rel in dels.iter().filter_map(serde_json::Value::as_str) {
                let full = dir.join(rel);
                if full.exists() {
                    fs::remove_file(&full)?;
                }
                touched_paths.push(rel.to_string());
            }
        }

        let targeted_mode = inc
            .get("use_targeted_paths")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let t0 = Instant::now();
        let stats = if targeted_mode {
            store.refresh_paths(&touched_paths)?
        } else {
            store.refresh()?
        };
        let inc_ms = t0.elapsed().as_secs_f64() * 1000.0;

        if let Err(e) = store.verify_fts_integrity() {
            failures.push(format!("FTS5 post-incremental integrity failed: {e}"));
        }

        if let Some(exp) = inc
            .get("expected_added_or_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if stats.added_or_updated != exp as usize {
                failures.push(format!(
                    "incremental added_or_updated: got {}, expected {exp}",
                    stats.added_or_updated
                ));
            }
        }
        if let Some(exp) = inc
            .get("expected_unchanged_skipped")
            .and_then(serde_json::Value::as_u64)
        {
            if stats.unchanged_skipped != exp as usize {
                failures.push(format!(
                    "incremental unchanged_skipped: got {}, expected {exp}",
                    stats.unchanged_skipped
                ));
            }
        }
        if let Some(exp) = inc
            .get("expected_deleted")
            .and_then(serde_json::Value::as_u64)
        {
            if stats.deleted != exp as usize {
                failures.push(format!(
                    "incremental deleted: got {}, expected {exp}",
                    stats.deleted
                ));
            }
        }
        if let Some(max_ms) = inc
            .get("max_incremental_ms")
            .and_then(serde_json::Value::as_f64)
        {
            let limit = if cfg!(debug_assertions) {
                max_ms * 5.0
            } else {
                max_ms
            };
            if inc_ms > limit {
                failures.push(format!(
                    "incremental latency {:.2}ms exceeded {:.2}ms gate",
                    inc_ms, limit
                ));
            }
        }
        if let Some(post_checks) = inc
            .get("post_fts_checks")
            .and_then(serde_json::Value::as_array)
        {
            for check in post_checks {
                *checks_run += 1;
                verify_fts5_query(&store, check, failures)?;
            }
        }
    }

    drop(store);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn verify_fts5_query(
    store: &VaultStore,
    check: &serde_json::Value,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let query = check
        .get("query")
        .and_then(serde_json::Value::as_str)
        .ok_or("fts5_check missing query")?;
    let limit = check
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(20) as usize;
    let hits = store.search_fts(query, limit)?;
    if let Some(top) = check
        .get("expected_top_path")
        .and_then(serde_json::Value::as_str)
    {
        if hits.first().map(|h| h.path.as_str()) != Some(top) {
            failures.push(format!(
                "fts5({query}) top hit: got {:?}, expected {top:?}",
                hits.first().map(|h| &h.path)
            ));
        }
    }
    if let Some(exp_paths) = check.get("expected_paths").and_then(sorted_string_array) {
        let mut got: Vec<String> = hits.iter().map(|h| h.path.clone()).collect();
        got.sort();
        if got != exp_paths {
            failures.push(format!(
                "fts5({query}) paths: got {got:?}, expected {exp_paths:?}"
            ));
        }
    }
    if let Some(exp_count) = check
        .get("expected_count")
        .and_then(serde_json::Value::as_u64)
    {
        if hits.len() != exp_count as usize {
            failures.push(format!(
                "fts5({query}) count: got {}, expected {exp_count}",
                hits.len()
            ));
        }
    }
    if let Some(snip) = check
        .get("expected_snippet_contains")
        .and_then(serde_json::Value::as_str)
    {
        if !hits.first().is_some_and(|h| h.snippet.contains(snip)) {
            failures.push(format!(
                "fts5({query}) snippet missing '{snip}': got {:?}",
                hits.first().map(|h| &h.snippet)
            ));
        }
    }
    Ok(())
}

fn check_server_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let has_server = fixture.get("server_checks").is_some();
    let has_sse = fixture.get("sse_checks").is_some();
    if !has_server && !has_sse {
        return Ok(());
    }

    let dir = make_temp_dir("server")?;
    write_vault_files(&dir, files)?;
    let watch_ms = fixture
        .get("server_watch_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let server_watch = fixture
        .get("server_watch")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let mut cfg = ServerConfig::new(&dir, 0);
    cfg.watch_interval_ms = watch_ms;
    cfg.watch = server_watch;
    if let Some(db_ms) = fixture
        .get("server_debounce_ms")
        .and_then(serde_json::Value::as_u64)
    {
        cfg.debounce_ms = db_ms;
    }
    let handle = start_server(cfg)?;
    let addr = handle.addr();

    let mut saved_etags: BTreeMap<String, String> = BTreeMap::new();

    if let Some(checks) = fixture
        .get("server_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let method = check
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("GET");
            let path = check
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("server_check missing path")?;
            let body_owned: Option<String> = if let Some(repeat_n) = check
                .get("body_repeat_bytes")
                .and_then(serde_json::Value::as_u64)
            {
                Some("A".repeat(repeat_n as usize))
            } else {
                check
                    .get("body")
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string)
            };
            let body = body_owned.as_deref();

            let mut req_headers: Vec<(String, String)> = Vec::new();
            if let Some(hdrs) = check.get("headers").and_then(serde_json::Value::as_object) {
                for (k, v) in hdrs {
                    if let Some(s) = v.as_str() {
                        req_headers.push((k.clone(), s.to_string()));
                    }
                }
            }
            if let Some(etag_key) = check
                .get("if_match_from")
                .and_then(serde_json::Value::as_str)
            {
                if let Some(val) = saved_etags.get(etag_key) {
                    req_headers.push(("If-Match".to_string(), format!("\"{val}\"")));
                } else {
                    failures.push(format!(
                        "server {method} {path}: missing saved etag '{etag_key}'"
                    ));
                }
            }

            let (status, resp_headers, resp_body) =
                send_http_with_headers(addr, method, path, &req_headers, body)?;

            if let Some(save_key) = check
                .get("save_etag_as")
                .and_then(serde_json::Value::as_str)
            {
                if let Some(etag_val) = resp_headers.get("etag") {
                    saved_etags
                        .insert(save_key.to_string(), etag_val.trim_matches('"').to_string());
                } else {
                    failures.push(format!(
                        "server {method} {path}: expected ETag header to save"
                    ));
                }
            }

            if let Some(exp_hdrs) = check
                .get("expected_headers_present")
                .and_then(serde_json::Value::as_array)
            {
                for h in exp_hdrs.iter().filter_map(serde_json::Value::as_str) {
                    if !resp_headers.contains_key(&h.to_ascii_lowercase()) {
                        failures.push(format!(
                            "server {method} {path}: missing response header '{h}'"
                        ));
                    }
                }
            }

            if let Some(exp_status) = check
                .get("expected_status")
                .and_then(serde_json::Value::as_u64)
            {
                if u64::from(status) != exp_status {
                    failures.push(format!(
                        "server {method} {path} status: got {status}, expected {exp_status} (body: {resp_body})"
                    ));
                }
            }
            if let Some(subs) = check
                .get("expected_body_contains")
                .and_then(serde_json::Value::as_array)
            {
                for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                    if !resp_body.contains(sub) {
                        failures.push(format!("server {method} {path} body missing '{sub}'"));
                    }
                }
            }
            if let Some(subs) = check
                .get("expected_body_not_contains")
                .and_then(serde_json::Value::as_array)
            {
                for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                    if resp_body.contains(sub) {
                        failures.push(format!(
                            "server {method} {path} body unexpectedly contained '{sub}'"
                        ));
                    }
                }
            }
            if let Some(fields) = check
                .get("expected_json_fields")
                .and_then(serde_json::Value::as_object)
            {
                let parsed: serde_json::Value = serde_json::from_str(&resp_body)?;
                for (dotted, exp_val) in fields {
                    let got_val = lookup_json_dotted(&parsed, dotted);
                    if got_val != Some(exp_val) {
                        failures.push(format!(
                            "server {method} {path} json[{dotted}]: got {got_val:?}, expected {exp_val}"
                        ));
                    }
                }
            }
        }
    }

    if let Some(sse) = fixture.get("sse_checks") {
        *checks_run += 1;
        let max_events = sse
            .get("max_events")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1);
        let sse_path = format!("/api/events?max_events={max_events}");
        let sse_thread = std::thread::spawn(move || -> Result<String, String> {
            let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
                .map_err(|e| e.to_string())?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let req = format!(
                "GET {sse_path} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n"
            );
            stream
                .write_all(req.as_bytes())
                .map_err(|e| e.to_string())?;
            let mut buf = String::new();
            let _ = stream.read_to_string(&mut buf);
            Ok(buf)
        });

        // Wait briefly so the SSE subscriber registers before triggering events
        std::thread::sleep(Duration::from_millis(80));

        if let Some(triggers) = sse.get("triggers").and_then(serde_json::Value::as_array) {
            for trig in triggers {
                if let Some(disk_path) = trig
                    .get("disk_write_path")
                    .and_then(serde_json::Value::as_str)
                {
                    let content = trig
                        .get("content")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    let full = dir.join(disk_path);
                    if let Some(p) = full.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::write(&full, content)?;
                } else if let Some(del_path) = trig
                    .get("disk_delete_path")
                    .and_then(serde_json::Value::as_str)
                {
                    let full = dir.join(del_path);
                    if full.exists() {
                        fs::remove_file(&full)?;
                    }
                } else {
                    let m = trig
                        .get("method")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("PUT");
                    let p = trig
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("/");
                    let b = trig.get("body").and_then(serde_json::Value::as_str);
                    let _ = send_http_with_headers(addr, m, p, &[], b)?;
                }
                let delay = trig
                    .get("delay_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(40);
                std::thread::sleep(Duration::from_millis(delay));
            }
        }

        match sse_thread.join() {
            Ok(Ok(raw_sse)) => {
                if let Some(subs) = sse
                    .get("expected_stream_contains")
                    .and_then(serde_json::Value::as_array)
                {
                    for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                        if !raw_sse.contains(sub) {
                            failures.push(format!("sse stream missing '{sub}' (got: {raw_sse})"));
                        }
                    }
                }
            }
            Ok(Err(e)) => failures.push(format!("sse client error: {e}")),
            Err(_) => failures.push("sse client thread panicked".to_string()),
        }
    }

    if fixture
        .get("expected_no_temp_files")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        *checks_run += 1;
        if has_temp_files_recursive(&dir)? {
            failures.push("found leftover .obsidian-rs-tmp-* file in vault".to_string());
        }
    }

    handle.shutdown();
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn has_temp_files_recursive(dir: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".obsidian-rs-tmp-") {
            return Ok(true);
        }
        if entry.file_type()?.is_dir() && has_temp_files_recursive(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_sqlite_metadata_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(meta) = fixture.get("sqlite_metadata_checks") else {
        return Ok(());
    };
    let dir = make_temp_dir("sqlite_meta")?;
    write_vault_files(&dir, files)?;

    let mut store = VaultStore::open(&dir)?;
    let _ = store.refresh()?;

    if let Some(fchecks) = meta
        .get("field_queries")
        .and_then(serde_json::Value::as_array)
    {
        for fc in fchecks {
            *checks_run += 1;
            let key = fc.get("key").and_then(serde_json::Value::as_str);
            let value = fc.get("value").and_then(serde_json::Value::as_str);
            let rows = store.query_fields(key, value)?;
            if let Some(exp_paths) = fc.get("expected_paths").and_then(sorted_string_array) {
                let mut got: Vec<String> = rows.iter().map(|r| r.note_path.clone()).collect();
                got.sort();
                if got != exp_paths {
                    failures.push(format!(
                        "sqlite query_fields({key:?},{value:?}): got {got:?}, expected {exp_paths:?}"
                    ));
                }
            }
            if let Some(exp_count) = fc.get("expected_count").and_then(serde_json::Value::as_u64) {
                if rows.len() != exp_count as usize {
                    failures.push(format!(
                        "sqlite query_fields({key:?},{value:?}) count: got {}, expected {exp_count}",
                        rows.len()
                    ));
                }
            }
        }
    }

    if let Some(tchecks) = meta
        .get("task_queries")
        .and_then(serde_json::Value::as_array)
    {
        for tc in tchecks {
            *checks_run += 1;
            let completed = tc.get("completed").and_then(serde_json::Value::as_bool);
            let priority = tc.get("priority").and_then(serde_json::Value::as_str);
            let max_due = tc.get("max_due").and_then(serde_json::Value::as_str);
            let rows = store.query_tasks(completed, priority, max_due)?;
            if let Some(exp_count) = tc.get("expected_count").and_then(serde_json::Value::as_u64) {
                if rows.len() != exp_count as usize {
                    failures.push(format!(
                        "sqlite query_tasks count: got {}, expected {exp_count} (rows={rows:?})",
                        rows.len()
                    ));
                }
            }
            if let Some(exp_due) = tc
                .get("expected_first_due")
                .and_then(serde_json::Value::as_str)
            {
                if rows.first().and_then(|r| r.due.as_deref()) != Some(exp_due) {
                    failures.push(format!(
                        "sqlite query_tasks first due: got {:?}, expected Some({exp_due:?})",
                        rows.first().and_then(|r| r.due.as_deref())
                    ));
                }
            }
            if let Some(exp_rec) = tc
                .get("expected_first_recurrence")
                .and_then(serde_json::Value::as_str)
            {
                if rows.first().and_then(|r| r.recurrence.as_deref()) != Some(exp_rec) {
                    failures.push(format!(
                        "sqlite query_tasks first recurrence: got {:?}, expected Some({exp_rec:?})",
                        rows.first().and_then(|r| r.recurrence.as_deref())
                    ));
                }
            }
        }
    }

    if let Some(dv_checks) = meta
        .get("store_dataview_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in dv_checks {
            *checks_run += 1;
            let query = check
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("store_dataview_check missing query")?;
            let result = store.execute_dataview(query)?;
            verify_dataview_check(query, &result, check, failures)?;
        }
    }

    // Optional mutation + incremental refresh verification
    if let Some(mut_obj) = meta
        .get("after_delete_note")
        .and_then(serde_json::Value::as_str)
    {
        *checks_run += 1;
        let full = dir.join(mut_obj);
        if full.exists() {
            fs::remove_file(&full)?;
        }
        let _ = store.refresh_paths(&[mut_obj.to_string()])?;
        if let Some(exp_tasks) = meta
            .get("expected_tasks_after_delete")
            .and_then(serde_json::Value::as_u64)
        {
            let tasks = store.query_tasks(None, None, None)?;
            if tasks.len() != exp_tasks as usize {
                failures.push(format!(
                    "sqlite tasks after delete: got {}, expected {exp_tasks}",
                    tasks.len()
                ));
            }
        }
    }

    drop(store);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_symlink_security_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(sec) = fixture.get("symlink_security_checks") else {
        return Ok(());
    };

    let vault_dir = make_temp_dir("sym_vault")?;
    let outside_dir = make_temp_dir("sym_outside")?;
    write_vault_files(&vault_dir, files)?;

    let secret_content = sec
        .get("outside_secret_content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("TOP_SECRET_OUTSIDE_VAULT");
    let secret_file = outside_dir.join("secret.md");
    fs::write(&secret_file, secret_content)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let _ = symlink(&secret_file, vault_dir.join("evil_link.md"));
        let _ = symlink(&outside_dir, vault_dir.join("escape_dir"));
        let _ = symlink(
            outside_dir.join("does_not_exist.md"),
            vault_dir.join("dangling.md"),
        );
    }

    let mut cfg = ServerConfig::new(&vault_dir, 0);
    cfg.watch_interval_ms = 0;
    let handle = start_server(cfg)?;
    let addr = handle.addr();

    if let Some(reqs) = sec.get("http_checks").and_then(serde_json::Value::as_array) {
        for req in reqs {
            *checks_run += 1;
            let method = req
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("GET");
            let path = req
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("symlink http_check missing path")?;
            let body = req.get("body").and_then(serde_json::Value::as_str);
            let (status, _, resp_body) = send_http_with_headers(addr, method, path, &[], body)?;
            if let Some(exp) = req
                .get("expected_status")
                .and_then(serde_json::Value::as_u64)
            {
                if u64::from(status) != exp {
                    failures.push(format!(
                        "symlink {method} {path}: got {status}, expected {exp} (body={resp_body})"
                    ));
                }
            }
            if resp_body.contains(secret_content) {
                failures.push(format!("symlink {method} {path} LEAKED external secret!"));
            }
        }
    }

    if let Some(ren_checks) = sec
        .get("rename_checks")
        .and_then(serde_json::Value::as_array)
    {
        for rc in ren_checks {
            *checks_run += 1;
            let old_p = rc
                .get("old_path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let new_p = rc
                .get("new_path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if rename_note_in_vault(&vault_dir, old_p, new_p, false).is_ok() {
                failures.push(format!(
                    "symlink rename {old_p} -> {new_p} unexpectedly succeeded!"
                ));
            }
        }
    }

    // Verify outside secret file was NEVER modified or deleted, and no new file created outside
    *checks_run += 1;
    match fs::read_to_string(&secret_file) {
        Ok(after) if after == secret_content => {}
        other => failures.push(format!("outside secret file tampered with: {other:?}")),
    }
    if outside_dir.join("pwn.md").exists() || outside_dir.join("moved.md").exists() {
        failures.push("unexpected file created outside vault root!".to_string());
    }

    handle.shutdown();
    let _ = fs::remove_dir_all(&vault_dir);
    let _ = fs::remove_dir_all(&outside_dir);
    Ok(())
}

fn check_disk_dataview_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("disk_dataview_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    let dir = make_temp_dir("disk_dv")?;
    write_vault_files(&dir, files)?;

    let idx = index_directory(&dir)?;
    let mut store = VaultStore::open(&dir)?;
    let _ = store.refresh()?;
    let store_idx = store.load_vault_index()?;

    for check in checks {
        *checks_run += 1;
        let query = check
            .get("query")
            .and_then(serde_json::Value::as_str)
            .ok_or("disk_dataview_check missing query")?;
        let r_disk = idx.query_dataview(query)?;
        verify_dataview_check(query, &r_disk, check, failures)?;
        let r_store = store_idx.query_dataview(query)?;
        verify_dataview_check(query, &r_store, check, failures)?;
    }

    drop(store);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_disk_rename_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("disk_rename_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let dir = make_temp_dir("disk_rename")?;
        write_vault_files(&dir, files)?;
        let old_path = check
            .get("old_path")
            .and_then(serde_json::Value::as_str)
            .ok_or("disk_rename_check missing old_path")?;
        let new_path = check
            .get("new_path")
            .and_then(serde_json::Value::as_str)
            .ok_or("disk_rename_check missing new_path")?;
        let report = rename_note_in_vault(&dir, old_path, new_path, false)?;

        if let Some(exp) = check
            .get("expected_links_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.links_updated != exp as usize {
                failures.push(format!(
                    "disk_rename links_updated: got {}, expected {exp}",
                    report.links_updated
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_embeds_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.embeds_updated != exp as usize {
                failures.push(format!(
                    "disk_rename embeds_updated: got {}, expected {exp}",
                    report.embeds_updated
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_canvas_nodes_updated")
            .and_then(serde_json::Value::as_u64)
        {
            if report.canvas_nodes_updated != exp as usize {
                failures.push(format!(
                    "disk_rename canvas_nodes_updated: got {}, expected {exp}",
                    report.canvas_nodes_updated
                ));
            }
        }
        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (rel, needles) in map {
                let full = dir.join(rel);
                let Ok(content) = fs::read_to_string(&full) else {
                    failures.push(format!("disk_rename missing file: {rel}"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(sub) {
                            failures.push(format!(
                                "disk_rename[{rel}] missing '{sub}' (got: {content})"
                            ));
                        }
                    }
                }
            }
        }
        if has_temp_files_recursive(&dir)? {
            failures.push("disk_rename left temporary atomic file behind".to_string());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    Ok(())
}

fn check_sanitize_html_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("sanitize_html_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let input = check
            .get("input")
            .and_then(serde_json::Value::as_str)
            .ok_or("sanitize_html_check missing input")?;
        let cleaned = sanitize_html(input);
        let lower = cleaned.to_ascii_lowercase();
        if let Some(arr) = check
            .get("expected_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if lower.contains(&sub.to_ascii_lowercase()) {
                    failures.push(format!(
                        "sanitize_html unexpectedly retained '{sub}' in '{cleaned}'"
                    ));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !cleaned.contains(sub) {
                    failures.push(format!(
                        "sanitize_html missing expected safe text '{sub}' in '{cleaned}'"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_publish_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("publish_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let vault_dir = make_temp_dir("pub_in")?;
        let out_dir = make_temp_dir("pub_out")?;
        write_vault_files(&vault_dir, files)?;

        let mut cfg = PublishConfig::default();
        if let Some(t) = check.get("site_title").and_then(serde_json::Value::as_str) {
            cfg.site_title = t.to_string();
        }
        if let Some(b) = check.get("base_url").and_then(serde_json::Value::as_str) {
            cfg.base_url = b.to_string();
        }
        if let Some(only) = check
            .get("only_publish_true")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.only_publish_true = only;
        }
        if let Some(arr) = check
            .get("include_tags")
            .and_then(serde_json::Value::as_array)
        {
            cfg.include_tags = arr
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(ToString::to_string)
                .collect();
        }
        if let Some(desc) = check
            .get("site_description")
            .and_then(serde_json::Value::as_str)
        {
            cfg.site_description = desc.to_string();
        }
        if let Some(mx) = check
            .get("rss_max_items")
            .and_then(serde_json::Value::as_u64)
        {
            cfg.rss_max_items = mx as usize;
        }
        if let Some(lg) = check
            .get("include_local_graph")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.include_local_graph = lg;
        }

        // Optional synthetic scale vault generation for publish scale gates
        if let Some(scale_n) = check.get("scale_notes").and_then(serde_json::Value::as_u64) {
            let n = scale_n as usize;
            for i in 0..n {
                let is_pub = i % 2 == 0;
                let fname = format!("Scale/Note_{i:04}.md");
                let content = if is_pub {
                    let next_pub = if i + 2 < n { i + 2 } else { 0 };
                    format!(
                        "---\ntitle: Public Note {i:04}\npublish: true\ndate: 2026-12-{:02}\ntags: [public, topic/g{}]\n---\n# Public Note {i:04}\nLinks [[Scale/Note_{next_pub:04}]].\n",
                        (i % 28) + 1,
                        i % 5
                    )
                } else {
                    format!(
                        "---\ntitle: Secret Note {i:04}\npublish: false\ntags: [public, secret]\n---\n# Secret {i:04}\nLinks [[Scale/Note_0000]]. SCALE_PRIVATE_LEAK_{i:04}\n"
                    )
                };
                let p = vault_dir.join(&fname);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, content)?;
            }
        }

        let report = publish_vault(&vault_dir, &out_dir, &cfg)?;

        if let Some(exp) = check
            .get("expected_rss_items")
            .and_then(serde_json::Value::as_u64)
        {
            if report.rss_items != exp as usize {
                failures.push(format!(
                    "publish rss_items: got {}, expected {exp}",
                    report.rss_items
                ));
            }
        }

        if let Some(exp) = check
            .get("expected_published_notes")
            .and_then(serde_json::Value::as_u64)
        {
            if report.published_notes != exp as usize {
                failures.push(format!(
                    "publish published_notes: got {}, expected {exp}",
                    report.published_notes
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_skipped_drafts")
            .and_then(serde_json::Value::as_u64)
        {
            if report.skipped_drafts != exp as usize {
                failures.push(format!(
                    "publish skipped_drafts: got {}, expected {exp}",
                    report.skipped_drafts
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_skipped_unpublished")
            .and_then(serde_json::Value::as_u64)
        {
            if report.skipped_unpublished != exp as usize {
                failures.push(format!(
                    "publish skipped_unpublished: got {}, expected {exp}",
                    report.skipped_unpublished
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_copied_assets")
            .and_then(serde_json::Value::as_u64)
        {
            if report.copied_assets != exp as usize {
                failures.push(format!(
                    "publish copied_assets: got {}, expected {exp}",
                    report.copied_assets
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_files_exist")
            .and_then(serde_json::Value::as_array)
        {
            for rel in arr.iter().filter_map(serde_json::Value::as_str) {
                if !out_dir.join(rel).is_file() {
                    failures.push(format!("publish expected file missing: {rel}"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_files_absent")
            .and_then(serde_json::Value::as_array)
        {
            for rel in arr.iter().filter_map(serde_json::Value::as_str) {
                if out_dir.join(rel).exists() {
                    failures.push(format!("publish file should be absent: {rel}"));
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (rel, needles) in map {
                let full = out_dir.join(rel);
                let Ok(content) = fs::read_to_string(&full) else {
                    failures.push(format!("publish missing readable file: {rel}"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(sub) {
                            failures.push(format!("publish[{rel}] missing '{sub}'"));
                        }
                    }
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (rel, needles) in map {
                let full = out_dir.join(rel);
                let Ok(content) = fs::read_to_string(&full) else {
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if content.contains(sub) {
                            failures.push(format!("publish[{rel}] unexpectedly contained '{sub}'"));
                        }
                    }
                }
            }
        }

        if let Some(arr) = check
            .get("expected_no_file_contains")
            .and_then(serde_json::Value::as_array)
        {
            for rel in &report.output_files {
                let Ok(content) = fs::read_to_string(out_dir.join(rel)) else {
                    continue;
                };
                for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                    if content.contains(sub) {
                        failures.push(format!(
                            "publish global leak check failed: '{rel}' contained '{sub}'"
                        ));
                    }
                }
            }
        }
        if check
            .get("expected_rss_valid_xml")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let feed = fs::read_to_string(out_dir.join("feed.xml")).unwrap_or_default();
            if !feed.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")
                || !feed.contains("<rss version=\"2.0\"")
                || !feed.contains("<channel>")
                || !feed.contains("</channel>")
                || !feed.trim_end().ends_with("</rss>")
            {
                failures.push("publish feed.xml is not valid RSS 2.0 XML".to_string());
            }
            if feed.matches("<item>").count() != feed.matches("</item>").count() {
                failures.push("publish feed.xml has unbalanced <item> tags".to_string());
            }
        }
        if let Some(order) = check
            .get("expected_rss_order")
            .and_then(serde_json::Value::as_array)
        {
            let feed = fs::read_to_string(out_dir.join("feed.xml")).unwrap_or_default();
            let mut prev = 0usize;
            for needle in order.iter().filter_map(serde_json::Value::as_str) {
                match feed.find(needle) {
                    Some(pos) if pos >= prev => prev = pos,
                    Some(pos) => failures.push(format!(
                        "publish feed.xml ordering violation for '{needle}': pos {pos} < prev {prev}"
                    )),
                    None => failures.push(format!("publish feed.xml missing '{needle}'")),
                }
            }
        }
        if check
            .get("expected_sitemap_valid_xml")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let sm = fs::read_to_string(out_dir.join("sitemap.xml")).unwrap_or_default();
            if !sm.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")
                || !sm.contains("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">")
                || !sm.trim_end().ends_with("</urlset>")
            {
                failures.push("publish sitemap.xml is not valid Sitemap 0.9 XML".to_string());
            }
        }
        if let Some(exp) = check
            .get("expected_search_index_count")
            .and_then(serde_json::Value::as_u64)
        {
            let raw = fs::read_to_string(out_dir.join("search-index.json")).unwrap_or_default();
            let v: serde_json::Value = serde_json::from_str(&raw)?;
            let got = v.as_array().map(Vec::len).unwrap_or(0);
            if got != exp as usize {
                failures.push(format!(
                    "publish search-index.json count: got {got}, expected {exp}"
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_graph_nodes_count")
            .and_then(serde_json::Value::as_u64)
        {
            let raw = fs::read_to_string(out_dir.join("graph.json")).unwrap_or_default();
            let v: serde_json::Value = serde_json::from_str(&raw)?;
            let got = v["nodes"].as_array().map(Vec::len).unwrap_or(0);
            if got != exp as usize {
                failures.push(format!(
                    "publish graph.json nodes: got {got}, expected {exp}"
                ));
            }
        }

        let _ = fs::remove_dir_all(&vault_dir);
        let _ = fs::remove_dir_all(&out_dir);
    }

    Ok(())
}

fn check_daily_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("daily_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    let vault_dir = make_temp_dir("daily")?;
    write_vault_files(&vault_dir, files)?;

    for check in checks {
        *checks_run += 1;
        let mut cfg = DailyNoteConfig::default();
        if let Some(d) = check.get("date").and_then(serde_json::Value::as_str) {
            cfg.date = Some(d.to_string());
        }
        if let Some(t) = check.get("time").and_then(serde_json::Value::as_str) {
            cfg.time = Some(t.to_string());
        }
        if let Some(f) = check.get("folder").and_then(serde_json::Value::as_str) {
            cfg.folder = f.to_string();
        }
        if let Some(tpl) = check.get("template").and_then(serde_json::Value::as_str) {
            cfg.template_path = Some(tpl.to_string());
        }
        if let Some(title) = check.get("title").and_then(serde_json::Value::as_str) {
            cfg.title = Some(title.to_string());
        }

        let res = create_or_open_daily_note(&vault_dir, &cfg)?;

        if let Some(exp_path) = check
            .get("expected_path")
            .and_then(serde_json::Value::as_str)
        {
            if res.path != exp_path {
                failures.push(format!(
                    "daily path: got '{}', expected '{exp_path}'",
                    res.path
                ));
            }
        }
        if let Some(exp_created) = check
            .get("expected_created")
            .and_then(serde_json::Value::as_bool)
        {
            if res.created != exp_created {
                failures.push(format!(
                    "daily created: got {}, expected {exp_created}",
                    res.created
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_content_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !res.content.contains(sub) {
                    failures.push(format!("daily content missing '{sub}'"));
                }
            }
        }
        if let Some(append) = check
            .get("append_after_check")
            .and_then(serde_json::Value::as_str)
        {
            let mut updated = res.content.clone();
            updated.push_str(append);
            fs::write(&res.abs_path, updated)?;
        }
    }

    let _ = fs::remove_dir_all(&vault_dir);
    Ok(())
}

fn check_doctor_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(doc) = fixture.get("doctor_checks") else {
        return Ok(());
    };
    *checks_run += 1;
    let report = doctor_vault(files);

    if let Some(exp) = doc
        .get("expected_healthy")
        .and_then(serde_json::Value::as_bool)
    {
        if report.healthy != exp {
            failures.push(format!(
                "doctor healthy: got {}, expected {exp} (report: {report:?})",
                report.healthy
            ));
        }
    }
    if let Some(exp) = doc
        .get("expected_broken_wikilinks_count")
        .and_then(serde_json::Value::as_u64)
    {
        if report.broken_wikilinks.len() != exp as usize {
            failures.push(format!(
                "doctor broken_wikilinks: got {}, expected {exp}",
                report.broken_wikilinks.len()
            ));
        }
    }
    if let Some(exp) = doc
        .get("expected_duplicate_aliases_count")
        .and_then(serde_json::Value::as_u64)
    {
        if report.duplicate_aliases.len() != exp as usize {
            failures.push(format!(
                "doctor duplicate_aliases: got {}, expected {exp}",
                report.duplicate_aliases.len()
            ));
        }
    }
    if let Some(exp) = doc
        .get("expected_invalid_yaml_count")
        .and_then(serde_json::Value::as_u64)
    {
        if report.invalid_yaml.len() != exp as usize {
            failures.push(format!(
                "doctor invalid_yaml: got {}, expected {exp} ({:?})",
                report.invalid_yaml.len(),
                report.invalid_yaml
            ));
        }
    }
    if let Some(exp) = doc
        .get("expected_orphaned_attachments")
        .and_then(sorted_string_array)
    {
        let mut got = report.orphaned_attachments.clone();
        got.sort();
        if got != exp {
            failures.push(format!(
                "doctor orphaned_attachments: got {got:?}, expected {exp:?}"
            ));
        }
    }
    if let Some(exp_val) = doc.get("expected_circular_embeds") {
        let exp: Vec<Vec<String>> = serde_json::from_value(exp_val.clone())?;
        if report.circular_embeds != exp {
            failures.push(format!(
                "doctor circular_embeds: got {:?}, expected {exp:?}",
                report.circular_embeds
            ));
        }
    }
    if let Some(exp) = doc
        .get("expected_unclosed_blocks_count")
        .and_then(serde_json::Value::as_u64)
    {
        if report.unclosed_blocks.len() != exp as usize {
            failures.push(format!(
                "doctor unclosed_blocks: got {}, expected {exp} ({:?})",
                report.unclosed_blocks.len(),
                report.unclosed_blocks
            ));
        }
    }
    if let Some(arr) = doc
        .get("expected_markdown_contains")
        .and_then(serde_json::Value::as_array)
    {
        let md = report.render_markdown();
        for sub in arr.iter().filter_map(serde_json::Value::as_str) {
            if !md.contains(sub) {
                failures.push(format!("doctor markdown report missing '{sub}'"));
            }
        }
    }

    Ok(())
}

type HttpReply = (u16, BTreeMap<String, String>, String);

fn send_http_with_headers(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<HttpReply, Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let payload = body.unwrap_or("");
    let mut extra = String::new();
    for (k, v) in headers {
        extra.push_str(&format!("{k}: {v}\r\n"));
    }
    let header = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes())?;
    if !payload.is_empty() {
        // Server may legitimately respond 413 and close before draining an oversized body.
        if let Err(err) = stream.write_all(payload.as_bytes()) {
            if !matches!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) {
                return Err(err.into());
            }
        }
    }
    let mut raw = String::new();
    if let Err(err) = stream.read_to_string(&mut raw) {
        if raw.is_empty() {
            return Err(err.into());
        }
    }
    let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut resp_headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            resp_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok((status, resp_headers, resp_body.to_string()))
}

fn lookup_json_dotted<'a>(
    root: &'a serde_json::Value,
    dotted: &str,
) -> Option<&'a serde_json::Value> {
    let mut cur = root;
    for seg in dotted.split('.') {
        if let Ok(idx) = seg.parse::<usize>() {
            cur = cur.get(idx)?;
        } else {
            cur = cur.get(seg)?;
        }
    }
    Some(cur)
}

fn read_peak_rss_mb() -> f64 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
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

fn run_bench(notes: usize) -> Result<(), Box<dyn std::error::Error>> {
    let manifest: Manifest = serde_json::from_str(&fs::read_to_string("parity/manifest.json")?)?;
    let fixture_count = manifest.cases.len();
    let t0 = Instant::now();
    for _ in 0..3 {
        run_verify(true, false)?;
    }
    println!(
        "3 full {fixture_count}-fixture parity corpus iterations completed in {:.2} ms ({:.2} ms/run)",
        t0.elapsed().as_secs_f64() * 1000.0,
        t0.elapsed().as_secs_f64() * 1000.0 / 3.0
    );

    let tmp_dir = make_temp_dir("bench")?;
    let gen = generate_synthetic_vault(&tmp_dir, notes)?;

    let idx_t0 = Instant::now();
    let idx = index_directory(&tmp_dir)?;
    let cold_index_ms = idx_t0.elapsed().as_secs_f64() * 1000.0;
    let note_count = idx.note_count;
    let resolved_links = idx.resolved_links;

    let dv_table_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE status, priority FROM #topic/t3 WHERE status = "active" AND priority <= 2 SORT priority ASC LIMIT 50"#,
    )?;
    let dv_table_ms = dv_table_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_task_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TASK FROM #topic/t2 WHERE !completed AND due <= "2026-12-15" SORT due ASC LIMIT 50"#,
    )?;
    let dv_task_ms = dv_task_t0.elapsed().as_secs_f64() * 1000.0;

    let dv_group_t0 = Instant::now();
    let _ = idx.query_dataview(
        r#"TABLE length(rows) AS count FROM "Projects" GROUP BY status SORT count DESC"#,
    )?;
    let dv_group_ms = dv_group_t0.elapsed().as_secs_f64() * 1000.0;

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

    let pr_t0 = Instant::now();
    let gcfg = GraphAnalyticsConfig {
        include_cluster_nodes: false,
        ..GraphAnalyticsConfig::default()
    };
    let _ = idx.graph_analytics(&gcfg);
    let pagerank_ms = pr_t0.elapsed().as_secs_f64() * 1000.0;

    drop(idx);

    let fts_t0 = Instant::now();
    let mut store = VaultStore::open(&tmp_dir)?;
    let _ = store.refresh()?;
    let fts5_cold_ms = fts_t0.elapsed().as_secs_f64() * 1000.0;

    // Modify 10 files and measure both targeted watcher refresh and full-vault metadata scan refresh
    let mod_n = notes.min(10);
    let mut mod_paths = Vec::with_capacity(mod_n);
    for i in 0..mod_n {
        let (rel, mut content) = render_synthetic_note(i, notes);
        content.push_str("\nIncremental sentinel bench_needle_50k.\n");
        fs::write(tmp_dir.join(&rel), content)?;
        mod_paths.push(rel);
    }
    let inc_watch_t0 = Instant::now();
    let _ = store.refresh_paths(&mod_paths)?;
    let inc_watcher_ms = inc_watch_t0.elapsed().as_secs_f64() * 1000.0;

    // Modify 10 more files and run full directory metadata scan refresh
    for i in mod_n..(mod_n * 2).min(notes) {
        let (rel, mut content) = render_synthetic_note(i, notes);
        content.push_str("\nFull-scan incremental sentinel bench_scan_50k.\n");
        fs::write(tmp_dir.join(&rel), content)?;
    }
    let inc_scan_t0 = Instant::now();
    let scan_stats = store.refresh()?;
    let inc_scan_ms = inc_scan_t0.elapsed().as_secs_f64() * 1000.0;

    // FTS5 BM25 search p50 / p95 over 50 queries
    let queries = [
        "bench_needle_50k",
        "bench_scan_50k",
        "Synthetic benchmark callout",
        "Note_00123",
        "topic/t4",
    ];
    let mut q_ms = Vec::with_capacity(50);
    for i in 0..50usize {
        let q = queries[i % queries.len()];
        let qt = Instant::now();
        let _ = store.search_fts(q, 20)?;
        q_ms.push(qt.elapsed().as_secs_f64() * 1000.0);
    }
    q_ms.sort_by(|a, b| a.total_cmp(b));
    let p50_ms = q_ms[q_ms.len() / 2];
    let p95_ms = q_ms[(q_ms.len() * 95) / 100];
    let peak_rss_mb = read_peak_rss_mb();

    drop(store);
    let _ = fs::remove_dir_all(&tmp_dir);

    let throughput = if cold_index_ms > 0.0 {
        (note_count as f64) / (cold_index_ms / 1000.0)
    } else {
        0.0
    };
    println!(
        "Scale benchmark ({} notes, {:.2} MB):",
        note_count,
        gen.total_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  Cold parallel index:        {:.2} ms ({:.0} notes/sec, {} resolved links)",
        cold_index_ms, throughput, resolved_links
    );
    println!("  SQLite FTS5 cold build:     {:.2} ms", fts5_cold_ms);
    println!("  Incremental 10-file watch:  {:.2} ms", inc_watcher_ms);
    println!(
        "  Incremental 10-file scan:   {:.2} ms (updated={}, skipped={})",
        inc_scan_ms, scan_stats.added_or_updated, scan_stats.unchanged_skipped
    );
    println!(
        "  FTS5 BM25 search latency:   p50={:.3} ms, p95={:.3} ms",
        p50_ms, p95_ms
    );
    println!(
        "  Dataview query latency:     TABLE={:.2} ms, TASK={:.2} ms, GROUP BY={:.2} ms",
        dv_table_ms, dv_task_ms, dv_group_ms
    );
    println!("  Obsidian .base view query:  {:.2} ms", base_view_ms);
    println!("  Knowledge Graph PageRank:   {:.2} ms", pagerank_ms);
    println!("  Peak RSS (VmHWM):           {:.2} MB", peak_rss_mb);
    Ok(())
}

fn check_base_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("base_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let base_path = check
            .get("base_path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Inline.base");
        let view_name = check.get("view").and_then(serde_json::Value::as_str);
        let via_sqlite = check
            .get("via_sqlite")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let eval_res = if let Some(yaml) = check.get("yaml").and_then(serde_json::Value::as_str) {
            idx.evaluate_base_yaml(base_path, yaml, view_name)
        } else if via_sqlite {
            let dir = make_temp_dir("base_sql")?;
            write_vault_files(&dir, files)?;
            let mut store = VaultStore::open(&dir)?;
            let _ = store.refresh()?;
            let r = store.evaluate_base(base_path, view_name);
            drop(store);
            let _ = fs::remove_dir_all(&dir);
            r
        } else if idx.bases.contains_key(base_path) {
            idx.evaluate_base(base_path, view_name)
        } else if let Some(raw_yaml) = files.get(base_path) {
            parse_base(base_path, raw_yaml).and_then(|doc| {
                obsidian_rs_core::evaluate_base_view(&doc, view_name, &idx.notes, &idx.graph)
            })
        } else {
            idx.evaluate_base(base_path, view_name)
        };

        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match eval_res {
                Ok(ok) => failures.push(format!(
                    "base({base_path}): expected error containing '{exp_err}', got Ok({} rows)",
                    ok.rows.len()
                )),
                Err(err) => {
                    let msg = err.to_string();
                    if !msg.to_lowercase().contains(&exp_err.to_lowercase()) {
                        failures.push(format!(
                            "base({base_path}): error '{msg}' did not contain '{exp_err}'"
                        ));
                    }
                }
            }
            continue;
        }

        let res = match eval_res {
            Ok(r) => r,
            Err(err) => {
                failures.push(format!("base({base_path}): unexpected error: {err}"));
                continue;
            }
        };

        if let Some(exp_type) = check
            .get("expected_view_type")
            .and_then(serde_json::Value::as_str)
        {
            if res.view_type.as_str() != exp_type {
                failures.push(format!(
                    "base({base_path}) view_type: got '{}', expected '{exp_type}'",
                    res.view_type.as_str()
                ));
            }
        }
        if let Some(exp_name) = check
            .get("expected_view_name")
            .and_then(serde_json::Value::as_str)
        {
            if res.view_name != exp_name {
                failures.push(format!(
                    "base({base_path}) view_name: got '{}', expected '{exp_name}'",
                    res.view_name
                ));
            }
        }
        if let Some(exp_cols) = check.get("expected_columns") {
            let exp: Vec<String> = serde_json::from_value(exp_cols.clone())?;
            if res.columns != exp {
                failures.push(format!(
                    "base({base_path}) columns: got {:?}, expected {exp:?}",
                    res.columns
                ));
            }
        }
        if let Some(exp_labels) = check.get("expected_column_labels") {
            let exp: Vec<String> = serde_json::from_value(exp_labels.clone())?;
            if res.column_labels != exp {
                failures.push(format!(
                    "base({base_path}) column_labels: got {:?}, expected {exp:?}",
                    res.column_labels
                ));
            }
        }
        if let Some(exp_files) = check.get("expected_files") {
            let exp: Vec<String> = serde_json::from_value(exp_files.clone())?;
            let got: Vec<String> = res.rows.iter().map(|r| r.file.clone()).collect();
            if got != exp {
                failures.push(format!(
                    "base({base_path}) files: got {got:?}, expected {exp:?}"
                ));
            }
        }
        if let Some(exp_count) = check
            .get("expected_count")
            .and_then(serde_json::Value::as_u64)
        {
            if res.rows.len() != exp_count as usize {
                failures.push(format!(
                    "base({base_path}) row count: got {}, expected {exp_count}",
                    res.rows.len()
                ));
            }
        }
        if let Some(exp_total) = check
            .get("expected_total_matched")
            .and_then(serde_json::Value::as_u64)
        {
            if res.total_matched != exp_total as usize {
                failures.push(format!(
                    "base({base_path}) total_matched: got {}, expected {exp_total}",
                    res.total_matched
                ));
            }
        }
        if let Some(exp_rows) = check.get("expected_rows") {
            let got_cells: Vec<&Vec<obsidian_rs_core::YamlValue>> =
                res.rows.iter().map(|r| &r.cells).collect();
            let got_json = serde_json::to_value(&got_cells)?;
            if &got_json != exp_rows {
                failures.push(format!(
                    "base({base_path}) rows: got {got_json}, expected {exp_rows}"
                ));
            }
        }
        if let Some(exp_groups) = check
            .get("expected_groups")
            .and_then(serde_json::Value::as_array)
        {
            let got_groups: Vec<serde_json::Value> = res
                .groups
                .iter()
                .map(|g| serde_json::json!({ "key": g.key, "count": g.count }))
                .collect();
            if &got_groups != exp_groups {
                failures.push(format!(
                    "base({base_path}) groups: got {got_groups:?}, expected {exp_groups:?}"
                ));
            }
        }
        if let Some(subs) = check
            .get("expected_html_contains")
            .and_then(serde_json::Value::as_array)
        {
            let html = render_base_view_to_html(&res, &RenderOptions::default());
            for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                if !html.contains(sub) {
                    failures.push(format!("base({base_path}) html missing '{sub}'"));
                }
            }
        }
        if let Some(subs) = check
            .get("expected_html_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            let html = render_base_view_to_html(&res, &RenderOptions::default());
            for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                if html.contains(sub) {
                    failures.push(format!(
                        "base({base_path}) html unexpectedly contained '{sub}'"
                    ));
                }
            }
        }
        if let Some(subs) = check
            .get("expected_markdown_contains")
            .and_then(serde_json::Value::as_array)
        {
            let md = res.render_markdown();
            for sub in subs.iter().filter_map(serde_json::Value::as_str) {
                if !md.contains(sub) {
                    failures.push(format!("base({base_path}) markdown missing '{sub}'"));
                }
            }
        }
    }

    Ok(())
}

fn check_graph_analytics_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(gcheck) = fixture.get("graph_analytics_checks") else {
        return Ok(());
    };
    *checks_run += 1;

    let mut cfg = GraphAnalyticsConfig::default();
    if let Some(top) = gcheck.get("top_n").and_then(serde_json::Value::as_u64) {
        cfg.top_n = top as usize;
    }
    if let Some(d) = gcheck.get("damping").and_then(serde_json::Value::as_f64) {
        cfg.damping = d;
    }

    let t0 = Instant::now();
    let report = idx.graph_analytics(&cfg);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if let Some(max_ms) = gcheck
        .get("max_analytics_ms")
        .and_then(serde_json::Value::as_f64)
    {
        let limit = if cfg!(debug_assertions) {
            max_ms * 5.0
        } else {
            max_ms
        };
        if elapsed_ms > limit {
            failures.push(format!(
                "graph_analytics latency {elapsed_ms:.2}ms exceeded {limit:.2}ms"
            ));
        }
    }

    if let Some(exp_order) = gcheck.get("expected_top_pagerank_prefix") {
        let exp: Vec<String> = serde_json::from_value(exp_order.clone())?;
        let got: Vec<String> = report
            .top_pagerank
            .iter()
            .take(exp.len())
            .map(|e| e.path.clone())
            .collect();
        if got != exp {
            failures.push(format!(
                "graph_analytics top_pagerank prefix: got {got:?}, expected {exp:?}"
            ));
        }
    }

    if let Some(exp_sum) = gcheck
        .get("expected_pagerank_sum_approx")
        .and_then(serde_json::Value::as_f64)
    {
        if (report.pagerank_sum - exp_sum).abs() > 1e-5 {
            failures.push(format!(
                "graph_analytics pagerank_sum: got {}, expected ~{exp_sum}",
                report.pagerank_sum
            ));
        }
    }

    if let Some(exp_cc) = gcheck
        .get("expected_cluster_count")
        .and_then(serde_json::Value::as_u64)
    {
        if report.cluster_count != exp_cc as usize {
            failures.push(format!(
                "graph_analytics cluster_count: got {}, expected {exp_cc}",
                report.cluster_count
            ));
        }
    }

    if let Some(exp_largest) = gcheck
        .get("expected_largest_cluster_size")
        .and_then(serde_json::Value::as_u64)
    {
        if report.largest_cluster_size != exp_largest as usize {
            failures.push(format!(
                "graph_analytics largest_cluster_size: got {}, expected {exp_largest}",
                report.largest_cluster_size
            ));
        }
    }

    if let Some(exp_clusters) = gcheck
        .get("expected_clusters")
        .and_then(serde_json::Value::as_array)
    {
        if report.clusters.len() != exp_clusters.len() {
            failures.push(format!(
                "graph_analytics clusters len: got {}, expected {}",
                report.clusters.len(),
                exp_clusters.len()
            ));
        } else {
            for (got_c, exp_c) in report.clusters.iter().zip(exp_clusters.iter()) {
                if let Some(sz) = exp_c.get("size").and_then(serde_json::Value::as_u64) {
                    if got_c.size != sz as usize {
                        failures.push(format!(
                            "cluster[{}] size: got {}, expected {sz}",
                            got_c.id, got_c.size
                        ));
                    }
                }
                if let Some(hub) = exp_c.get("hub").and_then(serde_json::Value::as_str) {
                    if got_c.hub != hub {
                        failures.push(format!(
                            "cluster[{}] hub: got '{}', expected '{hub}'",
                            got_c.id, got_c.hub
                        ));
                    }
                }
                if let Some(nodes_val) = exp_c.get("nodes") {
                    let exp_nodes: Vec<String> = serde_json::from_value(nodes_val.clone())?;
                    if got_c.nodes != exp_nodes {
                        failures.push(format!(
                            "cluster[{}] nodes: got {:?}, expected {exp_nodes:?}",
                            got_c.id, got_c.nodes
                        ));
                    }
                }
                if let Some(top_tag) = exp_c.get("top_tag").and_then(serde_json::Value::as_str) {
                    if got_c.top_tags.first().map(|t| t.tag.as_str()) != Some(top_tag) {
                        failures.push(format!(
                            "cluster[{}] top_tag: got {:?}, expected '{top_tag}'",
                            got_c.id, got_c.top_tags
                        ));
                    }
                }
            }
        }
    }

    if let Some(exp_bridges) = gcheck.get("expected_bridges") {
        let exp: Vec<Vec<String>> = serde_json::from_value(exp_bridges.clone())?;
        let got: Vec<Vec<String>> = report
            .bridges
            .iter()
            .map(|b| vec![b.from.clone(), b.to.clone()])
            .collect();
        if got != exp {
            failures.push(format!(
                "graph_analytics bridges: got {got:?}, expected {exp:?}"
            ));
        }
    }

    if let Some(exp_cuts) = gcheck
        .get("expected_articulation_points")
        .and_then(sorted_string_array)
    {
        let mut got = report.articulation_points.clone();
        got.sort();
        if got != exp_cuts {
            failures.push(format!(
                "graph_analytics articulation_points: got {got:?}, expected {exp_cuts:?}"
            ));
        }
    }

    if let Some(exp_hub) = gcheck
        .get("expected_top_hub")
        .and_then(serde_json::Value::as_str)
    {
        if report.top_hubs.first().map(|h| h.path.as_str()) != Some(exp_hub) {
            failures.push(format!(
                "graph_analytics top_hub: got {:?}, expected '{exp_hub}'",
                report.top_hubs.first().map(|h| &h.path)
            ));
        }
    }

    if let Some(exp_orphans) = gcheck.get("expected_orphans").and_then(sorted_string_array) {
        let mut got = report.orphans.clone();
        got.sort();
        if got != exp_orphans {
            failures.push(format!(
                "graph_analytics orphans: got {got:?}, expected {exp_orphans:?}"
            ));
        }
    }

    if let Some(exp_unres) = gcheck
        .get("expected_unresolved_report")
        .and_then(serde_json::Value::as_array)
    {
        let got: Vec<serde_json::Value> = report
            .unresolved_links
            .iter()
            .map(|u| serde_json::json!({ "target": u.target, "count": u.count }))
            .collect();
        if &got != exp_unres {
            failures.push(format!(
                "graph_analytics unresolved_report: got {got:?}, expected {exp_unres:?}"
            ));
        }
    }

    if let Some(paths) = gcheck
        .get("shortest_paths")
        .and_then(serde_json::Value::as_array)
    {
        for sp in paths {
            *checks_run += 1;
            let from = sp
                .get("from")
                .and_then(serde_json::Value::as_str)
                .ok_or("shortest_path missing from")?;
            let to = sp
                .get("to")
                .and_then(serde_json::Value::as_str)
                .ok_or("shortest_path missing to")?;
            let undir = sp
                .get("undirected")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let res = idx.shortest_path(from, to, undir);

            if let Some(exp_found) = sp
                .get("expected_found")
                .and_then(serde_json::Value::as_bool)
            {
                if res.found != exp_found {
                    failures.push(format!(
                        "shortest_path({from}->{to}, undir={undir}) found: got {}, expected {exp_found}",
                        res.found
                    ));
                }
            }
            if let Some(exp_hops) = sp.get("expected_hops").and_then(serde_json::Value::as_u64) {
                if res.hops != exp_hops as usize {
                    failures.push(format!(
                        "shortest_path({from}->{to}) hops: got {}, expected {exp_hops}",
                        res.hops
                    ));
                }
            }
            if let Some(exp_path) = sp.get("expected_path") {
                let exp: Vec<String> = serde_json::from_value(exp_path.clone())?;
                if res.path != exp {
                    failures.push(format!(
                        "shortest_path({from}->{to}) path: got {:?}, expected {exp:?}",
                        res.path
                    ));
                }
            }
        }
    }

    Ok(())
}

fn check_watch_daemon_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(wcheck) = fixture.get("watch_daemon_checks") else {
        return Ok(());
    };
    *checks_run += 1;

    let dir = make_temp_dir("watch")?;
    write_vault_files(&dir, files)?;

    let debounce_ms = wcheck
        .get("debounce_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(40);
    let mut cfg = WatchConfig::new(&dir);
    cfg.debounce_ms = debounce_ms;
    let daemon = start_vault_watch(cfg)?;

    let mut observed: Vec<(String, String)> = Vec::new();
    if let Some(steps) = wcheck.get("steps").and_then(serde_json::Value::as_array) {
        for step in steps {
            let op = step
                .get("op")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("write");
            match op {
                "write" => {
                    let rel = step
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .ok_or("watch write step missing path")?;
                    let content = step
                        .get("content")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    let full = dir.join(rel);
                    if let Some(parent) = full.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&full, content)?;
                }
                "delete" => {
                    let rel = step
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .ok_or("watch delete step missing path")?;
                    let full = dir.join(rel);
                    if full.exists() {
                        fs::remove_file(&full)?;
                    }
                }
                "rename" => {
                    let from = step
                        .get("from")
                        .and_then(serde_json::Value::as_str)
                        .ok_or("watch rename step missing from")?;
                    let to = step
                        .get("to")
                        .and_then(serde_json::Value::as_str)
                        .ok_or("watch rename step missing to")?;
                    let to_full = dir.join(to);
                    if let Some(parent) = to_full.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::rename(dir.join(from), &to_full)?;
                }
                _ => {}
            }

            // Collect debounced batch for this step
            if let Some(batch) = daemon.recv_timeout(Duration::from_secs(3)) {
                for ev in batch.events {
                    observed.push((ev.event.as_str().to_string(), ev.path));
                }
            }
            // Drain any trailing split batch within a brief window
            while let Some(extra) = daemon.recv_timeout(Duration::from_millis(100)) {
                for ev in extra.events {
                    observed.push((ev.event.as_str().to_string(), ev.path));
                }
            }
        }
    }

    daemon.shutdown();

    if let Some(exp_events) = wcheck
        .get("expected_events")
        .and_then(serde_json::Value::as_array)
    {
        for item in exp_events {
            let kind = item
                .get("event")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let path = item
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !observed.iter().any(|(k, p)| k == kind && p == path) {
                failures.push(format!(
                    "watch_daemon missing event ({kind}, {path}); observed={observed:?}"
                ));
            }
        }
    }

    // Verify SQLite WAL state directly after watcher stops (without calling refresh!)
    let store = VaultStore::open(&dir)?;
    if let Some(exp_notes) = wcheck
        .get("expected_store_note_count")
        .and_then(serde_json::Value::as_u64)
    {
        if store.note_count() != exp_notes as usize {
            failures.push(format!(
                "watch_daemon store.note_count: got {}, expected {exp_notes}",
                store.note_count()
            ));
        }
    }
    if let Some(exp_canvases) = wcheck
        .get("expected_store_canvas_count")
        .and_then(serde_json::Value::as_u64)
    {
        if store.canvas_count() != exp_canvases as usize {
            failures.push(format!(
                "watch_daemon store.canvas_count: got {}, expected {exp_canvases}",
                store.canvas_count()
            ));
        }
    }
    if let Some(exp_bases) = wcheck
        .get("expected_store_base_count")
        .and_then(serde_json::Value::as_u64)
    {
        if store.base_count() != exp_bases as usize {
            failures.push(format!(
                "watch_daemon store.base_count: got {}, expected {exp_bases}",
                store.base_count()
            ));
        }
    }
    if let Some(fts_checks) = wcheck
        .get("post_fts_checks")
        .and_then(serde_json::Value::as_array)
    {
        for fc in fts_checks {
            verify_fts5_query(&store, fc, failures)?;
        }
    }

    drop(store);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_merge_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("merge_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let base = check
            .get("base")
            .and_then(serde_json::Value::as_str)
            .ok_or("merge_check missing base")?;
        let ours = check
            .get("ours")
            .and_then(serde_json::Value::as_str)
            .ok_or("merge_check missing ours")?;
        let theirs = check
            .get("theirs")
            .and_then(serde_json::Value::as_str)
            .ok_or("merge_check missing theirs")?;
        let mut opts = MergeOptions::default();
        if let Some(lbl) = check.get("ours_label").and_then(serde_json::Value::as_str) {
            opts.ours_label = lbl.to_string();
        }
        if let Some(lbl) = check
            .get("theirs_label")
            .and_then(serde_json::Value::as_str)
        {
            opts.theirs_label = lbl.to_string();
        }
        if let Some(sb) = check.get("show_base").and_then(serde_json::Value::as_bool) {
            opts.show_base = sb;
        }
        let res = merge_markdown_three_way(base, ours, theirs, &opts);

        if let Some(exp) = check
            .get("expected_has_conflicts")
            .and_then(serde_json::Value::as_bool)
        {
            if res.has_conflicts != exp {
                failures.push(format!(
                    "merge has_conflicts: got {}, expected {exp} (conflicts={:?})",
                    res.has_conflicts, res.conflicts
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_frontmatter_conflicts")
            .and_then(serde_json::Value::as_u64)
        {
            if res.frontmatter_conflicts != exp as usize {
                failures.push(format!(
                    "merge frontmatter_conflicts: got {}, expected {exp}",
                    res.frontmatter_conflicts
                ));
            }
        }
        if let Some(exp) = check
            .get("expected_body_conflicts")
            .and_then(serde_json::Value::as_u64)
        {
            if res.body_conflicts != exp as usize {
                failures.push(format!(
                    "merge body_conflicts: got {}, expected {exp}",
                    res.body_conflicts
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_merged_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !res.merged.contains(sub) {
                    failures.push(format!(
                        "merge output missing expected substring '{sub}' in:\n{}",
                        res.merged
                    ));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_merged_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if res.merged.contains(sub) {
                    failures.push(format!("merge output unexpectedly contained '{sub}'"));
                }
            }
        }
    }
    Ok(())
}

fn check_snapshot_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("snapshot_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let kind = check
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("disk_roundtrip");
        let passphrase = check
            .get("passphrase")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("test-passphrase");
        let create_opts = SnapshotCreateOptions {
            kdf_iterations: 1_000,
            ..SnapshotCreateOptions::default()
        };

        match kind {
            "disk_roundtrip" => {
                let dir = make_temp_dir("snap_rt")?;
                let src = dir.join("src");
                let dst = dir.join("dst");
                let snap = dir.join("vault.obrsnap");
                fs::create_dir_all(&src)?;
                write_vault_files(&src, files)?;
                // Also drop a hidden dotfile to prove hidden files are excluded
                fs::create_dir_all(src.join(".obsidian"))?;
                fs::write(src.join(".obsidian/cache.json"), "{}")?;

                let crep = create_encrypted_snapshot(&src, &snap, passphrase, &create_opts)?;
                if let Some(exp_n) = check
                    .get("expected_file_count")
                    .and_then(serde_json::Value::as_u64)
                {
                    if crep.file_count != exp_n as usize {
                        failures.push(format!(
                            "snapshot create file_count: got {}, expected {exp_n}",
                            crep.file_count
                        ));
                    }
                }
                let vrep = verify_encrypted_snapshot(
                    &snap,
                    passphrase,
                    &SnapshotRestoreOptions::default(),
                )?;
                if !vrep.verified {
                    failures.push("snapshot verify returned verified=false".to_string());
                }
                let rrep = restore_encrypted_snapshot(
                    &snap,
                    &dst,
                    passphrase,
                    &SnapshotRestoreOptions::default(),
                )?;
                if rrep.file_count != crep.file_count {
                    failures.push(format!(
                        "snapshot restore file_count mismatch: {} vs {}",
                        rrep.file_count, crep.file_count
                    ));
                }
                for (rel, expected_content) in files {
                    let restored_path = dst.join(rel);
                    let got = fs::read_to_string(&restored_path).unwrap_or_default();
                    if &got != expected_content {
                        failures.push(format!("snapshot restored mismatch on {rel}"));
                    }
                }
                if dst.join(".obsidian/cache.json").exists() {
                    failures.push("snapshot unexpectedly restored hidden .obsidian file".into());
                }
                // Second restore without overwrite_existing must fail
                if restore_encrypted_snapshot(
                    &snap,
                    &dst,
                    passphrase,
                    &SnapshotRestoreOptions::default(),
                )
                .is_ok()
                {
                    failures.push("snapshot restore unexpectedly overwrote existing files".into());
                }
                let _ = fs::remove_dir_all(&dir);
            }
            "tamper_and_auth" => {
                let raw_files: BTreeMap<String, Vec<u8>> = files
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
                    .collect();
                let (blob, _) =
                    create_encrypted_snapshot_bytes(&raw_files, passphrase, &create_opts)?;

                // Wrong passphrase
                if decrypt_snapshot_bytes(&blob, "wrong-pass", &SnapshotRestoreOptions::default())
                    .is_ok()
                {
                    failures.push("snapshot accepted wrong passphrase".into());
                }
                // Ciphertext / tag flip
                let mut flipped_ct = blob.clone();
                if let Some(last) = flipped_ct.last_mut() {
                    *last ^= 0x01;
                }
                if decrypt_snapshot_bytes(
                    &flipped_ct,
                    passphrase,
                    &SnapshotRestoreOptions::default(),
                )
                .is_ok()
                {
                    failures.push("snapshot accepted tampered ciphertext/tag".into());
                }
                // Header AAD flip (salt/iterations byte)
                let mut flipped_hdr = blob.clone();
                if let Some(b) = flipped_hdr.get_mut(20) {
                    *b ^= 0x80;
                }
                if decrypt_snapshot_bytes(
                    &flipped_hdr,
                    passphrase,
                    &SnapshotRestoreOptions::default(),
                )
                .is_ok()
                {
                    failures.push("snapshot accepted tampered AAD header".into());
                }
                // Truncated blob
                let trunc = blob.get(..24).unwrap_or(&[]);
                if decrypt_snapshot_bytes(trunc, passphrase, &SnapshotRestoreOptions::default())
                    .is_ok()
                {
                    failures.push("snapshot accepted truncated blob".into());
                }
            }
            "zip_bomb_and_traversal" => {
                // 1. Path traversal inside authenticated archive
                for bad_path in ["../escape.md", "/etc/passwd", ".git/config", "a\\..\\b.md"] {
                    let raw = pack_unvalidated_archive_for_test(&[(bad_path, b"evil")]);
                    let blob = encrypt_raw_archive_payload(&raw, passphrase, &create_opts)?;
                    if decrypt_snapshot_bytes(&blob, passphrase, &SnapshotRestoreOptions::default())
                        .is_ok()
                    {
                        failures.push(format!(
                            "snapshot accepted malicious archive path '{bad_path}'"
                        ));
                    }
                }
                // 2. Zip bomb exceeding max_total_bytes and max_compression_ratio
                let zeroes = vec![0u8; 2 * 1024 * 1024];
                let raw_bomb = pack_unvalidated_archive_for_test(&[("bomb.bin", &zeroes)]);
                let bomb_blob = encrypt_raw_archive_payload(&raw_bomb, passphrase, &create_opts)?;
                let tight_size = SnapshotRestoreOptions {
                    max_total_bytes: 256 * 1024,
                    ..SnapshotRestoreOptions::default()
                };
                if decrypt_snapshot_bytes(&bomb_blob, passphrase, &tight_size).is_ok() {
                    failures.push("snapshot failed to reject zip-bomb via max_total_bytes".into());
                }
                let tight_ratio = SnapshotRestoreOptions {
                    max_total_bytes: 4 * 1024 * 1024,
                    max_compression_ratio: 50,
                    ..SnapshotRestoreOptions::default()
                };
                if decrypt_snapshot_bytes(&bomb_blob, passphrase, &tight_ratio).is_ok() {
                    failures.push(
                        "snapshot failed to reject zip-bomb via max_compression_ratio".into(),
                    );
                }
                // 3. Symlink escape on disk restore
                #[cfg(unix)]
                {
                    let dir = make_temp_dir("snap_symlink")?;
                    let outside = dir.join("outside");
                    let target = dir.join("target");
                    fs::create_dir_all(&outside)?;
                    fs::create_dir_all(&target)?;
                    std::os::unix::fs::symlink(&outside, target.join("Sub"))?;

                    let mut map = BTreeMap::new();
                    map.insert("Sub/Secret.md".to_string(), b"escaped".to_vec());
                    let (blob, _) =
                        create_encrypted_snapshot_bytes(&map, passphrase, &create_opts)?;
                    let snap = dir.join("s.obrsnap");
                    fs::write(&snap, blob)?;
                    if restore_encrypted_snapshot(
                        &snap,
                        &target,
                        passphrase,
                        &SnapshotRestoreOptions {
                            overwrite_existing: true,
                            ..SnapshotRestoreOptions::default()
                        },
                    )
                    .is_ok()
                    {
                        failures.push("snapshot restore allowed symlink escape".into());
                    }
                    if outside.join("Secret.md").exists() {
                        failures.push("snapshot restore wrote outside target via symlink".into());
                    }
                    let _ = fs::remove_dir_all(&dir);
                }
            }
            other => {
                failures.push(format!("unknown snapshot_check kind: {other}"));
            }
        }
    }
    Ok(())
}

fn check_templater_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("templater_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        if let Some(inline_tpl) = check.get("template").and_then(serde_json::Value::as_str) {
            let title = check
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Untitled");
            let date = check
                .get("date")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("2026-12-09");
            let time = check
                .get("time")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("09:00");
            let rel_path = check
                .get("file_path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Note.md");
            let ctx = TemplateContext::new(title, date, time).with_vault_path(rel_path);
            let res = expand_template_with_metadata(inline_tpl, &ctx);

            if let Some(arr) = check
                .get("expected_contains")
                .and_then(serde_json::Value::as_array)
            {
                for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                    if !res.content.contains(sub) {
                        failures.push(format!("templater missing '{sub}' in:\n{}", res.content));
                    }
                }
            }
            if let Some(arr) = check
                .get("expected_not_contains")
                .and_then(serde_json::Value::as_array)
            {
                for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                    if res.content.contains(sub) {
                        failures.push(format!("templater unexpectedly contained '{sub}'"));
                    }
                }
            }
            if let Some(exp_line) = check
                .get("expected_cursor_line")
                .and_then(serde_json::Value::as_u64)
            {
                if res.cursor_line != Some(exp_line as usize) {
                    failures.push(format!(
                        "templater cursor_line: got {:?}, expected Some({exp_line})",
                        res.cursor_line
                    ));
                }
            }
            continue;
        }

        // Disk `create_note_from_template` check
        let dir = make_temp_dir("templater")?;
        write_vault_files(&dir, files)?;

        let note_path = check
            .get("note_path")
            .and_then(serde_json::Value::as_str)
            .ok_or("templater disk check missing note_path")?;
        let mut cfg = NewNoteConfig::new(note_path);
        cfg.template = check
            .get("template_name")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        cfg.title = check
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        cfg.date = check
            .get("date")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        cfg.time = check
            .get("time")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        cfg.overwrite = check
            .get("overwrite")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if let Some(props) = check
            .get("frontmatter_props")
            .and_then(serde_json::Value::as_object)
        {
            for (k, v) in props {
                let yv: YamlValue = serde_json::from_value(v.clone())?;
                cfg.frontmatter_props.insert(k.clone(), yv);
            }
        }

        let res = create_note_from_template(&dir, &cfg);
        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "templater expected error containing '{exp_err}', got Ok"
                )),
                Err(e) => {
                    if !e.to_string().contains(exp_err) {
                        failures.push(format!("templater error '{e}' missing '{exp_err}'"));
                    }
                }
            }
            let _ = fs::remove_dir_all(&dir);
            continue;
        }

        let created = match res {
            Ok(c) => c,
            Err(e) => {
                failures.push(format!("templater create_note failed: {e}"));
                let _ = fs::remove_dir_all(&dir);
                continue;
            }
        };

        if let Some(exp_path) = check
            .get("expected_path")
            .and_then(serde_json::Value::as_str)
        {
            if created.path != exp_path {
                failures.push(format!(
                    "templater path: got {}, expected {exp_path}",
                    created.path
                ));
            }
        }
        if let Some(exp_has_cursor) = check
            .get("expected_has_cursor")
            .and_then(serde_json::Value::as_bool)
        {
            if created.cursor_offset.is_some() != exp_has_cursor {
                failures.push(format!(
                    "templater has_cursor: got {}, expected {exp_has_cursor}",
                    created.cursor_offset.is_some()
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !created.content.contains(sub) {
                    failures.push(format!(
                        "templater created note missing '{sub}' in:\n{}",
                        created.content
                    ));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if created.content.contains(sub) {
                    failures.push(format!(
                        "templater created note unexpectedly contained '{sub}'"
                    ));
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
    Ok(())
}

fn check_refactor_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("refactor_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let kind = check
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or("refactor_check missing kind")?;
        let old_val = check
            .get("old")
            .and_then(serde_json::Value::as_str)
            .ok_or("refactor_check missing old")?;
        let new_val = check
            .get("new")
            .and_then(serde_json::Value::as_str)
            .ok_or("refactor_check missing new")?;
        let dry_run = check
            .get("dry_run")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let mut working = files.clone();
        let res = match kind {
            "tag" => apply_refactor_tag_in_memory(&mut working, old_val, new_val, dry_run),
            "prop" => apply_refactor_prop_in_memory(&mut working, old_val, new_val, dry_run),
            other => {
                failures.push(format!("unknown refactor kind: {other}"));
                continue;
            }
        };

        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "refactor({kind} {old_val}->{new_val}) expected error '{exp_err}', got Ok"
                )),
                Err(e) => {
                    if !e.to_string().contains(exp_err) {
                        failures.push(format!("refactor error '{e}' missing '{exp_err}'"));
                    }
                }
            }
            continue;
        }

        let report = match res {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("refactor({kind}) failed: {e}"));
                continue;
            }
        };

        if let Some(exp_files) = check
            .get("expected_files_modified")
            .and_then(sorted_string_array)
        {
            let mut got = report.files_modified.clone();
            got.sort();
            if got != exp_files {
                failures.push(format!(
                    "refactor files_modified: got {got:?}, expected {exp_files:?}"
                ));
            }
        }
        if let Some(exp_total) = check
            .get("expected_min_replacements")
            .and_then(serde_json::Value::as_u64)
        {
            if report.total_replacements < exp_total as usize {
                failures.push(format!(
                    "refactor total_replacements: got {}, expected >= {exp_total}",
                    report.total_replacements
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_diff_contains")
            .and_then(serde_json::Value::as_array)
        {
            for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                if !report.unified_diff.contains(sub) {
                    failures.push(format!(
                        "refactor unified_diff missing '{sub}' in:\n{}",
                        report.unified_diff
                    ));
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = working.get(fpath) else {
                    failures.push(format!("refactor file missing: {fpath}"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(sub) {
                            failures
                                .push(format!("refactor[{fpath}] missing '{sub}' in:\n{content}"));
                        }
                    }
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = working.get(fpath) else {
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if content.contains(sub) {
                            failures
                                .push(format!("refactor[{fpath}] unexpectedly contained '{sub}'"));
                        }
                    }
                }
            }
        }
        if let Some(base_eval) = check.get("post_base_eval") {
            let post_idx = index_vault(&working);
            let bpath = base_eval
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Board.base");
            match post_idx.evaluate_base(bpath, None) {
                Ok(v) => {
                    if let Some(exp_rows) = base_eval
                        .get("expected_row_count")
                        .and_then(serde_json::Value::as_u64)
                    {
                        if v.rows.len() != exp_rows as usize {
                            failures.push(format!(
                                "post-refactor base({bpath}) row count: got {}, expected {exp_rows}",
                                v.rows.len()
                            ));
                        }
                    }
                }
                Err(e) => failures.push(format!("post-refactor base({bpath}) failed: {e}")),
            }
        }
    }
    Ok(())
}

fn check_interop_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Roam Research JSON import checks
    if let Some(checks) = fixture
        .get("roam_import_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let raw_json =
                if let Some(s) = check.get("roam_json").and_then(serde_json::Value::as_str) {
                    s.to_string()
                } else if let Some(v) = check.get("roam_pages") {
                    serde_json::to_string(v)?
                } else {
                    return Err("roam_import_check missing roam_json or roam_pages".into());
                };

            let mut opts = RoamImportOptions::default();
            if let Some(d) = check.get("max_depth").and_then(serde_json::Value::as_u64) {
                opts.max_depth = d as usize;
            }
            if let Some(p) = check.get("max_pages").and_then(serde_json::Value::as_u64) {
                opts.max_pages = p as usize;
            }
            if let Some(b) = check
                .get("max_input_bytes")
                .and_then(serde_json::Value::as_u64)
            {
                opts.max_input_bytes = b as usize;
            }

            let res = import_roam_json_in_memory(&raw_json, &opts);
            if let Some(exp_err) = check
                .get("expected_error_contains")
                .and_then(serde_json::Value::as_str)
            {
                match res {
                    Ok(_) => {
                        failures.push(format!("roam_import expected error '{exp_err}', got Ok"))
                    }
                    Err(e) => {
                        if !e.to_string().contains(exp_err) {
                            failures.push(format!("roam_import error '{e}' missing '{exp_err}'"));
                        }
                    }
                }
                continue;
            }

            let (out_files, report) = match res {
                Ok(v) => v,
                Err(e) => {
                    failures.push(format!("roam_import failed: {e}"));
                    continue;
                }
            };

            // Every generated path must be strictly confined
            for p in out_files.keys() {
                if validate_safe_vault_rel_path(p).is_err() {
                    failures.push(format!("roam_import emitted unsafe path: {p}"));
                }
            }

            if let Some(exp) = check
                .get("expected_pages_imported")
                .and_then(serde_json::Value::as_u64)
            {
                if report.pages_imported != exp as usize {
                    failures.push(format!(
                        "roam pages_imported: got {}, expected {exp}",
                        report.pages_imported
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_daily_pages")
                .and_then(serde_json::Value::as_u64)
            {
                if report.daily_pages_converted != exp as usize {
                    failures.push(format!(
                        "roam daily_pages: got {}, expected {exp}",
                        report.daily_pages_converted
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_block_refs_resolved")
                .and_then(serde_json::Value::as_u64)
            {
                if report.block_refs_resolved != exp as usize {
                    failures.push(format!(
                        "roam block_refs_resolved: got {}, expected {exp}",
                        report.block_refs_resolved
                    ));
                }
            }
            if let Some(map) = check
                .get("expected_file_contains")
                .and_then(serde_json::Value::as_object)
            {
                for (fpath, needles) in map {
                    let Some(content) = out_files.get(fpath) else {
                        failures.push(format!(
                            "roam imported file missing: {fpath} (files={:?})",
                            report.files
                        ));
                        continue;
                    };
                    if let Some(arr) = needles.as_array() {
                        for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                            if !content.contains(sub) {
                                failures
                                    .push(format!("roam[{fpath}] missing '{sub}' in:\n{content}"));
                            }
                        }
                    }
                }
            }
            if check
                .get("verify_post_index_zero_unresolved")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                let post_idx = index_vault(&out_files);
                if !post_idx.unresolved_links.is_empty() {
                    failures.push(format!(
                        "roam imported vault had unresolved links: {:?}",
                        post_idx.unresolved_links
                    ));
                }
            }
        }
    }

    // 2. Hugo / Astro bundle export checks
    if let Some(checks) = fixture
        .get("hugo_export_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let mut cfg = HugoExportConfig::default();
            if let Some(sec) = check.get("section").and_then(serde_json::Value::as_str) {
                cfg.section = sec.to_string();
            }
            if let Some(only_pub) = check
                .get("only_publish_true")
                .and_then(serde_json::Value::as_bool)
            {
                cfg.only_publish_true = only_pub;
            }
            let (out, rep) = export_hugo_in_memory(files, &cfg)?;

            if let Some(exp) = check
                .get("expected_exported_notes")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.exported_notes != exp as usize {
                    failures.push(format!(
                        "hugo exported_notes: got {}, expected {exp}",
                        rep.exported_notes
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_skipped_drafts")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.skipped_drafts != exp as usize {
                    failures.push(format!(
                        "hugo skipped_drafts: got {}, expected {exp}",
                        rep.skipped_drafts
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_links_converted")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.links_converted != exp as usize {
                    failures.push(format!(
                        "hugo links_converted: got {}, expected {exp}",
                        rep.links_converted
                    ));
                }
            }
            if let Some(map) = check
                .get("expected_file_contains")
                .and_then(serde_json::Value::as_object)
            {
                for (fpath, needles) in map {
                    let Some(content) = out.get(fpath) else {
                        failures.push(format!(
                            "hugo output missing '{fpath}' (got {:?})",
                            rep.output_files
                        ));
                        continue;
                    };
                    if let Some(arr) = needles.as_array() {
                        for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                            if !content.contains(sub) {
                                failures
                                    .push(format!("hugo[{fpath}] missing '{sub}' in:\n{content}"));
                            }
                        }
                    }
                }
            }
            if let Some(arr) = check
                .get("expected_absent_files")
                .and_then(serde_json::Value::as_array)
            {
                for fpath in arr.iter().filter_map(serde_json::Value::as_str) {
                    if out.contains_key(fpath) {
                        failures.push(format!("hugo unexpectedly exported '{fpath}'"));
                    }
                }
            }
        }
    }

    // 3. JSON graph export checks
    if let Some(checks) = fixture
        .get("json_graph_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let analytics = check
                .get("analytics")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let jg = export_json_graph(idx, analytics);
            if let Some(exp) = check
                .get("expected_node_count")
                .and_then(serde_json::Value::as_u64)
            {
                if jg.stats.node_count != exp as usize {
                    failures.push(format!(
                        "json_graph node_count: got {}, expected {exp}",
                        jg.stats.node_count
                    ));
                }
            }
            if let Some(exp) = check
                .get("expected_edge_count")
                .and_then(serde_json::Value::as_u64)
            {
                if jg.stats.edge_count != exp as usize {
                    failures.push(format!(
                        "json_graph edge_count: got {}, expected {exp}",
                        jg.stats.edge_count
                    ));
                }
            }
            if analytics && !jg.nodes.is_empty() && jg.nodes.iter().any(|n| n.pagerank.is_none()) {
                failures.push("json_graph analytics missing pagerank on node(s)".into());
            }
            if let Some(exp_bridges) = check
                .get("expected_bridge_edge_count")
                .and_then(serde_json::Value::as_u64)
            {
                let got_bridges = jg
                    .edges
                    .iter()
                    .filter(|e| e.is_bridge == Some(true))
                    .count();
                if got_bridges != exp_bridges as usize {
                    failures.push(format!(
                        "json_graph bridge edges: got {got_bridges}, expected {exp_bridges}"
                    ));
                }
            }
        }
    }

    Ok(())
}

fn check_pass6_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass6_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = e2e
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("workflow");

    let dir = make_temp_dir("pass6_e2e")?;
    let vault = dir.join("vault");
    let snap = dir.join("vault.obrsnap");
    let restored = dir.join("restored");
    fs::create_dir_all(&vault)?;
    write_vault_files(&vault, files)?;

    if mode == "workflow" {
        // 1. Create note from Templater template with frontmatter merge
        let mut cfg = NewNoteConfig::new("Projects/Gamma.md");
        cfg.template = Some("Project".into());
        cfg.date = Some("2026-12-09".into());
        cfg.time = Some("10:00".into());
        cfg.frontmatter_props
            .insert("owner_id".into(), YamlValue::String("Alice".into()));
        let created = create_note_from_template(&vault, &cfg)?;

        // 2. Simulate concurrent 3-way merge on created note
        let ours = created.content.replace("status: draft", "status: active");
        let theirs = format!("{}\n## Milestones\n- Launch v1\n", created.content);
        let merged =
            merge_markdown_three_way(&created.content, &ours, &theirs, &MergeOptions::default());
        if merged.has_conflicts {
            failures.push("pass6_e2e workflow merge had unexpected conflicts".into());
        }
        fs::write(&created.abs_path, &merged.merged)?;

        // 3. Vault-wide tag + property refactor on disk
        let tag_rep = refactor_tag_in_vault(&vault, "#legacy/proj", "#active/proj", false)?;
        if tag_rep.files_modified.is_empty() {
            failures.push("pass6_e2e tag refactor modified 0 files".into());
        }
        let prop_rep = refactor_prop_in_vault(&vault, "owner_id", "assignee", false)?;
        if prop_rep.files_modified.is_empty() {
            failures.push("pass6_e2e prop refactor modified 0 files".into());
        }

        // 4. Encrypted AES-256-GCM snapshot + restore
        let c_opts = SnapshotCreateOptions {
            kdf_iterations: 1_000,
            ..SnapshotCreateOptions::default()
        };
        let c_rep = create_encrypted_snapshot(&vault, &snap, "e2e-pass-2026", &c_opts)?;
        let r_rep = restore_encrypted_snapshot(
            &snap,
            &restored,
            "e2e-pass-2026",
            &SnapshotRestoreOptions::default(),
        )?;
        if c_rep.file_count != r_rep.file_count {
            failures.push("pass6_e2e snapshot file count mismatch".into());
        }

        // 5. Index restored vault and verify .base & Dataview reflect refactored tags & props
        let idx = index_directory(&restored)?;
        let view = idx.evaluate_base("Projects.base", None)?;
        let exp_rows = e2e
            .get("expected_base_rows")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1) as usize;
        if view.rows.len() != exp_rows {
            failures.push(format!(
                "pass6_e2e restored base rows: got {}, expected {exp_rows}",
                view.rows.len()
            ));
        }
    } else if mode == "scale_gate" {
        let t0 = Instant::now();
        let tag_rep = refactor_tag_in_vault(&vault, "#vault/synthetic", "#vault/migrated", false)?;
        let prop_rep = refactor_prop_in_vault(&vault, "priority", "urgency", false)?;
        let c_opts = SnapshotCreateOptions {
            kdf_iterations: 1_000,
            ..SnapshotCreateOptions::default()
        };
        let c_rep = create_encrypted_snapshot(&vault, &snap, "scale-pass", &c_opts)?;
        let r_rep = restore_encrypted_snapshot(
            &snap,
            &restored,
            "scale-pass",
            &SnapshotRestoreOptions::default(),
        )?;
        let restored_idx = index_directory(&restored)?;
        let jg = export_json_graph(&restored_idx, true);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let expected_notes = files.len();
        if tag_rep.files_modified.len() != expected_notes {
            failures.push(format!(
                "scale_gate tag refactor modified {} != {expected_notes}",
                tag_rep.files_modified.len()
            ));
        }
        if prop_rep.files_modified.len() != expected_notes {
            failures.push(format!(
                "scale_gate prop refactor modified {} != {expected_notes}",
                prop_rep.files_modified.len()
            ));
        }
        if c_rep.file_count != expected_notes || r_rep.file_count != expected_notes {
            failures.push(format!(
                "scale_gate snapshot count mismatch: created={} restored={} expected={expected_notes}",
                c_rep.file_count, r_rep.file_count
            ));
        }
        if jg.stats.note_count != expected_notes {
            failures.push(format!(
                "scale_gate json_graph note_count {} != {expected_notes}",
                jg.stats.note_count
            ));
        }
        if let Some(max_ms) = e2e.get("max_e2e_ms").and_then(serde_json::Value::as_f64) {
            let limit = if cfg!(debug_assertions) {
                max_ms * 5.0
            } else {
                max_ms
            };
            if elapsed_ms > limit {
                failures.push(format!(
                    "scale_gate elapsed {:.2}ms exceeded {:.2}ms",
                    elapsed_ms, limit
                ));
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_hybrid_search_and_quick_switch_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(checks) = fixture
        .get("hybrid_search_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let query = check
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("hybrid_search_check missing query")?;
            let mut cfg = HybridSearchConfig::default();
            if let Some(lim) = check.get("limit").and_then(serde_json::Value::as_u64) {
                cfg.limit = lim as usize;
            }
            if let Some(k) = check.get("rrf_k").and_then(serde_json::Value::as_f64) {
                cfg.rrf_k = k;
            }
            let use_fts = check
                .get("use_fts_store")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);

            let t0 = Instant::now();
            let hits = if use_fts {
                let dir = make_temp_dir("hybrid_fts")?;
                write_vault_files(&dir, files)?;
                let mut store = VaultStore::open(&dir)?;
                store.refresh()?;
                let res = hybrid_search_with_store(idx, &store, query, &cfg)?;
                drop(store);
                let _ = fs::remove_dir_all(&dir);
                res
            } else {
                hybrid_search(idx, query, &cfg)
            };
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            if let Some(exp_top) = check
                .get("expected_top_path")
                .and_then(serde_json::Value::as_str)
            {
                let got = hits.first().map(|h| h.path.as_str());
                if got != Some(exp_top) {
                    failures.push(format!(
                        "hybrid_search('{query}') top: got {got:?}, expected Some({exp_top:?})"
                    ));
                }
            }
            if let Some(exp_order) = check
                .get("expected_paths_order")
                .and_then(serde_json::Value::as_array)
            {
                let expected: Vec<String> = exp_order
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
                let got: Vec<String> = hits
                    .iter()
                    .take(expected.len())
                    .map(|h| h.path.clone())
                    .collect();
                if got != expected {
                    failures.push(format!(
                        "hybrid_search('{query}') order: got {got:?}, expected {expected:?}"
                    ));
                }
            }
            if let Some(absent) = check
                .get("expected_absent_paths")
                .and_then(serde_json::Value::as_array)
            {
                for p in absent.iter().filter_map(serde_json::Value::as_str) {
                    if hits.iter().any(|h| h.path == p) {
                        failures.push(format!(
                            "hybrid_search('{query}') unexpectedly included '{p}'"
                        ));
                    }
                }
            }
            if check
                .get("expect_all_three_rankers_on_top")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                if let Some(top) = hits.first() {
                    if top.bm25_rank.is_none()
                        || top.tfidf_rank.is_none()
                        || top.fuzzy_rank.is_none()
                    {
                        failures.push(format!(
                            "hybrid_search('{query}') top hit missing one of bm25/tfidf/fuzzy ranks: bm25={:?} tfidf={:?} fuzzy={:?}",
                            top.bm25_rank, top.tfidf_rank, top.fuzzy_rank
                        ));
                    }
                } else {
                    failures.push(format!("hybrid_search('{query}') returned 0 hits"));
                }
            }
            if let Some(max_ms) = check
                .get("max_latency_ms")
                .and_then(serde_json::Value::as_f64)
            {
                let limit = if cfg!(debug_assertions) {
                    max_ms * 10.0
                } else {
                    max_ms
                };
                if elapsed_ms > limit {
                    failures.push(format!(
                        "hybrid_search('{query}') took {elapsed_ms:.2}ms > {limit:.2}ms"
                    ));
                }
            }
        }
    }

    if let Some(checks) = fixture
        .get("quick_switch_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let query = check
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("quick_switch_check missing query")?;
            let limit = check
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(15) as usize;

            let t0 = Instant::now();
            let hits = quick_switch(idx, query, limit);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

            if let Some(exp_top) = check
                .get("expected_top_path")
                .and_then(serde_json::Value::as_str)
            {
                let got = hits.first().map(|h| h.path.as_str());
                if got != Some(exp_top) {
                    failures.push(format!(
                        "quick_switch('{query}') top: got {got:?}, expected Some({exp_top:?})"
                    ));
                }
            }
            if let Some(exp_field) = check
                .get("expected_matched_field")
                .and_then(serde_json::Value::as_str)
            {
                let got = hits.first().map(|h| h.matched_field.as_str());
                if got != Some(exp_field) {
                    failures.push(format!(
                        "quick_switch('{query}') matched_field: got {got:?}, expected Some({exp_field:?})"
                    ));
                }
            }
            if let Some(exp_text) = check
                .get("expected_matched_text")
                .and_then(serde_json::Value::as_str)
            {
                let got = hits.first().map(|h| h.matched_text.as_str());
                if got != Some(exp_text) {
                    failures.push(format!(
                        "quick_switch('{query}') matched_text: got {got:?}, expected Some({exp_text:?})"
                    ));
                }
            }
            if let Some(must_contain) = check
                .get("expected_paths_contains")
                .and_then(serde_json::Value::as_array)
            {
                for p in must_contain.iter().filter_map(serde_json::Value::as_str) {
                    if !hits.iter().any(|h| h.path == p) {
                        failures.push(format!("quick_switch('{query}') missing expected '{p}'"));
                    }
                }
            }
            if let Some(max_ms) = check
                .get("max_latency_ms")
                .and_then(serde_json::Value::as_f64)
            {
                let eff_limit = if cfg!(debug_assertions) {
                    max_ms * 10.0
                } else {
                    max_ms
                };
                if elapsed_ms > eff_limit {
                    failures.push(format!(
                        "quick_switch('{query}') took {elapsed_ms:.2}ms > {eff_limit:.2}ms"
                    ));
                }
            }
        }
    }

    Ok(())
}

fn check_related_notes_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("related_notes_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for check in checks {
        *checks_run += 1;
        let target = check
            .get("note")
            .and_then(serde_json::Value::as_str)
            .ok_or("related_notes_check missing note")?;
        let mut cfg = RelatedNotesConfig::default();
        if let Some(top) = check.get("top").and_then(serde_json::Value::as_u64) {
            cfg.top = top as usize;
        }

        let res = find_related_notes(idx, target, &cfg);
        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "related_notes('{target}') expected error '{exp_err}', got Ok"
                )),
                Err(e) => {
                    if !e.to_string().contains(exp_err) {
                        failures.push(format!(
                            "related_notes('{target}') error '{e}' missing '{exp_err}'"
                        ));
                    }
                }
            }
            continue;
        }

        let report = match res {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("related_notes('{target}') failed: {e}"));
                continue;
            }
        };

        if let Some(exp_src) = check
            .get("expected_source_path")
            .and_then(serde_json::Value::as_str)
        {
            if report.source_path != exp_src {
                failures.push(format!(
                    "related_notes('{target}') source_path: got '{}', expected '{exp_src}'",
                    report.source_path
                ));
            }
        }
        if let Some(exp_top) = check
            .get("expected_top_path")
            .and_then(serde_json::Value::as_str)
        {
            let got = report.related.first().map(|h| h.path.as_str());
            if got != Some(exp_top) {
                failures.push(format!(
                    "related_notes('{target}') top: got {got:?}, expected Some({exp_top:?})"
                ));
            }
        }
        if let Some(exp_order) = check
            .get("expected_paths_order")
            .and_then(serde_json::Value::as_array)
        {
            let expected: Vec<String> = exp_order
                .iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect();
            let got: Vec<String> = report
                .related
                .iter()
                .take(expected.len())
                .map(|h| h.path.clone())
                .collect();
            if got != expected {
                failures.push(format!(
                    "related_notes('{target}') order: got {got:?}, expected {expected:?}"
                ));
            }
        }
        if let Some(absent) = check
            .get("expected_absent_paths")
            .and_then(serde_json::Value::as_array)
        {
            for p in absent.iter().filter_map(serde_json::Value::as_str) {
                if report.related.iter().any(|h| h.path == p) {
                    failures.push(format!(
                        "related_notes('{target}') unexpectedly included '{p}'"
                    ));
                }
            }
        }
        if let Some(two_hop_map) = check
            .get("expected_min_two_hop_jaccard_for")
            .and_then(serde_json::Value::as_object)
        {
            for (path, min_val) in two_hop_map {
                let min_v = min_val.as_f64().unwrap_or(0.0);
                let got = report
                    .related
                    .iter()
                    .find(|h| &h.path == path)
                    .map(|h| h.two_hop_jaccard);
                if got.is_none_or(|v| v < min_v) {
                    failures.push(format!(
                        "related_notes('{target}')[{path}] two_hop_jaccard: got {got:?}, expected >= {min_v}"
                    ));
                }
            }
        }
        if let Some(direct_map) = check
            .get("expected_direct_link_for")
            .and_then(serde_json::Value::as_object)
        {
            for (path, exp_val) in direct_map {
                let exp_str = exp_val.as_str().unwrap_or("");
                let got = report
                    .related
                    .iter()
                    .find(|h| &h.path == path)
                    .map(|h| h.direct_link.as_str());
                if got != Some(exp_str) {
                    failures.push(format!(
                        "related_notes('{target}')[{path}] direct_link: got {got:?}, expected Some({exp_str:?})"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_canvas_layout_and_sync_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(checks) = fixture
        .get("canvas_layout_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let cpath = check
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("canvas_layout_check missing path")?;
            let algo = match check
                .get("algorithm")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("hierarchical")
            {
                "grid" => CanvasLayoutAlgorithm::Grid,
                _ => CanvasLayoutAlgorithm::Hierarchical,
            };
            let dir = match check
                .get("direction")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("top-down")
            {
                "left-right" => CanvasLayoutDirection::LeftRight,
                _ => CanvasLayoutDirection::TopDown,
            };
            let mut cfg = CanvasLayoutConfig {
                algorithm: algo,
                direction: dir,
                ..CanvasLayoutConfig::default()
            };
            if let Some(cols) = check.get("columns").and_then(serde_json::Value::as_u64) {
                cfg.grid_columns = Some(cols as usize);
            }

            let on_disk = check
                .get("on_disk")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);

            let res = if on_disk {
                let dir_tmp = make_temp_dir("canvas_layout")?;
                write_vault_files(&dir_tmp, files)?;
                let laid = auto_layout_canvas_in_vault(&dir_tmp, cpath, &cfg, false)?;
                let reloaded = fs::read_to_string(dir_tmp.join(cpath))?;
                let reparsed = parse_canvas(cpath, &reloaded)?;
                let _ = fs::remove_dir_all(&dir_tmp);
                if reparsed.nodes.len() != laid.canvas.nodes.len()
                    || reparsed.edges.len() != laid.canvas.edges.len()
                {
                    failures.push(format!(
                        "canvas_layout({cpath}) on-disk roundtrip node/edge mismatch"
                    ));
                }
                laid
            } else {
                let Some(doc) = idx.canvases.get(cpath) else {
                    failures.push(format!("canvas_layout({cpath}): canvas not indexed"));
                    continue;
                };
                auto_layout_canvas(doc, &cfg)?
            };

            if res.overlap_pairs_after != 0 {
                failures.push(format!(
                    "canvas_layout({cpath}) left {} overlapping pairs",
                    res.overlap_pairs_after
                ));
            }
            if let Some(min_before) = check
                .get("expected_min_overlap_before")
                .and_then(serde_json::Value::as_u64)
            {
                if res.overlap_pairs_before < min_before as usize {
                    failures.push(format!(
                        "canvas_layout({cpath}) overlap_pairs_before: got {}, expected >= {min_before}",
                        res.overlap_pairs_before
                    ));
                }
            }
            if let Some(exp_edges) = check
                .get("expected_edges_preserved")
                .and_then(serde_json::Value::as_u64)
            {
                if res.edges_preserved != exp_edges as usize
                    || res.canvas.edges.len() != exp_edges as usize
                {
                    failures.push(format!(
                        "canvas_layout({cpath}) edges_preserved: got {}, expected {exp_edges}",
                        res.edges_preserved
                    ));
                }
            }
            if let Some(exp_groups) = check
                .get("expected_groups_resized")
                .and_then(serde_json::Value::as_u64)
            {
                if res.groups_resized != exp_groups as usize {
                    failures.push(format!(
                        "canvas_layout({cpath}) groups_resized: got {}, expected {exp_groups}",
                        res.groups_resized
                    ));
                }
            }
            if let Some(group_map) = check
                .get("expected_group_members")
                .and_then(serde_json::Value::as_object)
            {
                for (gid, members_val) in group_map {
                    let Some(g_node) = res.canvas.nodes.iter().find(|n| &n.id == gid) else {
                        failures.push(format!("canvas_layout({cpath}) missing group '{gid}'"));
                        continue;
                    };
                    if let Some(arr) = members_val.as_array() {
                        for mid in arr.iter().filter_map(serde_json::Value::as_str) {
                            let Some(m_node) = res.canvas.nodes.iter().find(|n| n.id == mid) else {
                                failures
                                    .push(format!("canvas_layout({cpath}) missing member '{mid}'"));
                                continue;
                            };
                            if !canvas_group_contains_node(g_node, m_node) {
                                failures.push(format!(
                                    "canvas_layout({cpath}) group '{gid}' does not enclose member '{mid}'"
                                ));
                            }
                        }
                    }
                }
            }
            if check
                .get("verify_dag_edge_monotonicity")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                for edge in &res.canvas.edges {
                    let from_n = res.canvas.nodes.iter().find(|n| n.id == edge.from_node);
                    let to_n = res.canvas.nodes.iter().find(|n| n.id == edge.to_node);
                    if let (Some(u), Some(v)) = (from_n, to_n) {
                        if matches!(u.kind, CanvasNodeKind::Group { .. })
                            || matches!(v.kind, CanvasNodeKind::Group { .. })
                        {
                            continue;
                        }
                        match dir {
                            CanvasLayoutDirection::TopDown => {
                                if u.y + u.height > v.y {
                                    failures.push(format!(
                                        "canvas_layout({cpath}) edge {} -> {} violates top-down order ({} > {})",
                                        u.id, v.id, u.y + u.height, v.y
                                    ));
                                }
                            }
                            CanvasLayoutDirection::LeftRight => {
                                if u.x + u.width > v.x {
                                    failures.push(format!(
                                        "canvas_layout({cpath}) edge {} -> {} violates left-right order ({} > {})",
                                        u.id, v.id, u.x + u.width, v.x
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if check
                .get("verify_determinism")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
            {
                if let Some(doc) = idx.canvases.get(cpath) {
                    let res2 = auto_layout_canvas(doc, &cfg)?;
                    if res.json != res2.json {
                        failures.push(format!(
                            "canvas_layout({cpath}) output was non-deterministic"
                        ));
                    }
                }
            }
        }
    }

    if let Some(checks) = fixture
        .get("canvas_sync_checks")
        .and_then(serde_json::Value::as_array)
    {
        for check in checks {
            *checks_run += 1;
            let cpath = check
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("canvas_sync_check missing path")?;
            let rep = inspect_canvas_graph_sync(idx, cpath)?;

            if let Some(exp) = check
                .get("expected_resolved_count")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.resolved_refs.len() != exp as usize {
                    failures.push(format!(
                        "canvas_sync({cpath}) resolved_refs: got {}, expected {exp}",
                        rep.resolved_refs.len()
                    ));
                }
            }
            if let Some(exp_dangling) = check
                .get("expected_dangling_targets")
                .and_then(sorted_string_array)
            {
                let mut got: Vec<String> = rep
                    .dangling_refs
                    .iter()
                    .map(|d| d.raw_target.clone())
                    .collect();
                got.sort();
                if got != exp_dangling {
                    failures.push(format!(
                        "canvas_sync({cpath}) dangling_targets: got {got:?}, expected {exp_dangling:?}"
                    ));
                }
            }
            if let Some(exp_out) = check
                .get("expected_outgoing_notes")
                .and_then(sorted_string_array)
            {
                let mut got = rep.outgoing_notes.clone();
                got.sort();
                if got != exp_out {
                    failures.push(format!(
                        "canvas_sync({cpath}) outgoing_notes: got {got:?}, expected {exp_out:?}"
                    ));
                }
            }
            if let Some(exp_in) = check
                .get("expected_incoming_notes")
                .and_then(sorted_string_array)
            {
                let mut got = rep.incoming_notes.clone();
                got.sort();
                if got != exp_in {
                    failures.push(format!(
                        "canvas_sync({cpath}) incoming_notes: got {got:?}, expected {exp_in:?}"
                    ));
                }
            }
            if let Some(exp_edges) = check
                .get("expected_implied_edges")
                .and_then(serde_json::Value::as_array)
            {
                let mut expected: Vec<(String, String)> = exp_edges
                    .iter()
                    .filter_map(|v| {
                        let a = v.as_array()?;
                        Some((
                            a.first()?.as_str()?.to_string(),
                            a.get(1)?.as_str()?.to_string(),
                        ))
                    })
                    .collect();
                expected.sort();
                if rep.implied_note_edges != expected {
                    failures.push(format!(
                        "canvas_sync({cpath}) implied_note_edges: got {:?}, expected {expected:?}",
                        rep.implied_note_edges
                    ));
                }
            }
            if let Some(exp_total_dangling) = check
                .get("expected_vault_total_dangling")
                .and_then(serde_json::Value::as_u64)
            {
                let all_dangling = detect_dangling_canvas_refs(idx);
                if all_dangling.len() != exp_total_dangling as usize {
                    failures.push(format!(
                        "vault detect_dangling_canvas_refs: got {}, expected {exp_total_dangling}",
                        all_dangling.len()
                    ));
                }
            }
        }
    }

    Ok(())
}

fn check_uri_router_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("uri_router_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    let dir = make_temp_dir("uri_router")?;
    let primary_vault = dir.join("primary");
    fs::create_dir_all(&primary_vault)?;
    write_vault_files(&primary_vault, files)?;

    let mut registry: BTreeMap<String, PathBuf> = BTreeMap::new();
    registry.insert("primary".into(), primary_vault.clone());

    if let Some(extra_vaults) = fixture
        .get("extra_vaults")
        .and_then(serde_json::Value::as_object)
    {
        for (vname, vfiles_val) in extra_vaults {
            let vdir = dir.join(format!("vault_{vname}"));
            fs::create_dir_all(&vdir)?;
            let vfiles: BTreeMap<String, String> = serde_json::from_value(vfiles_val.clone())?;
            write_vault_files(&vdir, &vfiles)?;
            registry.insert(vname.clone(), vdir);
        }
    }

    for check in checks {
        *checks_run += 1;
        let raw_uri = check
            .get("uri")
            .and_then(serde_json::Value::as_str)
            .ok_or("uri_router_check missing uri")?;
        let parse_only = check
            .get("parse_only")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let use_multi = check
            .get("multi_vault")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let opts = UriDispatchOptions {
            dry_run: check
                .get("dry_run")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            default_date: check
                .get("default_date")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string),
            default_time: check
                .get("default_time")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string),
            default_daily_folder: None,
        };

        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            let err_opt = if parse_only {
                parse_obsidian_uri(raw_uri).err()
            } else if use_multi {
                dispatch_obsidian_uri_multi_vault(&registry, Some("primary"), raw_uri, &opts).err()
            } else {
                dispatch_obsidian_uri(&primary_vault, raw_uri, &opts).err()
            };
            match err_opt {
                None => failures.push(format!(
                    "uri('{raw_uri}') expected error containing '{exp_err}', got Ok"
                )),
                Some(e) => {
                    if !e
                        .to_string()
                        .to_lowercase()
                        .contains(&exp_err.to_lowercase())
                    {
                        failures.push(format!(
                            "uri('{raw_uri}') error '{e}' did not contain '{exp_err}'"
                        ));
                    }
                }
            }
            continue;
        }

        let res = if use_multi {
            dispatch_obsidian_uri_multi_vault(&registry, Some("primary"), raw_uri, &opts)?
        } else {
            dispatch_obsidian_uri(&primary_vault, raw_uri, &opts)?
        };

        let val = serde_json::to_value(&res)?;
        if let Some(exp_action) = check
            .get("expected_action")
            .and_then(serde_json::Value::as_str)
        {
            let got = val.get("action").and_then(serde_json::Value::as_str);
            if got != Some(exp_action) {
                failures.push(format!(
                    "uri('{raw_uri}') action: got {got:?}, expected Some({exp_action:?})"
                ));
            }
        }
        if let Some(exp_path) = check
            .get("expected_path")
            .and_then(serde_json::Value::as_str)
        {
            let got = val.get("path").and_then(serde_json::Value::as_str);
            if got != Some(exp_path) {
                failures.push(format!(
                    "uri('{raw_uri}') path: got {got:?}, expected Some({exp_path:?})"
                ));
            }
        }
        if let Some(exp_mode) = check
            .get("expected_mode")
            .and_then(serde_json::Value::as_str)
        {
            let got = val.get("mode").and_then(serde_json::Value::as_str);
            if got != Some(exp_mode) {
                failures.push(format!(
                    "uri('{raw_uri}') mode: got {got:?}, expected Some({exp_mode:?})"
                ));
            }
        }
        if let Some(exp_line) = check
            .get("expected_matched_line")
            .and_then(serde_json::Value::as_u64)
        {
            let got = val.get("matched_line").and_then(serde_json::Value::as_u64);
            if got != Some(exp_line) {
                failures.push(format!(
                    "uri('{raw_uri}') matched_line: got {got:?}, expected Some({exp_line})"
                ));
            }
        }
        if let Some(exp_vault) = check
            .get("expected_vault")
            .and_then(serde_json::Value::as_str)
        {
            let got = val.get("vault").and_then(serde_json::Value::as_str);
            if got != Some(exp_vault) {
                failures.push(format!(
                    "uri('{raw_uri}') vault: got {got:?}, expected Some({exp_vault:?})"
                ));
            }
        }
        if let Some(exp_hits) = check
            .get("expected_min_hits")
            .and_then(serde_json::Value::as_u64)
        {
            let got = val
                .get("total_hits")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            if got < exp_hits {
                failures.push(format!(
                    "uri('{raw_uri}') total_hits: got {got}, expected >= {exp_hits}"
                ));
            }
        }
        if let Some(needles) = check
            .get("expected_content_contains")
            .and_then(serde_json::Value::as_array)
        {
            let content = val
                .get("content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            for n in needles.iter().filter_map(serde_json::Value::as_str) {
                if !content.contains(n) {
                    failures.push(format!(
                        "uri('{raw_uri}') content missing '{n}' in:\n{content}"
                    ));
                }
            }
        }
        match res {
            UriDispatchResult::Open { .. }
            | UriDispatchResult::New { .. }
            | UriDispatchResult::Search { .. }
            | UriDispatchResult::Daily { .. } => {}
        }
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_flashcard_sm2_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(fc_check) = fixture.get("flashcard_checks") else {
        return Ok(());
    };
    *checks_run += 1;

    let parsed = extract_vault_flashcards(idx);
    if let Some(exp_count) = fc_check
        .get("expected_parsed_count")
        .and_then(serde_json::Value::as_u64)
    {
        if parsed.len() != exp_count as usize {
            failures.push(format!(
                "flashcards parsed_count: got {}, expected {exp_count}",
                parsed.len()
            ));
        }
    }
    if let Some(exp_decks) = fc_check.get("expected_decks").and_then(sorted_string_array) {
        let mut got: Vec<String> = parsed
            .iter()
            .map(|c| c.deck.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        got.sort();
        if got != exp_decks {
            failures.push(format!(
                "flashcards decks: got {got:?}, expected {exp_decks:?}"
            ));
        }
    }
    if let Some(exp_fronts) = fc_check
        .get("expected_fronts_contains")
        .and_then(serde_json::Value::as_array)
    {
        for f in exp_fronts.iter().filter_map(serde_json::Value::as_str) {
            if !parsed.iter().any(|c| c.front == f) {
                failures.push(format!("flashcards missing expected front '{f}'"));
            }
        }
    }
    if let Some(forbidden_fronts) = fc_check
        .get("expected_fronts_absent")
        .and_then(serde_json::Value::as_array)
    {
        for f in forbidden_fronts
            .iter()
            .filter_map(serde_json::Value::as_str)
        {
            if parsed.iter().any(|c| c.front.contains(f)) {
                failures.push(format!("flashcards unexpectedly parsed '{f}'"));
            }
        }
    }

    if let Some(sqlite_spec) = fc_check.get("sqlite_sm2") {
        let dir = make_temp_dir("flashcards_sm2")?;
        write_vault_files(&dir, files)?;
        let initial_date = sqlite_spec
            .get("initial_date")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("2026-12-10");

        let mut store = VaultStore::open(&dir)?;
        store.refresh()?;
        let sync_stats = store.sync_flashcards(initial_date)?;
        if let Some(exp_added) = sqlite_spec
            .get("expected_added")
            .and_then(serde_json::Value::as_u64)
        {
            if sync_stats.added != exp_added as usize {
                failures.push(format!(
                    "flashcards sync added: got {}, expected {exp_added}",
                    sync_stats.added
                ));
            }
        }

        if let Some(steps) = sqlite_spec
            .get("review_steps")
            .and_then(serde_json::Value::as_array)
        {
            for step in steps {
                let front_match = step
                    .get("front")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("sm2 review_step missing front")?;
                let quality = step
                    .get("quality")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or("sm2 review_step missing quality")? as u8;
                let date = step
                    .get("date")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("sm2 review_step missing date")?;

                let cards = store.list_flashcards(None)?;
                let Some(card) = cards.iter().find(|c| c.front == front_match) else {
                    failures.push(format!("sm2 review_step: card '{front_match}' not found"));
                    continue;
                };
                let updated = store.review_flashcard(&card.card_id, quality, date)?;
                if let Some(exp_reps) = step
                    .get("expected_repetitions")
                    .and_then(serde_json::Value::as_u64)
                {
                    if updated.state.repetitions != exp_reps as u32 {
                        failures.push(format!(
                            "sm2('{front_match}', q={quality}) reps: got {}, expected {exp_reps}",
                            updated.state.repetitions
                        ));
                    }
                }
                if let Some(exp_int) = step
                    .get("expected_interval_days")
                    .and_then(serde_json::Value::as_u64)
                {
                    if updated.state.interval_days != exp_int as u32 {
                        failures.push(format!(
                            "sm2('{front_match}', q={quality}) interval_days: got {}, expected {exp_int}",
                            updated.state.interval_days
                        ));
                    }
                }
                if let Some(exp_due) = step
                    .get("expected_due_date")
                    .and_then(serde_json::Value::as_str)
                {
                    if updated.state.due_date != exp_due {
                        failures.push(format!(
                            "sm2('{front_match}', q={quality}) due_date: got '{}', expected '{exp_due}'",
                            updated.state.due_date
                        ));
                    }
                }
                if let Some(exp_lapses) = step
                    .get("expected_lapses")
                    .and_then(serde_json::Value::as_u64)
                {
                    if updated.state.lapses != exp_lapses as u32 {
                        failures.push(format!(
                            "sm2('{front_match}', q={quality}) lapses: got {}, expected {exp_lapses}",
                            updated.state.lapses
                        ));
                    }
                }
                if let Some(min_ef) = step
                    .get("expected_min_ease_factor")
                    .and_then(serde_json::Value::as_f64)
                {
                    if updated.state.ease_factor < min_ef {
                        failures.push(format!(
                            "sm2('{front_match}', q={quality}) ease_factor {} < {min_ef}",
                            updated.state.ease_factor
                        ));
                    }
                }
            }
        }

        drop(store);
        let reopened = VaultStore::open(&dir)?;
        if let Some(due_checks) = sqlite_spec
            .get("due_checks")
            .and_then(serde_json::Value::as_array)
        {
            for dc in due_checks {
                let date = dc
                    .get("date")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(initial_date);
                let deck = dc.get("deck").and_then(serde_json::Value::as_str);
                let due = reopened.due_flashcards(date, deck, 100)?;
                if let Some(exp_due_cnt) = dc
                    .get("expected_due_count")
                    .and_then(serde_json::Value::as_u64)
                {
                    if due.len() != exp_due_cnt as usize {
                        failures.push(format!(
                            "flashcards due(date={date}, deck={deck:?}): got {}, expected {exp_due_cnt}",
                            due.len()
                        ));
                    }
                }
            }
        }

        if let Some(remove_note) = sqlite_spec
            .get("delete_note_and_resync")
            .and_then(serde_json::Value::as_str)
        {
            drop(reopened);
            let _ = fs::remove_file(dir.join(remove_note));
            let mut store2 = VaultStore::open(&dir)?;
            store2.refresh()?;
            let s2 = store2.sync_flashcards(initial_date)?;
            if let Some(exp_pruned) = sqlite_spec
                .get("expected_pruned")
                .and_then(serde_json::Value::as_u64)
            {
                if s2.pruned != exp_pruned as usize {
                    failures.push(format!(
                        "flashcards resync pruned: got {}, expected {exp_pruned}",
                        s2.pruned
                    ));
                }
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    Ok(())
}

fn check_federation_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(fed_spec) = fixture.get("federation_checks") else {
        return Ok(());
    };
    *checks_run += 1;

    let vaults_obj = fed_spec
        .get("vaults")
        .and_then(serde_json::Value::as_object)
        .ok_or("federation_checks missing vaults map")?;

    let mut vaults_map: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (vname, vfiles_val) in vaults_obj {
        let vfiles: BTreeMap<String, String> = serde_json::from_value(vfiles_val.clone())?;
        vaults_map.insert(vname.clone(), vfiles);
    }

    let on_disk = fed_spec
        .get("on_disk")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let use_fts = fed_spec
        .get("use_fts_stores")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let tmp_dir = if on_disk || use_fts {
        Some(make_temp_dir("federation")?)
    } else {
        None
    };

    let fed = if let Some(ref base_dir) = tmp_dir {
        let mut specs: Vec<(String, PathBuf)> = Vec::new();
        for (vname, vfiles) in &vaults_map {
            let vdir = base_dir.join(vname);
            fs::create_dir_all(&vdir)?;
            write_vault_files(&vdir, vfiles)?;
            specs.push((vname.clone(), vdir));
        }

        if fed_spec
            .get("test_cross_vault_symlink_blocked")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            #[cfg(unix)]
            {
                if let (Some((_, dir_a)), Some((_, dir_b))) = (specs.first(), specs.get(1)) {
                    let secret = dir_b.join("Secret.md");
                    fs::write(&secret, "# Top Secret\nDo not leak across vaults.\n")?;
                    let escape_link = dir_a.join("Leak.md");
                    std::os::unix::fs::symlink(&secret, &escape_link)?;
                    let attempt = FederatedVaults::open_dirs(&specs);
                    let _ = fs::remove_file(&escape_link);
                    if attempt.is_ok() {
                        failures.push(
                            "federation failed to block cross-vault escaping symlink!".into(),
                        );
                    }
                }
            }
        }

        FederatedVaults::open_dirs(&specs)?
    } else {
        FederatedVaults::from_in_memory(&vaults_map)?
    };

    if let Some(queries) = fed_spec
        .get("queries")
        .and_then(serde_json::Value::as_array)
    {
        for qspec in queries {
            let query = qspec
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or("federation query missing query")?;
            let mode = match qspec
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("hybrid")
            {
                "structured" => FederatedSearchMode::Structured,
                _ => FederatedSearchMode::Hybrid,
            };
            let mut cfg = FederatedSearchConfig {
                mode,
                ..FederatedSearchConfig::default()
            };
            if let Some(lim) = qspec.get("limit").and_then(serde_json::Value::as_u64) {
                cfg.limit = lim as usize;
            }
            if let Some(vf) = qspec
                .get("vault_filter")
                .and_then(serde_json::Value::as_array)
            {
                for v in vf.iter().filter_map(serde_json::Value::as_str) {
                    cfg.vault_filter.insert(v.to_string());
                }
            }

            let rep = if use_fts {
                fed.search_with_fts_stores(query, &cfg)?
            } else {
                fed.search(query, &cfg)?
            };

            if let Some(exp_vaults) = qspec
                .get("expected_vaults_searched")
                .and_then(sorted_string_array)
            {
                let mut got = rep.vaults_searched.clone();
                got.sort();
                if got != exp_vaults {
                    failures.push(format!(
                        "federation('{query}') vaults_searched: got {got:?}, expected {exp_vaults:?}"
                    ));
                }
            }
            if let Some(exp_top_vault) = qspec
                .get("expected_top_vault")
                .and_then(serde_json::Value::as_str)
            {
                let got = rep.hits.first().map(|h| h.vault.as_str());
                if got != Some(exp_top_vault) {
                    failures.push(format!(
                        "federation('{query}') top_vault: got {got:?}, expected Some({exp_top_vault:?})"
                    ));
                }
            }
            if let Some(exp_top_path) = qspec
                .get("expected_top_path")
                .and_then(serde_json::Value::as_str)
            {
                let got = rep.hits.first().map(|h| h.path.as_str());
                if got != Some(exp_top_path) {
                    failures.push(format!(
                        "federation('{query}') top_path: got {got:?}, expected Some({exp_top_path:?})"
                    ));
                }
            }
            if let Some(exp_total) = qspec
                .get("expected_total_hits")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.total_hits != exp_total as usize {
                    failures.push(format!(
                        "federation('{query}') total_hits: got {}, expected {exp_total}",
                        rep.total_hits
                    ));
                }
            }
            if let Some(absent_vaults) = qspec
                .get("expected_absent_vaults")
                .and_then(serde_json::Value::as_array)
            {
                for v in absent_vaults.iter().filter_map(serde_json::Value::as_str) {
                    if rep.hits.iter().any(|h| h.vault == v) {
                        failures.push(format!(
                            "federation('{query}') unexpectedly returned hits from vault '{v}'"
                        ));
                    }
                }
            }
        }
    }

    if let Some(base_dir) = tmp_dir {
        let _ = fs::remove_dir_all(&base_dir);
    }
    Ok(())
}

fn check_pass7_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass7_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = e2e
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("workflow");

    let dir = make_temp_dir("pass7_e2e")?;
    let vault = dir.join("vault");
    fs::create_dir_all(&vault)?;
    write_vault_files(&vault, files)?;

    if mode == "workflow" {
        let uri_new = "obsidian://new?file=Study/SpacedRep.md&content=%23flashcards%2Fsystems%0AWhat%20does%20RRF%20stand%20for%3F%20%3A%3A%20Reciprocal%20Rank%20Fusion%0ASee%20%5B%5BCoreSearch%5D%5D%0A";
        let _ = dispatch_obsidian_uri(&vault, uri_new, &UriDispatchOptions::default())?;

        let mut store = VaultStore::open(&vault)?;
        store.refresh()?;
        let fc_stats = store.sync_flashcards("2026-12-10")?;
        if fc_stats.total_cards == 0 {
            failures.push("pass7_e2e expected >= 1 synced flashcard".into());
        }
        let due = store.due_flashcards("2026-12-10", Some("systems"), 10)?;
        if let Some(first_card) = due.first() {
            let reviewed = store.review_flashcard(&first_card.card_id, 5, "2026-12-10")?;
            if reviewed.state.due_date != "2026-12-11" {
                failures.push(format!(
                    "pass7_e2e SM-2 due_date: got '{}', expected '2026-12-11'",
                    reviewed.state.due_date
                ));
            }
        } else {
            failures.push("pass7_e2e expected due card in deck 'systems'".into());
        }

        let laid = auto_layout_canvas_in_vault(
            &vault,
            "Architecture.canvas",
            &CanvasLayoutConfig::default(),
            false,
        )?;
        if laid.overlap_pairs_after != 0 {
            failures.push("pass7_e2e canvas auto-layout left overlaps".into());
        }

        let idx = index_directory(&vault)?;
        let h_hits = hybrid_search_with_store(
            &idx,
            &store,
            "Reciprocal Rank Fusion",
            &HybridSearchConfig::default(),
        )?;
        if h_hits.is_empty() {
            failures.push("pass7_e2e hybrid FTS5+RRF search returned 0 hits".into());
        }
        let qs_hits = quick_switch(&idx, "SpRep", 5);
        if !qs_hits.iter().any(|h| h.path == "Study/SpacedRep.md") {
            failures.push("pass7_e2e quick_switch missed Study/SpacedRep.md".into());
        }
        let rel = find_related_notes(&idx, "Study/SpacedRep.md", &RelatedNotesConfig::default())?;
        if !rel.related.iter().any(|r| r.path == "CoreSearch.md") {
            failures.push("pass7_e2e related notes missed CoreSearch.md".into());
        }
        let csync = inspect_canvas_graph_sync(&idx, "Architecture.canvas")?;
        if csync.outgoing_notes.is_empty() {
            failures.push("pass7_e2e canvas graph sync missed outgoing notes".into());
        }
    } else if mode == "scale_gate" {
        let idx = index_directory(&vault)?;
        let qs_t0 = Instant::now();
        let qs_hits = quick_switch(&idx, "Note_00420", 10);
        let qs_ms = qs_t0.elapsed().as_secs_f64() * 1000.0;
        if qs_hits.first().map(|h| h.name.as_str()) != Some("Note_00420") {
            failures.push(format!(
                "pass7_scale_gate quick_switch top mismatch: {:?}",
                qs_hits.first().map(|h| &h.name)
            ));
        }
        let max_qs_ms = e2e
            .get("max_quick_switch_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(5.0);
        let eff_qs_limit = if cfg!(debug_assertions) {
            max_qs_ms * 12.0
        } else {
            max_qs_ms
        };
        if qs_ms > eff_qs_limit {
            failures.push(format!(
                "pass7_scale_gate quick_switch {qs_ms:.2}ms > {eff_qs_limit:.2}ms"
            ));
        }

        let h_hits = hybrid_search(&idx, "Note_00420 Synthetic", &HybridSearchConfig::default());
        if h_hits.first().map(|h| h.name.as_str()) != Some("Note_00420") {
            failures.push("pass7_scale_gate hybrid_search top mismatch".into());
        }
        let rel = find_related_notes(&idx, "Note_00420", &RelatedNotesConfig::default())?;
        if rel.related.is_empty() {
            failures.push("pass7_scale_gate related_notes returned empty".into());
        }
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_ofm_ast_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("ofm_ast_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let path = check
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or("ofm_ast_check missing path")?;
        let Some(note) = idx.notes.get(path) else {
            failures.push(format!("ofm_ast[{path}]: note not found"));
            continue;
        };

        if let Some(exp) = check
            .get("expected_flat_callouts")
            .and_then(serde_json::Value::as_array)
        {
            let flat = note.all_callouts_flat();
            if flat.len() != exp.len() {
                failures.push(format!(
                    "ofm_ast[{path}] flat_callouts len: got {}, expected {}",
                    flat.len(),
                    exp.len()
                ));
            } else {
                for (c, e) in flat.iter().zip(exp.iter()) {
                    if let Some(t) = e.get("type").and_then(serde_json::Value::as_str) {
                        if c.callout_type != t {
                            failures.push(format!(
                                "ofm_ast[{path}] callout type: got '{}', expected '{t}'",
                                c.callout_type
                            ));
                        }
                    }
                    if let Some(d) = e.get("depth").and_then(serde_json::Value::as_u64) {
                        if c.depth != d as usize {
                            failures.push(format!(
                                "ofm_ast[{path}] callout depth: got {}, expected {d}",
                                c.depth
                            ));
                        }
                    }
                    if let Some(title) = e.get("title").and_then(serde_json::Value::as_str) {
                        if c.title != title {
                            failures.push(format!(
                                "ofm_ast[{path}] callout title: got '{}', expected '{title}'",
                                c.title
                            ));
                        }
                    }
                    if let Some(cc) = e.get("children_count").and_then(serde_json::Value::as_u64) {
                        if c.children.len() != cc as usize {
                            failures.push(format!(
                                "ofm_ast[{path}] callout children_count: got {}, expected {cc}",
                                c.children.len()
                            ));
                        }
                    }
                }
            }
        }

        if let Some(fdiag) = check.get("expected_footnote_diagnostics") {
            let got = diagnose_footnotes(note);
            if let Some(m) = fdiag.get("missing").and_then(sorted_string_array) {
                if got.missing_definitions != m {
                    failures.push(format!(
                        "ofm_ast[{path}] missing_footnote_defs: got {:?}, expected {m:?}",
                        got.missing_definitions
                    ));
                }
            }
            if let Some(u) = fdiag.get("unused").and_then(sorted_string_array) {
                if got.unused_definitions != u {
                    failures.push(format!(
                        "ofm_ast[{path}] unused_footnote_defs: got {:?}, expected {u:?}",
                        got.unused_definitions
                    ));
                }
            }
            if let Some(d) = fdiag.get("duplicate").and_then(sorted_string_array) {
                if got.duplicate_definitions != d {
                    failures.push(format!(
                        "ofm_ast[{path}] duplicate_footnote_defs: got {:?}, expected {d:?}",
                        got.duplicate_definitions
                    ));
                }
            }
        }

        if let Some(exp_inline_fn) = check
            .get("expected_inline_footnotes")
            .and_then(serde_json::Value::as_array)
        {
            let exp: Vec<String> = exp_inline_fn
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(ToString::to_string)
                .collect();
            if note.inline_footnotes != exp {
                failures.push(format!(
                    "ofm_ast[{path}] inline_footnotes: got {:?}, expected {exp:?}",
                    note.inline_footnotes
                ));
            }
        }

        if let Some(exp_math) = check
            .get("expected_math_count")
            .and_then(serde_json::Value::as_u64)
        {
            if note.math_blocks.len() != exp_math as usize {
                failures.push(format!(
                    "ofm_ast[{path}] math_blocks len: got {}, expected {exp_math}",
                    note.math_blocks.len()
                ));
            }
        }

        if let Some(exp_mermaid) = check
            .get("expected_mermaid_count")
            .and_then(serde_json::Value::as_u64)
        {
            if note.mermaid_blocks.len() != exp_mermaid as usize {
                failures.push(format!(
                    "ofm_ast[{path}] mermaid_blocks len: got {}, expected {exp_mermaid}",
                    note.mermaid_blocks.len()
                ));
            }
        }

        if let Some(exp_tables) = check
            .get("expected_tables")
            .and_then(serde_json::Value::as_array)
        {
            if note.tables.len() != exp_tables.len() {
                failures.push(format!(
                    "ofm_ast[{path}] tables len: got {}, expected {}",
                    note.tables.len(),
                    exp_tables.len()
                ));
            } else {
                for (tbl, et) in note.tables.iter().zip(exp_tables.iter()) {
                    if let Some(eh) = et.get("headers") {
                        let exp_h: Vec<String> = serde_json::from_value(eh.clone())?;
                        if tbl.headers != exp_h {
                            failures.push(format!(
                                "ofm_ast[{path}] table headers: got {:?}, expected {exp_h:?}",
                                tbl.headers
                            ));
                        }
                    }
                    if let Some(ea) = et.get("alignments") {
                        let exp_a: Vec<TableAlign> = serde_json::from_value(ea.clone())?;
                        if tbl.alignments != exp_a {
                            failures.push(format!(
                                "ofm_ast[{path}] table alignments: got {:?}, expected {exp_a:?}",
                                tbl.alignments
                            ));
                        }
                    }
                    if let Some(es) = et.get("sort_types") {
                        let exp_s: Vec<TableSortType> = serde_json::from_value(es.clone())?;
                        if tbl.sort_types != exp_s {
                            failures.push(format!(
                                "ofm_ast[{path}] table sort_types: got {:?}, expected {exp_s:?}",
                                tbl.sort_types
                            ));
                        }
                    }
                    if let Some(er) = et.get("rows") {
                        let exp_r: Vec<Vec<String>> = serde_json::from_value(er.clone())?;
                        if tbl.rows != exp_r {
                            failures.push(format!(
                                "ofm_ast[{path}] table rows: got {:?}, expected {exp_r:?}",
                                tbl.rows
                            ));
                        }
                    }
                }
            }
        }

        if let Some(absent) = check
            .get("expected_stripped_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            let stripped = strip_obsidian_comments(&note.content);
            for needle in absent.iter().filter_map(serde_json::Value::as_str) {
                if stripped.contains(needle) {
                    failures.push(format!(
                        "ofm_ast[{path}] strip_obsidian_comments leaked '{needle}'"
                    ));
                }
            }
        }
        if let Some(present) = check
            .get("expected_stripped_contains")
            .and_then(serde_json::Value::as_array)
        {
            let stripped = strip_obsidian_comments(&note.content);
            for needle in present.iter().filter_map(serde_json::Value::as_str) {
                if !stripped.contains(needle) {
                    failures.push(format!(
                        "ofm_ast[{path}] strip_obsidian_comments missing '{needle}'"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_lint_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("lint_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let use_disk = check
            .get("disk_auto_discover")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let report = if use_disk {
            let dir = make_temp_dir("lint_disk")?;
            write_vault_files(&dir, files)?;
            if let Some(raw_schema) = check
                .get("schema_file_content")
                .and_then(serde_json::Value::as_str)
            {
                let fname = check
                    .get("schema_file_name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(".obsidian-rs-schema.yaml");
                fs::write(dir.join(fname), raw_schema)?;
            }
            let rep = lint_directory(&dir, None);
            let _ = fs::remove_dir_all(&dir);
            rep?
        } else if let Some(yaml_str) = check.get("schema_yaml").and_then(serde_json::Value::as_str)
        {
            let schema = parse_lint_schema(yaml_str)?;
            lint_index(idx, &schema)?
        } else {
            let schema_val = check
                .get("schema")
                .cloned()
                .ok_or("lint_check missing schema or schema_yaml")?;
            let schema: VaultLintSchema = serde_json::from_value(schema_val)?;
            lint_index(idx, &schema)?
        };

        if let Some(exp_passed) = check
            .get("expected_passed")
            .and_then(serde_json::Value::as_bool)
        {
            if report.passed != exp_passed {
                failures.push(format!(
                    "lint passed: got {}, expected {exp_passed} (violations: {:?})",
                    report.passed, report.violations
                ));
            }
        }
        if let Some(exp_err) = check
            .get("expected_error_count")
            .and_then(serde_json::Value::as_u64)
        {
            if report.error_count != exp_err as usize {
                failures.push(format!(
                    "lint error_count: got {}, expected {exp_err} (violations: {:?})",
                    report.error_count, report.violations
                ));
            }
        }
        if let Some(exp_warn) = check
            .get("expected_warning_count")
            .and_then(serde_json::Value::as_u64)
        {
            if report.warning_count != exp_warn as usize {
                failures.push(format!(
                    "lint warning_count: got {}, expected {exp_warn}",
                    report.warning_count
                ));
            }
        }
        if let Some(exp_codes) = check
            .get("expected_violation_codes")
            .and_then(sorted_string_array)
        {
            let mut got: Vec<String> = report.violations.iter().map(|v| v.code.clone()).collect();
            got.sort();
            if got != exp_codes {
                failures.push(format!(
                    "lint violation codes: got {got:?}, expected {exp_codes:?}"
                ));
            }
        }
        if let Some(exp_paths) = check
            .get("expected_violation_paths")
            .and_then(sorted_string_array)
        {
            let mut got: Vec<String> = report
                .violations
                .iter()
                .map(|v| v.path.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            got.sort();
            if got != exp_paths {
                failures.push(format!(
                    "lint violation paths: got {got:?}, expected {exp_paths:?}"
                ));
            }
        }
        if let Some(max_ms) = check.get("max_lint_ms").and_then(serde_json::Value::as_f64) {
            let eff = if cfg!(debug_assertions) {
                max_ms * 15.0
            } else {
                max_ms
            };
            if report.elapsed_ms > eff {
                failures.push(format!(
                    "lint elapsed_ms {:.2}ms exceeded {:.2}ms gate",
                    report.elapsed_ms, eff
                ));
            }
        }
        if check
            .get("check_markdown_report")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let md = report.render_markdown();
            if !md.contains("# Vault Schema Lint Report") {
                failures.push("lint render_markdown missing header".into());
            }
        }
    }
    Ok(())
}

fn check_logseq_import_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("logseq_import_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let input: BTreeMap<String, String> = serde_json::from_value(
            check
                .get("input_files")
                .cloned()
                .ok_or("logseq_import_check missing input_files")?,
        )?;
        let mut opts = LogseqImportOptions::default();
        if let Some(df) = check
            .get("daily_folder")
            .and_then(serde_json::Value::as_str)
        {
            opts.daily_folder = df.to_string();
        }
        if let Some(mf) = check.get("max_files").and_then(serde_json::Value::as_u64) {
            opts.max_files = mf as usize;
        }
        if let Some(mfb) = check
            .get("max_file_bytes")
            .and_then(serde_json::Value::as_u64)
        {
            opts.max_file_bytes = mfb as usize;
        }

        let res = import_logseq_in_memory(&input, &opts);
        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "logseq_import expected error containing '{exp_err}', but succeeded"
                )),
                Err(e) => {
                    if !e
                        .to_string()
                        .to_lowercase()
                        .contains(&exp_err.to_lowercase())
                    {
                        failures.push(format!(
                            "logseq_import error '{}' did not contain '{exp_err}'",
                            e
                        ));
                    }
                }
            }
            continue;
        }

        let (out_files, report) = res?;
        if let Some(exp_files) = check.get("expected_files").and_then(sorted_string_array) {
            let mut got = report.files.clone();
            got.sort();
            if got != exp_files {
                failures.push(format!(
                    "logseq_import files: got {got:?}, expected {exp_files:?}"
                ));
            }
        }
        if let Some(exp_j) = check
            .get("expected_journals_converted")
            .and_then(serde_json::Value::as_u64)
        {
            if report.journals_converted != exp_j as usize {
                failures.push(format!(
                    "logseq_import journals_converted: got {}, expected {exp_j}",
                    report.journals_converted
                ));
            }
        }
        if let Some(exp_t) = check
            .get("expected_tasks_converted")
            .and_then(serde_json::Value::as_u64)
        {
            if report.tasks_converted != exp_t as usize {
                failures.push(format!(
                    "logseq_import tasks_converted: got {}, expected {exp_t}",
                    report.tasks_converted
                ));
            }
        }
        if let Some(exp_r) = check
            .get("expected_block_refs_resolved")
            .and_then(serde_json::Value::as_u64)
        {
            if report.block_refs_resolved != exp_r as usize {
                failures.push(format!(
                    "logseq_import block_refs_resolved: got {}, expected {exp_r}",
                    report.block_refs_resolved
                ));
            }
        }
        if let Some(exp_e) = check
            .get("expected_embeds_converted")
            .and_then(serde_json::Value::as_u64)
        {
            if report.embeds_converted != exp_e as usize {
                failures.push(format!(
                    "logseq_import embeds_converted: got {}, expected {exp_e}",
                    report.embeds_converted
                ));
            }
        }
        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = out_files.get(fpath) else {
                    failures.push(format!("logseq_import missing output file '{fpath}'"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for n in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(n) {
                            failures.push(format!(
                                "logseq_import[{fpath}] missing '{n}' (got:\n{content})"
                            ));
                        }
                    }
                }
            }
        }
        if let Some(map) = check
            .get("expected_file_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = out_files.get(fpath) else {
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for n in arr.iter().filter_map(serde_json::Value::as_str) {
                        if content.contains(n) {
                            failures.push(format!(
                                "logseq_import[{fpath}] unexpectedly contained '{n}'"
                            ));
                        }
                    }
                }
            }
        }
        if let Some(exp_res) = check
            .get("expected_post_resolved_links")
            .and_then(serde_json::Value::as_u64)
        {
            let post_idx = index_vault(&out_files);
            if post_idx.resolved_links != exp_res as usize {
                failures.push(format!(
                    "logseq_import post resolved_links: got {}, expected {exp_res}",
                    post_idx.resolved_links
                ));
            }
        }
    }
    Ok(())
}

fn check_notion_zip_import_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("notion_zip_import_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let mut opts = NotionImportOptions::default();
        if let Some(v) = check.get("max_files").and_then(serde_json::Value::as_u64) {
            opts.max_files = v as usize;
        }
        if let Some(v) = check
            .get("max_total_bytes")
            .and_then(serde_json::Value::as_u64)
        {
            opts.max_total_bytes = v as usize;
        }
        if let Some(v) = check
            .get("max_compression_ratio")
            .and_then(serde_json::Value::as_f64)
        {
            opts.max_compression_ratio = v;
        }
        if let Some(v) = check
            .get("max_nested_zip_depth")
            .and_then(serde_json::Value::as_u64)
        {
            opts.max_nested_zip_depth = v as usize;
        }

        let mode = check
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("standard");

        let zip_bytes: Vec<u8> = match mode {
            "zip_bomb" => {
                let bomb_payload = vec![b'A'; 512 * 1024];
                create_unvalidated_zip_for_test(&[("Export/Bomb.md", &bomb_payload)])?
            }
            "path_traversal" => {
                let bad_path = check
                    .get("malicious_path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("../../etc/passwd.md");
                create_unvalidated_zip_for_test(&[(bad_path, b"evil")])?
            }
            "deep_nested_zip" => {
                let mut inner = create_unvalidated_zip_for_test(&[("Note.md", b"# Deep\n")])?;
                for lvl in 0..4 {
                    let name = format!("Layer{lvl}.zip");
                    inner = create_unvalidated_zip_for_test(&[(&name, &inner)])?;
                }
                inner
            }
            "nested" => {
                let inner_entries_map: BTreeMap<String, String> = serde_json::from_value(
                    check
                        .get("nested_entries")
                        .cloned()
                        .ok_or("nested mode missing nested_entries")?,
                )?;
                let inner_bytes_map: BTreeMap<String, Vec<u8>> = inner_entries_map
                    .into_iter()
                    .map(|(k, v)| (k, v.into_bytes()))
                    .collect();
                let inner_zip = create_zip_bytes(&inner_bytes_map)?;
                let mut outer: BTreeMap<String, Vec<u8>> = BTreeMap::new();
                outer.insert("Export-abc123/Part-1.zip".to_string(), inner_zip);
                create_zip_bytes(&outer)?
            }
            _ => {
                let entries_map: BTreeMap<String, String> = serde_json::from_value(
                    check
                        .get("zip_entries")
                        .cloned()
                        .ok_or("notion_zip_import_check missing zip_entries")?,
                )?;
                let bytes_map: BTreeMap<String, Vec<u8>> = entries_map
                    .into_iter()
                    .map(|(k, v)| (k, v.into_bytes()))
                    .collect();
                create_zip_bytes(&bytes_map)?
            }
        };

        let res = import_notion_zip_bytes(&zip_bytes, &opts);
        if let Some(exp_err) = check
            .get("expected_error_contains")
            .and_then(serde_json::Value::as_str)
        {
            match res {
                Ok(_) => failures.push(format!(
                    "notion_zip_import[{mode}] expected error containing '{exp_err}', but succeeded"
                )),
                Err(e) => {
                    if !e
                        .to_string()
                        .to_lowercase()
                        .contains(&exp_err.to_lowercase())
                    {
                        failures.push(format!(
                            "notion_zip_import[{mode}] error '{e}' did not contain '{exp_err}'"
                        ));
                    }
                }
            }
            continue;
        }

        let (out_bytes, report) = res?;
        if let Some(exp_files) = check.get("expected_files").and_then(sorted_string_array) {
            let mut got = report.files.clone();
            got.sort();
            if got != exp_files {
                failures.push(format!(
                    "notion_zip_import files: got {got:?}, expected {exp_files:?}"
                ));
            }
        }
        if let Some(exp_db) = check
            .get("expected_csv_databases")
            .and_then(serde_json::Value::as_u64)
        {
            if report.csv_databases_converted != exp_db as usize {
                failures.push(format!(
                    "notion_zip_import csv_databases: got {}, expected {exp_db}",
                    report.csv_databases_converted
                ));
            }
        }
        if let Some(exp_rows) = check
            .get("expected_csv_rows")
            .and_then(serde_json::Value::as_u64)
        {
            if report.csv_rows_imported != exp_rows as usize {
                failures.push(format!(
                    "notion_zip_import csv_rows: got {}, expected {exp_rows}",
                    report.csv_rows_imported
                ));
            }
        }
        if let Some(exp_nested) = check
            .get("expected_nested_zips")
            .and_then(serde_json::Value::as_u64)
        {
            if report.nested_zips_unpacked != exp_nested as usize {
                failures.push(format!(
                    "notion_zip_import nested_zips: got {}, expected {exp_nested}",
                    report.nested_zips_unpacked
                ));
            }
        }

        let out_strings: BTreeMap<String, String> = out_bytes
            .iter()
            .filter_map(|(k, v)| {
                std::str::from_utf8(v)
                    .ok()
                    .map(|s| (k.clone(), s.to_string()))
            })
            .collect();

        if let Some(map) = check
            .get("expected_file_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (fpath, needles) in map {
                let Some(content) = out_strings.get(fpath) else {
                    failures.push(format!("notion_zip_import missing file '{fpath}'"));
                    continue;
                };
                if let Some(arr) = needles.as_array() {
                    for n in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !content.contains(n) {
                            failures.push(format!(
                                "notion_zip_import[{fpath}] missing '{n}' (got:\n{content})"
                            ));
                        }
                    }
                }
            }
        }

        if let Some(base_eval) = check.get("evaluate_generated_base") {
            let base_path = base_eval
                .get("base_path")
                .and_then(serde_json::Value::as_str)
                .ok_or("evaluate_generated_base missing base_path")?;
            let exp_rows = base_eval
                .get("expected_row_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
            let imported_idx = index_vault(&out_strings);
            let res = imported_idx.evaluate_base(base_path, None)?;
            if res.rows.len() != exp_rows {
                failures.push(format!(
                    "notion_zip_import generated base '{base_path}' rows: got {}, expected {exp_rows}",
                    res.rows.len()
                ));
            }
        }
    }
    Ok(())
}

fn check_crdt_merge_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("crdt_merge_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let base = check
            .get("base")
            .and_then(serde_json::Value::as_str)
            .ok_or("crdt_merge_check missing base")?;
        let replicas_arr = check
            .get("replicas")
            .and_then(serde_json::Value::as_array)
            .ok_or("crdt_merge_check missing replicas")?;

        let mut pairs: Vec<(&str, &str)> = Vec::new();
        for item in replicas_arr {
            let rid = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or("replica missing id")?;
            let content = item
                .get("content")
                .and_then(serde_json::Value::as_str)
                .ok_or("replica missing content")?;
            pairs.push((rid, content));
        }

        let report = crdt_merge_notes(base, &pairs)?;
        if report.merged.contains("<<<<<<<") || report.merged.contains(">>>>>>>") {
            failures.push("crdt_merge emitted conflict markers".into());
        }

        if check
            .get("verify_sec_laws")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
        {
            let rev_pairs: Vec<(&str, &str)> = pairs.iter().copied().rev().collect();
            let rev_report = crdt_merge_notes(base, &rev_pairs)?;
            if report.merged != rev_report.merged || report.state != rev_report.state {
                failures.push("crdt_merge violated commutativity law".into());
            }
            let idem = report.state.merge(&report.state);
            if idem != report.state {
                failures.push("crdt_merge violated idempotence law".into());
            }
            if pairs.len() >= 3 {
                let base_doc = CrdtNoteDoc::from_markdown("base", base);
                let mut docs: Vec<CrdtNoteDoc> = Vec::new();
                for &(rid, content) in &pairs {
                    let mut d = base_doc.fork(rid);
                    d.apply_local_markdown(content);
                    docs.push(d);
                }
                if let (Some(a), Some(b), Some(c)) = (docs.first(), docs.get(1), docs.get(2)) {
                    let left = a.merge(b).merge(c);
                    let right = a.merge(&b.merge(c));
                    if left != right || left.to_markdown() != right.to_markdown() {
                        failures.push("crdt_merge violated associativity law".into());
                    }
                }
            }
        }

        if let Some(arr) = check
            .get("expected_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if !report.merged.contains(needle) {
                    failures.push(format!(
                        "crdt_merge missing '{needle}' (got:\n{})",
                        report.merged
                    ));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if report.merged.contains(needle) {
                    failures.push(format!("crdt_merge unexpectedly contained '{needle}'"));
                }
            }
        }
    }
    Ok(())
}

fn check_pass8_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass8_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = e2e
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("workflow");

    if mode == "workflow" {
        let mut logseq_in = BTreeMap::new();
        logseq_in.insert(
            "pages/Design.md".to_string(),
            "status:: active\ntags:: architecture, rust\n- TODO Ship OFM renderer\n  id:: blk-ship-1\n- Core spec\n".to_string(),
        );
        logseq_in.insert(
            "journals/2026_12_10.md".to_string(),
            "- Reviewed ((blk-ship-1)) and {{embed [[Design]]}}\n".to_string(),
        );
        let (mut vault_files, ls_rep) =
            import_logseq_in_memory(&logseq_in, &LogseqImportOptions::default())?;
        if ls_rep.block_refs_resolved != 1 || ls_rep.journals_converted != 1 {
            failures.push("pass8_e2e logseq import counts mismatch".into());
        }

        let mut notion_entries = BTreeMap::new();
        notion_entries.insert(
            "Roadmap 9f1c2e3a4b5c6d7e8f9a0b1c2d3e4f5a.csv".to_string(),
            b"Name,Status,Priority\nLaunch Engine,active,1\nWrite Docs,draft,2\n".to_vec(),
        );
        notion_entries.insert(
            "Overview a1b2c3d4e5f60718293a4b5c6d7e8f90.md".to_string(),
            b"# Overview\nSee [Launch](Roadmap%209f1c2e3a4b5c6d7e8f9a0b1c2d3e4f5a/Launch%20Engine.md)\n%%TOP_SECRET_INTERNAL%%\n".to_vec(),
        );
        let notion_zip = create_zip_bytes(&notion_entries)?;
        let (notion_out, n_rep) =
            import_notion_zip_bytes(&notion_zip, &NotionImportOptions::default())?;
        if n_rep.base_views_generated != 1 || n_rep.csv_rows_imported != 2 {
            failures.push("pass8_e2e notion import counts mismatch".into());
        }
        for (k, v) in notion_out {
            if let Ok(s) = String::from_utf8(v) {
                vault_files.insert(k, s);
            }
        }

        let base_design = vault_files.get("Design.md").cloned().unwrap_or_default();
        let rep_a = format!(
            "{base_design}\n> [!tip]+ Replica A\n> Added math $E = mc^2$[^1]\n\n[^1]: Einstein\n"
        );
        let rep_b = base_design.replace("status: active", "status: shipped");
        let crdt = crdt_merge_notes(&base_design, &[("alice", &rep_a), ("bob", &rep_b)])?;
        vault_files.insert("Design.md".to_string(), crdt.merged);

        let schema = parse_lint_schema(
            "max_broken_links: 5\ncheck_footnotes: true\nrules:\n  - name: roadmap\n    folder: Roadmap\n    required: [title, status, priority]\n    properties:\n      priority:\n        type: number\n        min: 1\n        max: 5\n",
        )?;
        let lint_rep = lint_vault(&vault_files, &schema)?;
        if !lint_rep.passed {
            failures.push(format!(
                "pass8_e2e lint unexpectedly failed: {:?}",
                lint_rep.violations
            ));
        }

        let idx = index_vault(&vault_files);
        let base_res = idx.evaluate_base("Roadmap.base", None)?;
        if base_res.rows.len() != 2 {
            failures.push(format!(
                "pass8_e2e Roadmap.base rows: got {}, expected 2",
                base_res.rows.len()
            ));
        }
        let (site, _) = publish_vault_in_memory(&vault_files, &PublishConfig::default());
        if let Some(ov_html) = site.get("Overview.html") {
            if ov_html.contains("TOP_SECRET_INTERNAL") {
                failures.push("pass8_e2e Overview.html leaked hidden %%comment%%".into());
            }
        }
        if let Some(sidx) = site.get("search-index.json") {
            if sidx.contains("TOP_SECRET_INTERNAL") {
                failures.push("pass8_e2e search-index.json leaked hidden %%comment%%".into());
            }
        }
        if let Some(des_html) = site.get("Design.html") {
            if !des_html.contains("footnote-backref") || !des_html.contains("callout-tip") {
                failures
                    .push("pass8_e2e Design.html missing bidirectional footnote or callout".into());
            }
        }
    } else if mode == "lint_scale_gate" {
        let idx = index_vault(files);
        let schema = parse_lint_schema(
            "max_broken_links: 0\ncheck_footnotes: true\nallowed_tags: [vault, topic, domain]\nrules:\n  - name: synthetic_notes\n    required: [status, priority, created]\n    properties:\n      created:\n        type: date\n        pattern: \"^2026-01-\\\\d{2}$\"\n      status:\n        type: enum\n        enum_values: [active, review, archived]\n      priority:\n        type: number\n        min: 1\n        max: 5\n",
        )?;
        let lint_rep = lint_index(&idx, &schema)?;
        if !lint_rep.passed {
            failures.push(format!(
                "pass8_lint_scale_gate failed with {} error(s): {:?}",
                lint_rep.error_count,
                lint_rep.violations.first()
            ));
        }
        let max_ms = e2e
            .get("max_lint_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(10.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if lint_rep.elapsed_ms > eff_limit {
            failures.push(format!(
                "pass8_lint_scale_gate elapsed {:.2}ms exceeded {:.2}ms gate",
                lint_rep.elapsed_ms, eff_limit
            ));
        }
    }

    Ok(())
}

fn check_book_export_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("book_export_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let root_note = check
            .get("root_note")
            .and_then(serde_json::Value::as_str)
            .ok_or("book_export_check missing root_note")?;
        let mut cfg = BookExportConfig::default();
        if let Some(t) = check.get("title").and_then(serde_json::Value::as_str) {
            cfg.title = Some(t.to_string());
        }
        if let Some(a) = check.get("author").and_then(serde_json::Value::as_str) {
            cfg.author = Some(a.to_string());
        }
        if let Some(d) = check.get("max_depth").and_then(serde_json::Value::as_u64) {
            cfg.max_depth = d as usize;
        }
        if let Some(c) = check
            .get("max_chapters")
            .and_then(serde_json::Value::as_u64)
        {
            cfg.max_chapters = c as usize;
        }
        if let Some(e) = check
            .get("max_embed_depth")
            .and_then(serde_json::Value::as_u64)
        {
            cfg.max_embed_depth = e as usize;
        }
        if let Some(fm) = check
            .get("include_frontmatter")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.include_frontmatter = fm;
        }
        if let Some(sd) = check
            .get("skip_drafts")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.skip_drafts = sd;
        }

        let disk_roundtrip = check
            .get("disk_roundtrip")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let (html, report) = if disk_roundtrip {
            let tmp = make_temp_dir("book_export")?;
            for (rel, content) in files {
                let p = tmp.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&p, content)?;
            }
            let out_html = tmp.join("exported-book.html");
            let res = export_book_to_file(&tmp, root_note, Some(&out_html), &cfg);
            let disk_html = fs::read_to_string(&out_html).ok();
            let _ = fs::remove_dir_all(&tmp);
            let (html, rep) = res?;
            if disk_html.as_deref() != Some(html.as_str()) {
                failures.push("book_export disk_roundtrip file content mismatch".into());
            }
            (html, rep)
        } else {
            export_book_in_memory(files, root_note, &cfg)?
        };

        if let Some(exp_title) = check
            .get("expected_title")
            .and_then(serde_json::Value::as_str)
        {
            if report.title != exp_title {
                failures.push(format!(
                    "book_export title: got '{}', expected '{exp_title}'",
                    report.title
                ));
            }
        }
        if let Some(exp_author) = check
            .get("expected_author")
            .and_then(serde_json::Value::as_str)
        {
            if report.author.as_deref() != Some(exp_author) {
                failures.push(format!(
                    "book_export author: got {:?}, expected Some('{exp_author}')",
                    report.author
                ));
            }
        }
        if let Some(exp_chapters) = check
            .get("expected_chapters")
            .and_then(serde_json::Value::as_array)
        {
            let expected: Vec<String> = exp_chapters
                .iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect();
            if report.chapters != expected {
                failures.push(format!(
                    "book_export chapters: got {:?}, expected {:?}",
                    report.chapters, expected
                ));
            }
        }
        if let Some(exp_toc_nums) = check
            .get("expected_toc_numbers")
            .and_then(serde_json::Value::as_array)
        {
            let expected: Vec<String> = exp_toc_nums
                .iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect();
            let got: Vec<String> = report.toc.iter().map(|t| t.number.clone()).collect();
            if got != expected {
                failures.push(format!(
                    "book_export toc_numbers: got {got:?}, expected {expected:?}"
                ));
            }
        }
        if let Some(exp_cycles) = check
            .get("expected_cycles_min")
            .and_then(serde_json::Value::as_u64)
        {
            if report.cycles_detected.len() < exp_cycles as usize {
                failures.push(format!(
                    "book_export cycles_detected: got {}, expected >= {exp_cycles}",
                    report.cycles_detected.len()
                ));
            }
        }
        if let Some(exp_trunc) = check
            .get("expected_depth_truncated_min")
            .and_then(serde_json::Value::as_u64)
        {
            if report.depth_truncated_links < exp_trunc as usize {
                failures.push(format!(
                    "book_export depth_truncated_links: got {}, expected >= {exp_trunc}",
                    report.depth_truncated_links
                ));
            }
        }
        if let Some(exp_limit) = check
            .get("expected_chapter_limit_reached")
            .and_then(serde_json::Value::as_bool)
        {
            if report.chapter_limit_reached != exp_limit {
                failures.push(format!(
                    "book_export chapter_limit_reached: got {}, expected {exp_limit}",
                    report.chapter_limit_reached
                ));
            }
        }
        if let Some(exp_canvases) = check
            .get("expected_embedded_canvases")
            .and_then(serde_json::Value::as_u64)
        {
            if report.embedded_canvases != exp_canvases as usize {
                failures.push(format!(
                    "book_export embedded_canvases: got {}, expected {exp_canvases}",
                    report.embedded_canvases
                ));
            }
        }
        if let Some(exp_trans) = check
            .get("expected_transclusions_min")
            .and_then(serde_json::Value::as_u64)
        {
            if report.transclusions_inlined < exp_trans as usize {
                failures.push(format!(
                    "book_export transclusions_inlined: got {}, expected >= {exp_trans}",
                    report.transclusions_inlined
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_html_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if !html.contains(needle) {
                    failures.push(format!("book_export html missing '{needle}'"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_html_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if html.contains(needle) {
                    failures.push(format!(
                        "book_export html unexpectedly contained '{needle}'"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_canvas_svg_cases(
    idx: &VaultIndex,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("canvas_svg_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let path = check
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or("canvas_svg_check missing path")?;
        let Some(doc) = idx.canvases.get(path) else {
            failures.push(format!("canvas_svg_check canvas '{path}' not found"));
            continue;
        };
        let svg = render_canvas_to_svg(doc);
        let sanitized = sanitize_html(&svg);
        if let Some(arr) = check
            .get("expected_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if !svg.contains(needle) || !sanitized.contains(needle) {
                    failures.push(format!(
                        "canvas_svg '{path}' missing '{needle}' (after sanitize)"
                    ));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if svg.contains(needle) || sanitized.contains(needle) {
                    failures.push(format!(
                        "canvas_svg '{path}' unexpectedly contained '{needle}'"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_vault_stats_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(check) = fixture.get("vault_stats_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let as_of = check
        .get("as_of_date")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("2026-12-10");

    let report = if let Some(reviews) = check
        .get("flashcard_reviews")
        .and_then(serde_json::Value::as_array)
    {
        let tmp = make_temp_dir("stats_fc")?;
        for (rel, content) in files {
            let p = tmp.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&p, content)?;
        }
        let mut store = VaultStore::open(&tmp)?;
        let _ = store.refresh()?;
        let _ = store.sync_flashcards(as_of)?;
        let cards = store.list_flashcards(None)?;
        for rev in reviews {
            let card_idx = rev
                .get("card_index")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
            let quality = rev
                .get("quality")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(4) as u8;
            let review_date = rev
                .get("date")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(as_of);
            if let Some(card) = cards.get(card_idx) {
                let _ = store.review_flashcard(&card.card_id, quality, review_date)?;
            }
        }
        drop(store);
        let rep = compute_vault_stats_from_directory(&tmp, Some(as_of))?;
        let _ = fs::remove_dir_all(&tmp);
        rep
    } else {
        compute_vault_stats(idx, None, Some(as_of))
    };

    // Ensure JSON serialization has no NaN/Inf and round-trips cleanly
    let json_val = serde_json::to_value(&report)?;
    if let Some(expected_map) = check
        .get("expected_fields")
        .and_then(serde_json::Value::as_object)
    {
        for (dot_key, exp_val) in expected_map {
            let mut cur = &json_val;
            for seg in dot_key.split('.') {
                cur = cur.get(seg).unwrap_or(&serde_json::Value::Null);
            }
            if let (Some(got_f), Some(exp_f)) = (cur.as_f64(), exp_val.as_f64()) {
                if (got_f - exp_f).abs() > 0.01 {
                    failures.push(format!(
                        "vault_stats.{dot_key}: got {got_f}, expected {exp_f}"
                    ));
                }
            } else if cur != exp_val {
                failures.push(format!(
                    "vault_stats.{dot_key}: got {cur}, expected {exp_val}"
                ));
            }
        }
    }

    if let Some(arr) = check
        .get("expected_markdown_contains")
        .and_then(serde_json::Value::as_array)
    {
        let md = report.render_markdown();
        for needle in arr.iter().filter_map(serde_json::Value::as_str) {
            if !md.contains(needle) {
                failures.push(format!("vault_stats markdown missing '{needle}'"));
            }
        }
    }
    Ok(())
}

fn check_fix_links_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(check) = fixture.get("fix_links_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let plan = plan_fix_links_in_memory(files, true);
    let (applied_files, apply_rep) = apply_fix_links_in_memory(files);

    if let Some(exp_stems) = check
        .get("expected_ambiguous_stems")
        .and_then(serde_json::Value::as_u64)
    {
        if plan.report.ambiguous_stems.len() != exp_stems as usize {
            failures.push(format!(
                "fix_links ambiguous_stems: got {}, expected {exp_stems}",
                plan.report.ambiguous_stems.len()
            ));
        }
    }
    if let Some(exp_aliases) = check
        .get("expected_duplicate_aliases")
        .and_then(serde_json::Value::as_u64)
    {
        if plan.report.duplicate_aliases.len() != exp_aliases as usize {
            failures.push(format!(
                "fix_links duplicate_aliases: got {}, expected {exp_aliases}",
                plan.report.duplicate_aliases.len()
            ));
        }
    }
    if let Some(exp_total) = check
        .get("expected_total_rewrites")
        .and_then(serde_json::Value::as_u64)
    {
        if plan.report.total_ambiguous_links != exp_total as usize {
            failures.push(format!(
                "fix_links total_ambiguous_links: got {}, expected {exp_total}",
                plan.report.total_ambiguous_links
            ));
        }
    }
    if let Some(exp_files) = check
        .get("expected_files_modified")
        .and_then(sorted_string_array)
    {
        let mut got = apply_rep.files_modified.clone();
        got.sort();
        if got != exp_files {
            failures.push(format!(
                "fix_links files_modified: got {got:?}, expected {exp_files:?}"
            ));
        }
    }
    if let Some(diff_needles) = check
        .get("expected_diff_contains")
        .and_then(serde_json::Value::as_array)
    {
        for needle in diff_needles.iter().filter_map(serde_json::Value::as_str) {
            if !plan.report.unified_diff.contains(needle) {
                failures.push(format!("fix_links unified_diff missing '{needle}'"));
            }
        }
    }
    if let Some(file_checks) = check
        .get("expected_file_contains")
        .and_then(serde_json::Value::as_object)
    {
        for (path, needles_val) in file_checks {
            let content = applied_files.get(path).map(String::as_str).unwrap_or("");
            if let Some(arr) = needles_val.as_array() {
                for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                    if !content.contains(needle) {
                        failures.push(format!(
                            "fix_links applied '{path}' missing '{needle}' (got: {content})"
                        ));
                    }
                }
            }
        }
    }

    // Verify strict idempotence on second pass
    let second_plan = plan_fix_links_in_memory(&applied_files, true);
    if second_plan.report.total_ambiguous_links != 0 {
        failures.push(format!(
            "fix_links not idempotent: {} ambiguous links remain after apply",
            second_plan.report.total_ambiguous_links
        ));
    }

    // Optional on-disk dry-run + apply check
    if check
        .get("verify_disk_apply")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        let tmp = make_temp_dir("fix_links")?;
        for (rel, content) in files {
            let p = tmp.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&p, content)?;
        }
        let dry_rep = fix_links_in_vault(&tmp, true)?;
        if dry_rep.total_ambiguous_links != plan.report.total_ambiguous_links {
            failures.push("fix_links disk dry-run count mismatch".into());
        }
        // Verify dry-run did not modify files
        for (rel, orig) in files {
            let cur = fs::read_to_string(tmp.join(rel))?;
            if cur != *orig {
                failures.push(format!("fix_links dry-run modified '{rel}' on disk"));
            }
        }
        let app_rep = fix_links_in_vault(&tmp, false)?;
        if app_rep.total_ambiguous_links != plan.report.total_ambiguous_links {
            failures.push("fix_links disk apply count mismatch".into());
        }
        let after_rep = fix_links_in_vault(&tmp, true)?;
        let _ = fs::remove_dir_all(&tmp);
        if after_rep.total_ambiguous_links != 0 {
            failures.push("fix_links disk second pass still found ambiguous links".into());
        }
    }

    Ok(())
}

fn check_git_merge_driver_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("git_merge_driver_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let base = check
            .get("base")
            .and_then(serde_json::Value::as_str)
            .ok_or("git_merge_driver_check missing base")?;
        let ours = check
            .get("ours")
            .and_then(serde_json::Value::as_str)
            .ok_or("git_merge_driver_check missing ours")?;
        let theirs = check
            .get("theirs")
            .and_then(serde_json::Value::as_str)
            .ok_or("git_merge_driver_check missing theirs")?;
        let strategy_str = check
            .get("strategy")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("semantic");
        let strategy = GitMergeStrategy::parse_str(strategy_str)?;
        let marker_size = check
            .get("marker_size")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(7) as usize;
        let show_base = check
            .get("show_base")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let opts = GitMergeDriverOptions {
            strategy,
            marker_size,
            show_base,
            logical_path: check
                .get("logical_path")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string),
            ..GitMergeDriverOptions::default()
        };

        let disk_contract = check
            .get("disk_in_place")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let report = if disk_contract {
            let tmp = make_temp_dir("git_merge_driver")?;
            let bp = tmp.join("base.md");
            let op = tmp.join("ours.md");
            let tp = tmp.join("theirs.md");
            fs::write(&bp, base)?;
            fs::write(&op, ours)?;
            fs::write(&tp, theirs)?;
            let rep = run_git_merge_driver_files(&bp, &op, &tp, None, &opts)?;
            let on_disk_ours = fs::read_to_string(&op)?;
            let on_disk_base = fs::read_to_string(&bp)?;
            let on_disk_theirs = fs::read_to_string(&tp)?;
            let _ = fs::remove_dir_all(&tmp);
            if on_disk_ours != rep.merged {
                failures.push("git_merge_driver did not write merged output into %A (ours)".into());
            }
            if on_disk_base != base || on_disk_theirs != theirs {
                failures.push("git_merge_driver unexpectedly mutated %O or %B".into());
            }
            rep
        } else {
            run_git_merge_driver_in_memory(base, ours, theirs, &opts)?
        };

        if let Some(exp_code) = check
            .get("expected_exit_code")
            .and_then(serde_json::Value::as_i64)
        {
            if i64::from(report.exit_code) != exp_code {
                failures.push(format!(
                    "git_merge_driver exit_code: got {}, expected {exp_code}",
                    report.exit_code
                ));
            }
        }
        if let Some(exp_clean) = check
            .get("expected_clean")
            .and_then(serde_json::Value::as_bool)
        {
            if report.clean != exp_clean {
                failures.push(format!(
                    "git_merge_driver clean: got {}, expected {exp_clean}",
                    report.clean
                ));
            }
        }
        if let Some(arr) = check
            .get("expected_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if !report.merged.contains(needle) {
                    failures.push(format!("git_merge_driver merged output missing '{needle}'"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if report.merged.contains(needle) {
                    failures.push(format!(
                        "git_merge_driver merged output unexpectedly contained '{needle}'"
                    ));
                }
            }
        }
        if check
            .get("check_config_snippet")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let snippet = git_merge_driver_config_snippet(strategy);
            if !snippet.contains("[merge \"obsidian-rs\"]")
                || !snippet.contains("*.md merge=obsidian-rs")
                || !snippet.contains("%O %A %B")
            {
                failures.push("git_merge_driver config snippet missing required git fields".into());
            }
        }
    }
    Ok(())
}

fn check_pass9_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass9_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = e2e
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("workflow");

    if mode == "workflow" {
        // 1. Disambiguate ambiguous wikilinks
        let (mut fixed_files, fix_rep) = apply_fix_links_in_memory(files);
        if fix_rep.total_ambiguous_links < 2 {
            failures.push(format!(
                "pass9_e2e expected >= 2 ambiguous link fixes, got {}",
                fix_rep.total_ambiguous_links
            ));
        }

        // 2. Run Git CRDT merge driver on concurrent edits to MOC
        let base_moc = fixed_files.get("Handbook.md").cloned().unwrap_or_default();
        let ours_moc = base_moc.replace("status: draft", "status: published");
        let theirs_moc = format!("{base_moc}\n> [!tip] Synced\n> Merged cleanly via CRDT.\n");
        let gmd = run_git_merge_driver_in_memory(
            &base_moc,
            &ours_moc,
            &theirs_moc,
            &GitMergeDriverOptions {
                strategy: GitMergeStrategy::Hybrid,
                ..GitMergeDriverOptions::default()
            },
        )?;
        if gmd.exit_code != 0 || !gmd.clean {
            failures.push("pass9_e2e hybrid git-merge-driver expected clean exit 0".into());
        }
        fixed_files.insert("Handbook.md".to_string(), gmd.merged);

        // 3. Compute Vault Health Stats
        let idx = index_vault(&fixed_files);
        let stats = compute_vault_stats(&idx, None, Some("2026-12-10"));
        if stats.links.ambiguous_wikilink_count != 0 {
            failures.push(format!(
                "pass9_e2e expected 0 ambiguous wikilinks after fix-links, got {}",
                stats.links.ambiguous_wikilink_count
            ));
        }
        if stats.note_count < 4 || stats.graph.diameter == 0 {
            failures.push("pass9_e2e unexpected stats note_count or graph diameter".into());
        }

        // 4. Export print-ready book from Handbook.md
        let (html, book_rep) =
            export_book_in_memory(&fixed_files, "Handbook.md", &BookExportConfig::default())?;
        if book_rep.chapter_count < 4 || book_rep.embedded_canvases < 1 {
            failures.push(format!(
                "pass9_e2e book export chapters={} canvases={}",
                book_rep.chapter_count, book_rep.embedded_canvases
            ));
        }
        if !html.contains("@media print")
            || !html.contains("<svg class=\"obsidian-canvas-svg\"")
            || !html.contains("callout-tip")
            || html.contains("<script")
        {
            failures.push(
                "pass9_e2e book HTML missing expected print/SVG/callout or failed XSS check".into(),
            );
        }
    } else if mode == "scale_stats_fix_links" {
        let idx = index_vault(files);
        let stats = compute_vault_stats(&idx, None, Some("2026-12-10"));
        if stats.note_count != files.len()
            || !stats.word_counts.mean_words.is_finite()
            || !stats.graph.clustering_coefficient.is_finite()
            || !stats.links.orphan_pct.is_finite()
        {
            failures.push("pass9_scale_stats produced invalid/NaN metrics".into());
        }
        let max_ms = e2e
            .get("max_stats_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(250.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if stats.elapsed_ms > eff_limit {
            failures.push(format!(
                "pass9_scale_stats elapsed {:.2}ms exceeded {:.2}ms gate",
                stats.elapsed_ms, eff_limit
            ));
        }
    } else if mode == "large_moc_book_gate" {
        let chapter_n = e2e
            .get("chapter_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(100) as usize;
        let mut book_files: BTreeMap<String, String> = BTreeMap::new();
        let mut moc = String::from("---\ntitle: Large Scale Manual\nauthor: Benchmark Suite\n---\n# Large Scale Manual\n\n");
        for i in 1..chapter_n {
            moc.push_str(&format!("- [[Chapter_{i:03}]]\n"));
            let next_link = if i + 1 < chapter_n {
                format!("Next: [[Chapter_{:03}]].", i + 1)
            } else {
                "Back to [[MOC]].".to_string()
            };
            book_files.insert(
                format!("Chapter_{i:03}.md"),
                format!(
                    "# Chapter {i}\n\n## Details\nContent for chapter {i} with math $x_{i} = {i}^2$ and note[^n{i}]. {next_link}\n\n[^n{i}]: Footnote for chapter {i}.\n"
                ),
            );
        }
        book_files.insert("MOC.md".to_string(), moc);
        let cfg = BookExportConfig {
            max_chapters: chapter_n + 5,
            max_depth: 10,
            ..BookExportConfig::default()
        };
        let (html, rep) = export_book_in_memory(&book_files, "MOC.md", &cfg)?;
        if rep.chapter_count != chapter_n {
            failures.push(format!(
                "pass9_large_moc chapters: got {}, expected {chapter_n}",
                rep.chapter_count
            ));
        }
        if html.contains("<script") || !html.contains("@media print") {
            failures.push("pass9_large_moc HTML failed print/XSS invariants".into());
        }
        let max_ms = e2e
            .get("max_book_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(150.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if rep.elapsed_ms > eff_limit {
            failures.push(format!(
                "pass9_large_moc elapsed {:.2}ms exceeded {:.2}ms gate",
                rep.elapsed_ms, eff_limit
            ));
        }
    }

    Ok(())
}

fn run_framed_lsp_session(
    server: &mut LspServer,
    messages: &[serde_json::Value],
) -> Result<(i32, Vec<serde_json::Value>), Box<dyn std::error::Error>> {
    let mut wire_in = Vec::new();
    for msg in messages {
        wire_in.extend_from_slice(&encode_lsp_frame(msg)?);
    }
    let mut cursor = std::io::Cursor::new(wire_in);
    let mut wire_out = Vec::new();
    let code = server.serve_io(&mut cursor, &mut wire_out)?;
    let out = decode_lsp_frames(&wire_out)?;
    Ok((code, out))
}

fn apply_lsp_edits_to_text(original: &str, edits: &[LspTextEdit]) -> String {
    // Apply bottom-up so earlier line/col ranges remain valid
    let mut sorted: Vec<LspTextEdit> = edits.to_vec();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.range.start));
    let mut text = original.to_string();
    for e in sorted {
        text = apply_text_change(&text, Some(e.range), &e.new_text);
    }
    text
}

fn check_lsp_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(check) = fixture.get("lsp_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = check
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let schema = match check.get("schema_json").and_then(serde_json::Value::as_str) {
        Some(raw) => Some(parse_lint_schema(raw)?),
        None => None,
    };

    if mode == "stdio_lifecycle" {
        let mut server = LspServer::from_in_memory(files, LspConfig::default());
        let home_uri = server.uri_for_path("Home.md");
        let msgs = vec![
            serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "rootUri": "file:///vault", "capabilities": {} } }),
            serde_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": { "textDocument": { "uri": home_uri, "languageId": "markdown", "version": 1, "text": files.get("Home.md").cloned().unwrap_or_default() } }
            }),
            serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null }),
            serde_json::json!({ "jsonrpc": "2.0", "method": "exit", "params": null }),
        ];
        let (code, out) = run_framed_lsp_session(&mut server, &msgs)?;
        if code != 0 || !server.should_exit() {
            failures.push(format!("lsp stdio_lifecycle exit code={code}"));
        }
        let init = out
            .iter()
            .find(|m| m.get("id") == Some(&serde_json::json!(1)));
        let caps = init
            .and_then(|v| v.get("result"))
            .and_then(|r| r.get("capabilities"));
        if caps
            .and_then(|c| c.get("positionEncoding"))
            .and_then(serde_json::Value::as_str)
            != Some("utf-16")
            || caps
                .and_then(|c| c.get("definitionProvider"))
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            || caps
                .and_then(|c| c.get("hoverProvider"))
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            || caps
                .and_then(|c| c.get("referencesProvider"))
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            || caps.and_then(|c| c.get("completionProvider")).is_none()
            || caps.and_then(|c| c.get("renameProvider")).is_none()
        {
            failures.push("lsp stdio_lifecycle missing expected capabilities".into());
        }
        if !out
            .iter()
            .any(|m| m.get("id") == Some(&serde_json::json!(2)))
        {
            failures.push("lsp stdio_lifecycle missing shutdown response".into());
        }
    } else if mode == "lifecycle_guards" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let pre = s.handle_message(&serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "textDocument/hover", "params": {} }));
        if pre.first().and_then(|m| m["error"]["code"].as_i64()) != Some(-32002) {
            failures.push("lsp guard failed: expected -32002 before initialize".into());
        }
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {} }),
        );
        let unk = s.handle_message(&serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "obsidian/nonexistent", "params": {} }));
        if unk.first().and_then(|m| m["error"]["code"].as_i64()) != Some(-32601) {
            failures.push("lsp guard failed: expected -32601 for unknown method".into());
        }
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }),
        );
        let post = s.handle_message(&serde_json::json!({ "jsonrpc": "2.0", "id": 5, "method": "textDocument/hover", "params": {} }));
        if post.first().and_then(|m| m["error"]["code"].as_i64()) != Some(-32600) {
            failures.push("lsp guard failed: expected -32600 after shutdown".into());
        }
        let mut s2 = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s2.handle_message(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));
        if s2.exit_code() != 1 {
            failures.push(format!(
                "lsp exit without shutdown expected 1, got {}",
                s2.exit_code()
            ));
        }
    } else if mode == "doc_sync" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let uri = s.uri_for_path("Index.md");
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let n_open = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "markdown", "version": 1, "text": files.get("Index.md").cloned().unwrap_or_default() } }
        }));
        let d1 = n_open
            .first()
            .and_then(|m| m["params"]["diagnostics"].as_array())
            .map(Vec::len)
            .unwrap_or(0);
        if d1 != 1 {
            failures.push(format!(
                "lsp doc_sync didOpen expected 1 broken-link diag, got {d1}"
            ));
        }
        // Incremental ranged change replacing `MissingNote` with `RealNote` on line 1 (chars 6..17)
        let n_change = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": 2 },
                "contentChanges": [{
                    "range": { "start": { "line": 1, "character": 6 }, "end": { "line": 1, "character": 17 } },
                    "text": "RealNote"
                }]
            }
        }));
        let d2 = n_change
            .first()
            .and_then(|m| m["params"]["diagnostics"].as_array())
            .map(Vec::len)
            .unwrap_or(99);
        if d2 != 0 {
            failures.push(format!(
                "lsp doc_sync didChange expected 0 diags after fix, got {d2}"
            ));
        }
        if s.document_text("Index.md") != Some("# Index\nSee [[RealNote]].\n") {
            failures.push("lsp doc_sync incremental text mismatch".into());
        }
        // didClose without save reverts to original disk buffer and clears diagnostics
        let n_close = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": { "textDocument": { "uri": uri } }
        }));
        let d3 = n_close
            .first()
            .and_then(|m| m["params"]["diagnostics"].as_array())
            .map(Vec::len)
            .unwrap_or(99);
        if d3 != 0 || s.document_text("Index.md") != files.get("Index.md").map(String::as_str) {
            failures.push(
                "lsp doc_sync didClose failed to revert unsaved buffer or clear diagnostics".into(),
            );
        }
        // didSave persists new content even after didClose
        let _ = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didSave",
            "params": { "textDocument": { "uri": uri }, "text": "# Index\nSaved [[RealNote]].\n" }
        }));
        let _ = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": { "textDocument": { "uri": uri } }
        }));
        if s.document_text("Index.md") != Some("# Index\nSaved [[RealNote]].\n") {
            failures.push("lsp doc_sync didSave content did not persist across didClose".into());
        }
    } else if mode == "completion" {
        let mut s = LspServer::from_in_memory(
            files,
            LspConfig {
                schema,
                ..LspConfig::default()
            },
        );
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        if let Some(queries) = check.get("queries").and_then(serde_json::Value::as_array) {
            for (idx, q) in queries.iter().enumerate() {
                let file = q["file"].as_str().unwrap_or("");
                let line = q["line"].as_u64().unwrap_or(0) as u32;
                let character = q["character"].as_u64().unwrap_or(0) as u32;
                let uri = s.uri_for_path(file);
                let resp = s.handle_message(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 10 + idx,
                    "method": "textDocument/completion",
                    "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }
                }));
                let items = resp
                    .first()
                    .and_then(|m| m["result"]["items"].as_array())
                    .cloned()
                    .unwrap_or_default();
                let labels: Vec<&str> = items.iter().filter_map(|i| i["label"].as_str()).collect();
                if let Some(exp) = q.get("expect_labels").and_then(serde_json::Value::as_array) {
                    for want in exp.iter().filter_map(serde_json::Value::as_str) {
                        if !labels.contains(&want) {
                            failures.push(format!(
                                "lsp completion[{idx}] missing label '{want}' in {labels:?}"
                            ));
                        }
                    }
                }
                if let Some(exp_ins) = q
                    .get("expect_insert_texts")
                    .and_then(serde_json::Value::as_array)
                {
                    let inserts: Vec<&str> = items
                        .iter()
                        .filter_map(|i| i["insertText"].as_str())
                        .collect();
                    for want in exp_ins.iter().filter_map(serde_json::Value::as_str) {
                        if !inserts.contains(&want) {
                            failures.push(format!(
                                "lsp completion[{idx}] missing insertText '{want}' in {inserts:?}"
                            ));
                        }
                    }
                }
            }
        }
    } else if mode == "definition" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        if let Some(queries) = check.get("queries").and_then(serde_json::Value::as_array) {
            for (idx, q) in queries.iter().enumerate() {
                let file = q["file"].as_str().unwrap_or("");
                let line = q["line"].as_u64().unwrap_or(0) as u32;
                let character = q["character"].as_u64().unwrap_or(0) as u32;
                let uri = s.uri_for_path(file);
                let resp = s.handle_message(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 10 + idx,
                    "method": "textDocument/definition",
                    "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }
                }));
                let res = resp
                    .first()
                    .map(|m| &m["result"])
                    .unwrap_or(&serde_json::Value::Null);
                if q.get("expect_null").and_then(serde_json::Value::as_bool) == Some(true) {
                    if !res.is_null() {
                        failures.push(format!("lsp definition[{idx}] expected null, got {res}"));
                    }
                    continue;
                }
                if let Some(exp_file) = q
                    .get("expect_target_file")
                    .and_then(serde_json::Value::as_str)
                {
                    let exp_uri = s.uri_for_path(exp_file);
                    if res["uri"].as_str() != Some(exp_uri.as_str()) {
                        failures.push(format!(
                            "lsp definition[{idx}] uri mismatch: got {}, expected {exp_uri}",
                            res["uri"]
                        ));
                    }
                }
                if let Some(exp_line) = q.get("expect_line").and_then(serde_json::Value::as_u64) {
                    if res["range"]["start"]["line"].as_u64() != Some(exp_line) {
                        failures.push(format!(
                            "lsp definition[{idx}] line mismatch: got {}, expected {exp_line}",
                            res["range"]["start"]["line"]
                        ));
                    }
                }
                if let Some(min_char) = q.get("expect_char_min").and_then(serde_json::Value::as_u64)
                {
                    if res["range"]["start"]["character"].as_u64().unwrap_or(0) < min_char {
                        failures.push(format!(
                            "lsp definition[{idx}] char below {min_char}: {}",
                            res["range"]["start"]["character"]
                        ));
                    }
                }
            }
        }
    } else if mode == "hover" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        if let Some(queries) = check.get("queries").and_then(serde_json::Value::as_array) {
            for (idx, q) in queries.iter().enumerate() {
                let file = q["file"].as_str().unwrap_or("");
                let line = q["line"].as_u64().unwrap_or(0) as u32;
                let character = q["character"].as_u64().unwrap_or(0) as u32;
                let uri = s.uri_for_path(file);
                let resp = s.handle_message(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 10 + idx,
                    "method": "textDocument/hover",
                    "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }
                }));
                let md = resp
                    .first()
                    .and_then(|m| m["result"]["contents"]["value"].as_str())
                    .unwrap_or("");
                if let Some(wants) = q
                    .get("expect_contains")
                    .and_then(serde_json::Value::as_array)
                {
                    for want in wants.iter().filter_map(serde_json::Value::as_str) {
                        if !md.contains(want) {
                            failures.push(format!("lsp hover[{idx}] missing '{want}' in:\n{md}"));
                        }
                    }
                }
            }
        }
    } else if mode == "references" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        if let Some(queries) = check.get("queries").and_then(serde_json::Value::as_array) {
            for (idx, q) in queries.iter().enumerate() {
                let file = q["file"].as_str().unwrap_or("");
                let line = q["line"].as_u64().unwrap_or(0) as u32;
                let character = q["character"].as_u64().unwrap_or(0) as u32;
                let inc = q["include_declaration"].as_bool().unwrap_or(false);
                let uri = s.uri_for_path(file);
                let resp = s.handle_message(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 10 + idx,
                    "method": "textDocument/references",
                    "params": {
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": character },
                        "context": { "includeDeclaration": inc }
                    }
                }));
                let locs = resp
                    .first()
                    .and_then(|m| m["result"].as_array())
                    .cloned()
                    .unwrap_or_default();
                if let Some(exp_n) = q.get("expect_count").and_then(serde_json::Value::as_u64) {
                    if locs.len() != exp_n as usize {
                        failures.push(format!(
                            "lsp references[{idx}] count: got {}, expected {exp_n}",
                            locs.len()
                        ));
                    }
                }
                if let Some(exp_files) = q.get("expect_files").and_then(serde_json::Value::as_array)
                {
                    for ef in exp_files.iter().filter_map(serde_json::Value::as_str) {
                        let euri = s.uri_for_path(ef);
                        if !locs
                            .iter()
                            .any(|l| l["uri"].as_str() == Some(euri.as_str()))
                        {
                            failures.push(format!("lsp references[{idx}] missing file {ef}"));
                        }
                    }
                }
            }
        }
    } else if mode == "rename" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let file = check["file"].as_str().unwrap_or("");
        let line = check["line"].as_u64().unwrap_or(0) as u32;
        let character = check["character"].as_u64().unwrap_or(0) as u32;
        let new_name = check["new_name"].as_str().unwrap_or("");
        let uri = s.uri_for_path(file);

        let prep = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/prepareRename",
            "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }
        }));
        if prep.first().map(|m| m["result"].is_null()).unwrap_or(true) {
            failures.push("lsp rename: prepareRename returned null".into());
        }

        let resp = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/rename",
            "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "newName": new_name }
        }));
        let ws = resp
            .first()
            .map(|m| &m["result"])
            .unwrap_or(&serde_json::Value::Null);
        if let (Some(rf), Some(rt)) = (
            check
                .get("expect_rename_from")
                .and_then(serde_json::Value::as_str),
            check
                .get("expect_rename_to")
                .and_then(serde_json::Value::as_str),
        ) {
            let old_u = s.uri_for_path(rf);
            let new_u = s.uri_for_path(rt);
            let has_op = ws["documentChanges"].as_array().is_some_and(|ops| {
                ops.iter().any(|op| {
                    op["kind"].as_str() == Some("rename")
                        && op["oldUri"].as_str() == Some(old_u.as_str())
                        && op["newUri"].as_str() == Some(new_u.as_str())
                })
            });
            if !has_op {
                failures.push(format!("lsp rename missing RenameFile {rf} -> {rt}"));
            }
        }
        if let Some(exp_map) = check
            .get("expect_result_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (rel, snippets) in exp_map {
                let target_uri = s.uri_for_path(rel);
                let edits: Vec<LspTextEdit> = ws["changes"]
                    .get(&target_uri)
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let orig = files.get(rel).map(String::as_str).unwrap_or("");
                let applied = apply_lsp_edits_to_text(orig, &edits);
                for snip in snippets
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                {
                    if !applied.contains(snip) {
                        failures.push(format!(
                            "lsp rename applied '{rel}' missing '{snip}'; got:\n{applied}"
                        ));
                    }
                }
            }
        }
    } else if mode == "diagnostics" {
        let mut s = LspServer::from_in_memory(
            files,
            LspConfig {
                schema,
                ..LspConfig::default()
            },
        );
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let file = check["file"].as_str().unwrap_or("");
        let uri = s.uri_for_path(file);
        let n_open = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "markdown", "version": 1, "text": files.get(file).cloned().unwrap_or_default() } }
        }));
        let diags = n_open
            .first()
            .and_then(|m| m["params"]["diagnostics"].as_array())
            .cloned()
            .unwrap_or_default();
        let codes: Vec<&str> = diags.iter().filter_map(|d| d["code"].as_str()).collect();
        if let Some(exp_codes) = check
            .get("expect_codes")
            .and_then(serde_json::Value::as_array)
        {
            for ec in exp_codes.iter().filter_map(serde_json::Value::as_str) {
                if !codes.contains(&ec) {
                    failures.push(format!("lsp diagnostics missing code '{ec}' in {codes:?}"));
                }
            }
        }
        if let Some(exp_pref) = check
            .get("expect_code_prefixes")
            .and_then(serde_json::Value::as_array)
        {
            for ep in exp_pref.iter().filter_map(serde_json::Value::as_str) {
                if !codes.iter().any(|c| c.starts_with(ep)) {
                    failures.push(format!(
                        "lsp diagnostics missing prefix '{ep}' in {codes:?}"
                    ));
                }
            }
        }
        if let Some(min_n) = check
            .get("expect_min_count")
            .and_then(serde_json::Value::as_u64)
        {
            if diags.len() < min_n as usize {
                failures.push(format!("lsp diagnostics count {} < {min_n}", diags.len()));
            }
        }
        if let Some(fix_text) = check.get("fix_text").and_then(serde_json::Value::as_str) {
            let n_fix = s.handle_message(&serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": { "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": fix_text }] }
            }));
            let d_after = n_fix
                .first()
                .and_then(|m| m["params"]["diagnostics"].as_array())
                .map(Vec::len)
                .unwrap_or(99);
            if d_after != 0 {
                failures.push(format!(
                    "lsp diagnostics expected 0 after fix, got {d_after}"
                ));
            }
        }
        if let Some(other_file) = check
            .get("also_check_file")
            .and_then(serde_json::Value::as_str)
        {
            let other_diags = s.compute_diagnostics(other_file);
            if let Some(exp) = check
                .get("also_expect_codes")
                .and_then(serde_json::Value::as_array)
            {
                for ec in exp.iter().filter_map(serde_json::Value::as_str) {
                    if !other_diags.iter().any(|d| d.code == ec) {
                        failures.push(format!("lsp diagnostics on {other_file} missing '{ec}'"));
                    }
                }
            }
        }
    } else if mode == "utf16_unicode" {
        let mut s = LspServer::from_in_memory(files, LspConfig::default());
        let _ = s.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let line = files
            .get("Unicode.md")
            .map(String::as_str)
            .unwrap_or("")
            .trim_end();
        let link_byte = line.find("[[").unwrap_or(0);
        let link_u16 = byte_offset_to_utf16_col(line, link_byte);
        // "🚀 "(3) + "🦀 "(3) + "日本語 "(4) + "café "(5) = 15 UTF-16 code units!
        if link_u16 != 15 {
            failures.push(format!("utf16_unicode expected col 15, got {link_u16}"));
        }
        let def = s.goto_definition(
            "Unicode.md",
            LspPosition {
                line: 0,
                character: link_u16 + 2,
            },
        );
        if def.as_ref().map(|d| d.range.start.line) != Some(2) {
            failures.push("utf16_unicode definition failed to jump to emoji heading line 2".into());
        }
        let hov = s.hover(
            "Unicode.md",
            LspPosition {
                line: 0,
                character: link_u16 + 2,
            },
        );
        if hov
            .as_ref()
            .and_then(|h| h.range)
            .map(|r| r.start.character)
            != Some(15)
        {
            failures.push("utf16_unicode hover range start col mismatch".into());
        }
        // Ranged incremental edit inserting "✨ " before "café" (UTF-16 col 10)
        let uri = s.uri_for_path("Unicode.md");
        let _ = s.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": 2 },
                "contentChanges": [{
                    "range": { "start": { "line": 0, "character": 10 }, "end": { "line": 0, "character": 10 } },
                    "text": "✨ "
                }]
            }
        }));
        if !s
            .document_text("Unicode.md")
            .unwrap_or("")
            .contains("日本語 ✨ café")
        {
            failures.push("utf16_unicode incremental emoji edit produced wrong text".into());
        }
    } else if mode == "disk_confinement" {
        let dir = make_temp_dir("pass10_lsp_disk")?;
        fs::create_dir_all(dir.join("My Folder"))?;
        fs::write(
            dir.join(".obsidian-rs-schema.json"),
            r#"{"rules":[{"name":"all","required":["status"],"properties":{"status":{"type":"enum","enum_values":["ok"]}}}]}"#,
        )?;
        for (rel, content) in files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, content)?;
        }
        let s = LspServer::from_vault_dir(&dir, None)?;
        let spaced_uri = s.uri_for_path("My Folder/Note One.md");
        if uri_to_vault_path(s.vault_root(), &spaced_uri)? != "My Folder/Note One.md" {
            failures.push("disk_confinement failed percent-encoded space roundtrip".into());
        }
        if uri_to_vault_path(s.vault_root(), "file:///etc/passwd").is_ok() {
            failures.push("disk_confinement accepted external /etc/passwd URI".into());
        }
        let diags = s.compute_diagnostics("My Folder/Note One.md");
        if !diags
            .iter()
            .any(|d| d.code.starts_with("schema-violation:"))
        {
            failures.push("disk_confinement failed to auto-discover vault schema".into());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    Ok(())
}

fn collect_archive_objects(archive: &Path) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let obj_root = archive.join("objects");
    if obj_root.is_dir() {
        for shard in fs::read_dir(&obj_root)? {
            let sp = shard?.path();
            if sp.is_dir() {
                for obj in fs::read_dir(&sp)? {
                    let op = obj?.path();
                    if op.is_file() {
                        out.push(op);
                    }
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

fn check_backup_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(check) = fixture.get("backup_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = check["mode"].as_str().unwrap_or("");
    let pass = check.get("passphrase").and_then(serde_json::Value::as_str);

    let byte_files: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
        .collect();
    let mk_opts = |p: Option<&str>| BackupOptions {
        passphrase: p.map(ToString::to_string),
        kdf_iterations: 1_000,
        ..BackupOptions::default()
    };
    let mk_ropts = |p: Option<&str>| BackupRestoreOptions {
        passphrase: p.map(ToString::to_string),
        ..BackupRestoreOptions::default()
    };

    if mode == "incremental_dedup" {
        let archive = make_temp_dir("pass10_bak_dedup")?;
        let encrypted = check["encrypted"].as_bool().unwrap_or(false);
        let p = if encrypted { pass } else { None };
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(p))?;
        let mut v2 = byte_files.clone();
        let edit_file = check["edit_file"].as_str().unwrap_or("");
        let edit_content = check["edit_content"].as_str().unwrap_or("");
        v2.insert(edit_file.to_string(), edit_content.as_bytes().to_vec());
        let r2 = create_backup_from_memory(&v2, &archive, &mk_opts(p))?;

        let exp_v1 = check["expected_v1_new_chunks"].as_u64().unwrap_or(0) as usize;
        let exp_v2_new = check["expected_v2_new_chunks"].as_u64().unwrap_or(0) as usize;
        let exp_v2_reused = check["expected_v2_reused_chunks"].as_u64().unwrap_or(0) as usize;
        let min_dedup = check["min_dedup_pct"].as_f64().unwrap_or(0.0);

        if r1.new_chunks_stored != exp_v1
            || r2.new_chunks_stored != exp_v2_new
            || r2.reused_chunks != exp_v2_reused
            || r2.dedup_ratio_pct < min_dedup
        {
            failures.push(format!(
                "backup dedup mismatch: v1_new={} v2_new={} v2_reused={} dedup={:.1}%",
                r1.new_chunks_stored, r2.new_chunks_stored, r2.reused_chunks, r2.dedup_ratio_pct
            ));
        }
        let vrep = verify_backup(&archive, None, p, &mk_ropts(p))?;
        if !vrep.valid || vrep.snapshots_verified != 2 {
            failures.push(format!("backup verify failed: {:?}", vrep.errors));
        }
        let (rest1, _) = restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(p))?;
        let (rest2, _) = restore_backup_to_memory(&archive, &r2.snapshot_id, &mk_ropts(p))?;
        if rest1 != byte_files || rest2 != v2 {
            failures.push("backup point-in-time restore mismatch".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "point_in_time_3snaps" {
        let archive = make_temp_dir("pass10_bak_3snaps")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(pass))?;
        let mut v2 = byte_files.clone();
        v2.insert("B.md".to_string(), b"# B v2\n".to_vec());
        v2.insert("C.md".to_string(), b"# C v2\n".to_vec());
        let r2 = create_backup_from_memory(&v2, &archive, &mk_opts(pass))?;
        let mut v3 = v2.clone();
        v3.remove("A.md");
        v3.insert("D.md".to_string(), b"# D v3\n".to_vec());
        let _r3 = create_backup_from_memory(&v3, &archive, &mk_opts(pass))?;

        let (m1, _) = restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(pass))?;
        let (m2, _) = restore_backup_to_memory(&archive, &r2.snapshot_id, &mk_ropts(pass))?;
        let (m3, _) = restore_backup_to_memory(&archive, "latest", &mk_ropts(pass))?;
        if m1 != byte_files || m2 != v2 || m3 != v3 {
            failures.push("point_in_time_3snaps restored mismatched vault state".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "wrong_passphrase" {
        let archive = make_temp_dir("pass10_bak_wrongpass")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(pass))?;
        if verify_backup(
            &archive,
            None,
            Some("bad-pass"),
            &mk_ropts(Some("bad-pass")),
        )
        .is_ok()
            || verify_backup(&archive, None, None, &mk_ropts(None)).is_ok()
            || restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(Some("bad-pass")))
                .is_ok()
            || diff_backup_snapshots(&archive, &r1.snapshot_id, &r1.snapshot_id, Some("bad-pass"))
                .is_ok()
            || list_backup_snapshots(&archive, Some("bad-pass")).is_ok()
            || create_backup_from_memory(&byte_files, &archive, &mk_opts(Some("bad-pass"))).is_ok()
        {
            failures.push("wrong_passphrase failed to reject invalid/missing passphrase".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "tamper_object_bitflip" {
        let archive = make_temp_dir("pass10_bak_bitflip")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(pass))?;
        let objs = collect_archive_objects(&archive)?;
        if objs.is_empty() {
            failures.push("no objects found in archive".into());
        } else {
            let mut raw = fs::read(&objs[0])?;
            if let Some(last) = raw.last_mut() {
                *last ^= 0x01;
            }
            fs::write(&objs[0], &raw)?;
            if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(pass)).is_ok() {
                failures.push("tamper_object_bitflip restore unexpectedly succeeded".into());
            }
            let vrep = verify_backup(&archive, None, pass, &mk_ropts(pass))?;
            if vrep.valid || vrep.errors.is_empty() {
                failures.push("tamper_object_bitflip verify failed to report tamper".into());
            }
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "tamper_swap_and_manifest" {
        let archive = make_temp_dir("pass10_bak_swap")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(pass))?;
        let objs = collect_archive_objects(&archive)?;
        if objs.len() < 2 {
            failures.push("expected at least 2 objects for swap test".into());
        } else {
            let o0 = fs::read(&objs[0])?;
            let o1 = fs::read(&objs[1])?;
            fs::write(&objs[0], &o1)?;
            fs::write(&objs[1], &o0)?;
            if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(pass)).is_ok() {
                failures.push("object swap was NOT rejected by AEAD AAD".into());
            }
            // Restore objects, tamper snapshot manifest
            fs::write(&objs[0], &o0)?;
            fs::write(&objs[1], &o1)?;
            let sp = archive
                .join("snapshots")
                .join(format!("{}.snap", r1.snapshot_id));
            let s_orig = fs::read(&sp)?;
            let mut s_bad = s_orig.clone();
            if let Some(last) = s_bad.last_mut() {
                *last ^= 0x40;
            }
            fs::write(&sp, &s_bad)?;
            if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(pass)).is_ok() {
                failures.push("tampered snapshot manifest was NOT rejected".into());
            }
            // Restore manifest, tamper repo.json chunk_size (bound into key_check AAD)
            fs::write(&sp, &s_orig)?;
            let repo_p = archive.join("repo.json");
            let mut repo_val: serde_json::Value = serde_json::from_slice(&fs::read(&repo_p)?)?;
            repo_val["chunk_size"] = serde_json::json!(4096);
            fs::write(&repo_p, serde_json::to_vec(&repo_val)?)?;
            if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(pass)).is_ok() {
                failures
                    .push("tampered repo.json chunk_size was NOT rejected by key_check AAD".into());
            }
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "tamper_unencrypted" {
        let archive = make_temp_dir("pass10_bak_plain_tamper")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(None))?;
        let objs = collect_archive_objects(&archive)?;
        let o0 = fs::read(&objs[0])?;
        let mut bad = o0.clone();
        if let Some(last) = bad.last_mut() {
            *last ^= 0x01;
        }
        fs::write(&objs[0], &bad)?;
        if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(None)).is_ok() {
            failures.push("unencrypted bitflip not caught".into());
        }
        fs::remove_file(&objs[0])?;
        let vrep = verify_backup(&archive, None, None, &mk_ropts(None))?;
        if vrep.valid {
            failures.push("missing object not caught by verify".into());
        }
        fs::write(&objs[0], &o0)?;
        let sp = archive
            .join("snapshots")
            .join(format!("{}.snap", r1.snapshot_id));
        let mut s_bad = fs::read(&sp)?;
        if let Some(last) = s_bad.last_mut() {
            *last ^= 0x01;
        }
        fs::write(&sp, &s_bad)?;
        if restore_backup_to_memory(&archive, &r1.snapshot_id, &mk_ropts(None)).is_ok() {
            failures.push("unencrypted manifest tamper not caught".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "diff" {
        let archive = make_temp_dir("pass10_bak_diff")?;
        let r1 = create_backup_from_memory(&byte_files, &archive, &mk_opts(pass))?;
        let mut v2 = byte_files.clone();
        v2.remove("RemoveMe.md");
        v2.insert(
            "ModifyMe.md".to_string(),
            b"# Modify\nMuch longer updated text!\n".to_vec(),
        );
        v2.insert("Added.md".to_string(), b"# Added\nFresh note.\n".to_vec());
        let r2 = create_backup_from_memory(&v2, &archive, &mk_opts(pass))?;
        let diff = diff_backup_snapshots(&archive, &r1.snapshot_id, &r2.snapshot_id, pass)?;
        if diff.added.len() != 1
            || diff.added[0].path != "Added.md"
            || diff.removed.len() != 1
            || diff.removed[0].path != "RemoveMe.md"
            || diff.modified.len() != 1
            || diff.modified[0].path != "ModifyMe.md"
            || diff.unchanged_count != 1
        {
            failures.push(format!("backup diff unexpected result: {diff:?}"));
        }
        let json_str = serde_json::to_string(&diff)?;
        if !json_str.contains("\"Added.md\"") || !json_str.contains("\"RemoveMe.md\"") {
            failures.push("backup diff JSON serialization missing expected paths".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "multi_chunk" {
        let archive = make_temp_dir("pass10_bak_multichunk")?;
        let mut opts = mk_opts(pass);
        opts.chunk_size = 1024;
        let mut big = Vec::with_capacity(6 * 1024);
        for chunk_i in 0u8..6 {
            big.extend(std::iter::repeat_n(b'A' + chunk_i, 1024));
        }
        let mut v1 = BTreeMap::new();
        v1.insert("Big.bin".to_string(), big.clone());
        let r1 = create_backup_from_memory(&v1, &archive, &opts)?;
        if r1.new_chunks_stored != 6 {
            failures.push(format!(
                "multi_chunk v1 expected 6 chunks, got {}",
                r1.new_chunks_stored
            ));
        }
        let mut big2 = big;
        for b in big2.iter_mut().take(3072).skip(2048) {
            *b = b'Z';
        }
        let mut v2 = BTreeMap::new();
        v2.insert("Big.bin".to_string(), big2.clone());
        let r2 = create_backup_from_memory(&v2, &archive, &opts)?;
        if r2.reused_chunks != 5 || r2.new_chunks_stored != 1 {
            failures.push(format!(
                "multi_chunk v2 expected 5 reused / 1 new, got {}/{}",
                r2.reused_chunks, r2.new_chunks_stored
            ));
        }
        let (rest2, _) = restore_backup_to_memory(&archive, &r2.snapshot_id, &mk_ropts(pass))?;
        if rest2.get("Big.bin") != Some(&big2) {
            failures.push("multi_chunk restored bytes mismatch".into());
        }
        let _ = fs::remove_dir_all(&archive);
    } else if mode == "guards_and_confinement" {
        let vault = make_temp_dir("pass10_bak_guard_v")?;
        let archive = make_temp_dir("pass10_bak_guard_a")?;
        let dest = make_temp_dir("pass10_bak_guard_d")?;
        fs::create_dir_all(vault.join("Notes"))?;
        for (rel, content) in files {
            fs::write(vault.join(rel), content)?;
        }
        fs::write(vault.join(".hidden-skip"), "secret")?;
        let r1 = create_backup(&vault, &archive, &mk_opts(pass))?;
        if r1.file_count != 2 {
            failures.push(format!(
                "guards expected 2 visible files (skipping dotfile), got {}",
                r1.file_count
            ));
        }
        // First restore succeeds; second without overwrite_existing fails; with overwrite succeeds
        let _ = restore_backup(&archive, &r1.snapshot_id, &dest, &mk_ropts(pass))?;
        if restore_backup(&archive, &r1.snapshot_id, &dest, &mk_ropts(pass)).is_ok() {
            failures
                .push("guards: restore overwrote existing files without overwrite_existing".into());
        }
        let mut ow = mk_ropts(pass);
        ow.overwrite_existing = true;
        let _ = restore_backup(&archive, &r1.snapshot_id, &dest, &ow)?;
        // max_files guard rejects restore
        let mut tiny = mk_ropts(pass);
        tiny.max_files = 1;
        if restore_backup_to_memory(&archive, &r1.snapshot_id, &tiny).is_ok() {
            failures.push("guards: max_files limit not enforced".into());
        }
        let _ = fs::remove_dir_all(&vault);
        let _ = fs::remove_dir_all(&archive);
        let _ = fs::remove_dir_all(&dest);
    } else if mode == "disk_roundtrip" {
        let vault = make_temp_dir("pass10_bak_disk_v")?;
        let archive = make_temp_dir("pass10_bak_disk_a")?;
        let dest = make_temp_dir("pass10_bak_disk_d")?;
        for (rel, content) in files {
            let p = vault.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, content)?;
        }
        let r1 = create_backup(&vault, &archive, &mk_opts(pass))?;
        let listed = list_backup_snapshots(&archive, pass)?;
        let vrep = verify_backup(&archive, None, pass, &mk_ropts(pass))?;
        let rest = restore_backup(&archive, "latest", &dest, &mk_ropts(pass))?;
        if listed.len() != 1 || !vrep.valid || rest.file_count != r1.file_count {
            failures.push("disk_roundtrip list/verify/restore mismatch".into());
        }
        for (rel, expected) in files {
            let got = fs::read_to_string(dest.join(rel))?;
            if got != *expected {
                failures.push(format!("disk_roundtrip content mismatch on {rel}"));
            }
        }
        let _ = fs::remove_dir_all(&vault);
        let _ = fs::remove_dir_all(&archive);
        let _ = fs::remove_dir_all(&dest);
    }

    Ok(())
}

fn check_pass10_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass10_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = e2e["mode"].as_str().unwrap_or("workflow");

    if mode == "workflow" {
        let vault = make_temp_dir("pass10_e2e_vault")?;
        let archive = make_temp_dir("pass10_e2e_archive")?;
        let dest_v1 = make_temp_dir("pass10_e2e_v1")?;
        let dest_v2 = make_temp_dir("pass10_e2e_v2")?;
        for (rel, content) in files {
            fs::write(vault.join(rel), content)?;
        }

        // 1. Encrypted backup v1 before LSP edits
        let pass = "pass10-e2e-master-key";
        let bopts = BackupOptions {
            passphrase: Some(pass.to_string()),
            kdf_iterations: 1_000,
            ..BackupOptions::default()
        };
        let ropts = BackupRestoreOptions {
            passphrase: Some(pass.to_string()),
            ..BackupRestoreOptions::default()
        };
        let b1 = create_backup(&vault, &archive, &bopts)?;

        // 2. Load vault in LspServer, fix broken link via didChange, rename DraftSpec -> FinalSpec
        let mut server = LspServer::from_vault_dir(&vault, None)?;
        let home_uri = server.uri_for_path("Home.md");
        let _ = server.handle_message(
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        let _ = server.handle_message(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": home_uri, "version": 2 },
                "contentChanges": [{ "text": "# Home\nSee [[DraftSpec#Design]].\n" }]
            }
        }));
        if !server.compute_diagnostics("Home.md").is_empty() {
            failures.push("pass10_e2e expected 0 diagnostics after didChange fix".into());
        }
        let ws = server
            .rename(
                "Home.md",
                LspPosition {
                    line: 1,
                    character: 8,
                },
                "FinalSpec",
            )?
            .ok_or("pass10_e2e rename returned None")?;

        // Persist didChange + WorkspaceEdit to disk
        fs::write(
            vault.join("Home.md"),
            server.document_text("Home.md").unwrap_or(""),
        )?;
        for rel in ["Home.md", "Reference.md"] {
            let u = server.uri_for_path(rel);
            if let Some(arr) = ws["changes"].get(&u) {
                let edits: Vec<LspTextEdit> = serde_json::from_value(arr.clone())?;
                let orig = fs::read_to_string(vault.join(rel))?;
                fs::write(vault.join(rel), apply_lsp_edits_to_text(&orig, &edits))?;
            }
        }
        fs::rename(vault.join("DraftSpec.md"), vault.join("FinalSpec.md"))?;

        // 3. Incremental encrypted backup v2 -> diff -> verify -> point-in-time restore v1 & v2
        let b2 = create_backup(&vault, &archive, &bopts)?;
        let diff = diff_backup_snapshots(&archive, &b1.snapshot_id, &b2.snapshot_id, Some(pass))?;
        let vrep = verify_backup(&archive, None, Some(pass), &ropts)?;
        let _ = restore_backup(&archive, &b1.snapshot_id, &dest_v1, &ropts)?;
        let _ = restore_backup(&archive, "latest", &dest_v2, &ropts)?;

        if !vrep.valid || diff.added.len() != 1 || diff.removed.len() != 1 {
            failures.push(format!(
                "pass10_e2e unexpected verify/diff: valid={} diff={diff:?}",
                vrep.valid
            ));
        }
        if !dest_v1.join("DraftSpec.md").is_file() || !dest_v2.join("FinalSpec.md").is_file() {
            failures.push("pass10_e2e point-in-time restore file presence mismatch".into());
        }
        if !fs::read_to_string(dest_v2.join("Reference.md"))?.contains("[[FinalSpec|DSpec]]") {
            failures.push("pass10_e2e Reference.md alias rewrite missing after restore".into());
        }

        let _ = fs::remove_dir_all(&vault);
        let _ = fs::remove_dir_all(&archive);
        let _ = fs::remove_dir_all(&dest_v1);
        let _ = fs::remove_dir_all(&dest_v2);
    } else if mode == "scale_lsp" {
        let server = LspServer::from_in_memory(files, LspConfig::default());
        let sample_path = files.keys().next().cloned().unwrap_or_default();
        let t0 = Instant::now();
        let _ = server.complete(
            &sample_path,
            LspPosition {
                line: 0,
                character: 0,
            },
        );
        let _ = server.goto_definition(
            &sample_path,
            LspPosition {
                line: 0,
                character: 0,
            },
        );
        let _ = server.hover(
            &sample_path,
            LspPosition {
                line: 0,
                character: 0,
            },
        );
        let _ = server.find_references(
            &sample_path,
            LspPosition {
                line: 0,
                character: 0,
            },
            false,
        );
        let _ = server.compute_diagnostics(&sample_path);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let max_ms = e2e
            .get("max_query_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(150.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if elapsed_ms > eff_limit {
            failures.push(format!(
                "pass10_scale_lsp elapsed {elapsed_ms:.2}ms exceeded {eff_limit:.2}ms"
            ));
        }
    } else if mode == "scale_backup" {
        let archive = make_temp_dir("pass10_scale_backup")?;
        let pass = "scale-backup-key";
        let bopts = BackupOptions {
            passphrase: Some(pass.to_string()),
            kdf_iterations: 1_000,
            ..BackupOptions::default()
        };
        let ropts = BackupRestoreOptions {
            passphrase: Some(pass.to_string()),
            ..BackupRestoreOptions::default()
        };
        let mut v1: BTreeMap<String, Vec<u8>> = files
            .iter()
            .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
            .collect();
        let t0 = Instant::now();
        let r1 = create_backup_from_memory(&v1, &archive, &bopts)?;
        // Edit 2 notes out of 500 -> >= 99% dedup!
        let keys: Vec<String> = v1.keys().take(2).cloned().collect();
        for k in &keys {
            v1.insert(
                k.clone(),
                format!("# Edited {k}\nUpdated content.\n").into_bytes(),
            );
        }
        let r2 = create_backup_from_memory(&v1, &archive, &bopts)?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let vrep = verify_backup(&archive, None, Some(pass), &ropts)?;
        let (rest, _) = restore_backup_to_memory(&archive, &r2.snapshot_id, &ropts)?;

        if r1.file_count != files.len()
            || r2.new_chunks_stored != 2
            || r2.dedup_ratio_pct < 99.0
            || !vrep.valid
            || rest != v1
        {
            failures.push(format!(
                "pass10_scale_backup failed: new={} dedup={:.2}% valid={}",
                r2.new_chunks_stored, r2.dedup_ratio_pct, vrep.valid
            ));
        }
        let max_ms = e2e
            .get("max_backup_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(400.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if elapsed_ms > eff_limit {
            failures.push(format!(
                "pass10_scale_backup elapsed {elapsed_ms:.2}ms exceeded {eff_limit:.2}ms"
            ));
        }
        let _ = fs::remove_dir_all(&archive);
    }

    Ok(())
}

fn send_raw_http(
    addr: SocketAddr,
    raw_req: &str,
) -> Result<(u16, String, String), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(raw_req.as_bytes())?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, head.to_string(), body.to_string()))
}

fn check_semantic_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(sem_cfg) = fixture.get("semantic_check") else {
        return Ok(());
    };
    *checks_run += 1;
    let mode = sem_cfg["mode"].as_str().unwrap_or("hybrid");

    if mode == "hybrid" {
        let query = sem_cfg["query"].as_str().unwrap_or("");
        let limit = sem_cfg
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(10) as usize;
        let use_disk_fts = sem_cfg
            .get("use_disk_fts")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let cfg = SemanticSearchConfig {
            limit,
            ..SemanticSearchConfig::default()
        };

        let hits = if use_disk_fts {
            let dir = make_temp_dir("pass11_sem_fts")?;
            for (rel, content) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, content)?;
            }
            let mut store = VaultStore::open(&dir)?;
            let _ = store.refresh()?;
            let disk_idx = store.load_vault_index()?;
            let res = hybrid_semantic_search_with_store(&disk_idx, Some(&store), query, &cfg)?;
            drop(store);
            let _ = fs::remove_dir_all(&dir);
            res
        } else {
            hybrid_semantic_search(idx, query, &cfg)
        };

        if let Some(min_hits) = sem_cfg.get("min_hits").and_then(serde_json::Value::as_u64) {
            if hits.len() < min_hits as usize {
                failures.push(format!(
                    "semantic hybrid expected >= {min_hits} hits, got {}",
                    hits.len()
                ));
            }
        }
        if let Some(top_path) = sem_cfg
            .get("expect_top_path")
            .and_then(serde_json::Value::as_str)
        {
            let got = hits.first().map(|h| h.path.as_str()).unwrap_or("");
            if got != top_path {
                failures.push(format!(
                    "semantic hybrid top path: got '{got}', expected '{top_path}'"
                ));
            }
        }
        if let Some(excl) = sem_cfg
            .get("exclude_path")
            .and_then(serde_json::Value::as_str)
        {
            if hits.iter().any(|h| h.path == excl) {
                failures.push(format!("semantic hybrid unexpectedly included '{excl}'"));
            }
        }
        if let Some(concept) = sem_cfg
            .get("expect_top_concept")
            .and_then(serde_json::Value::as_str)
        {
            let has = hits
                .first()
                .is_some_and(|h| h.shared_concepts.iter().any(|c| c == concept));
            if !has {
                failures.push(format!(
                    "semantic hybrid top hit missing shared concept '{concept}', got {:?}",
                    hits.first().map(|h| &h.shared_concepts)
                ));
            }
        }
        for w in hits.windows(2) {
            if w[0].rrf_score < w[1].rrf_score {
                failures.push("semantic hybrid rrf_score not non-increasing".into());
            }
        }
        if sem_cfg
            .get("require_both_rankers")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            if let Some(first) = hits.first() {
                if first.bm25_rank.is_none() || first.tfidf_rank.is_none() {
                    failures.push(format!(
                        "expected top hit to have both bm25_rank and tfidf_rank: {first:?}"
                    ));
                }
            }
        }
    } else if mode == "similar" {
        let target = sem_cfg["target"].as_str().unwrap_or("");
        let top = sem_cfg
            .get("top")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(5) as usize;
        let expect_error = sem_cfg
            .get("expect_error")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let cfg = SimilarNotesConfig {
            top,
            ..SimilarNotesConfig::default()
        };
        let res = find_similar_notes(idx, target, &cfg);
        if expect_error {
            if res.is_ok() {
                failures.push(format!("similar expected error for target '{target}'"));
            }
            return Ok(());
        }
        let report = res?;
        if let Some(exp_src) = sem_cfg
            .get("expect_source_path")
            .and_then(serde_json::Value::as_str)
        {
            if report.source_path != exp_src {
                failures.push(format!(
                    "similar source_path: got '{}', expected '{exp_src}'",
                    report.source_path
                ));
            }
        }
        if let Some(exp_top) = sem_cfg
            .get("expect_top_path")
            .and_then(serde_json::Value::as_str)
        {
            let got = report
                .similar
                .first()
                .map(|h| h.path.as_str())
                .unwrap_or("");
            if got != exp_top {
                failures.push(format!(
                    "similar top path: got '{got}', expected '{exp_top}'"
                ));
            }
        }
        if let Some(exp_count) = sem_cfg
            .get("expect_count")
            .and_then(serde_json::Value::as_u64)
        {
            if report.similar.len() != exp_count as usize {
                failures.push(format!(
                    "similar count: got {}, expected {exp_count}",
                    report.similar.len()
                ));
            }
        }
        if sem_cfg
            .get("verify_symmetry")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let sem = SemanticIndex::build(idx);
            let paths: Vec<&String> = idx.notes.keys().collect();
            for p1 in &paths {
                let self_sim = sem.cosine_similarity(p1, p1);
                if !(0.0..=1.0).contains(&self_sim) {
                    failures.push(format!("self cosine out of bounds for {p1}: {self_sim}"));
                }
                for p2 in &paths {
                    let s12 = sem.cosine_similarity(p1, p2);
                    let s21 = sem.cosine_similarity(p2, p1);
                    if s12 != s21 {
                        failures.push(format!("cosine asymmetry {p1}<->{p2}: {s12} vs {s21}"));
                    }
                    if !(0.0..=1.0).contains(&s12) {
                        failures.push(format!("cosine out of bounds {p1}<->{p2}: {s12}"));
                    }
                }
            }
        }
        if let Some(exp_linked) = sem_cfg
            .get("expect_top_already_linked")
            .and_then(serde_json::Value::as_bool)
        {
            let got = report.similar.first().map(|h| h.already_linked);
            if got != Some(exp_linked) {
                failures.push(format!(
                    "similar top already_linked: got {got:?}, expected {exp_linked}"
                ));
            }
        }
        if let Some(concept) = sem_cfg
            .get("expect_top_concept")
            .and_then(serde_json::Value::as_str)
        {
            let has = report
                .similar
                .first()
                .is_some_and(|h| h.shared_concepts.iter().any(|c| c.term == concept));
            if !has {
                failures.push(format!(
                    "similar top missing concept '{concept}', got {:?}",
                    report.similar.first().map(|h| &h.shared_concepts)
                ));
            }
        }
        if let Some(forbidden_path) = sem_cfg
            .get("forbid_similar_path")
            .and_then(serde_json::Value::as_str)
        {
            if report.similar.iter().any(|h| h.path == forbidden_path) {
                failures.push(format!("similar unexpectedly matched '{forbidden_path}'"));
            }
        }
    } else if mode == "suggest_links" {
        let min_score = sem_cfg
            .get("min_score")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.25);
        let include_mentions = sem_cfg
            .get("include_mentions")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let include_semantic_only = sem_cfg
            .get("include_semantic_only")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let cfg = SuggestLinksConfig {
            min_score,
            include_mentions,
            include_semantic_only,
            ..SuggestLinksConfig::default()
        };

        let plan = apply_link_suggestions_in_memory(files, &cfg);
        if let Some(arr) = sem_cfg
            .get("expect_suggestions")
            .and_then(serde_json::Value::as_array)
        {
            for exp in arr {
                let src = exp["source"].as_str().unwrap_or("");
                let dst = exp["target"].as_str().unwrap_or("");
                let wikilink = exp.get("wikilink").and_then(serde_json::Value::as_str);
                let kind_str = exp.get("kind").and_then(serde_json::Value::as_str);
                let found = plan.report.suggestions.iter().find(|s| {
                    s.source_path == src
                        && s.target_path == dst
                        && wikilink.is_none_or(|w| s.proposed_wikilink == w)
                        && kind_str.is_none_or(|k| match k {
                            "unlinked_mention" => s.kind == LinkSuggestionKind::UnlinkedMention,
                            "semantic_related" => s.kind == LinkSuggestionKind::SemanticRelated,
                            "mention_and_semantic" => {
                                s.kind == LinkSuggestionKind::MentionAndSemantic
                            }
                            "any_mention" => matches!(
                                s.kind,
                                LinkSuggestionKind::UnlinkedMention
                                    | LinkSuggestionKind::MentionAndSemantic
                            ),
                            _ => false,
                        })
                });
                if found.is_none() {
                    failures.push(format!(
                        "suggest_links missing expected suggestion {src} -> {dst} (wikilink={wikilink:?}, kind={kind_str:?}); got {:?}",
                        plan.report.suggestions
                    ));
                }
            }
        }
        if let Some(arr) = sem_cfg
            .get("forbid_suggestions")
            .and_then(serde_json::Value::as_array)
        {
            for forb in arr {
                let src = forb["source"].as_str().unwrap_or("");
                let dst = forb["target"].as_str().unwrap_or("");
                if plan
                    .report
                    .suggestions
                    .iter()
                    .any(|s| s.source_path == src && s.target_path == dst)
                {
                    failures.push(format!(
                        "suggest_links unexpectedly suggested forbidden pair {src} -> {dst}"
                    ));
                }
            }
        }
        if let Some(obj) = sem_cfg
            .get("expect_updated_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (path, needles) in obj {
                let updated = plan
                    .updated_contents
                    .get(path)
                    .map(String::as_str)
                    .unwrap_or("");
                if let Some(arr) = needles.as_array() {
                    for n in arr {
                        if let Some(s) = n.as_str() {
                            if !updated.contains(s) {
                                failures.push(format!(
                                    "suggest_links updated '{path}' missing expected substring '{s}'"
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some(obj) = sem_cfg
            .get("expect_updated_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (path, needles) in obj {
                let updated = plan
                    .updated_contents
                    .get(path)
                    .map(String::as_str)
                    .unwrap_or("");
                if let Some(arr) = needles.as_array() {
                    for n in arr {
                        if let Some(s) = n.as_str() {
                            if updated.contains(s) {
                                failures.push(format!(
                                    "suggest_links updated '{path}' unexpectedly contains '{s}'"
                                ));
                            }
                        }
                    }
                }
            }
        }
        if sem_cfg
            .get("verify_disk_idempotent")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let dir = make_temp_dir("pass11_suggest_idemp")?;
            for (rel, content) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, content)?;
            }
            let first = suggest_links_in_vault(&dir, &cfg, true)?;
            let second = suggest_links_in_vault(&dir, &cfg, false)?;
            if first.applied_count == 0 || second.report.mention_suggestions != 0 {
                failures.push(format!(
                    "suggest_links disk apply not idempotent: first_applied={} second_mentions={}",
                    first.applied_count, second.report.mention_suggestions
                ));
            }
            let _ = fs::remove_dir_all(&dir);
        }
    } else if mode == "scale_semantic" {
        let t0 = Instant::now();
        let sem = SemanticIndex::build(idx);
        let hits = sem.hybrid_search(
            idx,
            None,
            "quantum synthetic benchmark",
            &SemanticSearchConfig::default(),
        )?;
        let first_path = idx.notes.keys().next().cloned().unwrap_or_default();
        let sim = sem.similar_notes(idx, &first_path, &SimilarNotesConfig::default())?;
        let sug = sem.suggest_links(
            idx,
            &SuggestLinksConfig {
                min_score: 0.40,
                max_suggestions_per_note: 3,
                ..SuggestLinksConfig::default()
            },
        );
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let max_ms = sem_cfg
            .get("max_elapsed_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1500.0);
        let eff_limit = if cfg!(debug_assertions) {
            max_ms * 15.0
        } else {
            max_ms
        };
        if hits.is_empty() || sim.candidates_evaluated == 0 || sug.notes_analyzed != idx.note_count
        {
            failures.push("scale_semantic returned empty results".into());
        }
        if elapsed_ms > eff_limit {
            failures.push(format!(
                "scale_semantic took {elapsed_ms:.2}ms > {eff_limit:.2}ms"
            ));
        }
    }

    Ok(())
}

fn check_clip_cases(
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(clip_cfg) = fixture.get("clip_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let html = clip_cfg["html"].as_str().unwrap_or("");
    let opts = ClipOptions {
        source_url: clip_cfg
            .get("source_url")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string),
        clipped_date: clip_cfg
            .get("clipped_date")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string)
            .or_else(|| Some("2026-12-10".to_string())),
        title_override: clip_cfg
            .get("title_override")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string),
        author_override: clip_cfg
            .get("author_override")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string),
        extra_tags: clip_cfg
            .get("extra_tags")
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    };

    let result = if clip_cfg
        .get("disk_roundtrip")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        let dir = make_temp_dir("pass11_clip")?;
        let in_file = dir.join("input.html");
        let out_file = dir.join("clipped.md");
        fs::write(&in_file, html)?;
        let res = clip_html_file(&in_file, Some(&out_file), &opts)?;
        let on_disk = fs::read_to_string(&out_file)?;
        if on_disk != res.markdown {
            failures.push("clip disk output did not match returned markdown".into());
        }
        let parsed = parse_note("clipped.md", &on_disk);
        if parsed.frontmatter.is_empty() {
            failures.push("clip disk output frontmatter failed parse_note".into());
        }
        let _ = fs::remove_dir_all(&dir);
        res
    } else {
        clip_html_to_ofm(html, &opts)
    };

    if let Some(exp) = clip_cfg
        .get("expect_title")
        .and_then(serde_json::Value::as_str)
    {
        if result.frontmatter.title != exp {
            failures.push(format!(
                "clip title: got '{}', expected '{exp}'",
                result.frontmatter.title
            ));
        }
    }
    if let Some(exp) = clip_cfg
        .get("expect_source")
        .and_then(serde_json::Value::as_str)
    {
        if result.frontmatter.source.as_deref() != Some(exp) {
            failures.push(format!(
                "clip source: got {:?}, expected Some('{exp}')",
                result.frontmatter.source
            ));
        }
    }
    if let Some(exp) = clip_cfg
        .get("expect_author")
        .and_then(serde_json::Value::as_str)
    {
        if result.frontmatter.author.as_deref() != Some(exp) {
            failures.push(format!(
                "clip author: got {:?}, expected Some('{exp}')",
                result.frontmatter.author
            ));
        }
    }
    if let Some(exp) = clip_cfg
        .get("expect_published")
        .and_then(serde_json::Value::as_str)
    {
        if result.frontmatter.published.as_deref() != Some(exp) {
            failures.push(format!(
                "clip published: got {:?}, expected Some('{exp}')",
                result.frontmatter.published
            ));
        }
    }
    if let Some(exp_tags) = clip_cfg.get("expect_tags").and_then(sorted_string_array) {
        let mut got = result.frontmatter.tags.clone();
        got.sort();
        if got != exp_tags {
            failures.push(format!("clip tags: got {got:?}, expected {exp_tags:?}"));
        }
    }
    if let Some(arr) = clip_cfg
        .get("expect_contains")
        .and_then(serde_json::Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                if !result.markdown.contains(s) {
                    failures.push(format!(
                        "clip markdown missing expected substring '{s}'; got:\n{}",
                        result.markdown
                    ));
                }
            }
        }
    }
    if let Some(arr) = clip_cfg
        .get("expect_not_contains")
        .and_then(serde_json::Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                if result.markdown.contains(s) {
                    failures.push(format!(
                        "clip markdown unexpectedly contained forbidden substring '{s}'"
                    ));
                }
            }
        }
    }
    if let Some(min_stripped) = clip_cfg
        .get("min_stripped_dangerous_urls")
        .and_then(serde_json::Value::as_u64)
    {
        if result.stripped_dangerous_urls < min_stripped as usize {
            failures.push(format!(
                "clip stripped_dangerous_urls: got {}, expected >= {min_stripped}",
                result.stripped_dangerous_urls
            ));
        }
    }
    if let Some(min_noise) = clip_cfg
        .get("min_stripped_noise_nodes")
        .and_then(serde_json::Value::as_u64)
    {
        if result.stripped_noise_nodes < min_noise as usize {
            failures.push(format!(
                "clip stripped_noise_nodes: got {}, expected >= {min_noise}",
                result.stripped_noise_nodes
            ));
        }
    }
    if let Some(exp_code) = clip_cfg
        .get("expect_code_blocks")
        .and_then(serde_json::Value::as_u64)
    {
        if result.code_blocks_count != exp_code as usize {
            failures.push(format!(
                "clip code_blocks_count: got {}, expected {exp_code}",
                result.code_blocks_count
            ));
        }
    }
    if let Some(exp_tables) = clip_cfg
        .get("expect_tables")
        .and_then(serde_json::Value::as_u64)
    {
        if result.tables_count != exp_tables as usize {
            failures.push(format!(
                "clip tables_count: got {}, expected {exp_tables}",
                result.tables_count
            ));
        }
    }

    Ok(())
}

fn check_serve_api_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(api_cfg) = fixture.get("serve_api_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let server_kind = api_cfg
        .get("server")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("in_memory");

    let mut temp_dir: Option<PathBuf> = None;
    let mut outside_secret: Option<PathBuf> = None;

    enum RunningServer {
        Api(obsidian_rs_core::VaultApiHandle),
        Full(obsidian_rs_core::ServerHandle),
    }

    let running = match server_kind {
        "disk_api" | "disk_api_symlink" => {
            let dir = make_temp_dir("pass11_api_disk")?;
            for (rel, content) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, content)?;
            }
            #[cfg(unix)]
            if server_kind == "disk_api_symlink" {
                let sec_dir = make_temp_dir("pass11_outside_secret")?;
                let sec_file = sec_dir.join("outside.md");
                fs::write(&sec_file, "# Secret\nDo not leak!\n")?;
                let _ = std::os::unix::fs::symlink(&sec_file, dir.join("Escape.md"));
                outside_secret = Some(sec_dir);
            }
            let handle = start_vault_api(VaultApiConfig::new(&dir, 0))?;
            temp_dir = Some(dir);
            RunningServer::Api(handle)
        }
        "full_server_readonly" => {
            let dir = make_temp_dir("pass11_full_srv")?;
            for (rel, content) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, content)?;
            }
            let mut scfg = ServerConfig::new(&dir, 0);
            scfg.read_only = true;
            scfg.watch_interval_ms = 0;
            let handle = start_server(scfg)?;
            temp_dir = Some(dir);
            RunningServer::Full(handle)
        }
        _ => RunningServer::Api(start_vault_api_in_memory(files, 0)?),
    };

    let addr = match &running {
        RunningServer::Api(h) => h.addr(),
        RunningServer::Full(h) => h.addr(),
    };

    if let Some(reqs) = api_cfg
        .get("requests")
        .and_then(serde_json::Value::as_array)
    {
        for req_spec in reqs {
            let method = req_spec["method"].as_str().unwrap_or("GET");
            let path = req_spec["path"].as_str().unwrap_or("/api/health");
            let raw = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            let (status, headers, body) = send_raw_http(addr, &raw)?;

            if let Some(exp_st) = req_spec
                .get("expect_status")
                .and_then(serde_json::Value::as_u64)
            {
                if status != exp_st as u16 {
                    failures.push(format!(
                        "serve_api {method} {path}: got status {status}, expected {exp_st} (body={body})"
                    ));
                }
            }
            if let Some(hdrs) = req_spec
                .get("expect_headers_contain")
                .and_then(serde_json::Value::as_array)
            {
                for h in hdrs {
                    if let Some(s) = h.as_str() {
                        if !headers.contains(s) {
                            failures
                                .push(format!("serve_api {method} {path}: headers missing '{s}'"));
                        }
                    }
                }
            }
            if req_spec
                .get("expect_empty_body")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
                && !body.is_empty()
            {
                failures.push(format!(
                    "serve_api {method} {path}: expected empty body, got {} bytes",
                    body.len()
                ));
            }
            if let Some(arr) = req_spec
                .get("expect_body_contains")
                .and_then(serde_json::Value::as_array)
            {
                for needle in arr {
                    if let Some(s) = needle.as_str() {
                        if !body.contains(s) {
                            failures.push(format!("serve_api {method} {path}: body missing '{s}'"));
                        }
                    }
                }
            }
            if let Some(arr) = req_spec
                .get("expect_body_not_contains")
                .and_then(serde_json::Value::as_array)
            {
                for needle in arr {
                    if let Some(s) = needle.as_str() {
                        if body.contains(s) {
                            failures.push(format!(
                                "serve_api {method} {path}: body unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
            if let Some(arr) = req_spec
                .get("expect_html_not_contains")
                .and_then(serde_json::Value::as_array)
            {
                let parsed: serde_json::Value = serde_json::from_str(&body)?;
                let html_lower = parsed
                    .get("html")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                for needle in arr {
                    if let Some(s) = needle.as_str() {
                        if html_lower.contains(&s.to_ascii_lowercase()) {
                            failures.push(format!(
                                "serve_api {method} {path}: rendered html unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
            if let Some(jchecks) = req_spec
                .get("expect_json")
                .and_then(serde_json::Value::as_object)
            {
                let parsed: serde_json::Value = serde_json::from_str(&body)?;
                for (pointer, exp_val) in jchecks {
                    let got = parsed.pointer(pointer);
                    if got != Some(exp_val) {
                        failures.push(format!(
                            "serve_api {method} {path} json '{pointer}': got {got:?}, expected {exp_val:?}"
                        ));
                    }
                }
            }
            if let Some(jmin) = req_spec
                .get("expect_json_array_min_len")
                .and_then(serde_json::Value::as_object)
            {
                let parsed: serde_json::Value = serde_json::from_str(&body)?;
                for (pointer, min_len_val) in jmin {
                    let min_len = min_len_val.as_u64().unwrap_or(0) as usize;
                    let got_len = parsed
                        .pointer(pointer)
                        .and_then(serde_json::Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0);
                    if got_len < min_len {
                        failures.push(format!(
                            "serve_api {method} {path} json array '{pointer}': len {got_len} < {min_len}"
                        ));
                    }
                }
            }
        }
    }

    match running {
        RunningServer::Api(mut h) => h.shutdown(),
        RunningServer::Full(h) => h.shutdown(),
    }
    if let Some(d) = temp_dir {
        let _ = fs::remove_dir_all(&d);
    }
    if let Some(s) = outside_secret {
        let _ = fs::remove_dir_all(&s);
    }

    Ok(())
}

fn check_pass11_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass11_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let dir = make_temp_dir("pass11_e2e")?;
    let vault_dir = dir.join("vault");
    fs::create_dir_all(&vault_dir)?;
    for (rel, content) in files {
        let p = vault_dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(p, content)?;
    }

    let html = e2e["clip_html"].as_str().unwrap_or("");
    let html_path = dir.join("source.html");
    fs::write(&html_path, html)?;
    let clipped_name = e2e["clipped_filename"]
        .as_str()
        .unwrap_or("Clipped Article.md");
    let clip_res = clip_html_file(
        &html_path,
        Some(&vault_dir.join(clipped_name)),
        &ClipOptions {
            source_url: e2e
                .get("source_url")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string),
            clipped_date: Some("2026-12-10".to_string()),
            ..ClipOptions::default()
        },
    )?;

    if clip_res.markdown.contains("<script") || clip_res.markdown.contains("javascript:") {
        failures.push("pass11_e2e clip failed to strip XSS".into());
    }

    let sug = suggest_links_in_vault(&vault_dir, &SuggestLinksConfig::default(), true)?;
    if sug.applied_count == 0 {
        failures.push("pass11_e2e suggest_links applied 0 links".into());
    }

    let mut api = start_vault_api(VaultApiConfig::new(&vault_dir, 0))?;
    let addr = api.addr();

    let (st_h, _, body_h) =
        send_raw_http(addr, "GET /api/health HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    let health: serde_json::Value = serde_json::from_str(&body_h)?;
    if st_h != 200 || health["note_count"].as_u64() != Some((files.len() + 1) as u64) {
        failures.push(format!("pass11_e2e health mismatch: {st_h} {body_h}"));
    }

    let encoded_name = clipped_name.replace(' ', "%20");
    let (st_n, _, body_n) = send_raw_http(
        addr,
        &format!("GET /api/note/{encoded_name} HTTP/1.1\r\nHost: localhost\r\n\r\n"),
    )?;
    let note_v: serde_json::Value = serde_json::from_str(&body_n)?;
    if st_n != 200
        || note_v["similar"].as_array().is_none_or(Vec::is_empty)
        || note_v["outgoing_links"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        failures.push(format!(
            "pass11_e2e clipped note missing outgoing_links or similar: {st_n} {body_n}"
        ));
    }

    let (st_s, _, body_s) = send_raw_http(
        addr,
        "GET /api/search?q=cosine+similarity+hybrid&hybrid=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )?;
    let search_v: serde_json::Value = serde_json::from_str(&body_s)?;
    if st_s != 200 || search_v["mode"] != "hybrid" || search_v["count"].as_u64().unwrap_or(0) == 0 {
        failures.push(format!("pass11_e2e hybrid search failed: {st_s} {body_s}"));
    }

    let (st_g, _, body_g) =
        send_raw_http(addr, "GET /api/graph HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    let graph_v: serde_json::Value = serde_json::from_str(&body_g)?;
    if st_g != 200
        || graph_v["edges"].as_array().is_none_or(Vec::is_empty)
        || graph_v["pagerank"].as_array().is_none_or(Vec::is_empty)
    {
        failures.push(format!("pass11_e2e graph missing edges/pagerank: {st_g}"));
    }

    let (st_st, _, body_st) =
        send_raw_http(addr, "GET /api/stats HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    let stats_v: serde_json::Value = serde_json::from_str(&body_st)?;
    if st_st != 200 || stats_v["note_count"].as_u64() != Some((files.len() + 1) as u64) {
        failures.push(format!("pass11_e2e stats failed: {st_st}"));
    }

    api.shutdown();
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn check_sync_pack_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("sync_pack_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let mode = check
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("two_vaults");

        if mode == "malformed_and_traversal" {
            let bad_inputs: &[&[u8]] = &[
                b"",
                b"BADMAGIC1234567890",
                b"OBRSYNC1\x00\x01\x01\x00short",
                b"OBRSYNC1\x00\x99\x01\x0001234567890123456789012345678901payload",
            ];
            for bad in bad_inputs {
                if decode_and_verify_sync_pack(bad, &SyncApplyOptions::default()).is_ok() {
                    failures.push("sync_pack failed to reject malformed bundle".to_string());
                }
            }
            let mut bad_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            bad_files.insert("../escape.md".to_string(), b"evil".to_vec());
            if create_sync_pack_from_memory(
                &BTreeMap::new(),
                &bad_files,
                &SyncPackOptions::default(),
            )
            .is_ok()
            {
                failures.push("sync_pack failed to reject ../escape.md traversal".to_string());
            }
            continue;
        }

        if mode == "scale_delta_ratio" {
            let note_count = check
                .get("note_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(100) as usize;
            let mut base_map = BTreeMap::new();
            for i in 0..note_count {
                let p = format!("Folder_{:02}/Note_{i:03}.md", i / 10);
                let c = format!(
                    "---\ntags: [g{}]\n---\n# Note {i:03}\nDeterministic body content for vault note {i} used in delta ratio benchmark verification.\n",
                    i / 10
                );
                base_map.insert(p, c.into_bytes());
            }
            let mut cur_map = base_map.clone();
            cur_map.insert(
                "Folder_00/Note_001.md".to_string(),
                b"---\ntags: [g0, edited]\n---\n# Note 001\nEdited content!\n".to_vec(),
            );
            cur_map.insert(
                "Folder_01/Note_015.md".to_string(),
                b"---\ntags: [g1, edited]\n---\n# Note 015\nEdited content 2!\n".to_vec(),
            );
            cur_map.insert(
                "Folder_09/Added.md".to_string(),
                b"# Added\nNew note.\n".to_vec(),
            );
            cur_map.remove("Folder_02/Note_020.md");

            let (pack, rep) =
                create_sync_pack_from_memory(&base_map, &cur_map, &SyncPackOptions::default())?;
            if let Some(max_ratio) = check
                .get("expected_max_delta_ratio")
                .and_then(serde_json::Value::as_f64)
            {
                if rep.delta_ratio > max_ratio {
                    failures.push(format!(
                        "sync_pack delta_ratio {:.4} exceeded max {max_ratio:.4}",
                        rep.delta_ratio
                    ));
                }
            }
            if let Some(exp_u) = check
                .get("expected_unchanged")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.unchanged_files != exp_u as usize {
                    failures.push(format!(
                        "sync_pack scale unchanged: got {}, expected {exp_u}",
                        rep.unchanged_files
                    ));
                }
            }
            if let Some(min_p) = check
                .get("expected_min_pruned_subtrees")
                .and_then(serde_json::Value::as_u64)
            {
                if rep.pruned_subtrees < min_p as usize {
                    failures.push(format!(
                        "sync_pack pruned_subtrees: got {}, expected >= {min_p}",
                        rep.pruned_subtrees
                    ));
                }
            }
            let (applied, apply_rep) =
                apply_sync_pack_in_memory(&base_map, &pack, &SyncApplyOptions::default())?;
            if applied != cur_map
                || apply_rep.resulting_merkle_root != apply_rep.expected_target_merkle_root
            {
                failures.push("sync_pack scale apply failed exact convergence".to_string());
            }
            continue;
        }

        // Convert base, current, and optional target file maps
        let base_map: BTreeMap<String, Vec<u8>> = if let Some(obj) = check
            .get("base_files")
            .and_then(serde_json::Value::as_object)
        {
            obj.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").as_bytes().to_vec()))
                .collect()
        } else {
            files
                .iter()
                .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
                .collect()
        };

        let cur_map: BTreeMap<String, Vec<u8>> = if let Some(obj) = check
            .get("current_files")
            .and_then(serde_json::Value::as_object)
        {
            obj.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").as_bytes().to_vec()))
                .collect()
        } else {
            base_map.clone()
        };

        let target_map: BTreeMap<String, Vec<u8>> = if let Some(obj) = check
            .get("target_files")
            .and_then(serde_json::Value::as_object)
        {
            obj.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").as_bytes().to_vec()))
                .collect()
        } else {
            base_map.clone()
        };

        let pass = check
            .get("passphrase")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        let kdf_iter = check
            .get("kdf_iterations")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(2_000) as u32;
        let strategy_str = check
            .get("strategy")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("hybrid");
        let strategy = GitMergeStrategy::parse_str(strategy_str)?;
        let dry_run = check
            .get("dry_run")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let force_delete = check
            .get("force_delete")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let pack_opts = SyncPackOptions {
            passphrase: pass.clone(),
            kdf_iterations: kdf_iter,
            timestamp: Some("2026-12-10T10:00:00Z".to_string()),
            ..SyncPackOptions::default()
        };
        let apply_opts = SyncApplyOptions {
            passphrase: pass.clone(),
            merge_strategy: strategy,
            dry_run,
            force_delete,
            ..SyncApplyOptions::default()
        };

        if mode == "disk_roundtrip" {
            let dir = make_temp_dir("sync_disk")?;
            let bdir = dir.join("base");
            let cdir = dir.join("cur");
            let tdir = dir.join("target");
            fs::create_dir_all(&bdir)?;
            fs::create_dir_all(&cdir)?;
            fs::create_dir_all(&tdir)?;
            for (rel, b) in &base_map {
                let p = bdir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, b)?;
            }
            for (rel, b) in &cur_map {
                let p = cdir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, b)?;
            }
            for (rel, b) in &target_map {
                let p = tdir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, b)?;
            }
            let pack_path = dir.join("delta.obrpack");
            let rep = create_sync_pack(&bdir, &cdir, &pack_path, &pack_opts)?;
            if rep.added_files
                != check
                    .get("expected_added")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(rep.added_files as u64) as usize
            {
                failures.push(format!("sync_disk added mismatch: {}", rep.added_files));
            }
            // Dry run first
            let dry_rep = apply_sync_pack(
                &tdir,
                &pack_path,
                &SyncApplyOptions {
                    dry_run: true,
                    ..apply_opts.clone()
                },
            )?;
            if !dry_rep.dry_run {
                failures.push("sync_disk dry_run flag false".to_string());
            }
            // Real apply
            let real_rep = apply_sync_pack(&tdir, &pack_path, &apply_opts)?;
            if check
                .get("expected_exact_root_match")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                let target_manifest = build_merkle_manifest(&tdir, None)?;
                if target_manifest.merkle_root != real_rep.expected_target_merkle_root {
                    failures.push("sync_disk resulting root != expected target root".to_string());
                }
            }
            let _ = fs::remove_dir_all(&dir);
            continue;
        }

        let (pack_bytes, pack_rep) = if mode == "peer_manifest" {
            let pm = build_merkle_manifest_from_memory(&base_map, Some("2026-12-10T09:00:00Z"))?;
            let pm_json = serde_json::to_string(&pm)?;
            let pm_parsed: VaultMerkleManifest = serde_json::from_str(&pm_json)?;
            create_sync_pack_against_manifest_in_memory(&pm_parsed, &cur_map, &pack_opts)?
        } else {
            create_sync_pack_from_memory(&base_map, &cur_map, &pack_opts)?
        };

        if mode == "tamper_and_aead" {
            if pass.is_some() {
                let wrong_opts = SyncApplyOptions {
                    passphrase: Some("wrong-passphrase-123".to_string()),
                    ..apply_opts.clone()
                };
                if apply_sync_pack_in_memory(&target_map, &pack_bytes, &wrong_opts).is_ok() {
                    failures.push("sync_pack accepted wrong passphrase".to_string());
                }
                let mut flipped_hdr = pack_bytes.clone();
                if let Some(b) = flipped_hdr.get_mut(16) {
                    *b ^= 0x01;
                }
                if apply_sync_pack_in_memory(&target_map, &flipped_hdr, &apply_opts).is_ok() {
                    failures.push("sync_pack accepted AAD header tamper".to_string());
                }
            }
            let mut flipped_body = pack_bytes.clone();
            if let Some(last) = flipped_body.last_mut() {
                *last ^= 0x01;
            }
            if apply_sync_pack_in_memory(&target_map, &flipped_body, &apply_opts).is_ok() {
                failures.push("sync_pack accepted body bit-flip tamper".to_string());
            }
        }

        // Verify pack report counts
        for (key, got) in [
            ("expected_unchanged", pack_rep.unchanged_files),
            ("expected_added", pack_rep.added_files),
            ("expected_modified", pack_rep.modified_files),
            ("expected_deleted", pack_rep.deleted_tombstones),
        ] {
            if let Some(exp) = check.get(key).and_then(serde_json::Value::as_u64) {
                if got != exp as usize {
                    failures.push(format!("sync_pack {key}: got {got}, expected {exp}"));
                }
            }
        }
        if let Some(min_p) = check
            .get("expected_min_pruned_subtrees")
            .and_then(serde_json::Value::as_u64)
        {
            if pack_rep.pruned_subtrees < min_p as usize {
                failures.push(format!(
                    "sync_pack pruned_subtrees: got {}, expected >= {min_p}",
                    pack_rep.pruned_subtrees
                ));
            }
        }

        let (result_map, apply_rep) =
            apply_sync_pack_in_memory(&target_map, &pack_bytes, &apply_opts)?;

        for (key, got) in [
            ("expected_apply_added", apply_rep.added),
            ("expected_apply_updated", apply_rep.updated),
            ("expected_apply_merged", apply_rep.merged),
            ("expected_apply_deleted", apply_rep.deleted),
            (
                "expected_apply_delete_skipped",
                apply_rep.delete_skipped_modified,
            ),
            ("expected_apply_unchanged", apply_rep.unchanged),
            ("expected_apply_conflicts", apply_rep.conflict_files.len()),
        ] {
            if let Some(exp) = check.get(key).and_then(serde_json::Value::as_u64) {
                if got != exp as usize {
                    failures.push(format!("sync_apply {key}: got {got}, expected {exp}"));
                }
            }
        }

        if check
            .get("expected_exact_root_match")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
            && apply_rep.resulting_merkle_root != apply_rep.expected_target_merkle_root
        {
            failures.push("sync_apply resulting_merkle_root != expected_target_merkle_root".into());
        }

        if let Some(map) = check
            .get("expected_target_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (path, needles) in map {
                let text = result_map
                    .get(path)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if !text.contains(sub) {
                            failures.push(format!("sync_apply[{path}] missing '{sub}'"));
                        }
                    }
                }
            }
        }
        if let Some(map) = check
            .get("expected_target_not_contains")
            .and_then(serde_json::Value::as_object)
        {
            for (path, needles) in map {
                let text = result_map
                    .get(path)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                if let Some(arr) = needles.as_array() {
                    for sub in arr.iter().filter_map(serde_json::Value::as_str) {
                        if text.contains(sub) {
                            failures
                                .push(format!("sync_apply[{path}] unexpectedly contained '{sub}'"));
                        }
                    }
                }
            }
        }
        if let Some(arr) = check
            .get("expected_target_files_absent")
            .and_then(serde_json::Value::as_array)
        {
            for p in arr.iter().filter_map(serde_json::Value::as_str) {
                if result_map.contains_key(p) {
                    failures.push(format!("sync_apply file should be absent: {p}"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_target_files_exist")
            .and_then(serde_json::Value::as_array)
        {
            for p in arr.iter().filter_map(serde_json::Value::as_str) {
                if !result_map.contains_key(p) {
                    failures.push(format!("sync_apply expected file missing: {p}"));
                }
            }
        }
        if check
            .get("verify_idempotency")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let (res2, rep2) = apply_sync_pack_in_memory(&result_map, &pack_bytes, &apply_opts)?;
            if res2 != result_map || rep2.added != 0 || rep2.updated != 0 || rep2.deleted != 0 {
                failures.push("sync_apply was not idempotent on second apply".to_string());
            }
        }
    }

    Ok(())
}

fn build_dynamic_secret_test_samples(kinds: &[&str]) -> (String, Vec<String>) {
    let mut lines = vec!["# Dynamic Security Samples".to_string()];
    let mut raw_secrets = Vec::new();
    for &k in kinds {
        match k {
            "pem" => {
                let s = ["-----BEGIN ", "EC PRIVATE KEY-----"].concat();
                lines.push(s.clone());
                raw_secrets.push(s);
            }
            "aws" => {
                let s = ["AK", "IA", "EXAMPLE123456789"].concat();
                lines.push(format!("cloud_key = {s}"));
                raw_secrets.push(s);
            }
            "pat" => {
                let s = ["gh", "p_", "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv"].concat();
                lines.push(format!("pat = {s}"));
                raw_secrets.push(s);
            }
            "stripe" => {
                let s = ["sk", "_live_", "1a2B3c4D5e6F7g8H9i0J1k2L"].concat();
                lines.push(format!("pay = {s}"));
                raw_secrets.push(s);
            }
            "webhook" => {
                let s = [
                    "https://hooks.",
                    "slack.",
                    "com/ser",
                    "vices/T11111111/B22222222/XyZaBcDeFgHiJkLmNoPqRsTu",
                ]
                .concat();
                lines.push(format!("hook = {s}"));
                raw_secrets.push(s);
            }
            "bot" => {
                let s = ["xox", "b-", "1111111111-2222222222222-AbCdEfGhIjKlMnOp"].concat();
                lines.push(format!("bot = {s}"));
                raw_secrets.push(s);
            }
            "jwt" => {
                let s = [
                    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.",
                    "eyJzdWIiOiI5ODc2NTQzMjEwIiwibmFtZSI6IkJvYiJ9.",
                    "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
                ]
                .concat();
                lines.push(format!("bearer = {s}"));
                raw_secrets.push(s);
            }
            "generic" => {
                let s = "p8Q3vW9xZ2mN7kR4jL6bT1cF5hY0dS".to_string();
                lines.push(format!("api_secret = \"{s}\""));
                raw_secrets.push(s);
            }
            _ => {}
        }
    }
    (lines.join("\n") + "\n", raw_secrets)
}

fn check_audit_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(checks) = fixture
        .get("audit_checks")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };

    for check in checks {
        *checks_run += 1;
        let mut vault_files = files.clone();
        let mut injected_secrets: Vec<String> = Vec::new();

        if let Some(scale_n) = check.get("scale_notes").and_then(serde_json::Value::as_u64) {
            let synth = generate_synthetic_vault_in_memory(scale_n as usize);
            vault_files.extend(synth);
        }

        if let Some(arr) = check
            .get("inject_dynamic_secrets")
            .and_then(serde_json::Value::as_array)
        {
            let kinds: Vec<&str> = arr.iter().filter_map(serde_json::Value::as_str).collect();
            let (content, secrets) = build_dynamic_secret_test_samples(&kinds);
            vault_files.insert("DynamicSecrets.md".to_string(), content);
            injected_secrets = secrets;
        }

        let mut cfg = AuditConfig::default();
        if let Some(cs) = check
            .get("check_secrets")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.check_secrets = cs;
        }
        if let Some(ca) = check
            .get("check_anchors")
            .and_then(serde_json::Value::as_bool)
        {
            cfg.check_anchors = ca;
        }
        if let Some(me) = check
            .get("min_secret_entropy")
            .and_then(serde_json::Value::as_f64)
        {
            cfg.min_secret_entropy = me;
        }
        if let Some(s_val) = check.get("schema_json") {
            let s_str = serde_json::to_string(s_val)?;
            cfg.schema = Some(parse_lint_schema(&s_str)?);
        } else if let Some(s_yaml) = check.get("schema_yaml").and_then(serde_json::Value::as_str) {
            cfg.schema = Some(parse_lint_schema(s_yaml)?);
        }

        let report = if check
            .get("disk_auto_schema")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let dir = make_temp_dir("audit_disk")?;
            write_vault_files(&dir, &vault_files)?;
            let r = audit_directory(&dir, None, &cfg)?;
            let _ = fs::remove_dir_all(&dir);
            r
        } else {
            audit_vault(&vault_files, &cfg)?
        };

        let sarif_json = report.to_sarif_json()?;
        let sarif_val: serde_json::Value = serde_json::from_str(&sarif_json)?;

        if let Some(exp_h) = check
            .get("expected_healthy")
            .and_then(serde_json::Value::as_bool)
        {
            if report.healthy != exp_h {
                failures.push(format!(
                    "audit healthy: got {}, expected {exp_h} (findings={:?})",
                    report.healthy, report.findings
                ));
            }
        }
        if let Some(exp_tot) = check
            .get("expected_total_findings")
            .and_then(serde_json::Value::as_u64)
        {
            if report.total_findings != exp_tot as usize {
                failures.push(format!(
                    "audit total_findings: got {}, expected {exp_tot} ({:?})",
                    report.total_findings, report.counts_by_rule
                ));
            }
        }
        if let Some(map) = check
            .get("expected_counts_by_rule")
            .and_then(serde_json::Value::as_object)
        {
            for (rule, exp_v) in map {
                let exp = exp_v.as_u64().unwrap_or(0) as usize;
                let got = report.counts_by_rule.get(rule).copied().unwrap_or(0);
                if got != exp {
                    failures.push(format!("audit rule[{rule}]: got {got}, expected {exp}"));
                }
            }
        }

        // Standard SARIF 2.1.0 schema checks
        if check
            .get("expected_sarif_valid")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        {
            if sarif_val["version"] != SARIF_VERSION || sarif_val["$schema"] != SARIF_SCHEMA_URI {
                failures.push("audit SARIF header version/$schema mismatch".to_string());
            }
            let runs = sarif_val["runs"].as_array();
            if runs.is_none_or(|r| r.len() != 1) {
                failures.push("audit SARIF must contain exactly 1 run".to_string());
            } else if let Some(run) = runs.and_then(|r| r.first()) {
                let rules = run["tool"]["driver"]["rules"].as_array();
                let results = run["results"].as_array();
                if run["columnKind"] != "utf16CodeUnits"
                    || run["invocations"][0]["executionSuccessful"] != true
                {
                    failures.push("audit SARIF missing columnKind/executionSuccessful".to_string());
                }
                let rule_len = rules.map(Vec::len).unwrap_or(0);
                if let Some(exp_rc) = check
                    .get("expected_sarif_rule_count")
                    .and_then(serde_json::Value::as_u64)
                {
                    if rule_len != exp_rc as usize {
                        failures.push(format!(
                            "audit SARIF rules len: got {rule_len}, expected {exp_rc}"
                        ));
                    }
                }
                if let Some(res_arr) = results {
                    if res_arr.len() != report.total_findings {
                        failures.push(format!(
                            "audit SARIF results count {} != report.total_findings {}",
                            res_arr.len(),
                            report.total_findings
                        ));
                    }
                    for r in res_arr {
                        let ridx = r["ruleIndex"].as_u64().unwrap_or(999) as usize;
                        if ridx >= rule_len {
                            failures.push(format!("audit SARIF ruleIndex {ridx} out of bounds"));
                        }
                        let reg = &r["locations"][0]["physicalLocation"]["region"];
                        let sl = reg["startLine"].as_u64().unwrap_or(0);
                        let sc = reg["startColumn"].as_u64().unwrap_or(0);
                        let el = reg["endLine"].as_u64().unwrap_or(0);
                        let ec = reg["endColumn"].as_u64().unwrap_or(0);
                        if sl < 1 || sc < 1 || el < sl || ec < sc {
                            failures.push(format!("audit SARIF invalid region: {reg}"));
                        }
                        if r["partialFingerprints"]["primaryLocationLineHash"]
                            .as_str()
                            .is_none_or(str::is_empty)
                        {
                            failures.push("audit SARIF missing primaryLocationLineHash".into());
                        }
                    }
                }
            }
        }

        // Strict secret redaction check for all dynamically injected secrets
        for raw_sec in &injected_secrets {
            if sarif_json.contains(raw_sec) {
                failures.push("audit SARIF leaked raw secret value!".to_string());
            }
        }

        if let Some(arr) = check
            .get("expected_sarif_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if !sarif_json.contains(needle) {
                    failures.push(format!("audit SARIF missing '{needle}'"));
                }
            }
        }
        if let Some(arr) = check
            .get("expected_sarif_not_contains")
            .and_then(serde_json::Value::as_array)
        {
            for needle in arr.iter().filter_map(serde_json::Value::as_str) {
                if sarif_json.contains(needle) {
                    failures.push(format!("audit SARIF unexpectedly contained '{needle}'"));
                }
            }
        }
        if let Some(rule_id) = check
            .get("expected_related_locations_for_rule")
            .and_then(serde_json::Value::as_str)
        {
            let found = sarif_val["runs"][0]["results"]
                .as_array()
                .is_some_and(|arr| {
                    arr.iter().any(|r| {
                        r["ruleId"] == rule_id
                            && r["relatedLocations"]
                                .as_array()
                                .is_some_and(|rl| !rl.is_empty())
                    })
                });
            if !found {
                failures.push(format!(
                    "audit SARIF missing relatedLocations for rule {rule_id}"
                ));
            }
        }
        if let Some(regions) = check
            .get("expected_finding_regions")
            .and_then(serde_json::Value::as_array)
        {
            for exp_r in regions {
                let want_rule = exp_r["rule_id"].as_str().unwrap_or("");
                let want_file = exp_r["file"].as_str().unwrap_or("");
                let want_line = exp_r["line"].as_u64().unwrap_or(0) as usize;
                let want_min_col = exp_r["min_start_column"].as_u64().unwrap_or(1) as usize;
                let matched = report.findings.iter().any(|f| {
                    f.rule_id == want_rule
                        && f.file == want_file
                        && f.line == want_line
                        && f.start_column >= want_min_col
                });
                if !matched {
                    failures.push(format!(
                        "audit missing expected finding region ({want_rule} {want_file}:{want_line} col>={want_min_col})"
                    ));
                }
            }
        }
        if check
            .get("expected_deterministic")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let rep2 = audit_vault(&vault_files, &cfg)?;
            if rep2.to_sarif_json()? != sarif_json {
                failures.push("audit SARIF output was non-deterministic".to_string());
            }
        }
    }

    Ok(())
}

fn check_pass12_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass12_e2e_check") else {
        return Ok(());
    };
    *checks_run += 1;

    let dir = make_temp_dir("pass12_e2e")?;
    let base_dir = dir.join("base");
    let peer_a = dir.join("peer_a");
    let peer_b = dir.join("peer_b");
    let pub_out = dir.join("dist");
    fs::create_dir_all(&base_dir)?;
    fs::create_dir_all(&peer_a)?;
    fs::create_dir_all(&peer_b)?;

    write_vault_files(&base_dir, files)?;
    write_vault_files(&peer_a, files)?;
    write_vault_files(&peer_b, files)?;

    // Peer A updates Roadmap.md (section B + tag peer-a) and adds PublishedNote.md + deletes OldDraft.md
    if let Some(a_edits) = e2e
        .get("peer_a_writes")
        .and_then(serde_json::Value::as_object)
    {
        for (rel, val) in a_edits {
            let p = peer_a.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, val.as_str().unwrap_or(""))?;
        }
    }
    if let Some(a_dels) = e2e
        .get("peer_a_deletes")
        .and_then(serde_json::Value::as_array)
    {
        for rel in a_dels.iter().filter_map(serde_json::Value::as_str) {
            let _ = fs::remove_file(peer_a.join(rel));
        }
    }
    // Peer B concurrently edits Roadmap.md (section A + tag peer-b)
    if let Some(b_edits) = e2e
        .get("peer_b_writes")
        .and_then(serde_json::Value::as_object)
    {
        for (rel, val) in b_edits {
            let p = peer_b.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, val.as_str().unwrap_or(""))?;
        }
    }

    // 1. Create AEAD-encrypted Merkle delta sync pack (base -> peer_a) and apply onto peer_b
    let pack_path = dir.join("delta.obrpack");
    let pass = "e2e-pass12-sync-key".to_string();
    let pack_rep = create_sync_pack(
        &base_dir,
        &peer_a,
        &pack_path,
        &SyncPackOptions {
            passphrase: Some(pass.clone()),
            kdf_iterations: 2_000,
            ..SyncPackOptions::default()
        },
    )?;
    if !pack_rep.encrypted || pack_rep.added_files == 0 || pack_rep.deleted_tombstones == 0 {
        failures.push(format!("pass12_e2e unexpected pack report: {pack_rep:?}"));
    }

    let apply_rep = apply_sync_pack(
        &peer_b,
        &pack_path,
        &SyncApplyOptions {
            passphrase: Some(pass),
            merge_strategy: GitMergeStrategy::Hybrid,
            ..SyncApplyOptions::default()
        },
    )?;
    if apply_rep.merged == 0 || !apply_rep.conflict_files.is_empty() {
        failures.push(format!("pass12_e2e sync apply merge issue: {apply_rep:?}"));
    }

    // 2. Run SARIF 2.1.0 audit on converged peer_b (injecting a dynamic secret into a private note first)
    let dyn_pat = ["gh", "p_", "Z9y8X7w6V5u4T3s2R1q0P9o8N7m6L5k4"].concat();
    fs::create_dir_all(peer_b.join("Private"))?;
    fs::write(
        peer_b.join("Private/Creds.md"),
        format!("---\npublish: false\ntags: [public, ops]\n---\n# Creds\ntoken = {dyn_pat}\nPRIVATE_E2E_CANARY\n"),
    )?;
    let audit_rep = audit_directory(&peer_b, None, &AuditConfig::default())?;
    let sarif = audit_rep.to_sarif_json()?;
    if audit_rep.counts_by_rule.get(RULE_SECRET_EXPOSURE) != Some(&1) || sarif.contains(&dyn_pat) {
        failures.push("pass12_e2e audit failed secret detection or leaked raw token".into());
    }

    // 3. Publish converged peer_b as a Digital Garden (`--include-tag public`)
    let pub_rep = publish_vault(
        &peer_b,
        &pub_out,
        &PublishConfig {
            site_title: "E2E Digital Garden".to_string(),
            base_url: "https://garden.e2e.test".to_string(),
            include_tags: vec!["public".to_string()],
            ..PublishConfig::default()
        },
    )?;
    if pub_rep.published_notes < 2 || pub_rep.rss_items != pub_rep.published_notes {
        failures.push(format!("pass12_e2e publish counts unexpected: {pub_rep:?}"));
    }
    if pub_out.join("Private/Creds.html").exists() {
        failures.push("pass12_e2e published private Creds.md!".to_string());
    }
    for rel in &pub_rep.output_files {
        let body = fs::read_to_string(pub_out.join(rel)).unwrap_or_default();
        if body.contains("PRIVATE_E2E_CANARY") || body.contains(&dyn_pat) {
            failures.push(format!("pass12_e2e privacy/secret leak in {rel}"));
        }
    }
    let roadmap_html = fs::read_to_string(pub_out.join("Roadmap.html")).unwrap_or_default();
    if !roadmap_html.contains("local-graph-svg")
        || !roadmap_html.contains("og:title")
        || !roadmap_html.contains("Peer A milestone")
        || !roadmap_html.contains("Peer B milestone")
    {
        failures.push("pass12_e2e merged Roadmap.html missing merged edits/OG/SVG".to_string());
    }
    let feed = fs::read_to_string(pub_out.join("feed.xml")).unwrap_or_default();
    if !feed.contains("<rss version=\"2.0\"") || !feed.contains("https://garden.e2e.test/") {
        failures.push("pass12_e2e invalid feed.xml".to_string());
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

// ============================================================================
// Pass 13 Checks: FSRS-4.5 Flashcards, Excalidraw & Mermaid SVG Renderers, E2E
// ============================================================================

fn check_fsrs_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(fc) = fixture.get("fsrs_checks") else {
        return Ok(());
    };

    // 1. Extraction assertions (count, exact note_path, line, deck, front, back, direction, kind, forbidden_fronts)
    let extracted = extract_fsrs_flashcards(idx);
    if let Some(exp_cnt) = fc
        .get("expected_extracted_count")
        .and_then(serde_json::Value::as_u64)
    {
        *checks_run += 1;
        if extracted.len() != exp_cnt as usize {
            failures.push(format!(
                "fsrs extracted count: got {}, expected {exp_cnt}",
                extracted.len()
            ));
        }
    }

    if let Some(exp_cards) = fc
        .get("expected_cards")
        .and_then(serde_json::Value::as_array)
    {
        for item in exp_cards {
            *checks_run += 1;
            let front = item.get("front").and_then(|v| v.as_str()).unwrap_or("");
            let dir = item
                .get("direction")
                .and_then(|v| v.as_str())
                .map(FlashcardDirection::parse_str);
            let matched = extracted
                .iter()
                .find(|c| c.front == front && dir.is_none_or(|d| c.direction == d));
            match matched {
                None => failures.push(format!("fsrs missing extracted card front='{front}'")),
                Some(card) => {
                    if let Some(p) = item.get("note_path").and_then(|v| v.as_str()) {
                        if card.note_path != p {
                            failures.push(format!(
                                "fsrs card '{front}' note_path: got '{}', expected '{p}'",
                                card.note_path
                            ));
                        }
                    }
                    if let Some(ln) = item.get("line").and_then(|v| v.as_u64()) {
                        if card.line != ln as usize {
                            failures.push(format!(
                                "fsrs card '{front}' line: got {}, expected {ln}",
                                card.line
                            ));
                        }
                    }
                    if let Some(dk) = item.get("deck").and_then(|v| v.as_str()) {
                        if card.deck != dk {
                            failures.push(format!(
                                "fsrs card '{front}' deck: got '{}', expected '{dk}'",
                                card.deck
                            ));
                        }
                    }
                    if let Some(bk) = item.get("back").and_then(|v| v.as_str()) {
                        if card.back != bk {
                            failures.push(format!(
                                "fsrs card '{front}' back: got '{}', expected '{bk}'",
                                card.back
                            ));
                        }
                    }
                    if let Some(kd) = item.get("kind").and_then(|v| v.as_str()) {
                        if card.kind.as_str() != kd {
                            failures.push(format!(
                                "fsrs card '{front}' kind: got '{}', expected '{kd}'",
                                card.kind.as_str()
                            ));
                        }
                    }
                }
            }
        }
    }

    if let Some(forb) = fc
        .get("forbidden_fronts")
        .and_then(serde_json::Value::as_array)
    {
        for fval in forb {
            if let Some(f) = fval.as_str() {
                *checks_run += 1;
                if extracted.iter().any(|c| c.front.contains(f)) {
                    failures.push(format!("fsrs unexpectedly extracted forbidden front '{f}'"));
                }
            }
        }
    }

    // 2. Forgetting curve exact math checks
    if let Some(curve_checks) = fc
        .get("forgetting_curve_checks")
        .and_then(serde_json::Value::as_array)
    {
        for cc in curve_checks {
            *checks_run += 1;
            let t = cc
                .get("elapsed_days")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let s = cc.get("stability").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let exp_r = cc.get("expected_r").and_then(|v| v.as_f64()).unwrap_or(0.9);
            let tol = cc.get("tolerance").and_then(|v| v.as_f64()).unwrap_or(1e-6);
            let got = fsrs_retrievability(t, s);
            if !(got > 0.0 && got <= 1.0) || (got - exp_r).abs() > tol {
                failures.push(format!(
                    "fsrs R(t={t}, S={s}): got {got:.8}, expected {exp_r:.8} +/- {tol}"
                ));
            }
        }
    }

    // 3. Interval scaling checks
    if let Some(ivl_checks) = fc
        .get("interval_checks")
        .and_then(serde_json::Value::as_array)
    {
        for ic in ivl_checks {
            *checks_run += 1;
            let s = ic.get("stability").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let r = ic
                .get("retention")
                .and_then(|v| v.as_f64())
                .unwrap_or(FSRS_DEFAULT_RETENTION);
            let exp = ic
                .get("expected_days")
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u32;
            let got = fsrs_next_interval(s, r, FSRS_DEFAULT_MAX_INTERVAL);
            if got != exp {
                failures.push(format!(
                    "fsrs_next_interval(S={s}, r={r}): got {got}, expected {exp}"
                ));
            }
        }
    }

    // 4. Preview monotonicity & rating bounds check
    if let Some(pc) = fc.get("preview_checks") {
        *checks_run += 1;
        let init_date = pc
            .get("initial_date")
            .and_then(|v| v.as_str())
            .unwrap_or("2026-12-10");
        let mut state = FsrsState::new(init_date)?;
        if let Some(pre) = pc.get("pre_reviews").and_then(|v| v.as_array()) {
            for step in pre {
                let r_str = step
                    .get("rating")
                    .and_then(|v| v.as_str())
                    .unwrap_or("good");
                let dt = step
                    .get("date")
                    .and_then(|v| v.as_str())
                    .unwrap_or(init_date);
                let ret = step
                    .get("retention")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(FSRS_DEFAULT_RETENTION);
                let params = FsrsParameters::with_retention(ret)?;
                let (ns, _) = state.apply_review(FsrsRating::parse_str(r_str)?, dt, &params)?;
                state = ns;
            }
        }
        let preview_date = pc
            .get("preview_date")
            .and_then(|v| v.as_str())
            .unwrap_or(init_date);
        let ret = pc
            .get("retention")
            .and_then(|v| v.as_f64())
            .unwrap_or(FSRS_DEFAULT_RETENTION);
        let params = FsrsParameters::with_retention(ret)?;
        let prev = state.preview_ratings(preview_date, &params)?;

        if pc
            .get("check_monotonicity")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            if !(prev.retrievability > 0.0 && prev.retrievability <= 1.0) {
                failures.push(format!(
                    "fsrs preview retrievability out of (0,1]: {}",
                    prev.retrievability
                ));
            }
            if !(prev.again.scheduled_days >= 1
                && prev.hard.scheduled_days >= prev.again.scheduled_days
                && prev.good.scheduled_days >= prev.hard.scheduled_days
                && prev.easy.scheduled_days >= prev.good.scheduled_days)
            {
                failures.push(format!(
                    "fsrs preview intervals not monotonic: again={}, hard={}, good={}, easy={}",
                    prev.again.scheduled_days,
                    prev.hard.scheduled_days,
                    prev.good.scheduled_days,
                    prev.easy.scheduled_days
                ));
            }
            if !(prev.again.stability >= FSRS_MIN_STABILITY
                && prev.hard.stability >= prev.again.stability
                && prev.good.stability >= prev.hard.stability
                && prev.easy.stability >= prev.good.stability)
            {
                failures.push(format!(
                    "fsrs preview stability not monotonic: again={}, hard={}, good={}, easy={}",
                    prev.again.stability,
                    prev.hard.stability,
                    prev.good.stability,
                    prev.easy.stability
                ));
            }
            if !(prev.easy.difficulty >= FSRS_MIN_DIFFICULTY
                && prev.easy.difficulty <= prev.good.difficulty
                && prev.good.difficulty <= prev.hard.difficulty
                && prev.hard.difficulty <= prev.again.difficulty
                && prev.again.difficulty <= FSRS_MAX_DIFFICULTY)
            {
                failures.push(format!(
                    "fsrs preview difficulty bounds/order broken: easy={}, good={}, hard={}, again={}",
                    prev.easy.difficulty,
                    prev.good.difficulty,
                    prev.hard.difficulty,
                    prev.again.difficulty
                ));
            }
        }
        if let Some(exp_ivl) = pc.get("expected_intervals") {
            for (k, actual) in [
                ("again", prev.again.scheduled_days),
                ("hard", prev.hard.scheduled_days),
                ("good", prev.good.scheduled_days),
                ("easy", prev.easy.scheduled_days),
            ] {
                if let Some(e) = exp_ivl.get(k).and_then(|v| v.as_u64()) {
                    if actual != e as u32 {
                        failures.push(format!(
                            "fsrs preview interval '{k}': got {actual}, expected {e}"
                        ));
                    }
                }
            }
        }
    }

    // 5. Multi-step progression check
    if let Some(prog) = fc.get("progression_check") {
        let init_date = prog
            .get("initial_date")
            .and_then(|v| v.as_str())
            .unwrap_or("2026-12-10");
        let default_ret = prog
            .get("retention")
            .and_then(|v| v.as_f64())
            .unwrap_or(FSRS_DEFAULT_RETENTION);
        let mut state = FsrsState::new(init_date)?;
        if let Some(steps) = prog.get("steps").and_then(|v| v.as_array()) {
            for (si, step) in steps.iter().enumerate() {
                *checks_run += 1;
                let r_str = step
                    .get("rating")
                    .and_then(|v| v.as_str())
                    .unwrap_or("good");
                let dt = step
                    .get("date")
                    .and_then(|v| v.as_str())
                    .unwrap_or(init_date);
                let ret = step
                    .get("retention")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(default_ret);
                let params = FsrsParameters::with_retention(ret)?;
                let prev_s = state.stability;
                let (ns, log) = state.apply_review(FsrsRating::parse_str(r_str)?, dt, &params)?;
                if !(log.retrievability > 0.0 && log.retrievability <= 1.0) {
                    failures.push(format!(
                        "fsrs step[{si}] bad retrievability {}",
                        log.retrievability
                    ));
                }
                if let Some(ep) = step.get("expected_phase").and_then(|v| v.as_str()) {
                    if ns.phase.as_str() != ep {
                        failures.push(format!(
                            "fsrs step[{si}] phase: got '{}', expected '{ep}'",
                            ns.phase.as_str()
                        ));
                    }
                }
                if let Some(er) = step.get("expected_reps").and_then(|v| v.as_u64()) {
                    if ns.reps != er as u32 {
                        failures.push(format!(
                            "fsrs step[{si}] reps: got {}, expected {er}",
                            ns.reps
                        ));
                    }
                }
                if let Some(el) = step.get("expected_lapses").and_then(|v| v.as_u64()) {
                    if ns.lapses != el as u32 {
                        failures.push(format!(
                            "fsrs step[{si}] lapses: got {}, expected {el}",
                            ns.lapses
                        ));
                    }
                }
                if let Some(ed) = step.get("expected_scheduled_days").and_then(|v| v.as_u64()) {
                    if ns.scheduled_days != ed as u32 {
                        failures.push(format!(
                            "fsrs step[{si}] scheduled_days: got {}, expected {ed}",
                            ns.scheduled_days
                        ));
                    }
                }
                if let Some(edd) = step.get("expected_due_date").and_then(|v| v.as_str()) {
                    if ns.due_date != edd {
                        failures.push(format!(
                            "fsrs step[{si}] due_date: got '{}', expected '{edd}'",
                            ns.due_date
                        ));
                    }
                }
                if step
                    .get("expect_stability_drop")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    && ns.stability >= prev_s
                {
                    failures.push(format!(
                        "fsrs step[{si}] expected stability drop: prev={prev_s}, new={}",
                        ns.stability
                    ));
                }
                if step
                    .get("expect_stability_growth")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    && ns.stability <= prev_s
                {
                    failures.push(format!(
                        "fsrs step[{si}] expected stability growth: prev={prev_s}, new={}",
                        ns.stability
                    ));
                }
                if let Some(min_s) = step.get("min_stability").and_then(|v| v.as_f64()) {
                    if ns.stability < min_s {
                        failures.push(format!(
                            "fsrs step[{si}] stability {} < min {min_s}",
                            ns.stability
                        ));
                    }
                }
                if let Some(max_s) = step.get("max_stability").and_then(|v| v.as_f64()) {
                    if ns.stability > max_s {
                        failures.push(format!(
                            "fsrs step[{si}] stability {} > max {max_s}",
                            ns.stability
                        ));
                    }
                }
                state = ns;
            }
        }
    }

    // 6. Error validation checks
    if let Some(errs) = fc.get("error_cases").and_then(|v| v.as_array()) {
        for ec in errs {
            *checks_run += 1;
            let kind = ec.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let is_err = match kind {
                "invalid_retention" => {
                    let v = ec.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    FsrsParameters::with_retention(v).is_err()
                }
                "invalid_rating" => {
                    let s = ec.get("value").and_then(|x| x.as_str()).unwrap_or("");
                    FsrsRating::parse_str(s).is_err()
                }
                "invalid_date" => {
                    let s = ec.get("value").and_then(|x| x.as_str()).unwrap_or("");
                    FsrsState::new(s).is_err()
                }
                _ => false,
            };
            if !is_err {
                failures.push(format!("fsrs error_case '{kind}' unexpectedly succeeded"));
            }
        }
    }

    // 7. Full on-disk SQLite WAL workflow
    if let Some(wf) = fc.get("sqlite_workflow") {
        let dir = make_temp_dir("fsrs_sqlite")?;
        for (rel, body) in files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, body)?;
        }

        let initial_date = wf
            .get("initial_date")
            .and_then(|v| v.as_str())
            .unwrap_or("2026-12-10");
        {
            let mut store = VaultStore::open(&dir)?;
            store.refresh()?;
            let sync = store.sync_fsrs_flashcards(initial_date)?;
            if let Some(ea) = wf.get("expected_sync_added").and_then(|v| v.as_u64()) {
                *checks_run += 1;
                if sync.added != ea as usize {
                    failures.push(format!(
                        "fsrs sqlite sync added: got {}, expected {ea}",
                        sync.added
                    ));
                }
            }
            if let Some(ed) = wf.get("expected_decks").and_then(|v| v.as_array()) {
                *checks_run += 1;
                let exp_decks: Vec<String> = ed
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
                if sync.decks != exp_decks {
                    failures.push(format!(
                        "fsrs sqlite sync decks: got {:?}, expected {exp_decks:?}",
                        sync.decks
                    ));
                }
            }

            if let Some(ratings) = wf.get("ratings").and_then(|v| v.as_array()) {
                for r in ratings {
                    *checks_run += 1;
                    let front = r.get("front").and_then(|v| v.as_str()).unwrap_or("");
                    let dir_opt = r
                        .get("direction")
                        .and_then(|v| v.as_str())
                        .map(FlashcardDirection::parse_str);
                    let r_str = r.get("rating").and_then(|v| v.as_str()).unwrap_or("good");
                    let dt = r
                        .get("date")
                        .and_then(|v| v.as_str())
                        .unwrap_or(initial_date);
                    let ret = r
                        .get("retention")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(FSRS_DEFAULT_RETENTION);
                    let all_cards = store.list_fsrs_flashcards(None, None)?;
                    let Some(target) = all_cards
                        .iter()
                        .find(|c| c.front == front && dir_opt.is_none_or(|d| c.direction == d))
                    else {
                        failures.push(format!("fsrs sqlite rating target '{front}' not found"));
                        continue;
                    };
                    let params = FsrsParameters::with_retention(ret)?;
                    let (updated, _) = store.rate_fsrs_flashcard(
                        &target.card_id,
                        FsrsRating::parse_str(r_str)?,
                        dt,
                        &params,
                    )?;
                    if let Some(ep) = r.get("expected_phase").and_then(|v| v.as_str()) {
                        if updated.state.phase.as_str() != ep {
                            failures.push(format!(
                                "fsrs sqlite rate '{front}' phase: got '{}', expected '{ep}'",
                                updated.state.phase.as_str()
                            ));
                        }
                    }
                    if let Some(ed) = r.get("expected_due_date").and_then(|v| v.as_str()) {
                        if updated.state.due_date != ed {
                            failures.push(format!(
                                "fsrs sqlite rate '{front}' due_date: got '{}', expected '{ed}'",
                                updated.state.due_date
                            ));
                        }
                    }
                    if let Some(es) = r.get("expected_scheduled_days").and_then(|v| v.as_u64()) {
                        if updated.state.scheduled_days != es as u32 {
                            failures.push(format!(
                                "fsrs sqlite rate '{front}' scheduled_days: got {}, expected {es}",
                                updated.state.scheduled_days
                            ));
                        }
                    }
                    if let Some(el) = r.get("expected_lapses").and_then(|v| v.as_u64()) {
                        if updated.state.lapses != el as u32 {
                            failures.push(format!(
                                "fsrs sqlite rate '{front}' lapses: got {}, expected {el}",
                                updated.state.lapses
                            ));
                        }
                    }
                    if let Some(er) = r.get("expected_reps").and_then(|v| v.as_u64()) {
                        if updated.state.reps != er as u32 {
                            failures.push(format!(
                                "fsrs sqlite rate '{front}' reps: got {}, expected {er}",
                                updated.state.reps
                            ));
                        }
                    }
                }
            }
        }

        // Reopen DB fresh to verify WAL durability
        let mut reopened = VaultStore::open(&dir)?;

        if let Some(due_checks) = wf.get("reopen_verify_due").and_then(|v| v.as_array()) {
            for dc in due_checks {
                *checks_run += 1;
                let dt = dc
                    .get("date")
                    .and_then(|v| v.as_str())
                    .unwrap_or(initial_date);
                let deck = dc.get("deck").and_then(|v| v.as_str());
                let due = reopened.due_fsrs_flashcards(dt, deck, 200)?;
                if let Some(ec) = dc.get("expected_count").and_then(|v| v.as_u64()) {
                    if due.len() != ec as usize {
                        failures.push(format!(
                            "fsrs reopen due(date={dt}, deck={deck:?}): got {}, expected {ec}",
                            due.len()
                        ));
                    }
                }
                if let Some(ef) = dc.get("expected_fronts").and_then(|v| v.as_array()) {
                    let got_fronts: Vec<&str> = due.iter().map(|c| c.front.as_str()).collect();
                    for fv in ef {
                        if let Some(s) = fv.as_str() {
                            if !got_fronts.contains(&s) {
                                failures.push(format!(
                                    "fsrs reopen due(date={dt}) missing front '{s}', got {got_fronts:?}"
                                ));
                            }
                        }
                    }
                }
            }
        }

        if let Some(hist_checks) = wf.get("verify_history").and_then(|v| v.as_array()) {
            let all = reopened.list_fsrs_flashcards(None, None)?;
            for hc in hist_checks {
                *checks_run += 1;
                let front = hc.get("front").and_then(|v| v.as_str()).unwrap_or("");
                let dir_opt = hc
                    .get("direction")
                    .and_then(|v| v.as_str())
                    .map(FlashcardDirection::parse_str);
                let exp_len = hc
                    .get("expected_log_len")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                let Some(card) = all
                    .iter()
                    .find(|c| c.front == front && dir_opt.is_none_or(|d| c.direction == d))
                else {
                    failures.push(format!("fsrs history card '{front}' not found"));
                    continue;
                };
                let hist = reopened.fsrs_review_history(&card.card_id)?;
                if hist.len() != exp_len {
                    failures.push(format!(
                        "fsrs review_history '{front}': got {}, expected {exp_len}",
                        hist.len()
                    ));
                }
            }
        }

        // Optional disk edits + resync (line shift preservation, additions, pruning)
        if let Some(edits) = wf.get("disk_edits").and_then(|v| v.as_object()) {
            for (rel, val) in edits {
                let target = dir.join(rel);
                if val.is_null() {
                    let _ = fs::remove_file(&target);
                } else if let Some(body) = val.as_str() {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&target, body)?;
                }
            }
            reopened.refresh()?;
            let resync = reopened.sync_fsrs_flashcards(initial_date)?;
            if let Some(ea) = wf.get("expected_resync_added").and_then(|v| v.as_u64()) {
                *checks_run += 1;
                if resync.added != ea as usize {
                    failures.push(format!(
                        "fsrs resync added: got {}, expected {ea}",
                        resync.added
                    ));
                }
            }
            if let Some(eu) = wf.get("expected_resync_updated").and_then(|v| v.as_u64()) {
                *checks_run += 1;
                if resync.updated != eu as usize {
                    failures.push(format!(
                        "fsrs resync updated: got {}, expected {eu}",
                        resync.updated
                    ));
                }
            }
            if let Some(ep) = wf.get("expected_resync_pruned").and_then(|v| v.as_u64()) {
                *checks_run += 1;
                if resync.pruned != ep as usize {
                    failures.push(format!(
                        "fsrs resync pruned: got {}, expected {ep}",
                        resync.pruned
                    ));
                }
            }
            if let Some(lchecks) = wf.get("verify_card_lines").and_then(|v| v.as_array()) {
                let all = reopened.list_fsrs_flashcards(None, None)?;
                for lc in lchecks {
                    *checks_run += 1;
                    let front = lc.get("front").and_then(|v| v.as_str()).unwrap_or("");
                    let dir_opt = lc
                        .get("direction")
                        .and_then(|v| v.as_str())
                        .map(FlashcardDirection::parse_str);
                    let Some(card) = all
                        .iter()
                        .find(|c| c.front == front && dir_opt.is_none_or(|d| c.direction == d))
                    else {
                        failures.push(format!("fsrs verify_card_lines '{front}' not found"));
                        continue;
                    };
                    if let Some(eln) = lc.get("expected_line").and_then(|v| v.as_u64()) {
                        if card.line != eln as usize {
                            failures.push(format!(
                                "fsrs resync line '{front}': got {}, expected {eln}",
                                card.line
                            ));
                        }
                    }
                    if let Some(mr) = lc.get("expected_min_reps").and_then(|v| v.as_u64()) {
                        if card.state.reps < mr as u32 {
                            failures.push(format!(
                                "fsrs resync reps '{front}' not preserved: got {}, expected >= {mr}",
                                card.state.reps
                            ));
                        }
                    }
                }
            }
        }

        // Optional stats & 30-day review-load forecast check
        if let Some(sc) = wf.get("stats_check") {
            *checks_run += 1;
            let as_of = sc
                .get("as_of_date")
                .and_then(|v| v.as_str())
                .unwrap_or(initial_date);
            let deck = sc.get("deck").and_then(|v| v.as_str());
            let ret = sc
                .get("retention")
                .and_then(|v| v.as_f64())
                .unwrap_or(FSRS_DEFAULT_RETENTION);
            let horizon = sc
                .get("horizon_days")
                .and_then(|v| v.as_u64())
                .unwrap_or(30) as u32;
            let stats = reopened.fsrs_flashcard_stats(as_of, deck, ret, horizon)?;

            if let Some(et) = sc.get("expected_total").and_then(|v| v.as_u64()) {
                if stats.total_cards != et as usize {
                    failures.push(format!(
                        "fsrs stats total: got {}, expected {et}",
                        stats.total_cards
                    ));
                }
            }
            if let Some(ed) = sc.get("expected_due").and_then(|v| v.as_u64()) {
                if stats.due_cards != ed as usize {
                    failures.push(format!(
                        "fsrs stats due: got {}, expected {ed}",
                        stats.due_cards
                    ));
                }
            }
            if let Some(eo) = sc.get("expected_overdue").and_then(|v| v.as_u64()) {
                if stats.overdue_cards != eo as usize {
                    failures.push(format!(
                        "fsrs stats overdue: got {}, expected {eo}",
                        stats.overdue_cards
                    ));
                }
            }
            if let Some(en) = sc.get("expected_new").and_then(|v| v.as_u64()) {
                if stats.new_cards != en as usize {
                    failures.push(format!(
                        "fsrs stats new: got {}, expected {en}",
                        stats.new_cards
                    ));
                }
            }
            if let Some(er) = sc.get("expected_review").and_then(|v| v.as_u64()) {
                if stats.review_cards != er as usize {
                    failures.push(format!(
                        "fsrs stats review: got {}, expected {er}",
                        stats.review_cards
                    ));
                }
            }
            if let Some(erl) = sc.get("expected_relearning").and_then(|v| v.as_u64()) {
                if stats.relearning_cards != erl as usize {
                    failures.push(format!(
                        "fsrs stats relearning: got {}, expected {erl}",
                        stats.relearning_cards
                    ));
                }
            }
            if let Some(efl) = sc.get("expected_forecast_len").and_then(|v| v.as_u64()) {
                if stats.forecast_30d.len() != efl as usize {
                    failures.push(format!(
                        "fsrs stats forecast_30d len: got {}, expected {efl}",
                        stats.forecast_30d.len()
                    ));
                }
            }
            // Verify monotonic cumulative_due & valid projected retrievability across forecast
            let mut prev_cum = 0usize;
            for day in &stats.forecast_30d {
                if day.cumulative_due < prev_cum {
                    failures.push(format!(
                        "fsrs forecast cumulative_due decreased at offset {}",
                        day.day_offset
                    ));
                }
                if !(day.projected_avg_retrievability > 0.0
                    && day.projected_avg_retrievability <= 1.0)
                {
                    failures.push(format!(
                        "fsrs forecast retrievability out of range at offset {}: {}",
                        day.day_offset, day.projected_avg_retrievability
                    ));
                }
                prev_cum = day.cumulative_due;
            }
            if let Some(dd_arr) = sc.get("expected_day_dues").and_then(|v| v.as_array()) {
                for dd in dd_arr {
                    let off = dd.get("day_offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let exp_cnt =
                        dd.get("due_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let got = stats.forecast_30d.get(off).map(|d| d.due_count);
                    if got != Some(exp_cnt) {
                        failures.push(format!(
                            "fsrs forecast day[{off}] due_count: got {got:?}, expected {exp_cnt}"
                        ));
                    }
                }
            }
            if let Some(efc) = sc.get("expected_final_cumulative").and_then(|v| v.as_u64()) {
                let got = stats.forecast_30d.last().map(|d| d.cumulative_due);
                if got != Some(efc as usize) {
                    failures.push(format!(
                        "fsrs forecast final cumulative_due: got {got:?}, expected {efc}"
                    ));
                }
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    Ok(())
}

fn check_diagram_cases(
    idx: &VaultIndex,
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(dc) = fixture.get("diagram_checks") else {
        return Ok(());
    };

    // 1. Excalidraw direct parsing & SVG checks
    if let Some(exc_arr) = dc
        .get("excalidraw_checks")
        .and_then(serde_json::Value::as_array)
    {
        for ec in exc_arr {
            *checks_run += 1;
            let (source_path, content) = if let Some(cpath) =
                ec.get("compress_from_path").and_then(|v| v.as_str())
            {
                let raw_json = files.get(cpath).cloned().unwrap_or_default();
                let compressed = compress_excalidraw_lz_base64(&raw_json);
                let wrapped = format!(
                    "---\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n---\n## Drawing\n```compressed-json\n{compressed}\n```\n"
                );
                (cpath.to_string(), wrapped)
            } else {
                let p = ec.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let body = ec
                    .get("raw_markdown")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .or_else(|| files.get(p).cloned())
                    .unwrap_or_default();
                (p.to_string(), body)
            };

            let parsed = parse_excalidraw_from_markdown(&source_path, &content);
            if let Some(exp_err) = ec.get("expect_error_contains").and_then(|v| v.as_str()) {
                match parsed {
                    Ok(_) => failures.push(format!(
                        "excalidraw[{source_path}] expected error '{exp_err}', got Ok"
                    )),
                    Err(err) => {
                        if !err
                            .to_string()
                            .to_ascii_lowercase()
                            .contains(&exp_err.to_ascii_lowercase())
                        {
                            failures.push(format!(
                                "excalidraw[{source_path}] error '{err}' did not contain '{exp_err}'"
                            ));
                        }
                    }
                }
                continue;
            }

            let doc = match parsed {
                Ok(d) => d,
                Err(err) => {
                    failures.push(format!("excalidraw[{source_path}] parse failed: {err}"));
                    continue;
                }
            };
            if let Some(ecnt) = ec.get("expected_element_count").and_then(|v| v.as_u64()) {
                if doc.elements.len() != ecnt as usize {
                    failures.push(format!(
                        "excalidraw[{source_path}] element count: got {}, expected {ecnt}",
                        doc.elements.len()
                    ));
                }
            }
            let svg = render_excalidraw_to_svg(&doc);
            if !svg.starts_with("<svg ") || !svg.ends_with("</svg>") {
                failures.push(format!(
                    "excalidraw[{source_path}] SVG missing root <svg>...</svg>"
                ));
            }
            if let Some(arr) = ec.get("expected_svg_contains").and_then(|v| v.as_array()) {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if !svg.contains(s) {
                            failures.push(format!("excalidraw[{source_path}] SVG missing '{s}'"));
                        }
                    }
                }
            }
            if let Some(arr) = ec
                .get("expected_svg_not_contains")
                .and_then(|v| v.as_array())
            {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if svg.contains(s) {
                            failures.push(format!(
                                "excalidraw[{source_path}] SVG unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
            let plain = extract_excalidraw_plain_text(&doc);
            if let Some(arr) = ec
                .get("expected_plain_text_contains")
                .and_then(|v| v.as_array())
            {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if !plain.contains(s) {
                            failures.push(format!(
                                "excalidraw[{source_path}] plain text '{plain}' missing '{s}'"
                            ));
                        }
                    }
                }
            }
            if let Some(arr) = ec
                .get("expected_plain_text_not_contains")
                .and_then(|v| v.as_array())
            {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if plain.contains(s) {
                            failures.push(format!(
                                "excalidraw[{source_path}] plain text unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 2. Mermaid direct parsing & SVG checks
    if let Some(mmd_arr) = dc
        .get("mermaid_checks")
        .and_then(serde_json::Value::as_array)
    {
        for mc in mmd_arr {
            *checks_run += 1;
            let src = if let Some(s) = mc.get("source").and_then(|v| v.as_str()) {
                s.to_string()
            } else if let Some(np) = mc.get("note_path").and_then(|v| v.as_str()) {
                idx.notes
                    .get(np)
                    .and_then(|n| n.mermaid_blocks.first())
                    .map(|b| b.code.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };

            let parsed = parse_mermaid(&src);
            if let Some(exp_err) = mc.get("expect_error_contains").and_then(|v| v.as_str()) {
                match parsed {
                    Ok(_) => failures.push(format!("mermaid expected error '{exp_err}', got Ok")),
                    Err(err) => {
                        if !err
                            .to_string()
                            .to_ascii_lowercase()
                            .contains(&exp_err.to_ascii_lowercase())
                        {
                            failures
                                .push(format!("mermaid error '{err}' did not contain '{exp_err}'"));
                        }
                    }
                }
                continue;
            }

            let diagram = match parsed {
                Ok(d) => d,
                Err(err) => {
                    failures.push(format!("mermaid parse failed: {err}"));
                    continue;
                }
            };
            match (&diagram, mc.get("expected_kind").and_then(|v| v.as_str())) {
                (MermaidDiagram::Flowchart(fc), Some("flowchart"))
                | (MermaidDiagram::Flowchart(fc), None) => {
                    if let Some(ed) = mc.get("expected_direction").and_then(|v| v.as_str()) {
                        if fc.direction.as_str() != ed {
                            failures.push(format!(
                                "mermaid direction: got '{}', expected '{ed}'",
                                fc.direction.as_str()
                            ));
                        }
                    }
                    if let Some(en) = mc.get("expected_node_count").and_then(|v| v.as_u64()) {
                        if fc.nodes.len() != en as usize {
                            failures.push(format!(
                                "mermaid node count: got {}, expected {en}",
                                fc.nodes.len()
                            ));
                        }
                    }
                    if let Some(ee) = mc.get("expected_edge_count").and_then(|v| v.as_u64()) {
                        if fc.edges.len() != ee as usize {
                            failures.push(format!(
                                "mermaid edge count: got {}, expected {ee}",
                                fc.edges.len()
                            ));
                        }
                    }
                    if let Some(es) = mc.get("expected_subgraph_count").and_then(|v| v.as_u64()) {
                        if fc.subgraphs.len() != es as usize {
                            failures.push(format!(
                                "mermaid subgraph count: got {}, expected {es}",
                                fc.subgraphs.len()
                            ));
                        }
                    }
                }
                (MermaidDiagram::Sequence(seq), Some("sequence"))
                | (MermaidDiagram::Sequence(seq), None) => {
                    if let Some(ep) = mc
                        .get("expected_participant_count")
                        .and_then(|v| v.as_u64())
                    {
                        if seq.participants.len() != ep as usize {
                            failures.push(format!(
                                "mermaid sequence participant count: got {}, expected {ep}",
                                seq.participants.len()
                            ));
                        }
                    }
                    if let Some(ei) = mc.get("expected_item_count").and_then(|v| v.as_u64()) {
                        if seq.items.len() != ei as usize {
                            failures.push(format!(
                                "mermaid sequence item count: got {}, expected {ei}",
                                seq.items.len()
                            ));
                        }
                    }
                }
                (_, Some(exp_k)) => {
                    failures.push(format!("mermaid diagram kind mismatch: expected '{exp_k}'"));
                }
            }

            let svg = render_mermaid_diagram_to_svg(&diagram);
            if !svg.starts_with("<svg ") || !svg.ends_with("</svg>") {
                failures.push("mermaid SVG missing root <svg>...</svg>".to_string());
            }
            if let Some(arr) = mc.get("expected_svg_contains").and_then(|v| v.as_array()) {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if !svg.contains(s) {
                            failures.push(format!("mermaid SVG missing '{s}'"));
                        }
                    }
                }
            }
            if let Some(arr) = mc
                .get("expected_svg_not_contains")
                .and_then(|v| v.as_array())
            {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if svg.contains(s) {
                            failures.push(format!("mermaid SVG unexpectedly contained '{s}'"));
                        }
                    }
                }
            }
        }
    }

    // 3. Multi-diagram determinism & unique marker IDs check
    if let Some(srcs) = dc
        .get("multi_diagram_determinism")
        .and_then(serde_json::Value::as_array)
    {
        *checks_run += 1;
        let mut marker_ids: BTreeSet<String> = BTreeSet::new();
        for sv in srcs {
            let Some(src) = sv.as_str() else { continue };
            let svg1 = render_mermaid_to_svg(src)?;
            let svg2 = render_mermaid_to_svg(src)?;
            if svg1 != svg2 {
                failures.push("mermaid render not byte-for-byte deterministic".to_string());
            }
            // Extract first marker id="..."
            if let Some(pos) = svg1.find("<marker id=\"") {
                let rest = svg1.get(pos + 12..).unwrap_or("");
                if let Some(end) = rest.find('"') {
                    let mid = rest.get(..end).unwrap_or("").to_string();
                    if !marker_ids.insert(mid.clone()) {
                        failures.push(format!(
                            "mermaid duplicate marker id collision across diagrams: '{mid}'"
                        ));
                    }
                }
            }
        }
    }

    // 4. render_note_to_html with explicit render_diagrams_svg toggle
    if let Some(rchecks) = dc
        .get("render_note_svg_checks")
        .and_then(serde_json::Value::as_array)
    {
        for rc in rchecks {
            *checks_run += 1;
            let path = rc.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let enable_svg = rc
                .get("render_diagrams_svg")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let Some(note) = idx.notes.get(path) else {
                failures.push(format!("render_note_svg_check missing note '{path}'"));
                continue;
            };
            let opts = RenderOptions {
                render_diagrams_svg: enable_svg,
                ..RenderOptions::default()
            };
            let html = render_note_to_html(note, Some(idx), &opts);
            if let Some(arr) = rc.get("expected_html_contains").and_then(|v| v.as_array()) {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if !html.contains(s) {
                            failures.push(format!("render_note_svg[{path}] missing '{s}'"));
                        }
                    }
                }
            }
            if let Some(arr) = rc
                .get("expected_html_not_contains")
                .and_then(|v| v.as_array())
            {
                for pat in arr {
                    if let Some(s) = pat.as_str() {
                        if html.contains(s) {
                            failures.push(format!(
                                "render_note_svg[{path}] unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 5. export-book diagram integration check
    if let Some(bc) = dc.get("book_diagram_check") {
        *checks_run += 1;
        let root = bc
            .get("root_note")
            .and_then(|v| v.as_str())
            .unwrap_or("Index.md");
        let cfg = BookExportConfig::default();
        let (html, rep) = export_book_in_memory(files, root, &cfg)?;
        if let Some(ec) = bc.get("expected_chapter_count").and_then(|v| v.as_u64()) {
            if rep.chapter_count != ec as usize {
                failures.push(format!(
                    "book_diagram chapter_count: got {}, expected {ec}",
                    rep.chapter_count
                ));
            }
        }
        if let Some(ed) = bc
            .get("expected_min_rendered_diagrams")
            .and_then(|v| v.as_u64())
        {
            if rep.rendered_diagrams < ed as usize {
                failures.push(format!(
                    "book_diagram rendered_diagrams: got {}, expected >= {ed}",
                    rep.rendered_diagrams
                ));
            }
        }
        if let Some(ecv) = bc
            .get("expected_embedded_canvases")
            .and_then(|v| v.as_u64())
        {
            if rep.embedded_canvases != ecv as usize {
                failures.push(format!(
                    "book_diagram embedded_canvases: got {}, expected {ecv}",
                    rep.embedded_canvases
                ));
            }
        }
        if let Some(arr) = bc.get("expected_html_contains").and_then(|v| v.as_array()) {
            for pat in arr {
                if let Some(s) = pat.as_str() {
                    if !html.contains(s) {
                        failures.push(format!("book_diagram HTML missing '{s}'"));
                    }
                }
            }
        }
        if let Some(arr) = bc
            .get("expected_html_not_contains")
            .and_then(|v| v.as_array())
        {
            for pat in arr {
                if let Some(s) = pat.as_str() {
                    if html.contains(s) {
                        failures.push(format!("book_diagram HTML unexpectedly contained '{s}'"));
                    }
                }
            }
        }
        if bc
            .get("test_on_disk")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let dir = make_temp_dir("book_diagrams")?;
            for (rel, body) in files {
                let p = dir.join(rel);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(p, body)?;
            }
            let out_html = dir.join("book.html");
            let (disk_html, disk_rep) = export_book_to_file(&dir, root, Some(&out_html), &cfg)?;
            if disk_rep.rendered_diagrams != rep.rendered_diagrams || disk_html != html {
                failures.push("book_diagram disk export diverged from in-memory export".into());
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    // 6. publish diagram integration & privacy check
    if let Some(pc) = dc.get("publish_diagram_check") {
        *checks_run += 1;
        let cfg = PublishConfig {
            site_title: pc
                .get("site_title")
                .and_then(|v| v.as_str())
                .unwrap_or("Diagram Garden")
                .to_string(),
            base_url: pc
                .get("base_url")
                .and_then(|v| v.as_str())
                .unwrap_or("https://diagrams.example.com")
                .to_string(),
            only_publish_true: pc
                .get("only_publish_true")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            include_tags: pc
                .get("include_tags")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            ..PublishConfig::default()
        };
        let (site, rep) = publish_vault_in_memory(files, &cfg);
        if let Some(ep) = pc.get("expected_published_notes").and_then(|v| v.as_u64()) {
            if rep.published_notes != ep as usize {
                failures.push(format!(
                    "publish_diagram published_notes: got {}, expected {ep}",
                    rep.published_notes
                ));
            }
        }
        if let Some(ed) = pc
            .get("expected_min_rendered_diagrams")
            .and_then(|v| v.as_u64())
        {
            if rep.rendered_diagrams < ed as usize {
                failures.push(format!(
                    "publish_diagram rendered_diagrams: got {}, expected >= {ed}",
                    rep.rendered_diagrams
                ));
            }
        }
        if let Some(pchecks) = pc.get("page_checks").and_then(|v| v.as_array()) {
            for pchk in pchecks {
                let rel = pchk.get("rel_path").and_then(|v| v.as_str()).unwrap_or("");
                let Some(body) = site.get(rel) else {
                    failures.push(format!("publish_diagram missing file '{rel}'"));
                    continue;
                };
                if let Some(arr) = pchk.get("contains").and_then(|v| v.as_array()) {
                    for s in arr.iter().filter_map(|v| v.as_str()) {
                        if !body.contains(s) {
                            failures.push(format!("publish_diagram[{rel}] missing '{s}'"));
                        }
                    }
                }
                if let Some(arr) = pchk.get("not_contains").and_then(|v| v.as_array()) {
                    for s in arr.iter().filter_map(|v| v.as_str()) {
                        if body.contains(s) {
                            failures.push(format!(
                                "publish_diagram[{rel}] unexpectedly contained '{s}'"
                            ));
                        }
                    }
                }
            }
        }
        if let Some(absent) = pc.get("absent_files").and_then(|v| v.as_array()) {
            for rel in absent.iter().filter_map(|v| v.as_str()) {
                if site.contains_key(rel) {
                    failures.push(format!("publish_diagram leaked private file '{rel}'"));
                }
            }
        }
        if let Some(forb) = pc
            .get("global_forbidden_strings")
            .and_then(|v| v.as_array())
        {
            for needle in forb.iter().filter_map(|v| v.as_str()) {
                for (rel, content) in &site {
                    if content.contains(needle) {
                        failures.push(format!(
                            "publish_diagram global leak of '{needle}' inside '{rel}'"
                        ));
                    }
                }
            }
        }
        if let Some(schk) = pc.get("search_index_checks") {
            let sjson = site
                .get("search-index.json")
                .map(String::as_str)
                .unwrap_or("");
            if let Some(arr) = schk.get("contains").and_then(|v| v.as_array()) {
                for s in arr.iter().filter_map(|v| v.as_str()) {
                    if !sjson.contains(s) {
                        failures.push(format!("publish_diagram search-index.json missing '{s}'"));
                    }
                }
            }
            if let Some(arr) = schk.get("not_contains").and_then(|v| v.as_array()) {
                for s in arr.iter().filter_map(|v| v.as_str()) {
                    if sjson.contains(s) {
                        failures.push(format!(
                            "publish_diagram search-index.json unexpectedly contained '{s}'"
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

fn check_pass13_e2e_cases(
    files: &BTreeMap<String, String>,
    fixture: &serde_json::Value,
    checks_run: &mut usize,
    failures: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(e2e) = fixture.get("pass13_e2e_checks") else {
        return Ok(());
    };
    let mode = e2e.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    *checks_run += 1;

    if mode == "scale_1000_fsrs_and_50_diagrams" {
        let dir = make_temp_dir("pass13_scale")?;
        // 100 notes x 10 FSRS cards = 1,000 flashcards
        for n in 0..100usize {
            let mut body = format!("---\ntags: [flashcards/scale{}]\n---\n# Deck {n}\n", n % 5);
            for k in 0..10usize {
                body.push_str(&format!("Question {n}-{k} :: Answer {n}-{k}\n"));
            }
            fs::write(dir.join(format!("Deck_{n:03}.md")), body)?;
        }
        let mut store = VaultStore::open(&dir)?;
        store.refresh()?;
        let sync = store.sync_fsrs_flashcards("2026-12-10")?;
        if sync.total_cards != 1_000 || sync.added != 1_000 {
            failures.push(format!(
                "pass13_scale expected 1000 FSRS cards, got {sync:?}"
            ));
        }
        let due = store.due_fsrs_flashcards("2026-12-10", None, 20)?;
        let params = FsrsParameters::default();
        for (i, c) in due.iter().enumerate() {
            let rating = match i % 4 {
                0 => FsrsRating::Again,
                1 => FsrsRating::Hard,
                2 => FsrsRating::Good,
                _ => FsrsRating::Easy,
            };
            let _ = store.rate_fsrs_flashcard(&c.card_id, rating, "2026-12-10", &params)?;
        }
        let stats = store.fsrs_flashcard_stats("2026-12-10", None, FSRS_DEFAULT_RETENTION, 30)?;
        if stats.total_cards != 1_000 || stats.forecast_30d.len() != 30 {
            failures.push(format!("pass13_scale unexpected stats: {stats:?}"));
        }

        // Render 25 Excalidraw + 25 Mermaid diagrams
        let mut svg_ok = 0usize;
        for d in 0..25usize {
            let exc_md = format!(
                "---\nexcalidraw-plugin: parsed\n---\n## Drawing\n```json\n{{\"type\":\"excalidraw\",\"version\":2,\"elements\":[{{\"id\":\"r{d}\",\"type\":\"rectangle\",\"x\":0,\"y\":0,\"width\":140,\"height\":60}},{{\"id\":\"t{d}\",\"type\":\"text\",\"x\":10,\"y\":20,\"width\":120,\"height\":24,\"text\":\"Node {d}\"}}]}}\n```\n"
            );
            let doc = parse_excalidraw_from_markdown(&format!("D{d}.excalidraw.md"), &exc_md)?;
            let svg = render_excalidraw_to_svg(&doc);
            if svg.contains("obsidian-excalidraw-svg") {
                svg_ok += 1;
            }
            let mmd = if d % 2 == 0 {
                format!("graph LR\n  A{d}[Start {d}] --> B{d}{{Check}} -->|ok| C{d}((End))\n")
            } else {
                format!(
                    "sequenceDiagram\n  Client->>Server: Request {d}\n  Server-->>Client: OK {d}\n"
                )
            };
            let msvg = render_mermaid_to_svg(&mmd)?;
            if msvg.contains("obsidian-mermaid-svg") {
                svg_ok += 1;
            }
        }
        if svg_ok != 50 {
            failures.push(format!("pass13_scale expected 50 SVGs, rendered {svg_ok}"));
        }
        let _ = fs::remove_dir_all(&dir);
        return Ok(());
    }

    if mode == "full_workflow" {
        let dir = make_temp_dir("pass13_e2e")?;
        let vault_dir = dir.join("vault");
        let pub_dir = dir.join("site");
        let book_out = dir.join("handbook.html");
        fs::create_dir_all(&vault_dir)?;

        for (rel, body) in files {
            let p = vault_dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(p, body)?;
        }

        // 1. FSRS-4.5 SQLite WAL sync -> due -> rate -> reopen -> 30d forecast
        let params = FsrsParameters::default();
        let first_card_id: String;
        {
            let mut store = VaultStore::open(&vault_dir)?;
            store.refresh()?;
            let sync = store.sync_fsrs_flashcards("2026-12-10")?;
            if sync.total_cards < 4 {
                failures.push(format!("pass13_e2e expected >= 4 FSRS cards, got {sync:?}"));
            }
            let due = store.due_fsrs_flashcards("2026-12-10", None, 50)?;
            first_card_id = due.first().map(|c| c.card_id.clone()).unwrap_or_default();
            for (idx, c) in due.iter().enumerate() {
                let rating = match idx % 4 {
                    0 => FsrsRating::Good,
                    1 => FsrsRating::Easy,
                    2 => FsrsRating::Hard,
                    _ => FsrsRating::Again,
                };
                let _ = store.rate_fsrs_flashcard(&c.card_id, rating, "2026-12-10", &params)?;
            }
        }
        {
            let reopened = VaultStore::open(&vault_dir)?;
            let due_now = reopened.due_fsrs_flashcards("2026-12-10", None, 50)?;
            if !due_now.is_empty() {
                failures.push(format!(
                    "pass13_e2e expected 0 due cards after rating all on 2026-12-10, got {}",
                    due_now.len()
                ));
            }
            let hist = reopened.fsrs_review_history(&first_card_id)?;
            if hist.len() != 1 {
                failures.push(format!(
                    "pass13_e2e expected 1 review log entry after reopen, got {}",
                    hist.len()
                ));
            }
            let stats =
                reopened.fsrs_flashcard_stats("2026-12-10", None, FSRS_DEFAULT_RETENTION, 30)?;
            if stats.forecast_30d.len() != 30 || stats.total_reps < 4 {
                failures.push(format!("pass13_e2e unexpected FSRS stats: {stats:?}"));
            }
        }

        // 2. export-book with Excalidraw + Mermaid flowchart + Mermaid sequenceDiagram
        let (book_html, book_rep) = export_book_to_file(
            &vault_dir,
            "Index.md",
            Some(&book_out),
            &BookExportConfig {
                skip_drafts: true,
                ..BookExportConfig::default()
            },
        )?;
        if book_rep.rendered_diagrams < 3
            || !book_html.contains("obsidian-excalidraw-svg")
            || !book_html.contains("obsidian-mermaid-flowchart")
            || !book_html.contains("obsidian-mermaid-sequence")
            || book_html.contains("<script")
            || book_html.contains("PRIVATE_DRAFT_CANARY")
        {
            failures.push(format!(
                "pass13_e2e export-book diagram/security verification failed: rendered_diagrams={}",
                book_rep.rendered_diagrams
            ));
        }

        // 3. publish digital garden with Excalidraw + Mermaid SVGs & privacy isolation
        let pub_rep = publish_vault(
            &vault_dir,
            &pub_dir,
            &PublishConfig {
                site_title: "Pass 13 Digital Garden".to_string(),
                base_url: "https://garden.pass13.example".to_string(),
                ..PublishConfig::default()
            },
        )?;
        if pub_rep.rendered_diagrams < 3 {
            failures.push(format!(
                "pass13_e2e publish expected >= 3 rendered diagrams, got {}",
                pub_rep.rendered_diagrams
            ));
        }
        if pub_dir.join("Private.html").exists() {
            failures.push("pass13_e2e published draft Private.md".to_string());
        }
        let arch_html = fs::read_to_string(pub_dir.join("Architecture.html")).unwrap_or_default();
        if !arch_html.contains("obsidian-excalidraw-svg")
            || !arch_html.contains("obsidian-mermaid-flowchart")
            || !arch_html.contains("obsidian-mermaid-sequence")
        {
            failures.push(
                "pass13_e2e Architecture.html missing embedded Excalidraw/Mermaid SVGs".into(),
            );
        }
        for rel in &pub_rep.output_files {
            let content = fs::read_to_string(pub_dir.join(rel)).unwrap_or_default();
            if content.contains("PRIVATE_DRAFT_CANARY") {
                failures.push(format!("pass13_e2e private leak in {rel}"));
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Verify {
            strict,
            live_oracle,
        } => run_verify(strict, live_oracle),
        Command::Bench { notes } => run_bench(notes),
    }
}
