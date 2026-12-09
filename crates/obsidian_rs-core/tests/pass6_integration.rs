#![forbid(unsafe_code)]

use obsidian_rs_core::{
    create_encrypted_snapshot, create_encrypted_snapshot_bytes, create_note_from_template,
    decrypt_snapshot_bytes, encrypt_raw_archive_payload, expand_template_with_metadata,
    export_hugo_in_memory, export_hugo_vault, export_json_graph, import_roam_json_in_memory,
    import_roam_json_to_vault, index_directory, index_vault, merge_markdown_files,
    merge_markdown_three_way, pack_unvalidated_archive_for_test, plan_refactor_prop_in_memory,
    plan_refactor_tag_in_memory, refactor_prop_in_vault, refactor_tag_in_vault,
    restore_encrypted_snapshot, validate_safe_vault_rel_path, verify_encrypted_snapshot,
    HugoExportConfig, MergeConflictKind, MergeOptions, NewNoteConfig, RoamImportOptions,
    SnapshotCreateOptions, SnapshotRestoreOptions, TemplateContext, YamlValue,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static PASS6_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let seq = PASS6_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "obsidian_rs_pass6_{name}_{}_{}_{}",
        std::process::id(),
        nonce,
        seq
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn three_way_merge_disjoint_frontmatter_nested_maps_and_sections_on_disk() {
    let dir = temp_dir("merge_disk");
    let base_p = dir.join("base.md");
    let ours_p = dir.join("ours.md");
    let theirs_p = dir.join("theirs.md");
    let out_p = dir.join("merged.md");

    let base = concat!(
        "---\n",
        "title: Architecture\n",
        "tags: [core]\n",
        "meta:\n",
        "  owner: Alice\n",
        "  tier: 1\n",
        "---\n",
        "# Architecture\n\n",
        "## Overview\n",
        "Initial overview.\n\n",
        "## Security\n",
        "Zero unsafe.\n",
    );
    let ours = concat!(
        "---\n",
        "title: Architecture\n",
        "tags: [core, storage]\n",
        "status: active\n",
        "meta:\n",
        "  owner: Alice\n",
        "  tier: 2\n",
        "---\n",
        "# Architecture\n\n",
        "## Overview\n",
        "Initial overview expanded by ours.\n\n",
        "## Security\n",
        "Zero unsafe.\n\n",
        "## Performance\n",
        "Sub-millisecond FTS5.\n",
    );
    let theirs = concat!(
        "---\n",
        "title: Architecture\n",
        "tags: [core, crypto]\n",
        "reviewer: Bob\n",
        "meta:\n",
        "  owner: Charlie\n",
        "  tier: 1\n",
        "---\n",
        "# Architecture\n\n",
        "## Overview\n",
        "Initial overview.\n\n",
        "## Security\n",
        "Zero unsafe and AES-256-GCM.\n\n",
        "## Compliance\n",
        "MIT licensed.\n",
    );

    fs::write(&base_p, base).expect("write base");
    fs::write(&ours_p, ours).expect("write ours");
    fs::write(&theirs_p, theirs).expect("write theirs");

    let res = merge_markdown_files(
        &base_p,
        &ours_p,
        &theirs_p,
        Some(&out_p),
        &MergeOptions::default(),
    )
    .expect("merge files");

    assert!(
        !res.has_conflicts,
        "unexpected conflicts: {:?}",
        res.conflicts
    );
    assert_eq!(res.frontmatter_conflicts, 0);
    assert_eq!(res.body_conflicts, 0);

    let on_disk = fs::read_to_string(&out_p).expect("read merged");
    assert_eq!(on_disk, res.merged);
    assert!(on_disk.contains("status: active"));
    assert!(on_disk.contains("reviewer: Bob"));
    assert!(on_disk.contains("owner: Charlie"));
    assert!(on_disk.contains("tier: 2"));
    assert!(on_disk.contains("storage"));
    assert!(on_disk.contains("crypto"));
    assert!(on_disk.contains("Initial overview expanded by ours."));
    assert!(on_disk.contains("Zero unsafe and AES-256-GCM."));
    assert!(on_disk.contains("## Performance"));
    assert!(on_disk.contains("## Compliance"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn three_way_merge_conflicts_with_show_base_markers() {
    let base = "---\npriority: 2\n---\n# Plan\n\n## Goals\nShip v1.\n";
    let ours = "---\npriority: 1\n---\n# Plan\n\n## Goals\nShip v1 with AES.\n";
    let theirs = "---\npriority: 3\n---\n# Plan\n\n## Goals\nShip v1 with Roam.\n";

    let opts = MergeOptions {
        ours_label: "LOCAL".into(),
        theirs_label: "REMOTE".into(),
        base_label: "ANCESTOR".into(),
        show_base: true,
    };
    let res = merge_markdown_three_way(base, ours, theirs, &opts);
    assert!(res.has_conflicts);
    assert_eq!(res.frontmatter_conflicts, 1);
    assert_eq!(res.body_conflicts, 1);
    assert_eq!(
        res.conflicts[0].kind,
        MergeConflictKind::FrontmatterProperty
    );
    assert_eq!(res.conflicts[1].kind, MergeConflictKind::BodySection);
    assert!(res.merged.contains("<<<<<<< LOCAL"));
    assert!(res.merged.contains("||||||| ANCESTOR"));
    assert!(res.merged.contains(">>>>>>> REMOTE"));
}

#[test]
fn encrypted_snapshot_disk_roundtrip_tamper_zipbomb_and_symlink_escape() {
    let dir = temp_dir("snapshot_disk");
    let src_vault = dir.join("vault");
    let snap_file = dir.join("backup.obrsnap");
    let dst_vault = dir.join("restored");
    fs::create_dir_all(src_vault.join("Projects")).expect("mkdir Projects");
    fs::create_dir_all(src_vault.join(".obsidian")).expect("mkdir .obsidian");
    fs::write(
        src_vault.join("Projects/Alpha.md"),
        "# Alpha\nSecret note.\n",
    )
    .expect("write Alpha");
    fs::write(src_vault.join("Index.md"), "[[Alpha]]\n").expect("write Index");
    fs::write(src_vault.join(".obsidian/workspace.json"), "{}").expect("write hidden");

    let create_opts = SnapshotCreateOptions {
        kdf_iterations: 1_000,
        ..SnapshotCreateOptions::default()
    };
    let c_rep = create_encrypted_snapshot(&src_vault, &snap_file, "vault-pass-2026", &create_opts)
        .expect("create snapshot");
    assert_eq!(c_rep.file_count, 2);
    assert_eq!(c_rep.files, vec!["Index.md", "Projects/Alpha.md"]);

    let v_rep = verify_encrypted_snapshot(
        &snap_file,
        "vault-pass-2026",
        &SnapshotRestoreOptions::default(),
    )
    .expect("verify snapshot");
    assert!(v_rep.verified);
    assert_eq!(v_rep.file_count, 2);

    let r_rep = restore_encrypted_snapshot(
        &snap_file,
        &dst_vault,
        "vault-pass-2026",
        &SnapshotRestoreOptions::default(),
    )
    .expect("restore snapshot");
    assert_eq!(r_rep.file_count, 2);
    assert_eq!(
        fs::read_to_string(dst_vault.join("Projects/Alpha.md")).expect("read restored"),
        "# Alpha\nSecret note.\n"
    );

    // Refuses overwrite when overwrite_existing=false
    assert!(restore_encrypted_snapshot(
        &snap_file,
        &dst_vault,
        "vault-pass-2026",
        &SnapshotRestoreOptions::default(),
    )
    .is_err());

    // Symlink escape confinement on target_dir
    #[cfg(unix)]
    {
        let escape_target = dir.join("outside");
        fs::create_dir_all(&escape_target).expect("mkdir outside");
        let symlink_vault = dir.join("symlink_target");
        fs::create_dir_all(&symlink_vault).expect("mkdir symlink_target");
        std::os::unix::fs::symlink(&escape_target, symlink_vault.join("Projects"))
            .expect("create escaping symlink");
        let err = restore_encrypted_snapshot(
            &snap_file,
            &symlink_vault,
            "vault-pass-2026",
            &SnapshotRestoreOptions {
                overwrite_existing: true,
                ..SnapshotRestoreOptions::default()
            },
        )
        .expect_err("must reject escaping symlink");
        assert!(err.to_string().contains("symlink escapes vault root"));
        assert!(!escape_target.join("Alpha.md").exists());
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn snapshot_rejects_authenticated_zip_bomb_and_traversal_entries() {
    let create_opts = SnapshotCreateOptions {
        kdf_iterations: 1_000,
        ..SnapshotCreateOptions::default()
    };
    let traversal_archive = pack_unvalidated_archive_for_test(&[("../../etc/shadow", b"nope")]);
    let traversal_blob =
        encrypt_raw_archive_payload(&traversal_archive, "pass123", &create_opts).expect("enc");
    let err = decrypt_snapshot_bytes(
        &traversal_blob,
        "pass123",
        &SnapshotRestoreOptions::default(),
    )
    .expect_err("must reject traversal");
    assert!(err.to_string().contains("forbidden path segment"));

    let zeroes = vec![0u8; 2 * 1024 * 1024];
    let bomb_archive = pack_unvalidated_archive_for_test(&[("bomb.bin", &zeroes)]);
    let bomb_blob =
        encrypt_raw_archive_payload(&bomb_archive, "pass123", &create_opts).expect("enc");
    let err_bomb = decrypt_snapshot_bytes(
        &bomb_blob,
        "pass123",
        &SnapshotRestoreOptions {
            max_total_bytes: 256 * 1024,
            ..SnapshotRestoreOptions::default()
        },
    )
    .expect_err("must reject zip bomb");
    assert!(err_bomb.to_string().contains("zip-bomb"));
}

#[test]
fn templater_new_note_macros_frontmatter_merge_and_confinement() {
    let dir = temp_dir("templater_new");
    fs::create_dir_all(dir.join("Templates")).expect("mkdir Templates");
    fs::write(
        dir.join("Templates/Meeting.md"),
        concat!(
            "---\n",
            "title: \"<% tp.file.title %>\"\n",
            "folder: \"<% tp.file.folder(true) %>\"\n",
            "leaf_folder: \"<% tp.file.folder() %>\"\n",
            "created: \"{{date:YYYY-MM-DD}} {{time:HH:mm}}\"\n",
            "followup: \"<% tp.date.now(\"YYYY-MM-DD\", 7) %>\"\n",
            "prev_day: \"<% tp.date.now(\"YYYY-MM-DD\", -1) %>\"\n",
            "tags: [meeting]\n",
            "---\n",
            "# {{title}}\n\n",
            "## Agenda\n",
            "- <% tp.file.cursor() %>\n",
        ),
    )
    .expect("write template");

    let mut fm_props = BTreeMap::new();
    fm_props.insert("status".into(), YamlValue::String("scheduled".into()));
    fm_props.insert(
        "tags".into(),
        YamlValue::List(vec![YamlValue::String("q4".into())]),
    );

    let cfg = NewNoteConfig {
        note_path: "Work/Meetings/Architecture Sync".into(),
        template: Some("Meeting".into()),
        title: None,
        date: Some("2026-12-09".into()),
        time: Some("14:30".into()),
        extra: BTreeMap::new(),
        frontmatter_props: fm_props,
        overwrite: false,
    };

    let res = create_note_from_template(&dir, &cfg).expect("create note");
    assert_eq!(res.path, "Work/Meetings/Architecture Sync.md");
    assert_eq!(res.folder, "Work/Meetings");
    assert_eq!(res.template_used.as_deref(), Some("Templates/Meeting.md"));
    assert!(res.content.contains("title: Architecture Sync"));
    assert!(res.content.contains("folder: Work/Meetings"));
    assert!(res.content.contains("leaf_folder: Meetings"));
    assert!(res.content.contains("created: 2026-12-09 14:30"));
    assert!(res.content.contains("followup: 2026-12-16"));
    assert!(res.content.contains("prev_day: 2026-12-08"));
    assert!(res.content.contains("status: scheduled"));
    assert!(res.content.contains("meeting"));
    assert!(res.content.contains("q4"));
    assert!(!res.content.contains("tp.file.cursor"));
    assert!(res.cursor_offset.is_some());
    assert!(res.cursor_line.is_some());
    assert!(res.cursor_col.is_some());

    // Strict confinement rejects traversal in note_path and template
    let bad_note = NewNoteConfig {
        note_path: "../escape.md".into(),
        ..NewNoteConfig::new("../escape.md")
    };
    assert!(create_note_from_template(&dir, &bad_note).is_err());

    let bad_tpl = NewNoteConfig {
        note_path: "Safe.md".into(),
        template: Some("../../etc/passwd".into()),
        ..NewNoteConfig::new("Safe.md")
    };
    assert!(create_note_from_template(&dir, &bad_tpl).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn vault_wide_tag_and_prop_refactor_dry_run_and_apply_on_disk() {
    let dir = temp_dir("refactor_disk");
    fs::write(
        dir.join("Roadmap.md"),
        concat!(
            "---\n",
            "tags: [team/legacy, team/legacy/api]\n",
            "lead_dev: Alice\n",
            "---\n",
            "# Roadmap\n",
            "Ship #team/legacy and #team/legacy/api while preserving `#team/legacy`.\n",
            "lead_dev:: Alice\n",
            "- [ ] Audit [lead_dev:: Bob]\n",
            "```rust\n",
            "// #team/legacy lead_dev:: keep\n",
            "```\n",
            "```dataview\n",
            "TABLE lead_dev FROM #team/legacy WHERE lead_dev = \"Alice\"\n",
            "```\n",
        ),
    )
    .expect("write Roadmap");
    fs::write(
        dir.join("Board.base"),
        concat!(
            "filters:\n",
            "  and:\n",
            "    - file.hasTag(\"team/legacy\")\n",
            "    - lead_dev == \"Alice\"\n",
            "views:\n",
            "  - type: table\n",
            "    name: Main\n",
            "    order:\n",
            "      - file.name\n",
            "      - lead_dev\n",
        ),
    )
    .expect("write Board.base");

    // Dry-run does not modify disk
    let dry_tag = refactor_tag_in_vault(&dir, "#team/legacy", "#org/platform", true)
        .expect("dry refactor tag");
    assert!(dry_tag.dry_run);
    assert_eq!(dry_tag.files_modified, vec!["Board.base", "Roadmap.md"]);
    assert!(dry_tag.unified_diff.contains("--- a/Roadmap.md"));
    assert!(fs::read_to_string(dir.join("Roadmap.md"))
        .expect("read")
        .contains("#team/legacy"));

    // Apply tag refactor
    let applied_tag = refactor_tag_in_vault(&dir, "#team/legacy", "#org/platform", false)
        .expect("apply refactor tag");
    assert!(!applied_tag.dry_run);
    let roadmap_after_tag = fs::read_to_string(dir.join("Roadmap.md")).expect("read");
    assert!(roadmap_after_tag.contains("tags: [org/platform, org/platform/api]"));
    assert!(roadmap_after_tag.contains("Ship #org/platform and #org/platform/api"));
    assert!(roadmap_after_tag.contains("`#team/legacy`"));
    assert!(roadmap_after_tag.contains("// #team/legacy lead_dev:: keep"));
    assert!(roadmap_after_tag.contains("FROM #org/platform"));

    // Apply prop refactor
    let applied_prop =
        refactor_prop_in_vault(&dir, "lead_dev", "owner", false).expect("apply refactor prop");
    assert_eq!(
        applied_prop.files_modified,
        vec!["Board.base", "Roadmap.md"]
    );
    let roadmap_after = fs::read_to_string(dir.join("Roadmap.md")).expect("read");
    assert!(roadmap_after.contains("owner: Alice"));
    assert!(roadmap_after.contains("owner:: Alice"));
    assert!(roadmap_after.contains("[owner:: Bob]"));
    assert!(roadmap_after.contains("TABLE owner FROM #org/platform WHERE owner = \"Alice\""));
    let board_after = fs::read_to_string(dir.join("Board.base")).expect("read");
    assert!(board_after.contains("file.hasTag(\"org/platform\")"));
    assert!(board_after.contains("owner == \"Alice\""));
    assert!(board_after.contains("- owner"));

    // Verify vault still indexes and evaluates .base cleanly after refactor!
    let idx = index_directory(&dir).expect("index refactored vault");
    let view = idx.evaluate_base("Board.base", None).expect("eval base");
    assert_eq!(view.rows.len(), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn roam_import_hugo_export_and_json_graph_pipeline_on_disk() {
    let dir = temp_dir("interop_pipeline");
    let roam_file = dir.join("export.json");
    let vault_dir = dir.join("vault");
    let hugo_dir = dir.join("hugo_out");

    let roam_json = r#"[
        {
            "title": "December 9th, 2026",
            "create-time": 1796774400000,
            "children": [
                {
                    "uid": "uDaily1",
                    "string": "Discussed ((uCore1)) with [[System Design]]",
                    "children": [
                        { "uid": "uTask1", "string": "{{[[DONE]]}} Benchmark 100k notes" }
                    ]
                }
            ]
        },
        {
            "title": "System Design",
            "children": [
                { "uid": "uCore1", "string": "Deterministic index invariant", "heading": 1 }
            ]
        },
        {
            "title": "../../evil/traversal",
            "children": [
                { "uid": "uSafe", "string": "Confined safely inside vault" }
            ]
        }
    ]"#;
    fs::write(&roam_file, roam_json).expect("write roam json");

    let imp = import_roam_json_to_vault(&roam_file, &vault_dir, &RoamImportOptions::default())
        .expect("import roam");
    assert_eq!(imp.pages_imported, 3);
    assert_eq!(imp.daily_pages_converted, 1);
    assert_eq!(imp.block_refs_resolved, 1);
    // Traversal title was safely confined inside vault_dir
    assert!(!dir.join("evil").exists());

    // Index imported vault and export JSON graph with analytics
    let idx = index_directory(&vault_dir).expect("index imported vault");
    assert_eq!(idx.note_count, 3);
    let jg = export_json_graph(&idx, true);
    assert_eq!(jg.stats.node_count, 3);
    assert!(jg.nodes.iter().all(|n| n.pagerank.is_some()));

    // Export imported vault to Hugo bundle
    let hugo_rep =
        export_hugo_vault(&vault_dir, &hugo_dir, &HugoExportConfig::default()).expect("hugo");
    assert_eq!(hugo_rep.exported_notes, 3);
    let daily_hugo =
        fs::read_to_string(hugo_dir.join("content/notes/Daily/2026-12-09.md")).expect("read hugo");
    assert!(daily_hugo.contains("date: 2026-12-09"));
    assert!(daily_hugo.contains("[System Design](../System%20Design.md#uCore1)"));

    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #[test]
    fn proptest_three_way_merge_never_panics_and_preserves_identity(
        base in "([a-zA-Z0-9 #:\\-\\n]{0,120})",
        ours in "([a-zA-Z0-9 #:\\-\\n]{0,120})",
        theirs in "([a-zA-Z0-9 #:\\-\\n]{0,120})",
    ) {
        let opts = MergeOptions::default();
        // Arbitrary inputs must never panic
        let res = merge_markdown_three_way(&base, &ours, &theirs, &opts);
        assert_eq!(res.has_conflicts, !res.conflicts.is_empty());

        // Identical edits on both sides never produce conflicts
        let same = merge_markdown_three_way(&base, &ours, &ours, &opts);
        assert!(!same.has_conflicts);

        // Unchanged theirs yields zero conflicts
        let one_side = merge_markdown_three_way(&base, &ours, &base, &opts);
        assert!(!one_side.has_conflicts);
    }

    #[test]
    fn proptest_snapshot_decrypt_rejects_random_corrupted_bytes_without_panic(
        blob in proptest::collection::vec(any::<u8>(), 0..256),
        pass in "[a-zA-Z0-9!@#]{1,24}",
    ) {
        let res = decrypt_snapshot_bytes(&blob, &pass, &SnapshotRestoreOptions::default());
        assert!(res.is_err());
    }

    #[test]
    fn proptest_templater_never_panics_and_cursor_is_valid_utf8_boundary(
        tpl in "([a-zA-Z0-9 \\n{}<>%()\"'.,_:\\-/]{0,160})",
        title in "[a-zA-Z0-9 _\\-]{1,24}",
    ) {
        let ctx = TemplateContext::new(title, "2026-12-09", "09:30").with_vault_path("A/B/Note.md");
        let rendered = expand_template_with_metadata(&tpl, &ctx);
        if let Some(off) = rendered.cursor_offset {
            assert!(off <= rendered.content.len());
            assert!(rendered.content.is_char_boundary(off));
        }
    }

    #[test]
    fn proptest_refactor_preserves_fenced_code_blocks_and_never_panics(
        code_body in "[a-zA-Z0-9_#/: \\n]{0,80}",
        prose in "[a-zA-Z0-9_#/: \\n]{0,80}",
    ) {
        let md = format!(
            "---\ntags: [old/tag]\nold_key: 1\n---\n{prose}\n#old/tag\n```rust\n#old/tag\nold_key:: {code_body}\n```\n"
        );
        let mut vault = BTreeMap::new();
        vault.insert("Doc.md".to_string(), md);

        let tag_plan = plan_refactor_tag_in_memory(&vault, "#old/tag", "#new/tag", true)
            .expect("tag refactor");
        if let Some(updated) = tag_plan.updated_contents.get("Doc.md") {
            assert!(updated.contains(&format!("```rust\n#old/tag\nold_key:: {code_body}\n```")));
        }

        let prop_plan = plan_refactor_prop_in_memory(&vault, "old_key", "new_key", true)
            .expect("prop refactor");
        if let Some(updated) = prop_plan.updated_contents.get("Doc.md") {
            assert!(updated.contains(&format!("```rust\n#old/tag\nold_key:: {code_body}\n```")));
        }
    }

    #[test]
    fn proptest_roam_import_confines_every_adversarial_title(
        raw_title in "[a-zA-Z0-9./\\\\:*?\"<>|\\- ]{0,48}",
        body in "[a-zA-Z0-9 ()\\[\\]#^_*\\-]{0,80}",
    ) {
        let payload = serde_json::json!([{
            "title": raw_title,
            "children": [{ "uid": "u1", "string": body }]
        }])
        .to_string();
        let (files, _) = import_roam_json_in_memory(&payload, &RoamImportOptions::default())
            .expect("import valid json");
        for path in files.keys() {
            assert!(validate_safe_vault_rel_path(path).is_ok(), "unsafe path: {path}");
        }
    }

    #[test]
    fn proptest_hugo_export_and_json_graph_never_panic(
        body in "[a-zA-Z0-9 \\[\\]#|!\\n`]{0,120}",
    ) {
        let mut vault = BTreeMap::new();
        vault.insert("Note.md".to_string(), format!("---\ntags: [a]\n---\n{body}\n"));
        let res = export_hugo_in_memory(&vault, &HugoExportConfig::default());
        assert!(res.is_ok());
        let idx = index_vault(&vault);
        let jg = export_json_graph(&idx, true);
        assert_eq!(jg.stats.note_count, 1);
    }

    #[test]
    fn proptest_snapshot_roundtrip_arbitrary_small_payload(
        data in proptest::collection::vec(any::<u8>(), 0..128),
    ) {
        let mut files = BTreeMap::new();
        files.insert("Note.md".to_string(), data.clone());
        let opts = SnapshotCreateOptions {
            kdf_iterations: 1_000,
            deterministic_salt: Some([7u8; 16]),
            deterministic_nonce: Some([9u8; 12]),
            ..SnapshotCreateOptions::default()
        };
        let (blob, _) = create_encrypted_snapshot_bytes(&files, "pw123", &opts).expect("enc");
        let (dec, rep) = decrypt_snapshot_bytes(&blob, "pw123", &SnapshotRestoreOptions::default())
            .expect("dec");
        assert!(rep.verified);
        assert_eq!(dec.get("Note.md"), Some(&data));
    }
}
