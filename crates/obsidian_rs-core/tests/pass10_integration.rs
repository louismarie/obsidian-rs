#![forbid(unsafe_code)]

use obsidian_rs_core::{
    create_backup, decode_lsp_frames, diff_backup_snapshots, encode_lsp_frame,
    list_backup_snapshots, restore_backup, uri_to_vault_path, verify_backup, BackupOptions,
    BackupRestoreOptions, LspConfig, LspPosition, LspServer,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass10_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

#[test]
fn lsp_disk_vault_auto_schema_uri_confinement_and_full_stdio_session() {
    let vault = temp_dir("lsp_disk");
    fs::create_dir_all(vault.join("Guides")).expect("mkdir");
    fs::write(
        vault.join(".obsidian-rs-schema.json"),
        r#"{
            "rules": [{
                "name": "guides",
                "folder": "Guides",
                "required": ["status"],
                "properties": {
                    "status": { "type": "enum", "enum_values": ["draft", "published"] }
                }
            }]
        }"#,
    )
    .expect("write schema");
    fs::write(
        vault.join("Guides/Start Here.md"),
        "---\nstatus: wrong\n---\n# Start Here\n\nRead [[Reference#🚀 Deep Dive]] and [[Missing]].\n",
    )
    .expect("write start");
    fs::write(
        vault.join("Reference.md"),
        "---\ntitle: Reference Manual\naliases: [RefDoc]\ntags: [docs/rust]\n---\n# Reference\n\n## 🚀 Deep Dive\nCore architecture details. ^arch-block\n",
    )
    .expect("write ref");

    let mut server = LspServer::from_vault_dir(&vault, None).expect("from_vault_dir");
    let start_uri = server.uri_for_path("Guides/Start Here.md");
    let ref_uri = server.uri_for_path("Reference.md");

    // URI confinement rejects paths escaping the vault root
    assert!(uri_to_vault_path(server.vault_root(), "file:///etc/passwd").is_err());
    assert!(uri_to_vault_path(
        server.vault_root(),
        &format!("file://{}/../outside.md", server.vault_root().display())
    )
    .is_err());

    // Percent-encoded space in filename roundtrips cleanly
    assert_eq!(
        uri_to_vault_path(server.vault_root(), &start_uri).expect("decode"),
        "Guides/Start Here.md"
    );

    // Run full Content-Length framed JSON-RPC session over in-memory stdio
    let frames = vec![
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "rootUri": format!("file://{}", server.vault_root().display()) } }),
        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": start_uri,
                    "languageId": "markdown",
                    "version": 1,
                    "text": fs::read_to_string(vault.join("Guides/Start Here.md")).expect("read")
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": start_uri },
                "position": { "line": 5, "character": 8 }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": start_uri },
                "position": { "line": 5, "character": 8 }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": start_uri, "version": 2 },
                "contentChanges": [{
                    "text": "---\nstatus: published\n---\n# Start Here\n\nRead [[Reference#🚀 Deep Dive]] and [[RefDoc]].\n"
                }]
            }
        }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }),
        json!({ "jsonrpc": "2.0", "method": "exit" }),
    ];

    let mut wire_in = Vec::new();
    for f in &frames {
        wire_in.extend_from_slice(&encode_lsp_frame(f).expect("encode"));
    }
    let mut wire_out = Vec::new();
    let code = server
        .serve_io(&mut Cursor::new(wire_in), &mut wire_out)
        .expect("serve");
    assert_eq!(code, 0);

    let out = decode_lsp_frames(&wire_out).expect("decode");
    // Check definition jumps to line 7 (`## 🚀 Deep Dive`) in Reference.md
    let def = out
        .iter()
        .find(|m| m.get("id") == Some(&json!(2)))
        .expect("def");
    assert_eq!(def["result"]["uri"].as_str(), Some(ref_uri.as_str()));
    assert_eq!(def["result"]["range"]["start"]["line"].as_u64(), Some(7));

    // Check hover contains Reference Manual, Backlinks, and excerpt
    let hover = out
        .iter()
        .find(|m| m.get("id") == Some(&json!(3)))
        .expect("hover");
    let md = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(md.contains("Reference Manual"));
    assert!(md.contains("Core architecture details."));

    // Check diagnostics transitioned from errors (schema + broken link) to 0 after didChange!
    let diag_notifs: Vec<&Value> = out
        .iter()
        .filter(|m| m.get("method") == Some(&json!("textDocument/publishDiagnostics")))
        .collect();
    assert_eq!(diag_notifs.len(), 2);
    let first_diags = diag_notifs[0]["params"]["diagnostics"]
        .as_array()
        .expect("d1");
    assert!(first_diags.iter().any(|d| d["code"] == "broken-link"));
    assert!(first_diags.iter().any(|d| d["code"]
        .as_str()
        .is_some_and(|c| c.starts_with("schema-violation:"))));

    let second_diags = diag_notifs[1]["params"]["diagnostics"]
        .as_array()
        .expect("d2");
    assert!(second_diags.is_empty());

    let _ = fs::remove_dir_all(&vault);
}

#[test]
fn encrypted_incremental_backup_verify_diff_and_point_in_time_disk_restore() {
    let vault = temp_dir("bak_vault");
    let archive = temp_dir("bak_archive");
    let restore_v1 = temp_dir("bak_restore_v1");
    let restore_v2 = temp_dir("bak_restore_v2");

    fs::create_dir_all(vault.join("Projects")).expect("mkdir");
    for i in 0..12 {
        fs::write(
            vault.join(format!("Projects/Doc_{i:02}.md")),
            format!(
                "# Doc {i}\n\nStable body {i}. Detailed project architecture notes, milestones, and specifications for module {i}. \
                 Deterministic local-first Markdown knowledge management verified with authenticated content-addressed snapshots.\n"
            ),
        )
        .expect("write doc");
    }
    fs::write(vault.join("Home.md"), "# Home\n[[Projects/Doc_00]]\n").expect("write home");
    // Hidden file must be skipped automatically
    fs::write(vault.join(".secret-cache"), "skip me").expect("write hidden");

    let pass = "ultra-strong-passphrase-2026";
    let opts = BackupOptions {
        passphrase: Some(pass.to_string()),
        kdf_iterations: 1_000,
        ..BackupOptions::default()
    };

    let rep1 = create_backup(&vault, &archive, &opts).expect("backup 1");
    assert!(rep1.encrypted);
    assert_eq!(rep1.file_count, 13);
    assert_eq!(rep1.new_chunks_stored, 13);
    assert_eq!(rep1.reused_chunks, 0);

    // Modify 1 note, delete 1 note, add 1 note
    fs::write(
        vault.join("Projects/Doc_05.md"),
        "# Doc 5\n\nUpdated body in v2!\n",
    )
    .expect("edit doc5");
    fs::remove_file(vault.join("Projects/Doc_11.md")).expect("remove doc11");
    fs::write(vault.join("Inbox.md"), "# Inbox\nNew arrival.\n").expect("add inbox");

    let rep2 = create_backup(&vault, &archive, &opts).expect("backup 2");
    assert_eq!(rep2.parent_id.as_deref(), Some(rep1.snapshot_id.as_str()));
    assert_eq!(rep2.file_count, 13);
    assert_eq!(rep2.reused_chunks, 11);
    assert_eq!(rep2.new_chunks_stored, 2);

    // List snapshots
    let listed = list_backup_snapshots(&archive, Some(pass)).expect("list");
    assert_eq!(listed.len(), 2);

    // Diff snap1 -> snap2
    let diff = diff_backup_snapshots(&archive, &rep1.snapshot_id, &rep2.snapshot_id, Some(pass))
        .expect("diff");
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].path, "Inbox.md");
    assert_eq!(diff.removed.len(), 1);
    assert_eq!(diff.removed[0].path, "Projects/Doc_11.md");
    assert_eq!(diff.modified.len(), 1);
    assert_eq!(diff.modified[0].path, "Projects/Doc_05.md");
    assert_eq!(diff.unchanged_count, 11);

    // Verify all snapshots
    let ropts = BackupRestoreOptions {
        passphrase: Some(pass.to_string()),
        ..BackupRestoreOptions::default()
    };
    let vrep = verify_backup(&archive, None, Some(pass), &ropts).expect("verify");
    assert!(vrep.valid);
    assert_eq!(vrep.snapshots_verified, 2);
    assert_eq!(vrep.objects_verified, 15);
    assert!(vrep.dedup_ratio > 1.2);

    // Point-in-time restore of snap1 and latest into separate dirs
    let r1 = restore_backup(&archive, &rep1.snapshot_id, &restore_v1, &ropts).expect("restore v1");
    assert_eq!(r1.file_count, 13);
    assert!(restore_v1.join("Projects/Doc_11.md").is_file());
    assert!(!restore_v1.join("Inbox.md").is_file());
    assert!(fs::read_to_string(restore_v1.join("Projects/Doc_05.md"))
        .expect("read")
        .starts_with("# Doc 5\n\nStable body 5."));

    let r2 = restore_backup(&archive, "latest", &restore_v2, &ropts).expect("restore v2");
    assert_eq!(r2.file_count, 13);
    assert!(!restore_v2.join("Projects/Doc_11.md").is_file());
    assert!(restore_v2.join("Inbox.md").is_file());
    assert_eq!(
        fs::read_to_string(restore_v2.join("Projects/Doc_05.md")).expect("read"),
        "# Doc 5\n\nUpdated body in v2!\n"
    );

    // Overwrite guard refuses second restore into restore_v2 without overwrite_existing
    assert!(restore_backup(&archive, "latest", &restore_v2, &ropts).is_err());

    let _ = fs::remove_dir_all(&vault);
    let _ = fs::remove_dir_all(&archive);
    let _ = fs::remove_dir_all(&restore_v1);
    let _ = fs::remove_dir_all(&restore_v2);
}

#[test]
fn lsp_rename_prepare_and_document_symbols() {
    let mut files = BTreeMap::new();
    files.insert(
        "Alpha.md".to_string(),
        "# Alpha\n\n## Overview\nDetails here.\n".to_string(),
    );
    files.insert(
        "Index.md".to_string(),
        "# Index\nSee [[Alpha#Overview]] and [[Alpha|A-Note]].\n".to_string(),
    );
    let mut server = LspServer::from_in_memory(&files, LspConfig::default());
    let alpha_uri = server.uri_for_path("Alpha.md");

    let _ = server.handle_message(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    );
    let prep = server
        .prepare_rename(
            "Alpha.md",
            LspPosition {
                line: 2,
                character: 4,
            },
        )
        .expect("prepare");
    assert_eq!(prep["placeholder"].as_str(), Some("Overview"));

    let sym_resp = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/documentSymbol",
        "params": { "textDocument": { "uri": alpha_uri } }
    }));
    let syms = sym_resp[0]["result"].as_array().expect("symbols");
    assert_eq!(syms.len(), 2);
    assert_eq!(syms[1]["name"].as_str(), Some("Overview"));
}
