#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    apply_refactor_prop_in_memory, apply_refactor_tag_in_memory, apply_rename_in_memory,
    create_encrypted_snapshot, create_encrypted_snapshot_bytes, create_note_from_template,
    create_or_open_daily_note, decrypt_snapshot_bytes, doctor_vault, encrypt_raw_archive_payload,
    expand_template_with_metadata, export_hugo_in_memory, export_json_graph,
    generate_synthetic_vault, generate_synthetic_vault_in_memory, import_roam_json_in_memory,
    index_directory, index_vault, merge_markdown_three_way, pack_unvalidated_archive_for_test,
    parse_base, parse_canvas, publish_vault, refactor_prop_in_vault, refactor_tag_in_vault,
    rename_note_in_vault, render_base_view_to_html, render_note_to_html, render_synthetic_note,
    restore_encrypted_snapshot, sanitize_html, start_server, start_vault_watch,
    validate_safe_vault_rel_path, verify_encrypted_snapshot, DailyNoteConfig, DataviewResult,
    FoldState, GraphAnalyticsConfig, HugoExportConfig, MergeOptions, NewNoteConfig, PublishConfig,
    RenderOptions, RoamImportOptions, ServerConfig, SnapshotCreateOptions, SnapshotRestoreOptions,
    TemplateContext, VaultIndex, VaultStore, WatchConfig, YamlValue,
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
        #[arg(long, default_value_t = 100_000)]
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
        let html = render_note_to_html(note, Some(idx), &RenderOptions::default());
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

        let report = publish_vault(&vault_dir, &out_dir, &cfg)?;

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
