#![forbid(unsafe_code)]

use obsidian_rs_core::{
    apply_fix_links_in_memory, compute_vault_stats, compute_vault_stats_from_directory,
    export_book_in_memory, export_book_to_file, fix_links_in_vault,
    git_merge_driver_config_snippet, index_vault, parse_canvas, plan_fix_links_in_memory,
    render_canvas_to_svg, run_git_merge_driver_files, run_git_merge_driver_in_memory,
    sanitize_html, BookExportConfig, GitMergeDriverOptions, GitMergeStrategy, VaultStore,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass9_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

#[test]
fn export_book_on_disk_transclusions_canvas_svg_toc_and_xss_defense() {
    let vault = temp_dir("book_disk");
    fs::create_dir_all(vault.join("Chapters")).expect("mkdir");
    fs::write(
        vault.join("MOC.md"),
        "---\ntitle: Distributed Vault Book\nauthor: Systems Authors\n---\n# Distributed Vault Book\n- [[Chapters/Intro]]\n- [[Chapters/Topology]]\n",
    )
    .expect("write moc");
    fs::write(
        vault.join("Chapters/Intro.md"),
        "# Introduction\n> [!note]+ Design Goal\n> Fast $O(N)$ indexing[^1].\n\nSee [[Chapters/Topology#Architecture|Architecture]] and ![[Chapters/Topology#^key-claim]].\n%%HIDDEN_EDITOR_NOTE%%\n\n[^1]: Proven in benchmarks.\n",
    )
    .expect("write intro");
    fs::write(
        vault.join("Chapters/Topology.md"),
        "# Topology\n## Architecture\nDeterministic local-first graph ^key-claim\n\n![[Diagram.canvas]]\n\nBack to [[MOC]].\n",
    )
    .expect("write topology");
    fs::write(
        vault.join("Diagram.canvas"),
        r##"{"nodes":[{"id":"g1","type":"group","x":-20,"y":-20,"width":480,"height":180,"label":"Runtime","color":"5"},{"id":"n1","type":"text","x":0,"y":20,"width":180,"height":90,"text":"Vault Parser","color":"4"},{"id":"n2","type":"file","x":240,"y":20,"width":190,"height":90,"file":"Chapters/Topology.md","color":"#2563eb"}],"edges":[{"id":"e1","fromNode":"n1","toNode":"n2","label":"feeds"}]}"##,
    )
    .expect("write canvas");

    let out_html = vault.join("book.html");
    let (html, rep) = export_book_to_file(
        &vault,
        "MOC.md",
        Some(&out_html),
        &BookExportConfig::default(),
    )
    .expect("export book");

    let on_disk = fs::read_to_string(&out_html).expect("read book.html");
    assert_eq!(html, on_disk);
    assert_eq!(rep.chapter_count, 3);
    assert_eq!(rep.embedded_canvases, 1);
    assert_eq!(rep.cycles_detected.len(), 1);
    assert!(html.contains("@media print"));
    assert!(html.contains("<svg class=\"obsidian-canvas-svg\""));
    assert!(html.contains("Vault Parser"));
    assert!(html.contains("Deterministic local-first graph"));
    assert!(html.contains("href=\"#ch2-architecture\""));
    assert!(!html.contains("HIDDEN_EDITOR_NOTE"));
    assert!(!html.contains("<script"));

    let _ = fs::remove_dir_all(&vault);
}

#[test]
fn vault_stats_disk_with_persisted_sm2_flashcards_and_graph_metrics() {
    let vault = temp_dir("stats_disk");
    fs::write(
        vault.join("A.md"),
        "---\nstatus: active\ntags: [rust, graph]\n---\n# Alpha #flashcards/rust\nLinks [[B]] [[C]].\n- [x] Ship core\n- [ ] Ship docs\n\nBorrow checker :: Enforces aliasing XOR mutability\nLifetimes :: Track reference validity scopes\n",
    )
    .expect("write A");
    fs::write(
        vault.join("B.md"),
        "---\nstatus: active\n---\nLinks [[C]].\n",
    )
    .expect("write B");
    fs::write(vault.join("C.md"), "Links [[A]].\n").expect("write C");
    fs::write(vault.join("Orphan.md"), "Standalone note.\n").expect("write Orphan");

    let mut store = VaultStore::open(&vault).expect("open store");
    store.refresh().expect("refresh");
    store.sync_flashcards("2026-12-10").expect("sync cards");
    let cards = store.list_flashcards(None).expect("list cards");
    assert_eq!(cards.len(), 2);
    store
        .review_flashcard(&cards[0].card_id, 5, "2026-12-01")
        .expect("rev 1");
    store
        .review_flashcard(&cards[0].card_id, 5, "2026-12-02")
        .expect("rev 2");
    store
        .review_flashcard(&cards[1].card_id, 2, "2026-12-10")
        .expect("lapse");
    drop(store);

    let rep = compute_vault_stats_from_directory(&vault, Some("2026-12-10")).expect("stats");
    assert_eq!(rep.note_count, 4);
    assert_eq!(rep.links.orphan_count, 1);
    assert!((rep.links.orphan_pct - 25.0).abs() < 1e-4);
    assert_eq!(rep.graph.connected_components, 2);
    assert_eq!(rep.graph.largest_component_size, 3);
    assert_eq!(rep.graph.diameter, 1);
    assert!((rep.tasks.completion_rate_pct - 50.0).abs() < 1e-4);
    assert_eq!(rep.flashcards.total_cards, 2);
    assert_eq!(rep.flashcards.reviewed_cards, 2);
    assert_eq!(rep.flashcards.total_lapses, 1);
    assert!((rep.frontmatter.coverage_pct - 50.0).abs() < 1e-4);
    assert!(rep.render_markdown().contains("# Vault Health Metrics"));

    let _ = fs::remove_dir_all(&vault);
}

#[test]
fn fix_links_dry_run_and_atomic_apply_on_disk_is_idempotent() {
    let vault = temp_dir("fix_links_disk");
    fs::create_dir_all(vault.join("Projects/Alpha")).expect("mkdir alpha");
    fs::create_dir_all(vault.join("Projects/Beta")).expect("mkdir beta");
    fs::write(vault.join("Projects/Alpha/Overview.md"), "# Alpha\n").expect("write");
    fs::write(vault.join("Projects/Beta/Overview.md"), "# Beta\n").expect("write");
    fs::write(
        vault.join("Projects/Alpha/Plan.md"),
        "Read [[Overview]] and `[[Overview]]`.\n",
    )
    .expect("write");
    fs::write(
        vault.join("Projects/Beta/Plan.md"),
        "Read [[Overview|Beta Overview]].\n",
    )
    .expect("write");

    let dry = fix_links_in_vault(&vault, true).expect("dry run");
    assert_eq!(dry.total_ambiguous_links, 2);
    assert!(dry
        .unified_diff
        .contains("+Read [[Projects/Alpha/Overview|Overview]]"));
    // Dry-run must leave disk unchanged
    let alpha_before = fs::read_to_string(vault.join("Projects/Alpha/Plan.md")).expect("read");
    assert!(alpha_before.contains("Read [[Overview]]"));

    let applied = fix_links_in_vault(&vault, false).expect("apply");
    assert_eq!(applied.total_ambiguous_links, 2);
    let alpha_after = fs::read_to_string(vault.join("Projects/Alpha/Plan.md")).expect("read");
    assert!(alpha_after.contains("[[Projects/Alpha/Overview|Overview]]"));
    assert!(alpha_after.contains("`[[Overview]]`"));
    let beta_after = fs::read_to_string(vault.join("Projects/Beta/Plan.md")).expect("read");
    assert!(beta_after.contains("[[Projects/Beta/Overview|Beta Overview]]"));

    let second = fix_links_in_vault(&vault, true).expect("second dry run");
    assert_eq!(second.total_ambiguous_links, 0);

    let _ = fs::remove_dir_all(&vault);
}

#[test]
fn git_merge_driver_disk_in_place_contract_and_strategies() {
    let dir = temp_dir("git_merge_driver");
    let base_p = dir.join("base.md");
    let ours_p = dir.join("ours.md");
    let theirs_p = dir.join("theirs.md");

    let base = "---\ntags: [core]\nstatus: draft\n---\n# Section\nBase text.\n";
    let ours = "---\ntags: [core, rust]\nstatus: active\n---\n# Section\nOurs text.\n";
    let theirs = "---\ntags: [core, sync]\nstatus: archived\n---\n# Section\nTheirs text.\n";

    // 1. Semantic strategy -> conflict exit 1, writes markers to %A in place
    fs::write(&base_p, base).expect("w");
    fs::write(&ours_p, ours).expect("w");
    fs::write(&theirs_p, theirs).expect("w");
    let sem = run_git_merge_driver_files(
        &base_p,
        &ours_p,
        &theirs_p,
        None,
        &GitMergeDriverOptions {
            strategy: GitMergeStrategy::Semantic,
            marker_size: 9,
            ..GitMergeDriverOptions::default()
        },
    )
    .expect("sem");
    assert_eq!(sem.exit_code, 1);
    assert!(sem.has_conflicts);
    let written_ours = fs::read_to_string(&ours_p).expect("read ours");
    assert_eq!(written_ours, sem.merged);
    assert!(written_ours.contains("<<<<<<<<< ours"));

    // 2. CRDT strategy -> clean exit 0, zero conflict markers, overwrites %A in place
    fs::write(&ours_p, ours).expect("w");
    let crdt = run_git_merge_driver_files(
        &base_p,
        &ours_p,
        &theirs_p,
        None,
        &GitMergeDriverOptions {
            strategy: GitMergeStrategy::Crdt,
            ..GitMergeDriverOptions::default()
        },
    )
    .expect("crdt");
    assert_eq!(crdt.exit_code, 0);
    assert!(crdt.clean);
    let written_crdt = fs::read_to_string(&ours_p).expect("read crdt");
    assert!(!written_crdt.contains("<<<<<<<"));
    assert!(written_crdt.contains("rust"));
    assert!(written_crdt.contains("sync"));

    let snippet = git_merge_driver_config_snippet(GitMergeStrategy::Hybrid);
    assert!(snippet.contains("[merge \"obsidian-rs\"]"));
    assert!(snippet.contains("*.md merge=obsidian-rs"));

    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn prop_canvas_svg_and_sanitize_never_emit_script_or_foreign_object(
        label in "[^\\x00]{0,60}",
        url_suffix in "[^\\x00]{0,50}",
        scheme in prop::sample::select(vec!["https://example.com/", "javascript:", "vbscript:", "data:text/html,"]),
        color in "[^\\x00]{0,20}",
    ) {
        let url = format!("{scheme}{url_suffix}");
        let json = serde_json::json!({
            "nodes": [
                {"id": "g1", "type": "group", "x": -10, "y": -10, "width": 300, "height": 200, "label": label, "color": color},
                {"id": "t1", "type": "text", "x": 10, "y": 20, "width": 120, "height": 80, "text": format!("{label}<script>x</script>"), "color": color},
                {"id": "l1", "type": "link", "x": 160, "y": 20, "width": 120, "height": 80, "url": url}
            ],
            "edges": [
                {"id": "e1", "fromNode": "t1", "toNode": "l1", "label": label}
            ]
        });
        let doc = parse_canvas("Fuzz.canvas", &json.to_string()).expect("parse canvas");
        let svg = render_canvas_to_svg(&doc);
        let clean = sanitize_html(&svg);
        let lower = clean.to_ascii_lowercase();
        prop_assert!(lower.contains("<svg"));
        prop_assert!(!lower.contains("<script"));
        prop_assert!(!lower.contains("<foreignobject"));
        prop_assert!(!lower.contains("href=\"javascript:"));
    }

    #[test]
    fn prop_fix_links_stats_book_and_git_merge_pipeline_never_panic(
        body in "[^\\x00]{0,100}",
        tag in "[a-z]{1,10}",
    ) {
        let mut files = BTreeMap::new();
        files.insert("MOC.md".to_string(), format!("# Book\n[[A/Shared]]\n[[A/Doc]]\n#{tag}\n"));
        files.insert("A/Shared.md".to_string(), format!("# Shared A\n{body}\n"));
        files.insert("B/Shared.md".to_string(), "# Shared B\n".to_string());
        files.insert("A/Doc.md".to_string(), format!("See [[Shared]] and {body}\n"));

        let (fixed, _) = apply_fix_links_in_memory(&files);
        let plan2 = plan_fix_links_in_memory(&fixed, true);
        prop_assert_eq!(plan2.report.total_ambiguous_links, 0);

        let idx = index_vault(&fixed);
        let stats = compute_vault_stats(&idx, None, Some("2026-12-10"));
        prop_assert!(stats.word_counts.mean_words.is_finite());
        prop_assert!(stats.graph.clustering_coefficient.is_finite());

        let (html, rep) = export_book_in_memory(&fixed, "MOC.md", &BookExportConfig::default()).expect("book");
        prop_assert!(rep.chapter_count >= 1);
        prop_assert!(html.contains("@media print"));

        let gmd = run_git_merge_driver_in_memory(
            &format!("# Note\n{body}\n"),
            &format!("# Note\n{body}\nA\n"),
            &format!("# Note\n{body}\nB\n"),
            &GitMergeDriverOptions {
                strategy: GitMergeStrategy::Crdt,
                ..GitMergeDriverOptions::default()
            },
        ).expect("crdt");
        prop_assert_eq!(gmd.exit_code, 0);
    }
}
