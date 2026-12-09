#![forbid(unsafe_code)]

use obsidian_rs_core::{
    apply_rename_in_memory, index_vault, parse_canvas, rename_note_in_vault, render_note_to_html,
    sha256_hex, start_server, DataviewResult, RenderOptions, ServerConfig, VaultError, VaultStore,
    YamlValue,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_vault_dir(prefix: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_p2_{prefix}_{}_{}_{}",
        std::process::id(),
        ts,
        n
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn http_request(addr: SocketAddr, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect to test server");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).expect("write http req");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read http resp");
    let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, resp_body.to_string())
}

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn canvas_parses_all_node_types_validates_and_adds_backlinks() {
    let canvas_json = r##"{
        "nodes": [
            { "id": "g1", "type": "group", "x": -100, "y": -100, "width": 800, "height": 500, "label": "Architecture", "backgroundStyle": "cover" },
            { "id": "t1", "type": "text", "x": 0, "y": 0, "width": 240, "height": 120, "text": "See [[Beta]] for details", "color": "1" },
            { "id": "f1", "type": "file", "x": 300, "y": 0, "width": 240, "height": 160, "file": "Projects/Alpha.md", "subpath": "#Overview" },
            { "id": "l1", "type": "link", "x": 300, "y": 220, "width": 240, "height": 80, "url": "https://jsoncanvas.org" }
        ],
        "edges": [
            { "id": "e1", "fromNode": "t1", "fromSide": "right", "toNode": "f1", "toSide": "left", "toEnd": "arrow", "label": "implements" }
        ]
    }"##;

    let doc = parse_canvas("Boards/Arch.canvas", canvas_json).expect("valid canvas");
    assert_eq!(doc.nodes.len(), 4);
    assert_eq!(doc.edges.len(), 1);
    assert_eq!(doc.file_refs.len(), 2);

    let mut files = BTreeMap::new();
    files.insert(
        "Projects/Alpha.md".into(),
        "# Overview\nAlpha note\n".into(),
    );
    files.insert(
        "Beta.md".into(),
        "# Beta\nStandalone except canvas\n".into(),
    );
    files.insert("Lonely.md".into(), "Truly orphan\n".into());
    files.insert("Boards/Arch.canvas".into(), canvas_json.into());

    let idx = index_vault(&files);
    assert_eq!(idx.note_count, 3);
    assert_eq!(idx.canvases.len(), 1);
    assert!(idx.graph.backlinks["Projects/Alpha.md"].contains("Boards/Arch.canvas"));
    assert!(idx.graph.backlinks["Beta.md"].contains("Boards/Arch.canvas"));
    assert!(idx.graph.outgoing_links["Boards/Arch.canvas"].contains("Projects/Alpha.md"));
    assert!(idx.graph.outgoing_links["Boards/Arch.canvas"].contains("Beta.md"));
    // Alpha and Beta are referenced by the canvas so only Lonely is an orphan
    assert_eq!(idx.graph.orphans, vec!["Lonely.md"]);
}

#[test]
fn canvas_rejects_dangling_edges_and_duplicate_ids() {
    let bad_edge = r#"{
        "nodes": [{ "id": "n1", "type": "text", "x": 0, "y": 0, "width": 100, "height": 100, "text": "hi" }],
        "edges": [{ "id": "e1", "fromNode": "n1", "toNode": "missing" }]
    }"#;
    assert!(matches!(
        parse_canvas("Bad.canvas", bad_edge),
        Err(VaultError::CanvasValidation(_))
    ));

    let dup_node = r#"{
        "nodes": [
            { "id": "n1", "type": "text", "x": 0, "y": 0, "width": 100, "height": 100, "text": "a" },
            { "id": "n1", "type": "text", "x": 10, "y": 10, "width": 100, "height": 100, "text": "b" }
        ],
        "edges": []
    }"#;
    assert!(matches!(
        parse_canvas("Dup.canvas", dup_node),
        Err(VaultError::CanvasValidation(_))
    ));
}

#[test]
fn persistent_sqlite_fts5_store_incremental_refresh_and_bm25_ranking() {
    let dir = temp_vault_dir("store_fts");
    std::fs::create_dir_all(dir.join("Notes")).unwrap();
    std::fs::write(
        dir.join("Notes/RustEngine.md"),
        "---\ntitle: Rust Engine Architecture\ntags: [rust, systems]\n---\n# Rust Engine Architecture\nZero unsafe Rust indexing engine with SQLite FTS5.\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Notes/Meeting.md"),
        "---\ntags: [notes]\n---\n# Weekly Sync\nWe briefly mentioned rust once during standup.\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Notes/DeleteMe.md"),
        "# Temporary\nEphemeral scratchpad unicorn_token.\n",
    )
    .unwrap();

    let mut store = VaultStore::open(&dir).expect("open store");
    let cold = store.refresh().expect("cold refresh");
    assert_eq!(cold.added_or_updated, 3);
    assert_eq!(cold.unchanged_skipped, 0);
    store
        .verify_fts_integrity()
        .expect("fts5 integrity after cold");

    // Second untouched refresh must skip every file with 0 re-parses
    let untouched = store.refresh().expect("untouched refresh");
    assert_eq!(untouched.added_or_updated, 0);
    assert_eq!(untouched.unchanged_skipped, 3);
    assert_eq!(untouched.deleted, 0);

    // BM25 ranking: title + tags match ("RustEngine") must outrank single body mention ("Meeting")
    let hits = store.search_fts("rust", 10).expect("fts search");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].path, "Notes/RustEngine.md");
    assert!(hits[0].score > hits[1].score);

    // Modify 1 file, add 1 file, delete 1 file
    std::thread::sleep(Duration::from_millis(15));
    std::fs::write(
        dir.join("Notes/Meeting.md"),
        "---\ntags: [notes]\n---\n# Weekly Sync\nUpdated with phoenix_marker.\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Notes/Added.md"),
        "# Added Note\nFresh content with phoenix_marker and café résumé.\n",
    )
    .unwrap();
    std::fs::remove_file(dir.join("Notes/DeleteMe.md")).unwrap();

    let inc = store.refresh().expect("incremental refresh");
    assert_eq!(inc.added_or_updated, 2);
    assert_eq!(inc.unchanged_skipped, 1);
    assert_eq!(inc.deleted, 1);
    store
        .verify_fts_integrity()
        .expect("fts5 integrity after inc");

    // Deleted token must be gone from FTS5
    assert!(store.search_fts("unicorn_token", 10).unwrap().is_empty());
    // Diacritic-insensitive search ("cafe resume" matches "café résumé")
    let uni_hits = store.search_fts("cafe resume", 10).unwrap();
    assert_eq!(uni_hits.len(), 1);
    assert_eq!(uni_hits[0].path, "Notes/Added.md");
    // Punctuation/malformed FTS5 query must never fail
    let _ = store
        .search_fts("c++ \"unterminated (query:", 10)
        .expect("graceful fallback");

    // Reopen persisted DB from disk and confirm zero-reparse reload
    drop(store);
    let mut reopened = VaultStore::open(&dir).expect("reopen store");
    assert_eq!(reopened.note_count(), 3);
    let after_reopen = reopened.refresh().expect("reopen refresh");
    assert_eq!(after_reopen.added_or_updated, 0);
    assert_eq!(after_reopen.unchanged_skipped, 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn safe_rename_updates_wikilinks_embeds_markdown_links_and_canvas_ignoring_code() {
    let mut files = BTreeMap::new();
    files.insert(
        "Projects/OldNote.md".into(),
        "# Intro\nBack to [Sibling](./Sibling.md).\n".into(),
    );
    files.insert("Projects/Sibling.md".into(), "Sibling content.\n".into());
    files.insert(
        "Other/OldNote.md".into(),
        "Different note with same name.\n".into(),
    );
    files.insert(
        "Index.md".into(),
        concat!(
            "Direct [[Projects/OldNote]] and [[Projects/OldNote|Custom]] and [[Projects/OldNote#Intro|Sec]].\n",
            "Block [[Projects/OldNote#^b1]] and embed ![[Projects/OldNote#Intro]].\n",
            "Markdown [MD](Projects/OldNote.md#Intro) and angle [A](<Projects/OldNote.md>).\n",
            "Different target untouched: [[Other/OldNote]].\n",
            "Inline code untouched: `[[Projects/OldNote]]`.\n",
            "```md\n",
            "[[Projects/OldNote]]\n",
            "[MD](Projects/OldNote.md)\n",
            "```\n",
        )
        .into(),
    );
    files.insert(
        "Board.canvas".into(),
        r#"{
            "nodes": [
                { "id": "f1", "type": "file", "x": 0, "y": 0, "width": 200, "height": 100, "file": "Projects/OldNote.md" },
                { "id": "t1", "type": "text", "x": 300, "y": 0, "width": 200, "height": 100, "text": "Canvas text [[Projects/OldNote|Ref]]" }
            ],
            "edges": []
        }"#
        .into(),
    );

    // Dry run does not mutate
    let dry = apply_rename_in_memory(
        &mut files,
        "Projects/OldNote.md",
        "Archive/NewNote.md",
        true,
    )
    .expect("dry run");
    assert!(dry.dry_run);
    assert!(files.contains_key("Projects/OldNote.md"));
    assert!(!files.contains_key("Archive/NewNote.md"));
    assert_eq!(dry.canvas_nodes_updated, 1);

    // Real rename
    let rep = apply_rename_in_memory(
        &mut files,
        "Projects/OldNote.md",
        "Archive/NewNote.md",
        false,
    )
    .expect("apply rename");
    assert!(!files.contains_key("Projects/OldNote.md"));
    assert!(files.contains_key("Archive/NewNote.md"));

    // Moved file's own relative link updated from `./Sibling.md` to `../Projects/Sibling.md`
    assert!(files["Archive/NewNote.md"].contains("[Sibling](../Projects/Sibling.md)"));

    let idx_content = &files["Index.md"];
    assert!(idx_content.contains("[[Archive/NewNote]]"));
    assert!(idx_content.contains("[[Archive/NewNote|Custom]]"));
    assert!(idx_content.contains("[[Archive/NewNote#Intro|Sec]]"));
    assert!(idx_content.contains("[[Archive/NewNote#^b1]]"));
    assert!(idx_content.contains("![[Archive/NewNote#Intro]]"));
    assert!(idx_content.contains("[MD](Archive/NewNote.md#Intro)"));
    assert!(idx_content.contains("[A](<Archive/NewNote.md>)"));
    assert!(idx_content.contains("[[Other/OldNote]]"));
    // Code spans & fences strictly preserved!
    assert!(idx_content.contains("`[[Projects/OldNote]]`"));
    assert!(idx_content.contains("```md\n[[Projects/OldNote]]\n[MD](Projects/OldNote.md)\n```"));

    // Canvas updated
    assert!(files["Board.canvas"].contains("\"file\": \"Archive/NewNote.md\""));
    assert!(files["Board.canvas"].contains("[[Archive/NewNote|Ref]]"));
    assert!(rep.links_updated >= 7);
    assert_eq!(rep.embeds_updated, 1);
    assert_eq!(rep.canvas_nodes_updated, 1);

    // Post-rename vault index resolves every link with 0 unresolved links
    let post_idx = index_vault(&files);
    assert!(post_idx.unresolved_links.is_empty());
    assert!(post_idx.graph.backlinks["Archive/NewNote.md"].contains("Board.canvas"));
}

#[test]
fn dataview_group_by_flatten_contains_and_date() {
    let mut files = BTreeMap::new();
    files.insert(
        "Projects/A.md".into(),
        "---\nteam: core\neffort: 5\ndue: 2026-08-15\ntags: [rust, engine]\n---\n".into(),
    );
    files.insert(
        "Projects/B.md".into(),
        "---\nteam: core\neffort: 3\ndue: 2026-05-01\ntags: [rust, cli]\n---\n".into(),
    );
    files.insert(
        "Projects/C.md".into(),
        "---\nteam: web\neffort: 8\ndue: 2026-10-20\ntags: [ui, engine]\n---\n".into(),
    );
    let idx = index_vault(&files);

    // GROUP BY + aggregations
    let grouped = idx
        .query_dataview(
            r#"TABLE length(rows) AS count, sum(rows.effort) AS total FROM "Projects" GROUP BY team SORT total DESC"#,
        )
        .expect("group by");
    assert_eq!(
        grouped,
        DataviewResult::Table {
            headers: vec!["team".into(), "count".into(), "total".into()],
            rows: vec![
                vec![
                    YamlValue::String("core".into()),
                    YamlValue::Int(2),
                    YamlValue::Int(8)
                ],
                vec![
                    YamlValue::String("web".into()),
                    YamlValue::Int(1),
                    YamlValue::Int(8)
                ],
            ],
        }
    );

    // FLATTEN + GROUP BY
    let flat_grp = idx
        .query_dataview(
            r#"TABLE length(rows) AS n FROM "Projects" FLATTEN tags AS tag GROUP BY tag SORT n DESC, tag ASC"#,
        )
        .expect("flatten + group by");
    assert_eq!(
        flat_grp,
        DataviewResult::Table {
            headers: vec!["tag".into(), "n".into()],
            rows: vec![
                vec![YamlValue::String("engine".into()), YamlValue::Int(2)],
                vec![YamlValue::String("rust".into()), YamlValue::Int(2)],
                vec![YamlValue::String("cli".into()), YamlValue::Int(1)],
                vec![YamlValue::String("ui".into()), YamlValue::Int(1)],
            ],
        }
    );

    // date() + contains()
    let dated = idx
        .query_dataview(
            r#"TABLE file.name AS name, due FROM "Projects" WHERE date(due) >= date("2026-06-01") AND contains(tags, "engine") SORT due ASC"#,
        )
        .expect("date + contains");
    assert_eq!(
        dated,
        DataviewResult::Table {
            headers: vec!["File".into(), "name".into(), "due".into()],
            rows: vec![
                vec![
                    YamlValue::String("Projects/A.md".into()),
                    YamlValue::String("A".into()),
                    YamlValue::String("2026-08-15".into()),
                ],
                vec![
                    YamlValue::String("Projects/C.md".into()),
                    YamlValue::String("C".into()),
                    YamlValue::String("2026-10-20".into()),
                ],
            ],
        }
    );
}

#[test]
fn render_ofm_to_html_handles_all_features_and_live_dataview_and_xss() {
    let mut files = BTreeMap::new();
    files.insert(
        "Home.md".into(),
        concat!(
            "---\ntitle: Home\nstatus: active\n---\n",
            "# Main Heading\n",
            "See [[Target|Target Note]] and [[Missing]] and $E = mc^2$.\n\n",
            "$$\n\\sum_{i=1}^n i\n$$\n\n",
            "> [!warning]- Watch Out\n> Dangerous <script>alert(1)</script> text.\n\n",
            "- [ ] Open item\n- [x] Done item\n\n",
            "| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n\n",
            "```dataview\nTABLE status FROM \"Home\" OR #work\n```\n",
        )
        .into(),
    );
    files.insert(
        "Target.md".into(),
        "---\nstatus: done\ntags: [work]\n---\nTarget body.\n".into(),
    );
    let idx = index_vault(&files);
    let html = render_note_to_html(&idx.notes["Home.md"], Some(&idx), &RenderOptions::default());

    assert!(html.contains("<h1 id=\"main-heading\">Main Heading</h1>"));
    assert!(html.contains("<a class=\"internal-link\" href=\"/note/Target.md\""));
    assert!(html.contains("class=\"internal-link is-unresolved\""));
    assert!(html.contains("class=\"math-inline\""));
    assert!(html.contains("class=\"math-block\""));
    assert!(html.contains("<details class=\"callout callout-warning\""));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(html.contains("<input type=\"checkbox\" disabled checked>"));
    assert!(html.contains("<table><thead><tr><th>Col A</th><th>Col B</th></tr></thead>"));
    assert!(html.contains("<table class=\"dataview-table\">"));
    assert!(html.contains("Target.md"));
}

#[test]
fn live_http_server_integration_all_endpoints_rename_and_watcher() {
    let dir = temp_vault_dir("http_server");
    std::fs::create_dir_all(dir.join("Projects")).unwrap();
    std::fs::write(
        dir.join("Projects/Alpha.md"),
        concat!(
            "---\nstatus: active\npriority: 1\ntags: [rust, server]\n---\n",
            "# Alpha Spec\n",
            "Links to [[Beta|Beta Doc]] and math $a^2 + b^2 = c^2$.\n\n",
            "> [!tip]+ Pro Tip\n> Built in pure Rust.\n\n",
            "```dataview\nTABLE status, priority FROM \"Projects\" SORT priority ASC\n```\n",
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("Projects/Beta.md"),
        "---\nstatus: review\npriority: 2\ntags: [rust]\n---\n# Beta Doc\nMentions [[Alpha]] and quantum_search_phrase.\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Map.canvas"),
        r#"{
            "nodes": [
                { "id": "n1", "type": "file", "x": 0, "y": 0, "width": 200, "height": 100, "file": "Projects/Alpha.md" }
            ],
            "edges": []
        }"#,
    )
    .unwrap();

    let mut cfg = ServerConfig::new(&dir, 0);
    cfg.watch_interval_ms = 80;
    let handle = start_server(cfg).expect("start server on ephemeral port");
    let addr = handle.addr();

    // 1. GET / -> embedded UI HTML
    let (st, html) = http_request(addr, "GET", "/", None);
    assert_eq!(st, 200);
    assert!(html.contains("obsidian-rs"));
    assert!(html.contains("graphCanvas"));

    // 2. GET /api/notes
    let (st, body) = http_request(addr, "GET", "/api/notes", None);
    assert_eq!(st, 200);
    let notes_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(notes_json["stats"]["note_count"], 2);
    assert_eq!(notes_json["stats"]["canvas_count"], 1);

    // 3. GET /api/note/Projects/Alpha.md -> HTML + canvas backlink
    let (st, body) = http_request(addr, "GET", "/api/note/Projects/Alpha.md", None);
    assert_eq!(st, 200);
    let alpha_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(alpha_json["kind"], "note");
    assert!(alpha_json["html"]
        .as_str()
        .unwrap()
        .contains("dataview-table"));
    assert!(alpha_json["html"].as_str().unwrap().contains("callout-tip"));
    let bls: Vec<&str> = alpha_json["backlinks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(bls.contains(&"Map.canvas"));
    assert!(bls.contains(&"Projects/Beta.md"));

    // 4. GET /api/search?q=quantum_search_phrase -> FTS5 BM25 hit
    let (st, body) = http_request(addr, "GET", "/api/search?q=quantum_search_phrase", None);
    assert_eq!(st, 200);
    let search_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(search_json["mode"], "fts5");
    assert_eq!(search_json["count"], 1);
    assert_eq!(search_json["hits"][0]["path"], "Projects/Beta.md");

    // 5. GET /api/graph
    let (st, body) = http_request(addr, "GET", "/api/graph", None);
    assert_eq!(st, 200);
    let graph_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(graph_json["nodes"].as_array().unwrap().len(), 3);
    assert!(!graph_json["edges"].as_array().unwrap().is_empty());

    // 6. POST /api/dataview
    let (st, body) = http_request(
        addr,
        "POST",
        "/api/dataview",
        Some(r#"{"query":"TABLE length(rows) AS n FROM \"Projects\" GROUP BY status"}"#),
    );
    assert_eq!(st, 200);
    let dv_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(dv_json["result"]["kind"], "table");
    assert_eq!(dv_json["result"]["rows"].as_array().unwrap().len(), 2);

    // 7. Live rename via POST /api/rename -> updates Beta.md & Map.canvas & refreshes FTS5
    let (st, body) = http_request(
        addr,
        "POST",
        "/api/rename",
        Some(
            r#"{"old_path":"Projects/Alpha.md","new_path":"Projects/AlphaRenamed.md","dry_run":false}"#,
        ),
    );
    assert_eq!(st, 200);
    let ren_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ren_json["canvas_nodes_updated"], 1);
    assert_eq!(ren_json["links_updated"], 1);

    // Verify new note is served and old note returns 404
    let (st_old, _) = http_request(addr, "GET", "/api/note/Projects/Alpha.md", None);
    assert_eq!(st_old, 404);
    let (st_new, body_new) = http_request(addr, "GET", "/api/note/Projects/AlphaRenamed.md", None);
    assert_eq!(st_new, 200);
    assert!(body_new.contains("Map.canvas"));

    // 8. Live disk edit picked up automatically by watcher thread
    std::fs::write(
        dir.join("Projects/WatcherNote.md"),
        "# Live Watcher\nDiscovered dynamically with live_watcher_sentinel_42.\n",
    )
    .unwrap();
    let mut found = false;
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(60));
        let (st_w, body_w) =
            http_request(addr, "GET", "/api/search?q=live_watcher_sentinel_42", None);
        if st_w == 200 && body_w.contains("WatcherNote.md") {
            found = true;
            break;
        }
    }
    assert!(found, "live watcher did not refresh new file into FTS5");

    // 9. On-disk CLI rename helper test
    let disk_ren = rename_note_in_vault(&dir, "Projects/Beta.md", "Projects/BetaV2.md", true)
        .expect("dry-run disk rename");
    assert!(disk_ren.dry_run);
    assert!(dir.join("Projects/Beta.md").exists());

    handle.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn never_panics_on_random_canvas_json(raw in ".*") {
        let _ = parse_canvas("Fuzz.canvas", &raw);
    }

    #[test]
    fn html_renderer_never_panics_and_escapes_script_tags(body in ".*") {
        let mut map = BTreeMap::new();
        map.insert("Fuzz.md".to_string(), format!("{body}\n<script>evil()</script>"));
        let idx = index_vault(&map);
        let html = render_note_to_html(&idx.notes["Fuzz.md"], Some(&idx), &RenderOptions::default());
        prop_assert!(!html.contains("<script>evil()</script>"));
    }
}
