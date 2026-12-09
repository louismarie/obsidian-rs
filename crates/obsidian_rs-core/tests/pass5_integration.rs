#![forbid(unsafe_code)]

use obsidian_rs_core::{
    index_vault, parse_base, publish_vault_in_memory, render_base_view_to_html, start_server,
    start_vault_watch, BaseViewType, GraphAnalyticsConfig, PublishConfig, RenderOptions,
    ServerConfig, VaultError, VaultStore, WatchConfig, WatchEventKind, YamlValue,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static PASS5_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let seq = PASS5_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass5_{name}_{}_{}_{}",
        std::process::id(),
        nonce,
        seq
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn http_req(addr: SocketAddr, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect server");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let payload = body.unwrap_or("");
    let raw_req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(raw_req.as_bytes()).expect("write request");
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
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
fn base_filters_formulas_views_group_by_and_sqlite_store() {
    let dir = temp_dir("base_sqlite");
    fs::create_dir_all(dir.join("Catalog")).expect("mkdir Catalog");
    fs::create_dir_all(dir.join("Archive")).expect("mkdir Archive");

    fs::write(
        dir.join("Catalog/WidgetA.md"),
        "---\nstatus: active\nprice: 25\nqty: 4\ntags: [hardware, featured]\ncover: img/a.png\n---\n# Widget A\nRelated [[Hub]] and [[WidgetB]].\n",
    )
    .expect("write WidgetA");
    fs::write(
        dir.join("Catalog/WidgetB.md"),
        "---\nstatus: review\nprice: 15.5\nqty: 2\ntags: [hardware]\ncover: img/b.png\n---\n# Widget B\ncategory:: electronics\nLinks [[Hub]].\n",
    )
    .expect("write WidgetB");
    fs::write(
        dir.join("Catalog/WidgetC.md"),
        "---\nstatus: archived\nprice: 99\nqty: 10\ntags: [hardware, archived]\n---\n# Widget C\n",
    )
    .expect("write WidgetC");
    fs::write(
        dir.join("Hub.md"),
        "---\nstatus: active\n---\n# Hub\nCentral index.\n",
    )
    .expect("write Hub");

    let base_yaml = concat!(
        "filters:\n",
        "  and:\n",
        "    - file.inFolder(\"Catalog\")\n",
        "    - or:\n",
        "        - status == \"active\"\n",
        "        - status == \"review\"\n",
        "    - not:\n",
        "        - file.hasTag(\"archived\")\n",
        "formulas:\n",
        "  subtotal: price * qty\n",
        "  taxed: round(formula.subtotal * 1.1, 2)\n",
        "  links_n: file.links.length\n",
        "properties:\n",
        "  formula.taxed:\n",
        "    displayName: Total (Taxed)\n",
        "views:\n",
        "  - type: table\n",
        "    name: Active Inventory\n",
        "    order:\n",
        "      - file.name\n",
        "      - status\n",
        "      - formula.subtotal\n",
        "      - formula.taxed\n",
        "      - formula.links_n\n",
        "    sort:\n",
        "      - property: formula.subtotal\n",
        "        direction: DESC\n",
        "    limit: 10\n",
        "  - type: cards\n",
        "    name: Grouped Cards\n",
        "    image: cover\n",
        "    groupBy:\n",
        "      property: status\n",
        "      direction: ASC\n",
        "    order:\n",
        "      - file.name\n",
        "      - formula.taxed\n",
    );
    fs::write(dir.join("Inventory.base"), base_yaml).expect("write Inventory.base");

    let mut store = VaultStore::open(&dir).expect("open store");
    let stats = store.refresh().expect("refresh");
    assert_eq!(stats.total_notes, 4);
    assert_eq!(stats.total_bases, 1);

    // Table view via SQLite store
    let table = store
        .evaluate_base("Inventory.base", Some("Active Inventory"))
        .expect("eval table");
    assert_eq!(table.view_type, BaseViewType::Table);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0].file, "Catalog/WidgetA.md");
    assert_eq!(table.rows[1].file, "Catalog/WidgetB.md");
    assert_eq!(
        table.rows[0].values.get("formula.subtotal"),
        Some(&YamlValue::Int(100))
    );
    assert_eq!(
        table.rows[0].values.get("formula.taxed"),
        Some(&YamlValue::Float(110.0))
    );
    assert_eq!(
        table.rows[0].values.get("formula.links_n"),
        Some(&YamlValue::Int(2))
    );
    assert_eq!(table.column_labels[3], "Total (Taxed)");

    // Cards view with groupBy + HTML rendering
    let cards = store
        .evaluate_base("Inventory.base", Some("Grouped Cards"))
        .expect("eval cards");
    assert_eq!(cards.view_type, BaseViewType::Cards);
    assert_eq!(cards.groups.len(), 2);
    assert_eq!(cards.groups[0].key, "active");
    assert_eq!(cards.groups[1].key, "review");
    let html = render_base_view_to_html(&cards, &RenderOptions::default());
    assert!(html.contains("base-cards"));
    assert!(html.contains("base-card"));
    assert!(html.contains("img/a.png"));

    // Static publish includes .base page & embedded base rendering
    let mut mem_files = BTreeMap::new();
    mem_files.insert("Inventory.base".to_string(), base_yaml.to_string());
    mem_files.insert(
        "Dashboard.md".to_string(),
        "# Dashboard\n![[Inventory.base#Grouped Cards]]\n".to_string(),
    );
    mem_files.insert(
        "Catalog/WidgetA.md".to_string(),
        "---\nstatus: active\nprice: 25\nqty: 4\n---\n# Widget A\n".to_string(),
    );
    let (site, _rep) = publish_vault_in_memory(&mem_files, &PublishConfig::default());
    assert!(site.contains_key("Inventory.base.html"));
    let dash_html = site.get("Dashboard.html").expect("Dashboard.html");
    assert!(dash_html.contains("base-cards"));
    assert!(dash_html.contains("WidgetA"));

    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn base_rejects_direct_and_indirect_formula_cycles() {
    let self_cycle = "formulas:\n  a: formula.a + 1\n";
    let err1 = parse_base("Self.base", self_cycle).expect_err("self cycle must error");
    assert!(
        matches!(err1, VaultError::BaseFormulaCycle(_)),
        "got: {err1}"
    );

    let two_cycle = "formulas:\n  a: formula.b * 2\n  b: formula.a + 5\n";
    let err2 = parse_base("Two.base", two_cycle).expect_err("2-cycle must error");
    assert!(
        matches!(err2, VaultError::BaseFormulaCycle(_)),
        "got: {err2}"
    );

    let three_cycle = "formulas:\n  x: y + 1\n  y: z + 1\n  z: x + 1\n";
    let err3 = parse_base("Three.base", three_cycle).expect_err("3-cycle must error");
    assert!(
        matches!(err3, VaultError::BaseFormulaCycle(_)),
        "got: {err3}"
    );
}

#[test]
fn knowledge_graph_analytics_pagerank_clusters_bridges_and_shortest_path() {
    let mut files = BTreeMap::new();
    // Cluster 1: Authority hub backed by 3 spokes + bridge to Cluster 1b triangle
    files.insert(
        "Authority.md".into(),
        "---\ntags: [core]\n---\n# Authority\n[[Spoke1]]\n".into(),
    );
    files.insert(
        "Spoke1.md".into(),
        "---\ntags: [core]\n---\n[[Authority]] [[BridgeNode]]\n".into(),
    );
    files.insert(
        "Spoke2.md".into(),
        "---\ntags: [core]\n---\n[[Authority]]\n".into(),
    );
    files.insert(
        "Spoke3.md".into(),
        "---\ntags: [core]\n---\n[[Authority]] [[MissingIdea]]\n".into(),
    );
    files.insert(
        "BridgeNode.md".into(),
        "---\ntags: [rust]\n---\n[[TriA]]\n".into(),
    );
    files.insert(
        "TriA.md".into(),
        "---\ntags: [rust]\n---\n[[TriB]] [[TriC]]\n".into(),
    );
    files.insert(
        "TriB.md".into(),
        "---\ntags: [rust]\n---\n[[TriC]] [[TriA]]\n".into(),
    );
    files.insert(
        "TriC.md".into(),
        "---\ntags: [rust]\n---\n[[TriA]] [[TriB]] [[MissingIdea]]\n".into(),
    );
    // Cluster 2: Disjoint 2-note cluster
    files.insert(
        "DesignA.md".into(),
        "---\ntags: [design]\n---\n[[DesignB]]\n".into(),
    );
    files.insert(
        "DesignB.md".into(),
        "---\ntags: [design]\n---\n[[DesignA]]\n".into(),
    );
    // Orphan
    files.insert(
        "Lonely.md".into(),
        "---\ntags: [misc]\n---\nNo links.\n".into(),
    );

    let idx = index_vault(&files);
    let report = idx.graph_analytics(&GraphAnalyticsConfig::default());

    assert_eq!(report.node_count, 11);
    assert!((report.pagerank_sum - 1.0).abs() < 1e-6);
    // TriA is the entry point of a closed absorbing clique fed by Authority->Spoke1->BridgeNode->TriA,
    // so true power-iteration PageRank ranks TriA #1 and Authority above all of its spokes!
    assert_eq!(report.top_pagerank[0].path, "TriA.md");
    let scores: BTreeMap<&str, f64> = report
        .top_pagerank
        .iter()
        .map(|e| (e.path.as_str(), e.score))
        .collect();
    assert!(scores["TriA.md"] > scores["TriB.md"]);
    assert!(scores["Authority.md"] > scores["Spoke2.md"]);
    assert!(scores["Authority.md"] > scores["Spoke3.md"]);
    assert!(scores["Spoke1.md"] > scores["Spoke2.md"]);
    assert_eq!(report.cluster_count, 3);
    assert_eq!(report.largest_cluster_size, 8);
    assert_eq!(report.orphans, vec!["Lonely.md"]);

    // Bridges: (BridgeNode, Spoke1), (BridgeNode, TriA), (Authority, Spoke2), (Authority, Spoke3)
    let bridge_pairs: BTreeSet<(String, String)> = report
        .bridges
        .iter()
        .map(|b| (b.from.clone(), b.to.clone()))
        .collect();
    assert!(bridge_pairs.contains(&("BridgeNode.md".into(), "Spoke1.md".into())));
    assert!(bridge_pairs.contains(&("BridgeNode.md".into(), "TriA.md".into())));
    assert!(report
        .articulation_points
        .contains(&"BridgeNode.md".to_string()));
    assert!(report
        .articulation_points
        .contains(&"Spoke1.md".to_string()));

    // Unresolved links grouped
    assert_eq!(report.unresolved_links.len(), 1);
    assert_eq!(report.unresolved_links[0].target, "MissingIdea");
    assert_eq!(report.unresolved_links[0].count, 2);

    // Directed shortest path
    let sp = idx.shortest_path("Spoke2", "TriB", false);
    assert!(sp.found);
    assert_eq!(
        sp.path,
        vec![
            "Spoke2.md",
            "Authority.md",
            "Spoke1.md",
            "BridgeNode.md",
            "TriA.md",
            "TriB.md"
        ]
    );
    assert_eq!(sp.hops, 5);

    // Unreachable across clusters
    let no_path = idx.shortest_path("Authority.md", "DesignA.md", false);
    assert!(!no_path.found);
    assert!(no_path.path.is_empty());
}

#[test]
fn live_watch_daemon_and_serve_watch_sse_end_to_end() {
    let dir = temp_dir("watch_e2e");
    fs::write(
        dir.join("Seed.md"),
        "---\nprice: 10\nqty: 2\n---\n# Seed\nInitial content.\n",
    )
    .expect("write Seed.md");

    // 1. Standalone watch daemon syncing create, modify, rename, delete into SQLite WAL
    let mut wcfg = WatchConfig::new(&dir);
    wcfg.debounce_ms = 35;
    let daemon = start_vault_watch(wcfg).expect("start watch daemon");
    assert_eq!(daemon.initial_stats().total_notes, 1);

    // Create a new note + a .base file
    fs::write(
        dir.join("Fresh.md"),
        "---\nprice: 50\nqty: 3\n---\n# Fresh\nUnique token watch_daemon_alpha_99.\n",
    )
    .expect("write Fresh.md");
    fs::write(
        dir.join("Prices.base"),
        "formulas:\n  total: price * qty\nviews:\n  - type: table\n    name: All\n    order: [file.name, formula.total]\n",
    )
    .expect("write Prices.base");

    let mut seen = BTreeSet::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < deadline && seen.len() < 2 {
        if let Some(batch) = daemon.recv_timeout(Duration::from_millis(200)) {
            for ev in batch.events {
                seen.insert((ev.event, ev.path));
            }
        }
    }
    assert!(
        seen.contains(&(WatchEventKind::NoteUpdated, "Fresh.md".to_string())),
        "seen={seen:?}"
    );
    assert!(
        seen.contains(&(WatchEventKind::BaseUpdated, "Prices.base".to_string())),
        "seen={seen:?}"
    );

    // Delete Seed.md and wait for note_deleted
    fs::remove_file(dir.join("Seed.md")).expect("delete Seed.md");
    let del_deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < del_deadline
        && !seen.contains(&(WatchEventKind::NoteDeleted, "Seed.md".to_string()))
    {
        if let Some(batch) = daemon.recv_timeout(Duration::from_millis(200)) {
            for ev in batch.events {
                seen.insert((ev.event, ev.path));
            }
        }
    }
    assert!(
        seen.contains(&(WatchEventKind::NoteDeleted, "Seed.md".to_string())),
        "seen={seen:?}"
    );
    daemon.shutdown();

    // Verify SQLite WAL persisted all incremental updates without calling refresh()
    let store = VaultStore::open(&dir).expect("reopen store");
    assert_eq!(store.note_count(), 1);
    assert_eq!(store.base_count(), 1);
    let hits = store
        .search_fts("watch_daemon_alpha_99", 10)
        .expect("fts search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "Fresh.md");
    let base_res = store.evaluate_base("Prices.base", None).expect("eval base");
    assert_eq!(base_res.rows.len(), 1);
    assert_eq!(
        base_res.rows[0].values.get("formula.total"),
        Some(&YamlValue::Int(150))
    );
    drop(store);

    // 2. Live `serve --watch` pushing granular SSE events (`note_updated`, `base_updated`, `note_deleted`)
    let mut scfg = ServerConfig::new(&dir, 0);
    scfg.watch = true;
    scfg.debounce_ms = 35;
    let handle = start_server(scfg).expect("start serve --watch");
    let addr = handle.addr();

    // Verify new HTTP API routes
    let (st_bases, body_bases) = http_req(addr, "GET", "/api/bases", None);
    assert_eq!(st_bases, 200);
    assert!(body_bases.contains("Prices.base"));

    let (st_eval, body_eval) = http_req(addr, "GET", "/api/bases/Prices.base", None);
    assert_eq!(st_eval, 200);
    assert!(body_eval.contains("150"));

    let (st_ga, body_ga) = http_req(addr, "GET", "/api/graph/analytics", None);
    assert_eq!(st_ga, 200);
    assert!(body_ga.contains("top_pagerank"));

    // Subscribe to SSE expecting 3 granular events: note_updated, base_updated, note_deleted
    let sse_handle = std::thread::spawn(move || -> String {
        let mut stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect sse");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let req = format!(
            "GET /api/events?max_events=3 HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write sse");
        let mut buf = String::new();
        let _ = stream.read_to_string(&mut buf);
        buf
    });
    std::thread::sleep(Duration::from_millis(80));

    fs::write(dir.join("LiveNew.md"), "# Live New\nHello SSE!\n").expect("write LiveNew.md");
    std::thread::sleep(Duration::from_millis(120));
    fs::write(
        dir.join("Prices.base"),
        "formulas:\n  total: price * qty + 1\nviews:\n  - type: table\n    name: All\n    order: [file.name, formula.total]\n",
    )
    .expect("update Prices.base");
    std::thread::sleep(Duration::from_millis(120));
    fs::remove_file(dir.join("LiveNew.md")).expect("delete LiveNew.md");

    let sse_raw = sse_handle.join().expect("join sse");
    assert!(sse_raw.contains("event: note_updated"), "sse={sse_raw}");
    assert!(sse_raw.contains("event: base_updated"), "sse={sse_raw}");
    assert!(sse_raw.contains("event: note_deleted"), "sse={sse_raw}");

    handle.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn fuzz_base_yaml_and_formulas_never_panic(raw in ".*") {
        let mut files = BTreeMap::new();
        files.insert("A.md".to_string(), "---\nprice: 10\nqty: 2\nstatus: active\n---\n# A\n[[B]]\n".to_string());
        files.insert("B.md".to_string(), "---\nprice: 0\nqty: 5\n---\n# B\n".to_string());
        let idx = index_vault(&files);
        let _ = parse_base("Fuzz.base", &raw);
        let _ = idx.evaluate_base_yaml("Fuzz.base", &raw, None);

        // Also fuzz expression directly inside a formula & filter
        let wrapped = format!(
            "filters:\n  and:\n    - \"{}\"\nformulas:\n  f1: \"{}\"\n",
            raw.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " "),
            raw.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " "),
        );
        let _ = idx.evaluate_base_yaml("Wrap.base", &wrapped, None);
    }

    #[test]
    fn fuzz_graph_analytics_invariants_hold(
        n in 1usize..22,
        edges in prop::collection::vec((0usize..22, 0usize..22), 0..45)
    ) {
        let mut files = BTreeMap::new();
        let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        for (u, v) in edges {
            let su = u % n;
            let sv = v % n;
            adj[su].insert(sv);
        }
        for (u, outs) in adj.iter().enumerate() {
            let mut body = format!("# N{u}\n");
            for &v in outs {
                body.push_str(&format!("[[N{v}]] "));
            }
            files.insert(format!("N{u}.md"), body);
        }

        let idx = index_vault(&files);
        let report = idx.graph_analytics(&GraphAnalyticsConfig {
            top_n: n,
            ..GraphAnalyticsConfig::default()
        });

        // 1. PageRank probability mass conservation & non-negativity
        prop_assert_eq!(report.node_count, n);
        prop_assert!((report.pagerank_sum - 1.0).abs() < 1e-5, "sum={}", report.pagerank_sum);
        for pr in &report.top_pagerank {
            prop_assert!(pr.score >= 0.0 && pr.score.is_finite());
        }

        // 2. Connected components partition all nodes cleanly
        let mut seen_nodes = BTreeSet::new();
        for cl in &report.clusters {
            prop_assert_eq!(cl.size, cl.nodes.len());
            for node in &cl.nodes {
                prop_assert!(seen_nodes.insert(node.clone()));
            }
        }
        prop_assert_eq!(seen_nodes.len(), n);

        // 3. Shortest path hops correspond to real directed edges
        let sp = idx.shortest_path("N0.md", &format!("N{}.md", n - 1), false);
        if sp.found {
            prop_assert_eq!(sp.hops + 1, sp.path.len());
            for pair in sp.path.windows(2) {
                let outs = idx.graph.outgoing_links.get(&pair[0]);
                prop_assert!(outs.is_some_and(|s| s.contains(&pair[1])));
            }
        }

        // 4. Removing any reported bridge strictly increases connected component count
        for bridge in &report.bridges {
            let mut reduced_files = BTreeMap::new();
            for (u, outs) in adj.iter().enumerate() {
                let u_name = format!("N{u}.md");
                let mut body = format!("# N{u}\n");
                for &v in outs {
                    let v_name = format!("N{v}.md");
                    let is_removed = (u_name == bridge.from && v_name == bridge.to)
                        || (u_name == bridge.to && v_name == bridge.from);
                    if !is_removed {
                        body.push_str(&format!("[[N{v}]] "));
                    }
                }
                reduced_files.insert(u_name, body);
            }
            let reduced_idx = index_vault(&reduced_files);
            let reduced_report = reduced_idx.graph_analytics(&GraphAnalyticsConfig::default());
            prop_assert_eq!(
                reduced_report.cluster_count,
                report.cluster_count + 1,
                "removing bridge {:?} should split component",
                bridge
            );
        }
    }
}
