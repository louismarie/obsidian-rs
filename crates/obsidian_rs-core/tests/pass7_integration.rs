use obsidian_rs_core::{
    auto_layout_canvas, canvas_group_contains_node, canvas_overlapping_pairs,
    detect_dangling_canvas_refs, dispatch_obsidian_uri, dispatch_obsidian_uri_multi_vault,
    find_related_notes, fuzzy_subsequence_score, hybrid_search, hybrid_search_with_store,
    index_directory, index_vault, inspect_canvas_graph_sync, parse_canvas,
    parse_flashcards_from_markdown, parse_obsidian_uri, quick_switch, CanvasDocument, CanvasEdge,
    CanvasLayoutAlgorithm, CanvasLayoutConfig, CanvasLayoutDirection, CanvasNode, CanvasNodeKind,
    FederatedSearchConfig, FederatedSearchMode, FederatedVaults, HybridSearchConfig,
    RelatedNotesConfig, Sm2State, UriDispatchOptions, UriDispatchResult, VaultError, VaultStore,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass7_{prefix}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn hybrid_fts5_rrf_search_and_quick_switcher_integration() {
    let dir = temp_dir("hybrid");
    fs::create_dir_all(dir.join("Search")).expect("mkdir");
    fs::write(
        dir.join("Search/HybridRRF.md"),
        "---\naliases: [RRF Engine]\ntags: [search, ir]\n---\n# Hybrid Search\nSQLite FTS5 BM25 plus TF-IDF cosine via Reciprocal Rank Fusion.\n",
    )
    .expect("write 1");
    fs::write(
        dir.join("Search/BM25.md"),
        "---\ntags: [search]\n---\n# BM25\nLexical scoring with BM25.\n",
    )
    .expect("write 2");
    fs::write(
        dir.join("Garden.md"),
        "# Garden\nPlant tomatoes in spring.\n",
    )
    .expect("write 3");

    let idx = index_directory(&dir).expect("index");
    let mut store = VaultStore::open(&dir).expect("store");
    store.refresh().expect("refresh");

    let hits = hybrid_search_with_store(
        &idx,
        &store,
        "RRF Engine BM25",
        &HybridSearchConfig::default(),
    )
    .expect("hybrid fts5");
    assert_eq!(
        hits.first().map(|h| h.path.as_str()),
        Some("Search/HybridRRF.md")
    );
    assert!(hits.iter().all(|h| h.path != "Garden.md"));

    let qs = quick_switch(&idx, "RRF Engine", 5);
    assert_eq!(
        qs.first().map(|h| h.path.as_str()),
        Some("Search/HybridRRF.md")
    );
    assert_eq!(qs.first().map(|h| h.matched_field.as_str()), Some("alias"));

    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn related_notes_integrates_two_hop_jaccard_tags_and_tfidf() {
    let mut files = BTreeMap::new();
    files.insert(
        "A.md".into(),
        "---\ntags: [rust/ir]\n---\nReciprocal Rank Fusion BM25 [[B]] [[Bridge]]\n".into(),
    );
    files.insert(
        "B.md".into(),
        "---\ntags: [rust/ir]\n---\nBM25 cosine similarity [[A]] [[Bridge]] [[TwoHop]]\n".into(),
    );
    files.insert(
        "Bridge.md".into(),
        "---\ntags: [rust]\n---\nBridge links [[TwoHop]].\n".into(),
    );
    files.insert(
        "TwoHop.md".into(),
        "---\ntags: [rust/ir]\n---\nReciprocal Rank Fusion cosine similarity.\n".into(),
    );
    files.insert(
        "Cooking.md".into(),
        "---\ntags: [food]\n---\nPasta sauce garlic basil olive oil.\n".into(),
    );

    let idx = index_vault(&files);
    let rep = find_related_notes(&idx, "A.md", &RelatedNotesConfig::default()).expect("related");
    assert_eq!(rep.related.first().map(|r| r.path.as_str()), Some("B.md"));
    assert!(rep
        .related
        .iter()
        .any(|r| r.path == "TwoHop.md" && r.two_hop_jaccard > 0.0));
    assert!(rep.related.iter().all(|r| r.path != "Cooking.md"));
}

#[test]
fn canvas_auto_layout_groups_and_dangling_ref_sync() {
    let mut files = BTreeMap::new();
    files.insert("Overview.md".into(), "Board: ![[Flow.canvas]]\n".into());
    files.insert("NodeA.md".into(), "# Node A\n".into());
    files.insert("NodeB.md".into(), "# Node B\n".into());
    files.insert(
        "Flow.canvas".into(),
        r#"{
            "nodes": [
                { "id": "grp", "type": "group", "x": -10, "y": -10, "width": 250, "height": 200, "label": "Pipeline" },
                { "id": "f1", "type": "file", "x": 0, "y": 0, "width": 220, "height": 100, "file": "NodeA.md" },
                { "id": "f2", "type": "file", "x": 10, "y": 10, "width": 220, "height": 100, "file": "NodeB.md" },
                { "id": "f3", "type": "file", "x": 300, "y": 0, "width": 220, "height": 100, "file": "Missing.md" }
            ],
            "edges": [
                { "id": "e1", "fromNode": "f1", "toNode": "f2", "label": "next" },
                { "id": "e2", "fromNode": "f2", "toNode": "f3" }
            ]
        }"#
        .into(),
    );

    let idx = index_vault(&files);
    let sync = inspect_canvas_graph_sync(&idx, "Flow.canvas").expect("sync");
    assert_eq!(sync.dangling_refs.len(), 1);
    assert_eq!(sync.dangling_refs[0].raw_target, "Missing.md");
    assert_eq!(sync.incoming_notes, vec!["Overview.md"]);
    assert_eq!(
        sync.implied_note_edges,
        vec![("NodeA.md".to_string(), "NodeB.md".to_string())]
    );
    assert_eq!(detect_dangling_canvas_refs(&idx).len(), 1);

    let doc = idx.canvases.get("Flow.canvas").expect("canvas doc");
    let laid = auto_layout_canvas(doc, &CanvasLayoutConfig::default()).expect("layout");
    assert_eq!(laid.overlap_pairs_after, 0);
    assert_eq!(laid.edges_preserved, 2);
    let grp = laid
        .canvas
        .nodes
        .iter()
        .find(|n| n.id == "grp")
        .expect("grp");
    let f1 = laid.canvas.nodes.iter().find(|n| n.id == "f1").expect("f1");
    let f2 = laid.canvas.nodes.iter().find(|n| n.id == "f2").expect("f2");
    assert!(canvas_group_contains_node(grp, f1));
    assert!(canvas_group_contains_node(grp, f2));
}

#[test]
fn obsidian_uri_router_dispatches_and_blocks_hostile_inputs() {
    let dir = temp_dir("uri");
    let vault_a = dir.join("vault_a");
    let vault_b = dir.join("vault_b");
    fs::create_dir_all(&vault_a).expect("mkdir a");
    fs::create_dir_all(&vault_b).expect("mkdir b");
    fs::write(
        vault_a.join("Welcome.md"),
        "# Welcome\n## Setup\nDone ^blk1\n",
    )
    .expect("write a");
    fs::write(vault_b.join("Secret.md"), "# Vault B\nPrivate.\n").expect("write b");

    let open = dispatch_obsidian_uri(
        &vault_a,
        "obsidian://open?file=Welcome.md%23Setup",
        &UriDispatchOptions::default(),
    )
    .expect("open");
    assert!(matches!(
        open,
        UriDispatchResult::Open {
            matched_line: Some(2),
            ..
        }
    ));

    let mut reg = BTreeMap::new();
    reg.insert("a".into(), vault_a.clone());
    reg.insert("b".into(), vault_b.clone());
    let multi = dispatch_obsidian_uri_multi_vault(
        &reg,
        Some("a"),
        "obsidian://open?vault=b&file=Secret.md",
        &UriDispatchOptions::default(),
    )
    .expect("multi");
    assert!(matches!(
        multi,
        UriDispatchResult::Open {
            vault: Some(ref v),
            ..
        } if v == "b"
    ));

    for bad in [
        "obsidian://open?file=../../etc/passwd",
        "obsidian://open?file=%2e%2e%2fvault_b/Secret.md",
        "obsidian://open?file=Welcome%00.md",
        "obsidian://new?file=X.md&content=<script>alert(1)</script>",
        "obsidian://open?vault=../vault_b&file=Secret.md",
    ] {
        let err = dispatch_obsidian_uri(&vault_a, bad, &UriDispatchOptions::default());
        assert!(
            matches!(
                err,
                Err(VaultError::UriSecurity(_)) | Err(VaultError::UriParse(_))
            ),
            "expected security error for {bad}, got {err:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flashcards_sqlite_wal_sm2_lifecycle_and_federation_isolation() {
    let dir = temp_dir("fc_fed");
    let v1 = dir.join("work");
    let v2 = dir.join("personal");
    fs::create_dir_all(&v1).expect("mkdir v1");
    fs::create_dir_all(&v2).expect("mkdir v2");

    fs::write(
        v1.join("Cards.md"),
        "---\ntags: [flashcards/rust]\n---\nBorrow checker ::: Enforces aliasing XOR mutability\n",
    )
    .expect("write v1");
    fs::write(
        v2.join("Journal.md"),
        "---\ntags: [personal]\n---\nThoughts on aliasing and memory safety.\n",
    )
    .expect("write v2");

    // 1. SM-2 SQLite WAL persistence
    let mut store = VaultStore::open(&v1).expect("open store");
    store.refresh().expect("refresh");
    let stats = store.sync_flashcards("2026-12-10").expect("sync fc");
    assert_eq!(stats.added, 2);

    let due = store
        .due_flashcards("2026-12-10", Some("rust"), 10)
        .expect("due");
    assert_eq!(due.len(), 2);
    let rev = store
        .review_flashcard(&due[0].card_id, 5, "2026-12-10")
        .expect("review");
    assert_eq!(rev.state.interval_days, 1);
    assert_eq!(rev.state.due_date, "2026-12-11");
    drop(store);

    // Reopen and confirm persisted
    let reopened = VaultStore::open(&v1).expect("reopen");
    let due_after = reopened
        .due_flashcards("2026-12-10", Some("rust"), 10)
        .expect("due after");
    assert_eq!(due_after.len(), 1);
    let dstats = reopened.flashcard_stats("2026-12-10").expect("stats");
    assert_eq!(dstats.total_cards, 2);
    assert_eq!(dstats.due_cards, 1);
    drop(reopened);

    // 2. Multi-vault federation with per-vault SQLite FTS5 isolation
    let fed = FederatedVaults::open_dirs(&[
        ("work".to_string(), v1.clone()),
        ("personal".to_string(), v2.clone()),
    ])
    .expect("fed open");
    let rep = fed
        .search_with_fts_stores("aliasing", &FederatedSearchConfig::default())
        .expect("fed search");
    assert_eq!(rep.vaults_searched, vec!["personal", "work"]);
    assert_eq!(rep.total_hits, 2);

    let mut filtered = FederatedSearchConfig {
        mode: FederatedSearchMode::Structured,
        ..FederatedSearchConfig::default()
    };
    filtered.vault_filter.insert("personal".into());
    let rep2 = fed.search("tag:#personal", &filtered).expect("fed filter");
    assert_eq!(rep2.total_hits, 1);
    assert_eq!(rep2.hits[0].vault, "personal");

    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn proptest_hybrid_rrf_and_quick_switch_deterministic_no_panic(
        query in "[a-zA-Z0-9 _/-]{0,40}",
        title in "[a-zA-Z0-9 _-]{1,30}",
        body in ".{0,120}",
    ) {
        let mut files = BTreeMap::new();
        files.insert(format!("{title}.md"), body);
        let idx = index_vault(&files);
        let h1 = hybrid_search(&idx, &query, &HybridSearchConfig::default());
        let h2 = hybrid_search(&idx, &query, &HybridSearchConfig::default());
        prop_assert_eq!(h1, h2);
        let q1 = quick_switch(&idx, &query, 10);
        let q2 = quick_switch(&idx, &query, 10);
        prop_assert_eq!(q1, q2);
        let _ = fuzzy_subsequence_score(&query, &title);
    }

    #[test]
    fn proptest_canvas_dag_and_grid_zero_overlaps_for_any_graph(
        n in 1usize..14,
        raw_edges in proptest::collection::vec((0usize..14, 0usize..14), 0..25),
        grid in any::<bool>(),
    ) {
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            nodes.push(CanvasNode {
                id: format!("node_{i:02}"),
                x: (i as f64) * 2.0,
                y: (i as f64) * 2.0,
                width: 100.0 + ((i * 53) % 200) as f64,
                height: 60.0 + ((i * 41) % 120) as f64,
                color: None,
                kind: CanvasNodeKind::Text { text: format!("T{i}") },
            });
        }
        let mut edges = Vec::new();
        let mut seen = BTreeSet::new();
        for (ei, (u, v)) in raw_edges.into_iter().enumerate() {
            let u = u % n;
            let v = v % n;
            if u != v && seen.insert((u, v)) {
                edges.push(CanvasEdge {
                    id: format!("e{ei}"),
                    from_node: format!("node_{u:02}"),
                    from_side: None,
                    from_end: None,
                    to_node: format!("node_{v:02}"),
                    to_side: None,
                    to_end: None,
                    color: None,
                    label: None,
                });
            }
        }
        let doc = CanvasDocument {
            path: "Fuzz.canvas".into(),
            nodes,
            edges,
            file_refs: Vec::new(),
        };
        let cfg = CanvasLayoutConfig {
            algorithm: if grid { CanvasLayoutAlgorithm::Grid } else { CanvasLayoutAlgorithm::Hierarchical },
            direction: CanvasLayoutDirection::TopDown,
            ..CanvasLayoutConfig::default()
        };
        let res = auto_layout_canvas(&doc, &cfg).expect("auto_layout");
        prop_assert_eq!(res.overlap_pairs_after, 0);
        prop_assert_eq!(canvas_overlapping_pairs(&res.canvas).len(), 0);
        prop_assert_eq!(res.canvas.edges.len(), doc.edges.len());
        let reparsed = parse_canvas("Fuzz.canvas", &res.json).expect("reparse");
        prop_assert_eq!(reparsed.nodes.len(), doc.nodes.len());
    }

    #[test]
    fn proptest_uri_router_and_flashcard_parser_never_panic(
        raw_uri in ".{0,90}",
        md in ".{0,200}",
        qualities in proptest::collection::vec(0u8..=5u8, 1..25),
    ) {
        let _ = parse_obsidian_uri(&raw_uri);
        let cards = parse_flashcards_from_markdown("Fuzz.md", &md, &["flashcards".into()]);
        for c in &cards {
            prop_assert!(!c.card_id.is_empty());
            prop_assert!(!c.front.is_empty());
            prop_assert!(!c.back.is_empty());
        }
        let mut st = Sm2State::new("2026-01-01").expect("sm2 init");
        for q in qualities {
            let today = st.due_date.clone();
            st = st.apply_review(q, &today).expect("sm2 review");
            prop_assert!(st.ease_factor >= 1.3);
            prop_assert!(st.interval_days >= 1);
            prop_assert!(st.due_date > today);
        }
    }
}
