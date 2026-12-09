#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use obsidian_rs_core::{
    generate_synthetic_vault, generate_synthetic_vault_in_memory, index_directory, index_vault,
    DataviewResult, FoldState, VaultIndex,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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
        /// Number of notes for the full-scale disk benchmark
        #[arg(long, default_value_t = 10_000)]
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

fn run_bench(notes: usize) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    for _ in 0..10 {
        run_verify(true, false)?;
    }
    println!(
        "10 full parity corpus iterations (incl. 2,000-note scale gate) completed in {:.2} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "obsidian_rs_parity_bench_{}_{}",
        std::process::id(),
        nonce
    ));

    let gen = generate_synthetic_vault(&tmp_dir, notes)?;
    let idx_t0 = Instant::now();
    let idx_res = index_directory(&tmp_dir);
    let index_ms = idx_t0.elapsed().as_secs_f64() * 1000.0;
    let _ = fs::remove_dir_all(&tmp_dir);
    let idx = idx_res?;

    let throughput = if index_ms > 0.0 {
        (idx.note_count as f64) / (index_ms / 1000.0)
    } else {
        0.0
    };
    println!(
        "Disk scale benchmark: {} notes ({:.2} MB) indexed in {:.2} ms ({:.0} notes/sec, {} resolved links)",
        idx.note_count,
        gen.total_bytes as f64 / (1024.0 * 1024.0),
        index_ms,
        throughput,
        idx.resolved_links
    );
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
