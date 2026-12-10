#![forbid(unsafe_code)]

use obsidian_rs_core::{
    apply_sync_pack, apply_sync_pack_in_memory, audit_directory, audit_vault,
    build_merkle_manifest, build_merkle_manifest_from_memory, create_sync_pack,
    create_sync_pack_against_manifest, create_sync_pack_against_manifest_in_memory,
    create_sync_pack_from_memory, decode_and_verify_sync_pack, format_rfc2822_date,
    parse_lint_schema, publish_vault, publish_vault_in_memory, shannon_entropy_bits, AuditConfig,
    GitMergeStrategy, PublishConfig, SyncActionKind, SyncApplyOptions, SyncPackOptions,
    RULE_AMBIGUOUS_WIKILINK, RULE_BROKEN_WIKILINK, RULE_DUPLICATE_BLOCK_ID,
    RULE_FRONTMATTER_SCHEMA, RULE_ORPHAN_ATTACHMENT, RULE_SECRET_EXPOSURE, SARIF_SCHEMA_URI,
    SARIF_VERSION,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(prefix: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass12_{prefix}_{}_{}_{}",
        std::process::id(),
        nanos,
        n
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_files(root: &std::path::Path, files: &BTreeMap<String, Vec<u8>>) {
    for (rel, bytes) in files {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, bytes).expect("write file");
    }
}

fn bytes_map(pairs: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Static Site / Digital Garden Publisher Tests
// ---------------------------------------------------------------------------

#[test]
fn publish_disk_full_digital_garden_privacy_rss_sitemap_og_local_graph_and_zero_cdn() {
    let dir = make_temp_dir("publish_garden");
    let vault = dir.join("vault");
    let out = dir.join("dist");
    fs::create_dir_all(&vault).unwrap();

    let files = bytes_map(&[
        (
            "Home.md",
            "---\ntitle: Digital Garden\npublish: true\ndate: 2026-12-10\ndescription: A self-contained knowledge garden.\nimage: Media/hero.svg\ntags: [public, rust]\n---\n# Digital Garden\nRead [[Essays/Memory Safety]] and [[Notes/MathAndTables]].\n\n> [!tip]+ Zero CDN\n> Works offline[^1] with ==highlights==.\n\n%%hidden_home_comment%%\n\n[^1]: Rendered without external scripts.\n",
        ),
        (
            "Essays/Memory Safety.md",
            "---\npublish: true\ndate: 2026-12-08\ntags: [public/essay, rust]\n---\n# Memory Safety\nBack to [[Home]] and see [[Notes/MathAndTables]].\n\n```rust\nfn safe() -> usize { 42 }\n```\n",
        ),
        (
            "Notes/MathAndTables.md",
            "---\ndate: 2026-12-05\ntags: [public, math]\n---\n# Math & Tables\nInline $E = mc^2$ and block:\n\n$$\n\\sum_{i=1}^n i = \\frac{n(n+1)}{2}\n$$\n\n| Feature | Status |\n|---|---:|\n| RSS 2.0 | Ready |\n| Local Graph | Ready |\n\nSee [[Home]] and ![[Media/hero.svg]].\n",
        ),
        (
            "Private/Journal.md",
            "---\npublish: false\ndate: 2026-12-10\ntags: [public, secret]\n---\n# Secret Journal\nPrivate note referencing [[Home]] and ![[Media/private_asset.png]].\nPRIVATE_CANARY_ALPHA_999\n",
        ),
        (
            "Private/Draft.md",
            "---\ndraft: true\npublish: true\ntags: [public]\n---\n# Draft Idea\nLinks [[Home]]. PRIVATE_CANARY_BETA_888\n",
        ),
        (
            "Private/Untagged.md",
            "---\ntags: [internal]\n---\n# Internal Only\nLinks [[Home]]. PRIVATE_CANARY_GAMMA_777\n",
        ),
        ("Media/hero.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
        ("Media/private_asset.png", "PNG_PRIVATE_BYTES"),
    ]);
    write_files(&vault, &files);

    let cfg = PublishConfig {
        site_title: "My Digital Garden".to_string(),
        base_url: "https://garden.example.org".to_string(),
        include_tags: vec!["public".to_string()],
        site_description: "Public notes & essays.".to_string(),
        ..PublishConfig::default()
    };
    let report = publish_vault(&vault, &out, &cfg).unwrap();
    assert_eq!(report.published_notes, 3);
    assert_eq!(report.skipped_drafts, 1);
    assert_eq!(report.skipped_unpublished, 2);
    assert_eq!(report.rss_items, 3);
    assert_eq!(report.copied_assets, 1);

    // Private files & private attachments MUST NOT exist
    assert!(!out.join("Private/Journal.html").exists());
    assert!(!out.join("Private/Draft.html").exists());
    assert!(!out.join("Private/Untagged.html").exists());
    assert!(!out.join("assets/Media/private_asset.png").exists());
    assert!(!out.join("tags/secret.html").exists());
    assert!(!out.join("tags/internal.html").exists());

    // Scan EVERY generated file for privacy leaks or CDN dependencies
    for rel in &report.output_files {
        let body = fs::read_to_string(out.join(rel)).unwrap();
        for forbidden in [
            "PRIVATE_CANARY_ALPHA_999",
            "PRIVATE_CANARY_BETA_888",
            "PRIVATE_CANARY_GAMMA_777",
            "Private/Journal",
            "Private/Draft",
            "Private/Untagged",
            "private_asset.png",
            "hidden_home_comment",
            "cdn.jsdelivr.net",
            "unpkg.com",
            "fonts.googleapis.com",
        ] {
            assert!(
                !body.contains(forbidden),
                "generated file '{rel}' unexpectedly contained '{forbidden}'"
            );
        }
    }

    // Verify OpenGraph, local SVG graph, backlinks, OFM features
    let essay_html = fs::read_to_string(out.join("Essays/Memory Safety.html")).unwrap();
    assert!(essay_html.contains("<meta property=\"og:title\" content=\"Memory Safety\">"));
    assert!(essay_html.contains("<meta property=\"og:type\" content=\"article\">"));
    assert!(essay_html.contains(
        "<meta property=\"og:url\" content=\"https://garden.example.org/Essays/Memory%20Safety.html\">"
    ));
    assert!(
        essay_html.contains("<meta property=\"article:published_time\" content=\"2026-12-08\">")
    );
    assert!(essay_html.contains("<svg class=\"local-graph-svg\""));
    assert!(essay_html.contains("edge-both"));
    assert!(essay_html.contains("edge-peer"));
    assert!(essay_html.contains("backlinks-footer"));
    assert!(essay_html.contains("language-rust"));

    let home_html = fs::read_to_string(out.join("Home.html")).unwrap();
    assert!(home_html.contains(
        "<meta property=\"og:image\" content=\"https://garden.example.org/assets/Media/hero.svg\">"
    ));
    assert!(home_html.contains("callout-tip"));
    assert!(home_html.contains("fn-1"));

    // Verify RSS 2.0 feed.xml ordering & RFC 2822 dates
    let feed = fs::read_to_string(out.join("feed.xml")).unwrap();
    assert!(feed.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(feed.contains("<rss version=\"2.0\""));
    assert!(feed.contains("<title>My Digital Garden</title>"));
    assert!(feed.contains("Thu, 10 Dec 2026 00:00:00 +0000"));
    assert!(feed.contains("Tue, 08 Dec 2026 00:00:00 +0000"));
    assert!(feed.contains("Sat, 05 Dec 2026 00:00:00 +0000"));
    let pos_dec10 = feed.find("Home.html").unwrap();
    let pos_dec08 = feed.find("Memory%20Safety.html").unwrap();
    let pos_dec05 = feed.find("MathAndTables.html").unwrap();
    assert!(pos_dec10 < pos_dec08 && pos_dec08 < pos_dec05);

    // Verify Sitemap 0.9 XML
    let sitemap = fs::read_to_string(out.join("sitemap.xml")).unwrap();
    assert!(sitemap.contains("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">"));
    assert!(sitemap.contains("<lastmod>2026-12-10</lastmod>"));
    assert!(sitemap.contains("https://garden.example.org/tags/index.html"));

    // Verify search-index.json
    let search_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("search-index.json")).unwrap()).unwrap();
    assert_eq!(search_json.as_array().unwrap().len(), 3);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn publish_xss_in_base_url_title_description_and_body_is_neutralized() {
    let mut files = BTreeMap::new();
    files.insert(
        "Evil.md".into(),
        "---\ntitle: <script>alert(1)</script> Safe Title\ndescription: <img src=x onerror=alert(2)> Desc\ntags: [public]\n---\n# Evil\n<script>alert(3)</script><iframe src=\"x\"></iframe>[click](javascript:alert(4))\n"
            .into(),
    );
    let cfg = PublishConfig {
        site_title: "<b>Garden</b>".to_string(),
        base_url: "javascript:alert(9)".to_string(),
        ..PublishConfig::default()
    };
    let (site, _) = publish_vault_in_memory(&files, &cfg);
    for (rel, content) in &site {
        if rel.ends_with(".js") || rel.ends_with(".css") {
            continue;
        }
        assert!(
            !content.contains("<script>alert"),
            "XSS script survived in {rel}"
        );
        assert!(!content.contains("<iframe"), "XSS iframe survived in {rel}");
        assert!(
            !content.contains("javascript:alert"),
            "XSS javascript: URI survived in {rel}"
        );
        assert!(
            !content.contains("<img src=x onerror"),
            "live XSS onerror handler survived in {rel}"
        );
    }
    assert!(site["Evil.html"].contains("<meta property=\"og:description\" content=\"Desc\">"));
    assert!(site["Evil.html"].contains("<meta property=\"og:title\" content=\"Safe Title\">"));
    assert!(!site["feed.xml"].contains("onerror=alert"));
    assert!(site["sitemap.xml"].contains("https://example.com/Evil.html"));
    assert!(site["feed.xml"].contains("https://example.com/Evil.html"));
}

// ---------------------------------------------------------------------------
// 2. Merkle Delta Sync Pack Tests
// ---------------------------------------------------------------------------

#[test]
fn sync_pack_disk_roundtrip_peer_manifest_delta_ratio_and_three_way_merge() {
    let dir = make_temp_dir("sync_pack");
    let peer_a = dir.join("peer_a");
    let peer_b = dir.join("peer_b");
    fs::create_dir_all(&peer_a).unwrap();
    fs::create_dir_all(&peer_b).unwrap();

    // Seed 100 identical notes across folders on both peers
    let mut initial = BTreeMap::new();
    for i in 0..100usize {
        let folder = format!("Area_{:02}", i / 10);
        let path = format!("{folder}/Note_{i:03}.md");
        let body = format!(
            "---\ntags: [area-{}, base]\nstatus: active\n---\n# Note {i:03}\n\n## Summary\nDeterministic content block {i} with repeated knowledge payload for delta ratio measurement.\n\n## Details\nAdditional paragraph for note {i}.\n",
            i / 10
        );
        initial.insert(path, body.into_bytes());
    }
    write_files(&peer_a, &initial);
    write_files(&peer_b, &initial);

    // Save peer B's manifest before edits
    let manifest_b = build_merkle_manifest(&peer_b, Some("2026-12-10T09:00:00Z")).unwrap();
    let manifest_a = build_merkle_manifest(&peer_a, Some("2026-12-10T09:00:00Z")).unwrap();
    assert_eq!(manifest_a.merkle_root, manifest_b.merkle_root);
    assert_eq!(manifest_a.file_count, 100);

    // Peer A makes small delta: modify 2 notes, add 1 note, delete 1 note
    fs::write(
        peer_a.join("Area_00/Note_001.md"),
        "---\ntags: [area-0, base, peer-a]\nstatus: active\nauthor: alice\n---\n# Note 001\n\n## Summary\nDeterministic content block 1 with repeated knowledge payload for delta ratio measurement.\n\n## Details\nPeer A updated details section.\n",
    )
    .unwrap();
    fs::write(
        peer_a.join("Area_01/Note_012.md"),
        "---\ntags: [area-1, base]\nstatus: done\n---\n# Note 012\nUpdated cleanly.\n",
    )
    .unwrap();
    fs::write(
        peer_a.join("Area_09/BrandNew.md"),
        "# Brand New\nAdded by Peer A.\n",
    )
    .unwrap();
    fs::remove_file(peer_a.join("Area_02/Note_020.md")).unwrap();

    // Meanwhile Peer B concurrently modifies Note_001.md in a disjoint section & frontmatter!
    let base_copy = dir.join("base_copy");
    fs::create_dir_all(&base_copy).unwrap();
    write_files(&base_copy, &initial);

    fs::write(
        peer_b.join("Area_00/Note_001.md"),
        "---\ntags: [area-0, base, peer-b]\nstatus: review\n---\n# Note 001\n\n## Summary\nPeer B updated summary section.\n\n## Details\nAdditional paragraph for note 1.\n",
    )
    .unwrap();

    // Create encrypted sync pack from base_copy -> peer_a
    let pack_path = dir.join("delta.obrpack");
    let pack_opts = SyncPackOptions {
        passphrase: Some("vault-sync-secret-99".to_string()),
        kdf_iterations: 2_000,
        ..SyncPackOptions::default()
    };
    let pack_rep = create_sync_pack(&base_copy, &peer_a, &pack_path, &pack_opts).unwrap();
    assert!(pack_rep.encrypted);
    assert_eq!(pack_rep.unchanged_files, 97);
    assert_eq!(pack_rep.added_files, 1);
    assert_eq!(pack_rep.modified_files, 2);
    assert_eq!(pack_rep.deleted_tombstones, 1);
    assert!(
        pack_rep.pruned_subtrees >= 6,
        "expected >= 6 unchanged folder subtrees pruned, got {}",
        pack_rep.pruned_subtrees
    );
    assert!(
        pack_rep.delta_ratio < 0.12,
        "expected compact delta ratio < 0.12, got {:.4}",
        pack_rep.delta_ratio
    );

    // Dry-run first: must NOT modify peer_b
    let dry_opts = SyncApplyOptions {
        passphrase: Some("vault-sync-secret-99".to_string()),
        merge_strategy: GitMergeStrategy::Hybrid,
        dry_run: true,
        ..SyncApplyOptions::default()
    };
    let dry_rep = apply_sync_pack(&peer_b, &pack_path, &dry_opts).unwrap();
    assert!(dry_rep.dry_run);
    assert_eq!(dry_rep.added, 1);
    assert_eq!(dry_rep.updated, 1);
    assert_eq!(dry_rep.merged, 1);
    assert_eq!(dry_rep.deleted, 1);
    assert!(!peer_b.join("Area_09/BrandNew.md").exists());
    assert!(peer_b.join("Area_02/Note_020.md").exists());

    // Real apply onto peer_b
    let apply_opts = SyncApplyOptions {
        dry_run: false,
        ..dry_opts
    };
    let apply_rep = apply_sync_pack(&peer_b, &pack_path, &apply_opts).unwrap();
    assert!(apply_rep.conflict_files.is_empty());
    assert_eq!(apply_rep.merged, 1);
    assert!(peer_b.join("Area_09/BrandNew.md").is_file());
    assert!(!peer_b.join("Area_02/Note_020.md").exists());

    let merged_001 = fs::read_to_string(peer_b.join("Area_00/Note_001.md")).unwrap();
    assert!(merged_001.contains("peer-a"));
    assert!(merged_001.contains("peer-b"));
    assert!(merged_001.contains("author: alice"));
    assert!(merged_001.contains("Peer A updated details section."));
    assert!(merged_001.contains("Peer B updated summary section."));
    assert!(!merged_001.contains("<<<<<<<"));

    // Also test peer-manifest workflow on disk
    let pm_pack = dir.join("from_manifest.obrpack");
    let pm_rep = create_sync_pack_against_manifest(
        &manifest_b,
        &peer_a,
        &pm_pack,
        &SyncPackOptions::default(),
    )
    .unwrap();
    assert_eq!(pm_rep.unchanged_files, 97);
    assert_eq!(pm_rep.added_files, 1);
    assert_eq!(pm_rep.modified_files, 2);
    assert_eq!(pm_rep.deleted_tombstones, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sync_pack_delete_tombstone_safety_vs_force_delete() {
    let base = bytes_map(&[("Keep.md", "v1"), ("Victim.md", "original")]);
    let peer_a = bytes_map(&[("Keep.md", "v1")]); // deleted Victim.md
    let peer_b = bytes_map(&[("Keep.md", "v1"), ("Victim.md", "locally edited on B")]);

    let (pack, _) =
        create_sync_pack_from_memory(&base, &peer_a, &SyncPackOptions::default()).unwrap();

    // Default preserves locally modified Victim.md
    let (res_safe, rep_safe) =
        apply_sync_pack_in_memory(&peer_b, &pack, &SyncApplyOptions::default()).unwrap();
    assert_eq!(rep_safe.delete_skipped_modified, 1);
    assert_eq!(rep_safe.deleted, 0);
    assert_eq!(res_safe["Victim.md"], b"locally edited on B");
    assert_eq!(
        rep_safe.actions[0].action,
        SyncActionKind::DeleteSkippedModified
    );

    // force_delete removes it
    let (res_force, rep_force) = apply_sync_pack_in_memory(
        &peer_b,
        &pack,
        &SyncApplyOptions {
            force_delete: true,
            ..SyncApplyOptions::default()
        },
    )
    .unwrap();
    assert_eq!(rep_force.deleted, 1);
    assert!(!res_force.contains_key("Victim.md"));
}

// ---------------------------------------------------------------------------
// 3. OASIS SARIF 2.1.0 Vault Integrity Auditor Tests
// ---------------------------------------------------------------------------

#[test]
fn audit_directory_auto_discovers_schema_detects_all_rules_and_redacts_all_secrets() {
    let dir = make_temp_dir("audit_sarif");
    let vault = dir.join("vault");
    fs::create_dir_all(&vault).unwrap();

    // Dynamically assembled test credential strings (never literal in source files!)
    let pem = ["-----BEGIN ", "OPENSSH PRIVATE KEY-----"].concat();
    let aws = ["AK", "IA", "0123456789ABCDEF"].concat();
    let pat = ["gh", "p_", "Zx9Yw8Vu7Ts6Rq5Po4Nm3Lk2Ji1Hg0Fe"].concat();
    let stripe = ["sk", "_live_", "9a8B7c6D5e4F3g2H1i0J9k8L"].concat();
    let webhook = [
        "https://hooks.",
        "slack.",
        "com/ser",
        "vices/T00000000/B00000000/AbCdEfGhIjKlMnOpQrStUvWx",
    ]
    .concat();
    let bot_tok = ["xox", "b-", "1234567890-1234567890123-AbCdEfGhIjKlMnOp"].concat();
    let jwt = [
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.",
        "eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkFsaWNlIn0.",
        "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
    ]
    .concat();
    let generic_secret = "k9P2mX7vQ4rT8nL1zW6bY3cH5fJ0dA";

    let files = bytes_map(&[
        (
            ".obsidian-rs-schema.yaml",
            "rules:\n  - name: doc-rule\n    required:\n      - owner\n    properties:\n      status:\n        type: enum\n        enum_values: [active, done]\n",
        ),
        (
            "Projects/One/Spec.md",
            "---\nowner: alice\nstatus: bogus\n---\n# Spec\nBroken [[Missing]] and anchor [[Target#NoSuchHeading]] and [[Target#^missing-blk]].\nAmbiguous [[Spec]].\n\nFirst ^same-id\nSecond ^same-id\n",
        ),
        (
            "Projects/Two/Spec.md",
            "---\nowner: bob\nstatus: active\n---\n# Spec 2\nReferenced ![[Assets/used.png]].\n",
        ),
        (
            "Target.md",
            "---\nowner: carol\nstatus: active\n---\n# Target\n## RealHeading\nBody ^real-blk\n",
        ),
        (
            "Ops/Leaked.md",
            &format!(
                "---\nstatus: active\n---\n# Ops\n{pem}\naws: {aws}\npat: {pat}\npay: {stripe}\nhook: {webhook}\nbot: {bot_tok}\njwt: {jwt}\napi_secret = \"{generic_secret}\"\napi_key = \"{generic_secret}\" %% obsidian-audit-ignore %%\n"
            ),
        ),
        ("Assets/used.png", "PNG"),
        ("Assets/orphan.pdf", "PDF"),
    ]);
    write_files(&vault, &files);

    let report = audit_directory(&vault, None, &AuditConfig::default()).unwrap();
    assert!(!report.healthy);
    assert_eq!(report.counts_by_rule.get(RULE_BROKEN_WIKILINK), Some(&3));
    assert!(
        report
            .counts_by_rule
            .get(RULE_AMBIGUOUS_WIKILINK)
            .copied()
            .unwrap_or(0)
            >= 1
    );
    assert_eq!(report.counts_by_rule.get(RULE_ORPHAN_ATTACHMENT), Some(&1));
    assert_eq!(report.counts_by_rule.get(RULE_DUPLICATE_BLOCK_ID), Some(&1));
    assert!(
        report
            .counts_by_rule
            .get(RULE_FRONTMATTER_SCHEMA)
            .copied()
            .unwrap_or(0)
            >= 2
    );
    // 8 secret lines (9th line has obsidian-audit-ignore!)
    assert_eq!(report.counts_by_rule.get(RULE_SECRET_EXPOSURE), Some(&8));

    let sarif_json = report.to_sarif_json().unwrap();
    // Verify ZERO raw secrets leaked into SARIF
    for secret in [
        pem.as_str(),
        aws.as_str(),
        pat.as_str(),
        stripe.as_str(),
        webhook.as_str(),
        bot_tok.as_str(),
        jwt.as_str(),
        generic_secret,
    ] {
        assert!(
            !sarif_json.contains(secret),
            "SARIF output leaked raw secret!"
        );
    }

    // Verify SARIF 2.1.0 schema & relatedLocations on duplicate block id
    let v: serde_json::Value = serde_json::from_str(&sarif_json).unwrap();
    assert_eq!(v["$schema"], SARIF_SCHEMA_URI);
    assert_eq!(v["version"], SARIF_VERSION);
    let results = v["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), report.total_findings);

    let dup_res = results
        .iter()
        .find(|r| r["ruleId"] == RULE_DUPLICATE_BLOCK_ID)
        .expect("OBS004 finding");
    assert_eq!(dup_res["relatedLocations"].as_array().unwrap().len(), 1);
    assert_eq!(
        dup_res["relatedLocations"][0]["physicalLocation"]["region"]["startLine"],
        9
    );

    // Determinism check
    let report2 = audit_directory(&vault, None, &AuditConfig::default()).unwrap();
    assert_eq!(sarif_json, report2.to_sarif_json().unwrap());

    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 4. Property-Based Fuzzing (`proptest`, runs 1000 cases under PROPTEST_CASES=1000)
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn proptest_publish_privacy_leak_guard_and_xml_invariants(
        pub_title in "[A-Za-z0-9 _-]{1,20}",
        pub_body in "[A-Za-z0-9 .,!?$#\\[\\]<>\"'&\\n]{0,120}",
        priv_body in "[A-Za-z0-9 .,!?]{0,80}",
        year in 1970i32..2100i32,
        month in 1u32..=12u32,
        day in 1u32..=28u32,
    ) {
        let canary = "STRICT_PRIVATE_LEAK_CANARY_4242";
        let mut files = BTreeMap::new();
        files.insert(
            "PublicNote.md".to_string(),
            format!(
                "---\ntitle: {pub_title}\npublish: true\ndate: {year:04}-{month:02}-{day:02}\ntags: [public]\n---\n# {pub_title}\n{pub_body}\n<script>alert(1)</script>\n"
            ),
        );
        files.insert(
            "PrivateNote.md".to_string(),
            format!(
                "---\npublish: false\ntags: [public]\n---\n# Hidden\nLinks [[PublicNote]]. {canary} {priv_body}\n"
            ),
        );
        files.insert(
            "DraftNote.md".to_string(),
            format!("---\ndraft: true\npublish: true\ntags: [public]\n---\n{canary}\n"),
        );

        let cfg = PublishConfig {
            include_tags: vec!["public".to_string()],
            base_url: "https://garden.test".to_string(),
            ..PublishConfig::default()
        };
        let (site, rep) = publish_vault_in_memory(&files, &cfg);
        prop_assert_eq!(rep.published_notes, 1);
        prop_assert!(!site.contains_key("PrivateNote.html"));
        prop_assert!(!site.contains_key("DraftNote.html"));

        for (rel, body) in &site {
            prop_assert!(!body.contains(canary), "canary leaked in {rel}");
            prop_assert!(!body.contains("PrivateNote"), "private path leaked in {rel}");
            prop_assert!(!body.contains("DraftNote"), "draft path leaked in {rel}");
            if !rel.ends_with(".js") && !rel.ends_with(".css") {
                prop_assert!(!body.contains("<script>alert(1)</script>"), "XSS leaked in {rel}");
            }
        }

        let feed = &site["feed.xml"];
        prop_assert!(feed.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        prop_assert!(feed.contains("<rss version=\"2.0\""));
        prop_assert!(feed.trim_end().ends_with("</rss>"));
        let rfc = format_rfc2822_date(year, month, day);
        prop_assert!(rfc.ends_with("00:00:00 +0000"));
        prop_assert!(feed.contains(&rfc));

        let sitemap = &site["sitemap.xml"];
        prop_assert!(sitemap.contains("<urlset "));
        prop_assert!(sitemap.trim_end().ends_with("</urlset>"));
    }

    #[test]
    fn proptest_merkle_sync_pack_exact_convergence_and_idempotency(
        base_entries in proptest::collection::btree_map("[a-z]{1,6}/[a-z]{1,6}\\.md", "[A-Za-z0-9 \n#\\-]{0,80}", 0..8),
        cur_entries in proptest::collection::btree_map("[a-z]{1,6}/[a-z]{1,6}\\.md", "[A-Za-z0-9 \n#\\-]{0,80}", 0..8),
    ) {
        let base_bytes: BTreeMap<String, Vec<u8>> = base_entries
            .into_iter()
            .map(|(k, v)| (k, v.into_bytes()))
            .collect();
        let cur_bytes: BTreeMap<String, Vec<u8>> = cur_entries
            .into_iter()
            .map(|(k, v)| (k, v.into_bytes()))
            .collect();

        let (pack, rep) = create_sync_pack_from_memory(
            &base_bytes,
            &cur_bytes,
            &SyncPackOptions::default(),
        ).expect("create sync pack");

        let (applied, apply_rep) = apply_sync_pack_in_memory(
            &base_bytes,
            &pack,
            &SyncApplyOptions::default(),
        ).expect("apply sync pack");

        prop_assert_eq!(&applied, &cur_bytes);
        prop_assert_eq!(&apply_rep.resulting_merkle_root, &rep.target_merkle_root);

        // Idempotent second apply
        let (applied2, apply_rep2) = apply_sync_pack_in_memory(
            &applied,
            &pack,
            &SyncApplyOptions::default(),
        ).expect("re-apply sync pack");
        prop_assert_eq!(&applied2, &cur_bytes);
        prop_assert_eq!(apply_rep2.added, 0);
        prop_assert_eq!(apply_rep2.updated, 0);
        prop_assert_eq!(apply_rep2.merged, 0);
        prop_assert_eq!(apply_rep2.deleted, 0);

        // Peer-manifest-only pack also converges identically
        let pm = build_merkle_manifest_from_memory(&base_bytes, None).expect("manifest");
        let (pm_pack, _) = create_sync_pack_against_manifest_in_memory(
            &pm,
            &cur_bytes,
            &SyncPackOptions::default(),
        ).expect("peer manifest pack");
        let (applied_pm, _) = apply_sync_pack_in_memory(
            &base_bytes,
            &pm_pack,
            &SyncApplyOptions::default(),
        ).expect("apply pm pack");
        prop_assert_eq!(&applied_pm, &cur_bytes);
    }

    #[test]
    fn proptest_merkle_sync_pack_corrupt_bytes_never_panic(raw in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_and_verify_sync_pack(&raw, &SyncApplyOptions::default());
    }

    #[test]
    fn proptest_audit_sarif_invariants_and_entropy_bounds(
        body_a in "[A-Za-z0-9 _\\-\\[\\]#^:=\"'\\n/\\.]{0,160}",
        body_b in "[A-Za-z0-9 _\\-\\[\\]#^:=\"'\\n/\\.]{0,160}",
    ) {
        let ent = shannon_entropy_bits(&body_a);
        prop_assert!(ent.is_finite() && (0.0..=8.0001).contains(&ent));

        let mut files = BTreeMap::new();
        files.insert("NoteA.md".to_string(), body_a);
        files.insert("Folder/NoteB.md".to_string(), body_b);
        files.insert("Media/att.bin".to_string(), "BIN".to_string());

        let schema = parse_lint_schema(r#"{"rules":[]}"#).expect("schema");
        let rep = audit_vault(
            &files,
            &AuditConfig {
                schema: Some(schema),
                ..AuditConfig::default()
            },
        ).expect("audit");

        let sarif_json = rep.to_sarif_json().expect("sarif json");
        let v: serde_json::Value = serde_json::from_str(&sarif_json).expect("valid json");
        prop_assert_eq!(v["version"].as_str(), Some("2.1.0"));
        let rules = v["runs"][0]["tool"]["driver"]["rules"].as_array().expect("rules");
        let results = v["runs"][0]["results"].as_array().expect("results");
        prop_assert_eq!(results.len(), rep.total_findings);

        for r in results {
            let ridx = r["ruleIndex"].as_u64().expect("ruleIndex") as usize;
            prop_assert!(ridx < rules.len());
            let reg = &r["locations"][0]["physicalLocation"]["region"];
            let sl = reg["startLine"].as_u64().unwrap_or(0);
            let sc = reg["startColumn"].as_u64().unwrap_or(0);
            let el = reg["endLine"].as_u64().unwrap_or(0);
            let ec = reg["endColumn"].as_u64().unwrap_or(0);
            prop_assert!(sl >= 1 && sc >= 1 && el >= sl && ec >= sc);
        }
    }
}
