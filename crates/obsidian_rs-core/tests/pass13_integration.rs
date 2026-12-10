use obsidian_rs_core::{
    add_days_iso_date, compress_excalidraw_lz_base64, compute_fsrs_deck_stats,
    export_book_in_memory, export_book_to_file, extract_excalidraw_plain_text, fsrs_next_interval,
    fsrs_retrievability, parse_excalidraw_from_markdown, parse_fsrs_flashcards_from_markdown,
    parse_mermaid, publish_vault, publish_vault_in_memory, render_excalidraw_to_svg,
    render_mermaid_to_svg, BookExportConfig, FlashcardDirection, FlashcardKind, FsrsCardRecord,
    FsrsParameters, FsrsPhase, FsrsRating, FsrsState, PublishConfig, VaultStore,
    FSRS_DEFAULT_MAX_INTERVAL, FSRS_DEFAULT_RETENTION, FSRS_MAX_DIFFICULTY, FSRS_MAX_STABILITY,
    FSRS_MIN_DIFFICULTY, FSRS_MIN_STABILITY,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_vault(label: &str) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass13_{label}_{}_{}_{}",
        std::process::id(),
        nanos,
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn fsrs_sqlite_wal_full_lifecycle_line_tracking_and_30d_forecast() {
    let dir = make_temp_vault("fsrs_lifecycle");
    fs::write(
        dir.join("Study.md"),
        concat!(
            "---\n",                                      // 1
            "tags: [flashcards/systems]\n",               // 2
            "---\n",                                      // 3
            "What is FTS5? :: SQLite full-text search\n", // 4
            "WAL ::: Write-Ahead Logging\n",              // 5
            "```rust\n",                                  // 6
            "// Ignored :: inside code\n",                // 7
            "```\n",                                      // 8
            "What is FSRS decay constant C?\n",           // 9
            "?\n",                                        // 10
            "-0.5\n",                                     // 11
        ),
    )
    .expect("write study note");
    fs::write(
        dir.join("Prose.md"),
        "# Regular Note\nfoo :: bar should NOT be extracted from an untagged note\n",
    )
    .expect("write prose note");

    let params = FsrsParameters::default();
    let fts_id: String;
    {
        let mut store = VaultStore::open(&dir).expect("open store");
        store.refresh().expect("refresh");
        let sync = store.sync_fsrs_flashcards("2026-12-10").expect("sync");
        assert_eq!(sync.total_cards, 4);
        assert_eq!(sync.added, 4);
        assert_eq!(sync.decks, vec!["systems"]);

        let due = store
            .due_fsrs_flashcards("2026-12-10", Some("systems"), 50)
            .expect("due");
        assert_eq!(due.len(), 4);
        assert_eq!(due[0].note_path, "Study.md");
        assert_eq!(due[0].line, 4);
        assert_eq!(due[1].line, 5);
        assert_eq!(due[2].line, 5);
        assert_eq!(due[3].line, 9);
        assert_eq!(due[3].kind, FlashcardKind::MultilineBasic);

        fts_id = due[0].card_id.clone();
        let (r1, log1) = store
            .rate_fsrs_flashcard(&fts_id, FsrsRating::Good, "2026-12-10", &params)
            .expect("rate good");
        assert_eq!(r1.state.phase, FsrsPhase::Review);
        assert_eq!(r1.state.scheduled_days, 4);
        assert_eq!(r1.state.due_date, "2026-12-14");
        assert_eq!(log1.scheduled_days, 4);

        let (r2, _) = store
            .rate_fsrs_flashcard(&due[1].card_id, FsrsRating::Easy, "2026-12-10", &params)
            .expect("rate easy");
        assert_eq!(r2.state.scheduled_days, 14);
        assert_eq!(r2.state.due_date, "2026-12-24");

        // Rate FTS card again on due date then lapse it later
        let (r3, _) = store
            .rate_fsrs_flashcard(&fts_id, FsrsRating::Good, "2026-12-14", &params)
            .expect("rate good 2");
        assert!(r3.state.stability > r1.state.stability);
        let (r4, _) = store
            .rate_fsrs_flashcard(&fts_id, FsrsRating::Again, &r3.state.due_date, &params)
            .expect("rate again");
        assert_eq!(r4.state.phase, FsrsPhase::Relearning);
        assert_eq!(r4.state.lapses, 1);
        assert_eq!(r4.state.scheduled_days, 1);
        assert!(r4.state.stability < r3.state.stability);
    }

    // Reopen SQLite WAL and verify full durability + 30-day review-load forecast
    {
        let reopened = VaultStore::open(&dir).expect("reopen");
        let hist = reopened.fsrs_review_history(&fts_id).expect("history");
        assert_eq!(hist.len(), 3);
        let stats = reopened
            .fsrs_flashcard_stats("2026-12-10", None, FSRS_DEFAULT_RETENTION, 30)
            .expect("stats");
        assert_eq!(stats.total_cards, 4);
        assert_eq!(stats.due_cards, 2); // reverse WAL card + multiline card remain new & due
        assert_eq!(stats.forecast_30d.len(), 30);
        assert_eq!(stats.forecast_30d[0].due_count, 2);
        assert_eq!(stats.forecast_30d[14].due_count, 1);
        assert!(stats.average_retrievability > 0.0 && stats.average_retrievability <= 1.0);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn excalidraw_compressed_json_and_mermaid_integrated_in_book_and_publish() {
    let raw_scene = serde_json::json!({
        "type": "excalidraw",
        "version": 2,
        "appState": { "viewBackgroundColor": "#ffffff" },
        "elements": [
            { "id": "b1", "type": "rectangle", "x": 10, "y": 10, "width": 160, "height": 60, "strokeColor": "#1d4ed8", "backgroundColor": "#dbeafe" },
            { "id": "b2", "type": "ellipse", "x": 220, "y": 10, "width": 120, "height": 60, "strokeColor": "#047857", "backgroundColor": "#d1fae5" },
            { "id": "b3", "type": "diamond", "x": 380, "y": 10, "width": 90, "height": 60, "strokeColor": "#b45309", "backgroundColor": "#fef3c7" },
            { "id": "a1", "type": "arrow", "x": 170, "y": 40, "width": 50, "height": 0, "points": [[0, 0], [50, 0]], "endArrowhead": "arrow" },
            { "id": "l1", "type": "line", "x": 10, "y": 90, "width": 160, "height": 0, "points": [[0, 0], [160, 0]] },
            { "id": "f1", "type": "freedraw", "x": 200, "y": 90, "width": 60, "height": 20, "points": [[0, 0, 0.5], [30, 15, 0.6], [60, 5, 0.4]] },
            { "id": "t1", "type": "text", "x": 24, "y": 32, "width": 132, "height": 24, "text": "Compressed Scene" }
        ]
    })
    .to_string();
    let compressed = compress_excalidraw_lz_base64(&raw_scene);
    let exc_md = format!(
        "---\nexcalidraw-plugin: parsed\ntags: [public, excalidraw]\n---\n## Drawing\n```compressed-json\n{compressed}\n```\n"
    );

    let parsed = parse_excalidraw_from_markdown("Scene.excalidraw.md", &exc_md).expect("parse lz");
    assert_eq!(parsed.elements.len(), 7);
    assert_eq!(extract_excalidraw_plain_text(&parsed), "Compressed Scene");
    let exc_svg = render_excalidraw_to_svg(&parsed);
    assert!(exc_svg.contains("obsidian-excalidraw-svg"));
    assert!(exc_svg.contains("Compressed Scene"));

    let dir = make_temp_vault("diagrams_e2e");
    let pub_dir = make_temp_vault("diagrams_site");
    let book_file = dir.join("book.html");

    fs::write(
        dir.join("Index.md"),
        "---\ntitle: Diagrams Book\ntags: [public]\n---\n# Diagrams Book\nSee [[Design]].\n",
    )
    .expect("write index");
    fs::write(
        dir.join("Design.md"),
        concat!(
            "---\ntags: [public]\n---\n# Design\n\n",
            "![[Scene.excalidraw]]\n\n",
            "```mermaid\n",
            "graph LR\n",
            "  A[Client] --> B{Router} -->|ok| C[(Store)]\n",
            "```\n\n",
            "```mermaid\n",
            "sequenceDiagram\n",
            "  autonumber\n",
            "  Client->>Store: Fetch\n",
            "  Store-->>Client: Payload\n",
            "```\n",
        ),
    )
    .expect("write design");
    fs::write(dir.join("Scene.excalidraw.md"), &exc_md).expect("write excalidraw");

    let (book_html, book_rep) = export_book_to_file(
        &dir,
        "Index.md",
        Some(&book_file),
        &BookExportConfig::default(),
    )
    .expect("export book");
    assert_eq!(book_rep.rendered_diagrams, 3);
    assert!(book_html.contains("obsidian-excalidraw-svg"));
    assert!(book_html.contains("obsidian-mermaid-flowchart"));
    assert!(book_html.contains("obsidian-mermaid-sequence"));
    assert!(book_html.contains("Compressed Scene"));
    assert!(!book_html.contains("<script"));

    let pub_rep = publish_vault(
        &dir,
        &pub_dir,
        &PublishConfig {
            site_title: "Diagrams Garden".into(),
            base_url: "https://diagrams.test".into(),
            include_tags: vec!["public".into()],
            ..PublishConfig::default()
        },
    )
    .expect("publish");
    assert!(pub_rep.rendered_diagrams >= 4);
    let design_html = fs::read_to_string(pub_dir.join("Design.html")).expect("read design html");
    assert!(design_html.contains("obsidian-excalidraw-svg"));
    assert!(design_html.contains("obsidian-mermaid-flowchart"));
    assert!(design_html.contains("obsidian-mermaid-sequence"));
    let search_json =
        fs::read_to_string(pub_dir.join("search-index.json")).expect("read search index");
    assert!(search_json.contains("Compressed Scene"));
    assert!(!search_json.contains("compressed-json"));

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&pub_dir);
}

proptest! {
    #[test]
    fn prop_fsrs_4_5_monotonicity_bounds_and_forecast_invariants(
        ratings in proptest::collection::vec(1u8..=4u8, 1..25),
        delays in proptest::collection::vec(0u16..=60u16, 1..25),
        retention_pct in 65u8..=98u8,
    ) {
        let retention = f64::from(retention_pct) / 100.0;
        let params = FsrsParameters::with_retention(retention).expect("valid retention");
        let mut state = FsrsState::new("2026-01-01").expect("valid date");

        for (i, &r_u8) in ratings.iter().enumerate() {
            let delay = delays.get(i).copied().unwrap_or(0);
            let rev_date = add_days_iso_date(&state.due_date, i64::from(delay)).expect("date");
            let prev = state.preview_ratings(&rev_date, &params).expect("preview");

            prop_assert!(prev.retrievability > 0.0 && prev.retrievability <= 1.0);
            prop_assert!(prev.again.scheduled_days >= 1);
            prop_assert!(prev.hard.scheduled_days >= prev.again.scheduled_days);
            prop_assert!(prev.good.scheduled_days >= prev.hard.scheduled_days);
            prop_assert!(prev.easy.scheduled_days >= prev.good.scheduled_days);
            prop_assert!(prev.again.stability >= FSRS_MIN_STABILITY);
            prop_assert!(prev.hard.stability >= prev.again.stability);
            prop_assert!(prev.good.stability >= prev.hard.stability);
            prop_assert!(prev.easy.stability >= prev.good.stability);
            prop_assert!(prev.easy.difficulty >= FSRS_MIN_DIFFICULTY);
            prop_assert!(prev.easy.difficulty <= prev.good.difficulty);
            prop_assert!(prev.good.difficulty <= prev.hard.difficulty);
            prop_assert!(prev.hard.difficulty <= prev.again.difficulty);
            prop_assert!(prev.again.difficulty <= FSRS_MAX_DIFFICULTY);
            prop_assert!(prev.easy.stability <= FSRS_MAX_STABILITY);

            // Check interval formula monotonicity w.r.t stability
            let ivl = fsrs_next_interval(prev.good.stability, retention, FSRS_DEFAULT_MAX_INTERVAL);
            prop_assert!((1..=FSRS_DEFAULT_MAX_INTERVAL).contains(&ivl));

            // Check forgetting curve boundary R(S, S) == 0.90
            let r_at_s = fsrs_retrievability(prev.good.stability, prev.good.stability);
            prop_assert!((r_at_s - 0.90).abs() < 1e-9);

            state = match FsrsRating::from_u8(r_u8).expect("rating") {
                FsrsRating::Again => prev.again,
                FsrsRating::Hard => prev.hard,
                FsrsRating::Good => prev.good,
                FsrsRating::Easy => prev.easy,
            };
        }

        // Verify 30-day forecast invariants on resulting card state
        let card = FsrsCardRecord {
            card_id: "prop-card".into(),
            note_path: "Prop.md".into(),
            line: 2,
            deck: "prop".into(),
            front: "Q".into(),
            back: "A".into(),
            direction: FlashcardDirection::Forward,
            kind: FlashcardKind::InlineBasic,
            state: state.clone(),
            retrievability: None,
        };
        let as_of = state.last_reviewed.as_deref().unwrap_or("2026-01-01");
        let stats = compute_fsrs_deck_stats(&[card], as_of, retention, 30).expect("stats");
        prop_assert_eq!(stats.forecast_30d.len(), 30);
        let mut prev_cum = 0usize;
        for day in &stats.forecast_30d {
            prop_assert!(day.cumulative_due >= prev_cum);
            prop_assert!(day.projected_avg_retrievability > 0.0 && day.projected_avg_retrievability <= 1.0);
            prev_cum = day.cumulative_due;
        }
    }

    #[test]
    fn prop_fsrs_extractor_never_panics_on_arbitrary_markdown(
        body in "[^\\x00]{0,400}",
    ) {
        let md = format!("---\ntags: [flashcards/fuzz]\n---\n{body}\n");
        let cards = parse_fsrs_flashcards_from_markdown("Fuzz.md", &md, &["flashcards/fuzz".into()]);
        for c in &cards {
            prop_assert!(c.line >= 1);
            prop_assert!(!c.card_id.is_empty());
            prop_assert!(!c.front.is_empty());
            prop_assert!(!c.back.is_empty());
        }
    }

    #[test]
    fn prop_diagrams_book_and_publish_never_panic_or_leak_xss(
        node_label in "[A-Za-z0-9 _<>&\"']{0,40}",
        msg_label in "[A-Za-z0-9 _<>&\"']{0,40}",
        color in "[^\\x00]{0,30}",
    ) {
        let xss_text = format!("{node_label}<script>alert(1)</script>");
        let exc_json = serde_json::json!({
            "type": "excalidraw",
            "version": 2,
            "appState": { "viewBackgroundColor": color },
            "elements": [
                {
                    "id": "r1\" onclick=\"evil()",
                    "type": "rectangle",
                    "x": 0.0,
                    "y": 0.0,
                    "width": 120.0,
                    "height": 60.0,
                    "strokeColor": color,
                    "backgroundColor": color,
                    "link": "javascript:alert(1)"
                },
                {
                    "id": "t1",
                    "type": "text",
                    "x": 10.0,
                    "y": 20.0,
                    "width": 100.0,
                    "height": 20.0,
                    "text": xss_text
                }
            ]
        })
        .to_string();
        let exc_md = format!(
            "---\nexcalidraw-plugin: parsed\n---\n## Drawing\n```json\n{exc_json}\n```\n"
        );
        let mmd_fc = format!(
            "graph TD\n  A[\"{}\"] --> B[Target]\n",
            xss_text.replace('"', "'")
        );
        let mmd_seq = format!(
            "sequenceDiagram\n  Alice->>Bob: {msg_label}<script>alert(2)</script>\n"
        );

        let _ = parse_mermaid(&mmd_fc);
        if let Ok(svg) = render_mermaid_to_svg(&mmd_fc) {
            let low = svg.to_ascii_lowercase();
            prop_assert!(!low.contains("<script"));
            prop_assert!(!low.contains("<foreignobject"));
            prop_assert!(!low.contains("javascript:"));
        }
        if let Ok(svg) = render_mermaid_to_svg(&mmd_seq) {
            let low = svg.to_ascii_lowercase();
            prop_assert!(!low.contains("<script"));
            prop_assert!(!low.contains("<foreignobject"));
            prop_assert!(!low.contains("javascript:"));
        }

        let mut files = BTreeMap::new();
        files.insert(
            "Root.md".to_string(),
            format!(
                "# Root\n![[Sketch.excalidraw]]\n```mermaid\n{mmd_fc}```\n```mermaid\n{mmd_seq}```\n"
            ),
        );
        files.insert("Sketch.excalidraw.md".to_string(), exc_md);

        let (book_html, _) =
            export_book_in_memory(&files, "Root.md", &BookExportConfig::default()).expect("book");
        let book_low = book_html.to_ascii_lowercase();
        prop_assert!(!book_low.contains("<script"));
        prop_assert!(!book_low.contains("<foreignobject"));
        prop_assert!(!book_low.contains("javascript:"));
        prop_assert!(!book_low.contains("\" onclick="));

        let (site, _) = publish_vault_in_memory(&files, &PublishConfig::default());
        if let Some(root_page) = site.get("Root.html") {
            let low = root_page.to_ascii_lowercase();
            prop_assert!(!low.contains("<script>alert"));
            prop_assert!(!low.contains("<foreignobject"));
            prop_assert!(!low.contains("javascript:"));
            prop_assert!(!low.contains("\" onclick="));
        }
    }
}
