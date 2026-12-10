#![forbid(unsafe_code)]

use obsidian_rs_core::{
    apply_link_suggestions_in_memory, clip_html_file, clip_html_to_ofm, find_similar_notes,
    hybrid_semantic_search, hybrid_semantic_search_with_store, index_directory, index_vault,
    parse_note, start_server, start_vault_api, start_vault_api_in_memory, suggest_links,
    suggest_links_in_vault, ClipOptions, LinkSuggestionKind, SemanticIndex, SemanticSearchConfig,
    ServerConfig, SimilarNotesConfig, SuggestLinksConfig, VaultApiConfig, VaultStore,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(prefix: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass11_{prefix}_{}_{}_{}",
        std::process::id(),
        nanos,
        n
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn http_req(addr: SocketAddr, raw: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream.write_all(raw.as_bytes()).expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read response");
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

#[test]
fn hybrid_bm25_fts5_and_tfidf_bigram_rrf_on_disk_vault() {
    let dir = make_temp_dir("hybrid_fts5");
    fs::write(
        dir.join("Vector Search.md"),
        "---\ntags: [search, ir]\n---\n# Vector Search\nTF-IDF cosine similarity and reciprocal rank fusion improve hybrid semantic search accuracy.\n",
    )
    .expect("write");
    fs::write(
        dir.join("Full Text BM25.md"),
        "---\ntags: [search, sqlite]\n---\n# Full Text BM25\nSQLite FTS5 uses BM25 lexical ranking for sub-millisecond full text queries.\n",
    )
    .expect("write");
    fs::write(
        dir.join("Gardening.md"),
        "# Gardening\nPlant tomatoes and basil in warm spring soil with compost.\n",
    )
    .expect("write");

    let mut store = VaultStore::open(&dir).expect("open store");
    let _ = store.refresh().expect("refresh");
    let idx = store.load_vault_index().expect("load index");

    let hits = hybrid_semantic_search_with_store(
        &idx,
        Some(&store),
        "reciprocal rank fusion semantic search",
        &SemanticSearchConfig::default(),
    )
    .expect("hybrid search");
    assert!(!hits.is_empty());
    assert_eq!(hits[0].path, "Vector Search.md");
    assert!(hits[0].rrf_score > 0.0);
    assert!(hits[0].bm25_rank.is_some());
    assert!(hits[0].tfidf_rank.is_some());
    assert!(hits[0].tfidf_cosine.unwrap_or(0.0) > 0.0);
    assert!(!hits[0].shared_concepts.is_empty());
    assert!(hits.iter().all(|h| h.path != "Gardening.md"));

    // Punctuation-heavy query falls back smoothly without FTS5 syntax failure
    let punct_hits = hybrid_semantic_search_with_store(
        &idx,
        Some(&store),
        "BM25: sub-millisecond (SQLite)?",
        &SemanticSearchConfig::default(),
    )
    .expect("punct query");
    assert!(!punct_hits.is_empty());
    assert_eq!(punct_hits[0].path, "Full Text BM25.md");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn suggest_links_disk_apply_is_safe_and_idempotent() {
    let dir = make_temp_dir("suggest_disk");
    fs::write(
        dir.join("Knowledge Graph.md"),
        "---\naliases: [KG Architecture]\ntags: [pkm]\n---\n# Knowledge Graph\nNodes, edges, and PageRank connect notes.\n",
    )
    .expect("write");
    fs::write(
        dir.join("Research Log.md"),
        "---\ntitle: Knowledge Graph\n---\n# Research Log\nToday we improved KG Architecture with local embeddings.\n\n```md\nKnowledge Graph inside fenced code stays untouched.\n```\nInline `Knowledge Graph` and $Knowledge Graph$ and %% Knowledge Graph %% stay untouched.\n",
    )
    .expect("write");

    let cfg = SuggestLinksConfig::default();
    let dry = suggest_links_in_vault(&dir, &cfg, false).expect("dry run");
    assert!(dry.dry_run);
    assert!(dry.applied_count >= 1);
    assert!(dry
        .report
        .suggestions
        .iter()
        .any(|s| s.source_path == "Research Log.md"
            && s.target_path == "Knowledge Graph.md"
            && matches!(
                s.kind,
                LinkSuggestionKind::UnlinkedMention | LinkSuggestionKind::MentionAndSemantic
            )));

    let applied = suggest_links_in_vault(&dir, &cfg, true).expect("apply");
    assert!(!applied.dry_run);
    let updated = fs::read_to_string(dir.join("Research Log.md")).expect("read");
    assert!(updated.contains("[[Knowledge Graph|KG Architecture]]"));
    assert!(updated.starts_with("---\ntitle: Knowledge Graph\n---\n"));
    assert!(updated.contains("Knowledge Graph inside fenced code stays untouched."));
    assert!(updated.contains("Inline `Knowledge Graph`"));
    assert!(updated.contains("$Knowledge Graph$"));
    assert!(updated.contains("%% Knowledge Graph %%"));

    // Idempotent second run produces zero suggestions for Research Log -> Knowledge Graph
    let second = suggest_links_in_vault(&dir, &cfg, false).expect("second");
    assert!(!second
        .report
        .suggestions
        .iter()
        .any(|s| { s.source_path == "Research Log.md" && s.target_path == "Knowledge Graph.md" }));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn clip_html_file_roundtrip_and_live_vault_api_end_to_end() {
    let dir = make_temp_dir("clip_and_serve");
    let html_path = dir.join("article.html");
    let vault_dir = dir.join("vault");
    fs::create_dir_all(&vault_dir).expect("vault dir");

    fs::write(
        &html_path,
        r#"<!DOCTYPE html>
<html>
<head>
  <meta property="og:title" content="Local Semantic Indexing">
  <meta name="author" content="Grace Hopper">
  <meta property="article:published_time" content="2026-05-20T09:00:00Z">
  <meta name="keywords" content="Rust, Search, Local-First">
  <script>alert("pwned")</script>
</head>
<body>
  <nav><a href="/nav">Skip Me</a></nav>
  <article>
    <h1>Local Semantic Indexing</h1>
    <p>Combining <mark>BM25</mark> with TF-IDF cosine vectors powers Retrieval Engine discovery.</p>
    <pre><code class="language-rust">let score = cosine(a, b);</code></pre>
    <table>
      <thead><tr><th align="left">Method</th><th align="right">Latency</th></tr></thead>
      <tbody><tr><td>Hybrid RRF</td><td>0.8ms</td></tr></tbody>
    </table>
    <blockquote data-callout="tip" data-callout-title="Local First">
      <p>Zero API keys required.</p>
    </blockquote>
    <a href="javascript:alert(1)">Bad Link</a>
    <img src="/images/diagram.png" alt="Diagram">
  </article>
  <footer>Footer Noise</footer>
</body>
</html>"#,
    )
    .expect("write html");

    let clipped_md = vault_dir.join("Local Semantic Indexing.md");
    let clip_res = clip_html_file(
        &html_path,
        Some(&clipped_md),
        &ClipOptions {
            source_url: Some("https://docs.example.org/posts/semantic".to_string()),
            clipped_date: Some("2026-12-10".to_string()),
            ..ClipOptions::default()
        },
    )
    .expect("clip html");

    assert_eq!(clip_res.frontmatter.title, "Local Semantic Indexing");
    assert_eq!(clip_res.code_blocks_count, 1);
    assert_eq!(clip_res.tables_count, 1);
    assert_eq!(clip_res.stripped_dangerous_urls, 1);
    assert!(!clip_res.markdown.contains("alert("));
    assert!(clip_res
        .markdown
        .contains("![Diagram](https://docs.example.org/images/diagram.png)"));

    // Parsed cleanly by obsidian-rs parser
    let parsed = parse_note("Local Semantic Indexing.md", &clip_res.markdown);
    assert!(parsed.tags.contains("rust"));
    assert!(parsed.tags.contains("local-first"));

    // Add a companion note in the vault and auto-link via suggest-links
    fs::write(
        vault_dir.join("Retrieval Engine.md"),
        "---\ntags: [rust, search]\n---\n# Retrieval Engine\nHybrid BM25 and TF-IDF cosine similarity ranking with local vectors.\n",
    )
    .expect("write companion");

    let apply_res =
        suggest_links_in_vault(&vault_dir, &SuggestLinksConfig::default(), true).expect("apply");
    assert!(apply_res.applied_count >= 1);

    // Start live read-only HTTP API on ephemeral port 0
    let mut api = start_vault_api(VaultApiConfig::new(&vault_dir, 0)).expect("start api");
    let addr = api.addr();
    assert!(addr.port() > 0);

    let (st, _, body) = http_req(addr, "GET /api/health HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(st, 200);
    let health: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(health["note_count"], 2);
    assert_eq!(health["read_only"], true);

    let (st, _, body) = http_req(
        addr,
        "GET /api/note/Local%20Semantic%20Indexing.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert_eq!(st, 200);
    let note_json: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert!(!note_json["html"].as_str().unwrap_or("").contains("<script"));
    assert_eq!(note_json["similar"][0]["path"], "Retrieval Engine.md");

    let (st, _, body) = http_req(
        addr,
        "GET /api/search?q=BM25+cosine+vectors&hybrid=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert_eq!(st, 200);
    let search_json: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(search_json["mode"], "hybrid");
    assert!(search_json["count"].as_u64().unwrap_or(0) >= 1);

    let (st, _, body) = http_req(addr, "GET /api/graph HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(st, 200);
    let graph_json: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(graph_json["nodes"].as_array().map(Vec::len), Some(2));
    assert!(graph_json["pagerank"]
        .as_array()
        .is_some_and(|a| a.len() == 2));

    let (st, _, body) = http_req(addr, "GET /api/stats HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(st, 200);
    let stats_json: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(stats_json["note_count"], 2);

    // Also test upgraded full server.rs in read_only mode
    api.shutdown();
    let mut scfg = ServerConfig::new(&vault_dir, 0);
    scfg.read_only = true;
    scfg.watch_interval_ms = 0;
    let srv = start_server(scfg).expect("start full server read_only");
    let (st, _, _) = http_req(
        srv.addr(),
        "GET /api/stats HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert_eq!(st, 200);
    let (st, _, _) = http_req(
        srv.addr(),
        "POST /api/note HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    );
    assert_eq!(st, 405);
    srv.shutdown();

    let _ = index_directory(&vault_dir).expect("reindex");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn in_memory_api_rejects_traversal_variants() {
    let mut files = BTreeMap::new();
    files.insert("Safe.md".to_string(), "# Safe\nHello.\n".to_string());
    let mut api = start_vault_api_in_memory(&files, 0).expect("api");
    for bad in [
        "GET /api/note/../secret.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "GET /api/note/%2e%2e/secret.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "GET /api/note/%252e%252e/secret.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "GET /api/note/foo%5c..%5cbar.md HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "GET /api/similar/../../etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
    ] {
        let (st, _, _) = http_req(api.addr(), bad);
        assert_eq!(st, 403, "expected 403 for {bad}");
    }
    api.shutdown();
}

proptest! {
    #[test]
    fn hybrid_rrf_and_similar_invariants_hold(
        doc_a in "[a-zA-Z0-9 ]{0,100}",
        doc_b in "[a-zA-Z0-9 ]{0,100}",
        doc_c in "[a-zA-Z0-9 ]{0,100}",
        query in "[a-zA-Z0-9 ]{0,40}",
    ) {
        let mut files = BTreeMap::new();
        files.insert("DocA.md".to_string(), doc_a);
        files.insert("DocB.md".to_string(), doc_b);
        files.insert("DocC.md".to_string(), doc_c);
        let idx = index_vault(&files);
        let sem = SemanticIndex::build(&idx);

        // Cosine symmetry & [0, 1] bounds
        for (p1, p2) in [("DocA.md", "DocB.md"), ("DocB.md", "DocC.md"), ("DocA.md", "DocC.md")] {
            let s12 = sem.cosine_similarity(p1, p2);
            let s21 = sem.cosine_similarity(p2, p1);
            prop_assert_eq!(s12, s21);
            prop_assert!((0.0..=1.0).contains(&s12));
        }

        // Hybrid RRF scores are non-negative, finite, and strictly non-increasing
        let hits = hybrid_semantic_search(&idx, &query, &SemanticSearchConfig::default());
        for w in hits.windows(2) {
            prop_assert!(w[0].rrf_score >= w[1].rrf_score);
        }
        for h in &hits {
            prop_assert!(h.rrf_score.is_finite() && h.rrf_score >= 0.0);
            if let Some(c) = h.tfidf_cosine {
                prop_assert!((0.0..=1.0).contains(&c));
            }
        }

        // find_similar_notes never includes source note itself
        let sim = find_similar_notes(&idx, "DocA.md", &SimilarNotesConfig::default()).expect("sim");
        prop_assert!(sim.similar.iter().all(|h| h.path != "DocA.md"));
        for w in sim.similar.windows(2) {
            prop_assert!(w[0].cosine_similarity >= w[1].cosine_similarity);
        }

        // suggest_links never proposes self-links
        let sug = suggest_links(&idx, &SuggestLinksConfig::default());
        prop_assert!(sug.suggestions.iter().all(|s| s.source_path != s.target_path));
    }

    #[test]
    fn suggest_links_apply_preserves_existing_links_and_protected_regions(
        prose in "[a-zA-Z0-9 ,\\.]{0,80}",
        code in "[a-zA-Z0-9 _\\(\\)]{0,60}",
    ) {
        let mut files = BTreeMap::new();
        files.insert("TargetNote.md".to_string(), "# TargetNote\nTarget concept body.\n".to_string());
        let fm = "---\ntitle: TargetNote\n---\n";
        let fenced = format!("~~~python\n# TargetNote {code}\n~~~\n");
        let body = format!("{fm}Intro {prose}\n\n{fenced}\nLink [[TargetNote]] and `TargetNote`.\n");
        files.insert("HostNote.md".to_string(), body);

        let plan = apply_link_suggestions_in_memory(&files, &SuggestLinksConfig::default());
        let after = plan.updated_contents.get("HostNote.md").expect("host");
        prop_assert!(after.starts_with(fm));
        prop_assert!(after.contains(&fenced));
        prop_assert!(after.contains("`TargetNote`"));
        // TargetNote is already linked in HostNote, so no suggestion should exist for it
        let has_dup = plan
            .report
            .suggestions
            .iter()
            .any(|s| s.source_path == "HostNote.md" && s.target_path == "TargetNote.md");
        prop_assert!(!has_dup);
    }

    #[test]
    fn clip_html_fuzz_never_panics_and_blocks_xss(
        raw in ".*{0,160}",
        url_tail in "[a-zA-Z0-9_/.-]{0,40}",
    ) {
        let html = format!(
            "<html><head><title>Clip</title><style>body{{color:red}}</style></head><body><script>{raw}</script><article><p>{raw}</p><a href=\"javascript:{url_tail}\">x</a><img src=\"data:image/svg+xml,{url_tail}\" alt=\"bad\"></article></body></html>"
        );
        let res = clip_html_to_ofm(&html, &ClipOptions {
            clipped_date: Some("2026-12-10".to_string()),
            ..ClipOptions::default()
        });
        prop_assert!(res.markdown.starts_with("---\n"));
        prop_assert!(!res.markdown.to_lowercase().contains("<script"));
        prop_assert!(!res.markdown.to_lowercase().contains("javascript:"));
        prop_assert!(!res.markdown.to_lowercase().contains("data:image/svg+xml"));
    }
}
