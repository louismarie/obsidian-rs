#![forbid(unsafe_code)]

use obsidian_rs_core::{
    index_directory, index_vault, is_safe_url, parse_dataview_query, parse_note,
    publish_vault_in_memory, rename_note_in_vault, render_note_to_html,
    resolve_confined_vault_path, sanitize_html, start_server, validate_safe_vault_rel_path,
    DataviewResult, PublishConfig, RenderOptions, ServerConfig, VaultStore, YamlValue,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static PASS4_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let seq = PASS4_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass4_{name}_{}_{}_{}",
        std::process::id(),
        nonce,
        seq
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn http_raw(addr: SocketAddr, raw_request: &str) -> (u16, BTreeMap<String, String>, String) {
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect server");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.write_all(raw_request.as_bytes());
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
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
fn inline_fields_and_obsidian_tasks_emoji_metadata_indexed_into_sqlite() {
    let dir = temp_dir("sqlite_inline_tasks");
    fs::write(
        dir.join("Release.md"),
        concat!(
            "---\n",
            "project: Core\n",
            "tags: [release]\n",
            "---\n",
            "status:: done\n",
            "**stage**:: beta\n",
            "Context [priority:: high] (owner:: alice)\n",
            "- [ ] Ship v1 📅 2026-12-15 ⏫ 🔁 every week #release\n",
            "- [ ] Polish docs ⏳ 2026-12-10 🛫 2026-12-01 ➕ 2026-11-20 🔼 #docs\n",
            "- [x] Cut RC1 📅 2026-12-05 ✅ 2026-12-04 🔻 #release\n",
        ),
    )
    .expect("write Release.md");

    let mut store = VaultStore::open(&dir).expect("open store");
    let stats = store.refresh().expect("refresh");
    assert_eq!(stats.added_or_updated, 1);

    let stored = store
        .get_stored_note("Release.md")
        .expect("get_stored_note")
        .expect("row exists");
    assert!(stored.inline_fields_json.contains("\"status\":\"done\""));
    assert!(stored.inline_fields_json.contains("\"priority\":\"high\""));
    assert!(stored.inline_fields_json.contains("\"owner\":\"alice\""));
    assert!(stored.inline_fields_json.contains("\"stage\":\"beta\""));

    let owner_rows = store
        .query_fields(Some("owner"), Some("alice"))
        .expect("query_fields");
    assert_eq!(owner_rows.len(), 1);
    assert_eq!(owner_rows[0].source, "inline");

    let open_high = store
        .query_tasks(Some(false), Some("high"), Some("2026-12-15"))
        .expect("query_tasks");
    assert_eq!(open_high.len(), 1);
    assert_eq!(open_high[0].due.as_deref(), Some("2026-12-15"));
    assert_eq!(open_high[0].priority.as_deref(), Some("high"));
    assert_eq!(open_high[0].recurrence.as_deref(), Some("every week"));
    assert!(open_high[0].tags.contains(&"release".to_string()));

    let dv = store
        .execute_dataview(
            r#"TASK FROM #release WHERE !completed AND priority = "high" AND due <= "2026-12-15" SORT due ASC"#,
        )
        .expect("store dataview");
    if let DataviewResult::Task { tasks } = dv {
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].text.contains("Ship v1"));
        assert_eq!(tasks[0].due.as_deref(), Some("2026-12-15"));
        assert_eq!(tasks[0].priority.as_deref(), Some("high"));
    } else {
        panic!("expected Task result");
    }

    // Verify file.mtime works from disk & SQLite
    let idx = index_directory(&dir).expect("index_directory");
    let mtime_res = idx
        .query_dataview(
            r#"TABLE file.name, file.mtime WHERE file.mtime >= "2020-01-01" SORT file.mtime DESC"#,
        )
        .expect("mtime dataview");
    if let DataviewResult::Table { rows, .. } = mtime_res {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], YamlValue::String("Release".into()));
    } else {
        panic!("expected Table result");
    }

    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn heading_and_block_transclusions_and_strict_cycle_detection() {
    let mut files = BTreeMap::new();
    files.insert(
        "Spec.md".into(),
        concat!(
            "# Overview\n",
            "Top overview line.\n\n",
            "## Architecture\n",
            "Core engine details.\n\n",
            "### Storage\n",
            "SQLite FTS5 layer.\n\n",
            "## Unrelated\n",
            "Should NOT appear in Architecture embed.\n\n",
            "Critical latency metric is 0.4ms. ^metric-1\n\n",
            "| Col | Val |\n",
            "| --- | --- |\n",
            "| QPS | 50k |\n",
            "^bench-tbl\n",
        )
        .into(),
    );
    files.insert(
        "Host.md".into(),
        "![[Spec#Architecture]]\n\n![[Spec#^metric-1]]\n\n![[Spec#^bench-tbl]]\n".into(),
    );
    files.insert("CycleA.md".into(), "# A\n![[CycleB]]\n".into());
    files.insert("CycleB.md".into(), "# B\n![[CycleA]]\n".into());

    let idx = index_vault(&files);
    let host_html =
        render_note_to_html(&idx.notes["Host.md"], Some(&idx), &RenderOptions::default());
    assert!(host_html.contains("heading-embed"));
    assert!(host_html.contains("Core engine details."));
    assert!(host_html.contains("SQLite FTS5 layer."));
    assert!(!host_html.contains("Should NOT appear in Architecture embed."));
    assert!(host_html.contains("block-embed"));
    assert!(host_html.contains("Critical latency metric is 0.4ms."));
    assert!(host_html.contains("<td>50k</td>"));

    let cyc_html = render_note_to_html(
        &idx.notes["CycleA.md"],
        Some(&idx),
        &RenderOptions::default(),
    );
    assert!(cyc_html.contains("embed-cycle"));
    assert!(cyc_html.contains("data-cycle=\"true\""));
    assert!(cyc_html.contains("CycleA.md → CycleB.md → CycleA.md"));

    // Verify publish static site ALSO renders exact heading/block embeds + cycle markers cleanly
    let (site, _) = publish_vault_in_memory(&files, &PublishConfig::default());
    let pub_host = &site["Host.html"];
    assert!(pub_host.contains("Core engine details."));
    assert!(!pub_host.contains("Should NOT appear in Architecture embed."));
    assert!(pub_host.contains("Critical latency metric is 0.4ms."));
    let pub_cyc = &site["CycleA.html"];
    assert!(pub_cyc.contains("embed-cycle"));
}

#[test]
fn xss_sanitization_neutralizes_scripts_handlers_iframes_objects_and_bad_schemes() {
    let dirty = concat!(
        "<p onclick=\"alert(1)\" onmouseover=evil()>Hello</p>",
        "<ScRiPt>alert('xss')</ScRiPt>",
        "<iframe src=\"https://evil.test\">frame</iframe>",
        "<object data=\"evil.swf\">obj</object>",
        "<embed src=\"evil.swf\">",
        "<a href=\"javascript:alert(1)\" onclick=\"bad()\">Link1</a>",
        "<a href=\"java&#x09;script:alert(1)\">Link2</a>",
        "<a href=\"vbscript:msgbox(1)\">Link3</a>",
        "<a href=\"data:text/html,<script>alert(1)</script>\">Link4</a>",
        "<img src=\"x\" onerror=\"alert(1)\">",
        "<a href=\"https://example.com/ok\">Safe</a>",
    );
    let clean = sanitize_html(dirty);
    let lower = clean.to_ascii_lowercase();
    assert!(!lower.contains("<script"));
    assert!(!lower.contains("<iframe"));
    assert!(!lower.contains("<object"));
    assert!(!lower.contains("<embed"));
    assert!(!lower.contains("onclick"));
    assert!(!lower.contains("onmouseover"));
    assert!(!lower.contains("onerror"));
    assert!(!lower.contains("javascript:"));
    assert!(!lower.contains("vbscript:"));
    assert!(!lower.contains("data:text/html"));
    assert!(clean.contains("Hello"));
    assert!(clean.contains("href=\"https://example.com/ok\""));

    assert!(!is_safe_url("javascript:alert(1)"));
    assert!(!is_safe_url("  JaVa\tScRiPt:alert(1)"));
    assert!(!is_safe_url("&#106;avascript:alert(1)"));
    assert!(!is_safe_url("vbscript:msgbox(1)"));
    assert!(!is_safe_url("data:text/html;base64,PHNjcmlwdD4="));
    assert!(is_safe_url("https://example.com/docs"));
    assert!(is_safe_url("/note/Hello.md#intro"));
}

#[test]
fn http_412_413_and_symlink_confinement_security() {
    let vault = temp_dir("sec_vault");
    let outside = temp_dir("sec_outside");
    fs::write(vault.join("Safe.md"), "# Safe\nInitial.\n").expect("write safe");
    fs::write(outside.join("secret.md"), "SUPER_SECRET_DATA").expect("write secret");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.join("secret.md"), vault.join("escape.md")).expect("symlink file");
        symlink(&outside, vault.join("escape_dir")).expect("symlink dir");
    }

    assert!(validate_safe_vault_rel_path("/etc/passwd").is_err());
    assert!(validate_safe_vault_rel_path("../secret.md").is_err());
    assert!(validate_safe_vault_rel_path("a/../../b.md").is_err());
    assert!(validate_safe_vault_rel_path("bad\0name.md").is_err());
    assert!(validate_safe_vault_rel_path("C:\\Windows\\win.ini").is_err());
    #[cfg(unix)]
    {
        assert!(resolve_confined_vault_path(&vault, "escape.md").is_err());
        assert!(resolve_confined_vault_path(&vault, "escape_dir/pwn.md").is_err());
        assert!(rename_note_in_vault(&vault, "Safe.md", "escape_dir/moved.md", false).is_err());
    }

    let mut cfg = ServerConfig::new(&vault, 0);
    cfg.watch_interval_ms = 0;
    let handle = start_server(cfg).expect("start server");
    let addr = handle.addr();

    // 413 Payload Too Large (Content-Length > 2 MiB)
    let (st_413, _, _) = http_raw(
        addr,
        &format!(
            "PUT /api/note/Safe.md HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 3000000\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st_413, 413);

    // 400 on invalid Content-Length
    let (st_400, _, _) = http_raw(
        addr,
        &format!(
            "PUT /api/note/Safe.md HTTP/1.1\r\nHost: {addr}\r\nContent-Length: notanumber\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st_400, 400);

    // 412 Precondition Failed on stale If-Match
    let body = r#"{"content":"updated"}"#;
    let (st_412, _, _) = http_raw(
        addr,
        &format!(
            "PUT /api/note/Safe.md HTTP/1.1\r\nHost: {addr}\r\nIf-Match: \"stale\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(st_412, 412);

    // 400/403 on NUL byte, absolute path, traversal, and escaping symlinks
    let (st_nul, _, _) = http_raw(
        addr,
        &format!("GET /api/note/Safe%00.md HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(matches!(st_nul, 400 | 403));

    let (st_abs, _, _) = http_raw(
        addr,
        &format!("GET /api/note//etc/passwd HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(matches!(st_abs, 400 | 403));

    #[cfg(unix)]
    {
        let (st_sym_get, _, body_sym) = http_raw(
            addr,
            &format!(
                "GET /api/note/escape.md HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(st_sym_get, 403);
        assert!(!body_sym.contains("SUPER_SECRET_DATA"));

        let (st_sym_put, _, _) = http_raw(
            addr,
            &format!(
                "PUT /api/note/escape_dir/pwn.md HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st_sym_put, 403);
        assert!(!outside.join("pwn.md").exists());
        assert_eq!(
            fs::read_to_string(outside.join("secret.md")).expect("secret intact"),
            "SUPER_SECRET_DATA"
        );
    }

    handle.shutdown();
    let _ = fs::remove_dir_all(&vault);
    let _ = fs::remove_dir_all(&outside);
}

proptest! {
    #[test]
    fn fuzz_dql_parser_and_eval_never_panics(q in "[a-zA-Z0-9_#\"'\\[\\]\\(\\)\\.,=!<>+\\-*/ \n]{0,160}") {
        let mut files = BTreeMap::new();
        files.insert("A.md".into(), "---\nstatus: active\npriority: 2\n---\nstatus:: done\n- [ ] Task 📅 2026-12-15 ⏫ #work\n".into());
        let idx = index_vault(&files);
        let _ = parse_dataview_query(&q);
        let _ = idx.query_dataview(&q);
    }

    #[test]
    fn fuzz_markdown_inline_fields_and_transclusions_never_panic_or_loop(
        a in "([a-zA-Z0-9#\\[\\]\\(\\)\\^!\\|:\\-\\*📅⏫🔁 \n]{0,180})",
        b in "([a-zA-Z0-9#\\[\\]\\(\\)\\^!\\|:\\-\\*📅⏫🔁 \n]{0,180})",
    ) {
        let _ = parse_note("Fuzz.md", &a);
        let mut files = BTreeMap::new();
        files.insert("A.md".into(), format!("{a}\n![[B]]\n![[B#Sec]]\n![[B#^b1]]"));
        files.insert("B.md".into(), format!("# Sec\n{b} ^b1\n![[A]]"));
        let idx = index_vault(&files);
        let html = render_note_to_html(&idx.notes["A.md"], Some(&idx), &RenderOptions::default());
        prop_assert!(!html.to_ascii_lowercase().contains("<script"));
    }

    #[test]
    fn fuzz_xss_sanitizer_blocks_dangerous_payloads(
        prefix in "[a-zA-Z0-9 ]{0,40}",
        payload in prop_oneof![
            Just("<script>alert(1)</script>"),
            Just("<ScRiPt src=x>evil()</ScRiPt>"),
            Just("<iframe src=\"javascript:alert(1)\"></iframe>"),
            Just("<object data=\"evil.swf\"></object>"),
            Just("<img src=x onerror=alert(1)>"),
            Just("<a href=\"javascript:alert(1)\" onclick=\"evil()\">x</a>"),
            Just("<a href=\"vbscript:msgbox(1)\">x</a>"),
            Just("<a href=\"data:text/html,<script>alert(1)</script>\">x</a>"),
        ],
        suffix in "[a-zA-Z0-9 ]{0,40}",
    ) {
        let raw = format!("{prefix}{payload}{suffix}");
        let cleaned = sanitize_html(&raw);
        let lower = cleaned.to_ascii_lowercase();
        prop_assert!(!lower.contains("<script"));
        prop_assert!(!lower.contains("<iframe"));
        prop_assert!(!lower.contains("<object"));
        prop_assert!(!lower.contains("onerror="));
        prop_assert!(!lower.contains("onclick="));
        prop_assert!(!lower.contains("javascript:"));
        prop_assert!(!lower.contains("vbscript:"));
        prop_assert!(!lower.contains("data:text/html"));
    }

    #[test]
    fn fuzz_adversarial_paths_always_confined(
        raw in "[a-zA-Z0-9\\./\\\\:\\x00\\-_ ]{0,80}"
    ) {
        if let Ok(safe) = validate_safe_vault_rel_path(&raw) {
            prop_assert!(!safe.is_empty());
            prop_assert!(!safe.starts_with('/'));
            prop_assert!(!safe.contains('\0'));
            prop_assert!(!safe.contains('\\'));
            for seg in safe.split('/') {
                prop_assert!(!seg.is_empty());
                prop_assert!(seg != ".");
                prop_assert!(seg != "..");
                prop_assert!(!seg.starts_with('.'));
            }
        }
    }
}
