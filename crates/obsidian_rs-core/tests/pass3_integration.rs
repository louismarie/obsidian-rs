#![forbid(unsafe_code)]

use obsidian_rs_core::{
    create_or_open_daily_note, doctor_directory, doctor_vault, expand_template, index_vault,
    publish_vault, publish_vault_in_memory, start_server, DailyNoteConfig, DataviewResult,
    PublishConfig, ServerConfig, TemplateContext, YamlValue,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass3_{name}_{}_{}_{}",
        std::process::id(),
        nonce,
        seq
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, BTreeMap<String, String>, String) {
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect server");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let payload = body.unwrap_or("");
    let mut extra = String::new();
    for (k, v) in headers {
        extra.push_str(&format!("{k}: {v}\r\n"));
    }
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).expect("write request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut hdrs = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (status, hdrs, resp_body.to_string())
}

#[test]
fn live_put_etag_conflict_post_delete_and_sse_roundtrip() {
    let dir = temp_dir("live_crud_sse");
    fs::create_dir_all(dir.join("Templates")).expect("mkdir templates");
    fs::write(
        dir.join("Templates/Card.md"),
        "---\ndate: {{date}}\n---\n# {{title}}\nGenerated at {{time}}.\n",
    )
    .expect("write template");
    fs::write(
        dir.join("Alpha.md"),
        "---\nstatus: draft\n---\n# Alpha\nSee [[Target]].\n",
    )
    .expect("write alpha");

    let mut cfg = ServerConfig::new(&dir, 0);
    cfg.watch_interval_ms = 60;
    let handle = start_server(cfg).expect("start server");
    let addr = handle.addr();

    // 1. Start SSE listener expecting 3 vault_change events (POST, PUT, DELETE)
    let sse_handle = std::thread::spawn(move || -> String {
        let mut stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect sse");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let req = format!(
            "GET /api/events?max_events=3 HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write sse req");
        let mut buf = String::new();
        let _ = stream.read_to_string(&mut buf);
        buf
    });
    std::thread::sleep(Duration::from_millis(80));

    // 2. POST /api/note from template
    let (st, hdrs, body) = http_call(
        addr,
        "POST",
        "/api/note",
        &[],
        Some(
            r#"{"path":"Target.md","template":"Templates/Card.md","title":"Target Card","date":"2026-12-09","time":"14:20"}"#,
        ),
    );
    assert_eq!(st, 201, "body={body}");
    let etag_v1 = hdrs.get("etag").cloned().expect("etag header");
    assert!(body.contains("Target Card"));
    assert!(body.contains("Alpha.md")); // Backlink from Alpha!

    // 3. PUT /api/note with valid ETag
    let (st2, hdrs2, body2) = http_call(
        addr,
        "PUT",
        "/api/note/Target.md",
        &[("If-Match", &etag_v1)],
        Some(r##"{"content":"# Target V2\nUpdated token zephyr_live_edit_999.\n"}"##),
    );
    assert_eq!(st2, 200, "body={body2}");
    let etag_v2 = hdrs2.get("etag").cloned().expect("etag v2");
    assert_ne!(etag_v1, etag_v2);

    // 4. Stale PUT returns 412 Precondition Failed
    let (st_conflict, _, body_conflict) = http_call(
        addr,
        "PUT",
        "/api/note/Target.md",
        &[("If-Match", &etag_v1)],
        Some(r#"{"content":"stale overwrite"}"#),
    );
    assert_eq!(st_conflict, 412, "body={body_conflict}");

    // 5. Instant FTS5 search finds updated token
    let (st_search, _, body_search) =
        http_call(addr, "GET", "/api/search?q=zephyr_live_edit_999", &[], None);
    assert_eq!(st_search, 200);
    assert!(body_search.contains("Target.md"));

    // 6. DELETE /api/note reports broken link from Alpha.md
    let (st_del, _, body_del) = http_call(
        addr,
        "DELETE",
        "/api/note/Target.md",
        &[("If-Match", &etag_v2)],
        None,
    );
    assert_eq!(st_del, 200, "body={body_del}");
    let del_json: serde_json::Value = serde_json::from_str(&body_del).expect("parse delete json");
    assert_eq!(del_json["deleted"], true);
    assert_eq!(del_json["broken_link_count"], 1);
    assert_eq!(del_json["affected_files"][0], "Alpha.md");

    // 7. Verify SSE stream captured connected + all 3 lifecycle events
    let sse_raw = sse_handle.join().expect("join sse");
    assert!(sse_raw.contains("event: connected"), "sse={sse_raw}");
    assert!(sse_raw.contains("\"action\":\"created\""), "sse={sse_raw}");
    assert!(sse_raw.contains("\"action\":\"updated\""), "sse={sse_raw}");
    assert!(sse_raw.contains("\"action\":\"deleted\""), "sse={sse_raw}");

    handle.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn publish_vault_disk_exports_assets_and_respects_drafts() {
    let vault = temp_dir("pub_vault");
    let dist = temp_dir("pub_dist");
    fs::create_dir_all(vault.join("Docs")).expect("mkdir docs");
    fs::create_dir_all(vault.join("Media")).expect("mkdir media");
    fs::write(vault.join("Media/logo.png"), b"\x89PNG\r\n\x1a\n").expect("write png");
    fs::write(
        vault.join("Index.md"),
        "---\npublish: true\ntags: [home]\n---\n# Home\nRead [[Docs/Guide]] ![[Media/logo.png|200]]\n",
    )
    .expect("write index");
    fs::write(
        vault.join("Docs/Guide.md"),
        "---\npublish: true\ntags: [rust]\n---\n# Guide\nBack to [[Index]].\n",
    )
    .expect("write guide");
    fs::write(
        vault.join("Docs/Draft.md"),
        "---\ndraft: true\n---\n# Secret\nDo not leak.\n",
    )
    .expect("write draft");

    let cfg = PublishConfig {
        site_title: "My Docs".into(),
        base_url: "https://docs.example.org".into(),
        ..PublishConfig::default()
    };
    let report = publish_vault(&vault, &dist, &cfg).expect("publish vault");
    assert_eq!(report.published_notes, 2);
    assert_eq!(report.skipped_drafts, 1);
    assert_eq!(report.copied_assets, 1);
    assert!(dist.join("assets/Media/logo.png").is_file());
    assert!(dist.join("Docs/Guide.html").is_file());
    assert!(!dist.join("Docs/Draft.html").exists());
    assert!(dist.join("sitemap.xml").is_file());
    assert!(dist.join("search-index.json").is_file());
    assert!(dist.join("graph.json").is_file());

    let _ = fs::remove_dir_all(&vault);
    let _ = fs::remove_dir_all(&dist);
}

#[test]
fn daily_note_and_doctor_disk_integration() {
    let vault = temp_dir("daily_doctor");
    fs::create_dir_all(vault.join("Templates")).expect("mkdir templates");
    fs::write(
        vault.join("Templates/Daily.md"),
        "---\ndate: {{date}}\ntags: [daily]\n---\n# {{title}}\nCreated {{time}}\n",
    )
    .expect("write template");

    let cfg = DailyNoteConfig {
        date: Some("2026-12-09".into()),
        time: Some("08:30".into()),
        folder: "Daily".into(),
        template_path: Some("Templates/Daily.md".into()),
        title: None,
        extra: BTreeMap::new(),
    };
    let first = create_or_open_daily_note(&vault, &cfg).expect("create daily");
    assert!(first.created);
    assert_eq!(first.path, "Daily/2026-12-09.md");
    assert!(first.content.contains("Created 08:30"));

    let second = create_or_open_daily_note(&vault, &cfg).expect("open existing daily");
    assert!(!second.created);
    assert_eq!(second.content, first.content);

    let report = doctor_directory(&vault).expect("doctor directory");
    assert!(report.healthy, "report={report:?}");

    let _ = fs::remove_dir_all(&vault);
}

#[test]
fn dataview_link_choice_length_multikey_sort() {
    let mut files = BTreeMap::new();
    files.insert(
        "A.md".into(),
        "---\ntier: 2\nscore: 10\ndone: true\ntags: [x, y]\n---\n".into(),
    );
    files.insert(
        "B.md".into(),
        "---\ntier: 2\nscore: 30\ndone: false\ntags: [x]\n---\n".into(),
    );
    files.insert(
        "C.md".into(),
        "---\ntier: 1\nscore: 99\ndone: true\ntags: [x, y, z]\n---\n".into(),
    );
    let idx = index_vault(&files);
    let res = idx
        .query_dataview(
            r#"TABLE WITHOUT ID link(file.path, file.name) AS "Note", choice(done, "YES", "NO") AS "Done", length(tags) AS "Tags" SORT tier DESC, score DESC"#,
        )
        .expect("dataview");
    assert_eq!(
        res,
        DataviewResult::Table {
            headers: vec!["Note".into(), "Done".into(), "Tags".into()],
            rows: vec![
                vec![
                    YamlValue::String("[[B.md|B]]".into()),
                    YamlValue::String("NO".into()),
                    YamlValue::Int(1),
                ],
                vec![
                    YamlValue::String("[[A.md|A]]".into()),
                    YamlValue::String("YES".into()),
                    YamlValue::Int(2),
                ],
                vec![
                    YamlValue::String("[[C.md|C]]".into()),
                    YamlValue::String("YES".into()),
                    YamlValue::Int(3),
                ],
            ],
        }
    );
}

proptest! {
    #[test]
    fn template_expansion_never_panics(
        tpl in "[a-zA-Z0-9\\{\\}:_\\-\\n ]{0,160}",
        title in "[a-zA-Z0-9 _\\-]{0,40}"
    ) {
        let ctx = TemplateContext::new(title, "2026-12-09", "12:00");
        let _ = expand_template(&tpl, &ctx);
    }

    #[test]
    fn doctor_and_publish_never_panic_on_adversarial_markdown(
        body_a in "([a-zA-Z0-9#\\[\\]\\(\\)\\|`~>\\-:\"'{}\n ]{0,200})",
        body_b in "([a-zA-Z0-9#\\[\\]\\(\\)\\|`~>\\-:\"'{}\n ]{0,200})",
    ) {
        let mut files = BTreeMap::new();
        files.insert("A.md".into(), body_a);
        files.insert("Sub/B.md".into(), body_b);
        let _ = doctor_vault(&files);
        let (_site, report) = publish_vault_in_memory(&files, &PublishConfig::default());
        prop_assert!(report.published_notes <= 2);
    }
}
