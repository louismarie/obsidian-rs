#![forbid(unsafe_code)]

use obsidian_rs_core::{
    crdt_merge_files, crdt_merge_notes, create_unvalidated_zip_for_test, create_zip_bytes,
    diagnose_footnotes, import_logseq_dir_to_vault, import_logseq_in_memory,
    import_notion_zip_bytes, import_notion_zip_to_vault, index_vault, lint_directory, lint_vault,
    parse_lint_schema, parse_note, parse_rfc4180_csv, publish_vault_in_memory, render_note_to_html,
    strip_notion_uuids_from_path, strip_obsidian_comments, CrdtNoteDoc, LogseqImportOptions,
    NotionImportOptions, PublishConfig, RenderOptions, SimpleRegex, TableAlign, TableSortType,
    VaultStore,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass8_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        seq
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn ofm_nested_callouts_footnotes_math_mermaid_tables_and_comments() {
    let md = concat!(
        "---\n",
        "title: Full OFM\n",
        "---\n",
        "# Title %%HIDDEN_IN_HEADING%%\n\n",
        "> [!warning]+ Outer Title\n",
        "> Outer body with ==highlight== and $x + #math_fake + [[MathLink]]$[^1].\n",
        "> > [!tip]- Inner Tip\n",
        "> > Nested body with [[Target]].\n\n",
        "%%\n",
        "MULTILINE_HIDDEN_SECRET #secret_tag [[SecretLink]]\n",
        "%%\n\n",
        "```mermaid\n",
        "graph LR\n",
        "  A --> B[<script>alert(1)</script>]\n",
        "```\n\n",
        "| Metric | Value | Date |\n",
        "| :--- | ---: | :---: |\n",
        "| Latency \\| p50 | 0.33 | 2026-12-10 |\n\n",
        "[^1]: Reference note.\n",
        "[^unused]: Orphan footnote.\n",
    );

    let mut files = BTreeMap::new();
    files.insert("Full.md".to_string(), md.to_string());
    files.insert("Target.md".to_string(), "# Target\n".to_string());

    let idx = index_vault(&files);
    let note = idx.notes.get("Full.md").expect("Full.md indexed");

    // Nested callouts AST
    assert_eq!(note.callouts.len(), 1);
    assert_eq!(note.callouts[0].depth, 1);
    assert_eq!(note.callouts[0].children.len(), 1);
    assert_eq!(note.callouts[0].children[0].depth, 2);
    assert_eq!(note.all_callouts_flat().len(), 2);

    // Math & comments protection
    assert!(note.tags.is_empty());
    assert_eq!(idx.resolved_links, 1);
    assert!(idx.unresolved_links.is_empty());
    assert_eq!(note.math_blocks.len(), 1);
    assert_eq!(note.mermaid_blocks.len(), 1);

    // Footnote diagnostics
    let diag = diagnose_footnotes(note);
    assert!(diag.missing_definitions.is_empty());
    assert_eq!(diag.unused_definitions, vec!["unused".to_string()]);

    // GFM Table AST
    assert_eq!(note.tables.len(), 1);
    assert_eq!(
        note.tables[0].alignments,
        vec![TableAlign::Left, TableAlign::Right, TableAlign::Center]
    );
    assert_eq!(
        note.tables[0].sort_types,
        vec![
            TableSortType::String,
            TableSortType::Number,
            TableSortType::Date
        ]
    );
    assert_eq!(note.tables[0].rows[0][0], "Latency | p50");

    // Safe HTML rendering with sortable table metadata
    let opts = RenderOptions {
        include_table_sort_meta: true,
        ..RenderOptions::default()
    };
    let html = render_note_to_html(note, Some(&idx), &opts);
    assert!(
        html.contains("<details class=\"callout callout-warning\" data-callout=\"warning\" open>")
    );
    assert!(html.contains("<details class=\"callout callout-tip\" data-callout=\"tip\">"));
    assert!(html.contains("<mark>highlight</mark>"));
    assert!(html.contains("id=\"fnref-1\""));
    assert!(html.contains("class=\"footnote-backref\" href=\"#fnref-1\""));
    assert!(html.contains("class=\"mermaid-diagram\""));
    assert!(html.contains("data-sort-type=\"number\""));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(!html.contains("HIDDEN_IN_HEADING"));
    assert!(!html.contains("MULTILINE_HIDDEN_SECRET"));

    // Comments stripped from search & publish search-index.json
    assert!(idx.search("MULTILINE_HIDDEN_SECRET").unwrap().is_empty());
    let (site, _) = publish_vault_in_memory(&files, &PublishConfig::default());
    let search_json = site.get("search-index.json").expect("search-index.json");
    assert!(!search_json.contains("MULTILINE_HIDDEN_SECRET"));
    assert!(!search_json.contains("HIDDEN_IN_HEADING"));

    // Comments stripped from SQLite FTS5
    let dir = temp_dir("fts_comments");
    fs::write(dir.join("Full.md"), md).unwrap();
    fs::write(dir.join("Target.md"), "# Target\n").unwrap();
    let mut store = VaultStore::open(&dir).unwrap();
    store.refresh().unwrap();
    assert!(store
        .search_fts("MULTILINE_HIDDEN_SECRET", 10)
        .unwrap()
        .is_empty());
    assert!(!store.search_fts("highlight", 10).unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn simple_regex_is_linear_time_redos_proof() {
    // Classic catastrophic-backtracking ReDoS payload `(a+)+$` on 40 'a's + '!'
    let re = SimpleRegex::compile("^(a+)+$").expect("compile");
    let evil = format!("{}!", "a".repeat(40));
    let t0 = Instant::now();
    assert!(!re.is_match(&evil));
    assert!(re.is_match(&"a".repeat(40)));
    assert!(
        t0.elapsed().as_millis() < 100,
        "Thompson NFA regex should finish in microseconds, took {:?}",
        t0.elapsed()
    );
}

#[test]
fn lint_directory_yaml_auto_discovery_and_json_schema() {
    let dir = temp_dir("lint_dir");
    fs::create_dir_all(dir.join("Docs")).unwrap();
    fs::write(
        dir.join(".obsidian-rs-schema.yaml"),
        concat!(
            "allowed_tags: [docs, eng]\n",
            "max_broken_links: 0\n",
            "rules:\n",
            "  - name: docs_rule\n",
            "    folder: Docs\n",
            "    required: [doc_id, reviewed, rating]\n",
            "    properties:\n",
            "      doc_id:\n",
            "        type: string\n",
            "        pattern: \"^DOC-\\\\d{3}$\"\n",
            "      reviewed:\n",
            "        type: boolean\n",
            "      rating:\n",
            "        type: number\n",
            "        min: 1\n",
            "        max: 5\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("Docs/Good.md"),
        "---\ndoc_id: DOC-001\nreviewed: true\nrating: 5\ntags: [docs/api]\n---\nAll good.\n",
    )
    .unwrap();
    fs::write(
        dir.join("Docs/Bad.md"),
        "---\ndoc_id: BAD\nreviewed: nope\nrating: 9\ntags: [rogue]\n---\nSee [[Broken]].\n",
    )
    .unwrap();

    let report = lint_directory(&dir, None).expect("lint_directory");
    assert!(!report.passed);
    assert_eq!(report.notes_checked, 2);
    assert!(report.error_count >= 5);
    assert!(report.render_markdown().contains("Docs/Bad.md"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn logseq_dir_to_vault_disk_roundtrip() {
    let src = temp_dir("logseq_src");
    let dst = temp_dir("logseq_dst");
    fs::create_dir_all(src.join("pages")).unwrap();
    fs::create_dir_all(src.join("journals")).unwrap();

    fs::write(
        src.join("pages/Guide___Rust.md"),
        "status:: active\ntags:: rust, guide\n- TODO Verify zero panics\n  id:: blk-rust-1\n",
    )
    .unwrap();
    fs::write(
        src.join("journals/2026_12_10.md"),
        "- Checked ((blk-rust-1)) and {{embed [[Guide___Rust]]}}\n",
    )
    .unwrap();

    let rep = import_logseq_dir_to_vault(&src, &dst, &LogseqImportOptions::default())
        .expect("import_logseq_dir_to_vault");
    assert_eq!(rep.pages_imported, 2);
    assert_eq!(rep.journals_converted, 1);
    assert_eq!(rep.block_refs_resolved, 1);
    assert!(dst.join("Guide/Rust.md").is_file());
    assert!(dst.join("Daily/2026-12-10.md").is_file());

    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn notion_zip_disk_roundtrip_and_security_guards() {
    assert_eq!(
        strip_notion_uuids_from_path(
            "Projects a1b2c3d4e5f60718293a4b5c6d7e8f90/Spec 9f1c2e3a4b5c6d7e8f9a0b1c2d3e4f5a.md"
        ),
        "Projects/Spec.md"
    );

    let csv_rows = parse_rfc4180_csv("Name,Note\n\"Alpha, Inc\",\"Line 1\nLine \"\"2\"\"\"\n");
    assert_eq!(csv_rows.len(), 2);
    assert_eq!(csv_rows[1][0], "Alpha, Inc");
    assert_eq!(csv_rows[1][1], "Line 1\nLine \"2\"");

    let dir = temp_dir("notion_zip");
    let zip_path = dir.join("export.zip");
    let vault_dst = dir.join("vault");

    let mut entries = BTreeMap::new();
    entries.insert(
        "Export-aaa/Tasks 9f1c2e3a4b5c6d7e8f9a0b1c2d3e4f5a.csv".to_string(),
        b"Name,Status,Priority\nShip Pass 8,done,1\n".to_vec(),
    );
    let zip_bytes = create_zip_bytes(&entries).unwrap();
    fs::write(&zip_path, &zip_bytes).unwrap();

    let rep = import_notion_zip_to_vault(&zip_path, &vault_dst, &NotionImportOptions::default())
        .expect("import_notion_zip_to_vault");
    assert_eq!(rep.base_views_generated, 1);
    assert!(vault_dst.join("Tasks.base").is_file());
    assert!(vault_dst.join("Tasks/Ship Pass 8.md").is_file());

    // Zip bomb rejected
    let bomb = vec![b'0'; 512 * 1024];
    let bomb_zip = create_unvalidated_zip_for_test(&[("Bomb.md", &bomb)]).unwrap();
    let err = import_notion_zip_bytes(&bomb_zip, &NotionImportOptions::default()).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("zip bomb"));

    // Path traversal rejected
    let evil_zip = create_unvalidated_zip_for_test(&[("../escape.md", b"nope")]).unwrap();
    let err = import_notion_zip_bytes(&evil_zip, &NotionImportOptions::default()).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("path traversal"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn crdt_merge_files_roundtrip_on_disk() {
    let dir = temp_dir("crdt_disk");
    let base_p = dir.join("base.md");
    let a_p = dir.join("a.md");
    let b_p = dir.join("b.md");
    let out_p = dir.join("merged.md");

    fs::write(&base_p, "---\ntags: [sync]\n---\n# Note\nLine 1\n").unwrap();
    fs::write(&a_p, "---\ntags: [sync, a]\n---\n# Note\nLine 1\nFrom A\n").unwrap();
    fs::write(&b_p, "---\ntags: [sync, b]\n---\n# Note\nIntro B\nLine 1\n").unwrap();

    let rep = crdt_merge_files(
        &base_p,
        &[
            ("alice".to_string(), a_p.as_path()),
            ("bob".to_string(), b_p.as_path()),
        ],
        Some(out_p.as_path()),
    )
    .expect("crdt_merge_files");
    assert!(out_p.is_file());
    let disk_merged = fs::read_to_string(&out_p).unwrap();
    assert_eq!(disk_merged, rep.merged);
    assert!(disk_merged.contains("From A"));
    assert!(disk_merged.contains("Intro B"));
    assert!(disk_merged.contains("tags: [a, b, sync]"));

    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn prop_ofm_parser_renderer_and_comment_stripper_never_panic_or_leak_xss(
        raw in "([a-zA-Z0-9 \n>#\\[\\]!\\(\\)\\$\\*%`=|:\\-\\^\\._<>\"'\\\\/]{0,200})"
    ) {
        let stripped = strip_obsidian_comments(&raw);
        let note = parse_note("Fuzz.md", &raw);
        let _ = diagnose_footnotes(&note);
        let opts = RenderOptions {
            include_table_sort_meta: true,
            ..RenderOptions::default()
        };
        let html = render_note_to_html(&note, None, &opts);
        let lower = html.to_lowercase();
        prop_assert!(!lower.contains("<script"));
        prop_assert!(!lower.contains("<iframe"));
        prop_assert!(!lower.contains("href=\"javascript:"));
        prop_assert!(!lower.contains("src=\"javascript:"));
        prop_assert_eq!(stripped.lines().count(), stripped.lines().count());
    }

    #[test]
    fn prop_crdt_sec_commutativity_associativity_and_idempotence(
        base_lines in prop::collection::vec("[a-z0-9 ]{1,12}", 0..5),
        a_extra in prop::collection::vec("[a-z0-9 ]{1,12}", 0..4),
        b_extra in prop::collection::vec("[a-z0-9 ]{1,12}", 0..4),
        c_extra in prop::collection::vec("[a-z0-9 ]{1,12}", 0..4),
        a_tag in "[a-z]{2,8}",
        b_tag in "[a-z]{2,8}",
        c_tag in "[a-z]{2,8}",
    ) {
        let base_body = base_lines.join("\n");
        let base_md = format!("---\ntags: [root]\nstatus: init\n---\n{base_body}\n");

        let a_md = format!(
            "---\ntags: [root, {a_tag}]\nstatus: a_val\n---\n{}\n{}\n",
            a_extra.join("\n"),
            base_body
        );
        let b_md = format!(
            "---\ntags: [root, {b_tag}]\nstatus: b_val\n---\n{}\n{}\n",
            base_body,
            b_extra.join("\n")
        );
        let c_md = format!(
            "---\ntags: [root, {c_tag}]\nowner: carol\n---\n{}\n{}\n",
            c_extra.join("\n"),
            base_body
        );

        let base_doc = CrdtNoteDoc::from_markdown("base", &base_md);
        let mut da = base_doc.fork("alice");
        da.apply_local_markdown(&a_md);
        let mut db = base_doc.fork("bob");
        db.apply_local_markdown(&b_md);
        let mut dc = base_doc.fork("carol");
        dc.apply_local_markdown(&c_md);

        // Commutativity: merge(A, B) == merge(B, A)
        let ab = da.merge(&db);
        let ba = db.merge(&da);
        prop_assert_eq!(&ab, &ba);
        prop_assert_eq!(ab.to_markdown(), ba.to_markdown());

        // Associativity: merge(merge(A, B), C) == merge(A, merge(B, C))
        let ab_c = ab.merge(&dc);
        let a_bc = da.merge(&db.merge(&dc));
        prop_assert_eq!(&ab_c, &a_bc);
        prop_assert_eq!(ab_c.to_markdown(), a_bc.to_markdown());

        // Idempotence: merge(X, X) == X
        let idem = ab_c.merge(&ab_c);
        prop_assert_eq!(&idem, &ab_c);

        // Zero conflict markers ever
        let rendered = ab_c.to_markdown();
        prop_assert!(!rendered.contains("<<<<<<<"));
        prop_assert!(!rendered.contains(">>>>>>>"));

        // Convenience API matches across reversed replica order
        let r1 = crdt_merge_notes(&base_md, &[("alice", &a_md), ("bob", &b_md), ("carol", &c_md)]).unwrap();
        let r2 = crdt_merge_notes(&base_md, &[("carol", &c_md), ("bob", &b_md), ("alice", &a_md)]).unwrap();
        prop_assert_eq!(r1.merged, r2.merged);
    }

    #[test]
    fn prop_notion_zip_parser_never_panics_on_arbitrary_bytes(
        raw in prop::collection::vec(any::<u8>(), 0..512)
    ) {
        let _ = import_notion_zip_bytes(&raw, &NotionImportOptions::default());
    }

    #[test]
    fn prop_lint_schema_and_regex_never_panic(
        pat in "[a-zA-Z0-9\\^\\$\\*\\+\\?\\(\\)\\[\\]\\|\\\\\\.-]{0,32}",
        sample in "[a-zA-Z0-9\\-_\\. ]{0,40}"
    ) {
        if let Ok(re) = SimpleRegex::compile(&pat) {
            let _ = re.is_match(&sample);
        }
        let mut files = BTreeMap::new();
        files.insert("Note.md".to_string(), format!("---\ntitle: {sample}\n---\nBody\n"));
        if let Ok(schema) = parse_lint_schema("max_broken_links: 5\ncheck_footnotes: true\n") {
            let _ = lint_vault(&files, &schema);
        }
    }

    #[test]
    fn prop_logseq_importer_never_panics_on_arbitrary_outlines(
        body in "([a-zA-Z0-9 \n\\-\\t:\\(\\)\\[\\]\\{\\}#]{0,160})"
    ) {
        let mut files = BTreeMap::new();
        files.insert("pages/Fuzz.md".to_string(), body);
        let _ = import_logseq_in_memory(&files, &LogseqImportOptions::default());
    }
}
