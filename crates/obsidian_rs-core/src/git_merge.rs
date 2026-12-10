use crate::crdt::crdt_merge_notes;
use crate::error::VaultError;
use crate::merge::{merge_markdown_three_way, MergeConflict, MergeOptions};
use crate::templates::atomic_write_file;
use crate::yaml::split_frontmatter_and_body;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Merge strategy executed by `obsidian-rs git-merge-driver`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitMergeStrategy {
    /// Semantic 3-way YAML frontmatter + section-aware Markdown merge (exit 0 clean, exit 1 conflict).
    Semantic,
    /// Conflict-free CRDT join (LWW frontmatter + add-wins tag sets + RGA body; always converges, exit 0).
    Crdt,
    /// CRDT-converged YAML frontmatter combined with semantic 3-way Markdown body merge (exit 0 clean, exit 1 on body conflict).
    Hybrid,
}

impl GitMergeStrategy {
    pub fn parse_str(raw: &str) -> Result<Self, VaultError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "semantic" => Ok(GitMergeStrategy::Semantic),
            "crdt" => Ok(GitMergeStrategy::Crdt),
            "hybrid" => Ok(GitMergeStrategy::Hybrid),
            other => Err(VaultError::Merge(format!(
                "unknown git merge strategy '{other}' (expected semantic, crdt, or hybrid)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            GitMergeStrategy::Semantic => "semantic",
            GitMergeStrategy::Crdt => "crdt",
            GitMergeStrategy::Hybrid => "hybrid",
        }
    }
}

/// Configuration for the Git custom merge driver wrapper (`%O %A %B`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitMergeDriverOptions {
    pub strategy: GitMergeStrategy,
    pub ours_label: String,
    pub theirs_label: String,
    pub base_label: String,
    /// Conflict marker width (`%L` passed by Git, default `7`).
    pub marker_size: usize,
    /// Emit diff3-style `||||||| base` sections in conflict blocks.
    pub show_base: bool,
    /// Optional logical repository path (`%P` passed by Git).
    pub logical_path: Option<String>,
    /// When `true` (default Git driver contract), overwrite `ours` (`%A`) atomically in place unless an explicit output path is given.
    pub write_in_place: bool,
}

impl Default for GitMergeDriverOptions {
    fn default() -> Self {
        Self {
            strategy: GitMergeStrategy::Semantic,
            ours_label: "ours".to_string(),
            theirs_label: "theirs".to_string(),
            base_label: "base".to_string(),
            marker_size: 7,
            show_base: false,
            logical_path: None,
            write_in_place: true,
        }
    }
}

/// Deterministic structured report returned by the Git custom merge driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitMergeDriverReport {
    /// Standard Git merge driver exit code (`0` = clean merge, `1` = unresolved conflicts).
    pub exit_code: i32,
    pub strategy: GitMergeStrategy,
    pub clean: bool,
    pub has_conflicts: bool,
    pub frontmatter_conflicts: usize,
    pub body_conflicts: usize,
    pub logical_path: Option<String>,
    pub written_path: Option<String>,
    pub merged: String,
    pub conflicts: Vec<MergeConflict>,
}

/// Execute the Git merge driver in memory over `(base, ours, theirs)`.
pub fn run_git_merge_driver_in_memory(
    base: &str,
    ours: &str,
    theirs: &str,
    opts: &GitMergeDriverOptions,
) -> Result<GitMergeDriverReport, VaultError> {
    let marker_size = opts.marker_size.clamp(3, 32);

    match opts.strategy {
        GitMergeStrategy::Semantic => {
            let m_opts = MergeOptions {
                ours_label: opts.ours_label.clone(),
                theirs_label: opts.theirs_label.clone(),
                base_label: opts.base_label.clone(),
                show_base: opts.show_base,
            };
            let res = merge_markdown_three_way(base, ours, theirs, &m_opts);
            let merged = adjust_conflict_marker_width(&res.merged, marker_size);
            let exit_code = if res.has_conflicts { 1 } else { 0 };
            Ok(GitMergeDriverReport {
                exit_code,
                strategy: opts.strategy,
                clean: !res.has_conflicts,
                has_conflicts: res.has_conflicts,
                frontmatter_conflicts: res.frontmatter_conflicts,
                body_conflicts: res.body_conflicts,
                logical_path: opts.logical_path.clone(),
                written_path: None,
                merged,
                conflicts: res.conflicts,
            })
        }
        GitMergeStrategy::Crdt => {
            let report = crdt_merge_notes(
                base,
                &[
                    (opts.ours_label.as_str(), ours),
                    (opts.theirs_label.as_str(), theirs),
                ],
            )?;
            Ok(GitMergeDriverReport {
                exit_code: 0,
                strategy: opts.strategy,
                clean: true,
                has_conflicts: false,
                frontmatter_conflicts: 0,
                body_conflicts: 0,
                logical_path: opts.logical_path.clone(),
                written_path: None,
                merged: report.merged,
                conflicts: Vec::new(),
            })
        }
        GitMergeStrategy::Hybrid => {
            // Merge YAML frontmatter conflict-free via CRDT, and merge Markdown body via 3-way semantic diff
            let crdt_res = crdt_merge_notes(
                base,
                &[
                    (opts.ours_label.as_str(), ours),
                    (opts.theirs_label.as_str(), theirs),
                ],
            )?;
            let (crdt_fm_raw, _) = split_frontmatter_and_body(&crdt_res.merged);
            let (_, base_body) = split_frontmatter_and_body(base);
            let (_, ours_body) = split_frontmatter_and_body(ours);
            let (_, theirs_body) = split_frontmatter_and_body(theirs);

            let m_opts = MergeOptions {
                ours_label: opts.ours_label.clone(),
                theirs_label: opts.theirs_label.clone(),
                base_label: opts.base_label.clone(),
                show_base: opts.show_base,
            };
            let body_res = merge_markdown_three_way(&base_body, &ours_body, &theirs_body, &m_opts);
            let merged_body = adjust_conflict_marker_width(&body_res.merged, marker_size);

            let mut merged = String::with_capacity(merged_body.len() + 256);
            if let Some((raw_fm, _)) = crdt_fm_raw {
                merged.push_str("---\n");
                merged.push_str(&raw_fm);
                if !raw_fm.is_empty() && !raw_fm.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str("---\n");
            }
            merged.push_str(&merged_body);

            let exit_code = if body_res.has_conflicts { 1 } else { 0 };
            Ok(GitMergeDriverReport {
                exit_code,
                strategy: opts.strategy,
                clean: !body_res.has_conflicts,
                has_conflicts: body_res.has_conflicts,
                frontmatter_conflicts: 0,
                body_conflicts: body_res.body_conflicts,
                logical_path: opts.logical_path.clone(),
                written_path: None,
                merged,
                conflicts: body_res.conflicts,
            })
        }
    }
}

/// Run the Git custom merge driver against `<base>` (`%O`), `<ours>` (`%A`), and `<theirs>` (`%B`) on disk.
///
/// Follows Git's merge driver contract: atomically writes the merged output into `output_override`
/// if provided, or overwrites `ours_path` (`%A`) in place when `opts.write_in_place` is `true`.
pub fn run_git_merge_driver_files(
    base_path: impl AsRef<Path>,
    ours_path: impl AsRef<Path>,
    theirs_path: impl AsRef<Path>,
    output_override: Option<&Path>,
    opts: &GitMergeDriverOptions,
) -> Result<GitMergeDriverReport, VaultError> {
    let bp = base_path.as_ref();
    let op = ours_path.as_ref();
    let tp = theirs_path.as_ref();

    let base_str = fs::read_to_string(bp).map_err(|source| VaultError::Io {
        path: bp.to_path_buf(),
        source,
    })?;
    let ours_str = fs::read_to_string(op).map_err(|source| VaultError::Io {
        path: op.to_path_buf(),
        source,
    })?;
    let theirs_str = fs::read_to_string(tp).map_err(|source| VaultError::Io {
        path: tp.to_path_buf(),
        source,
    })?;

    let mut report = run_git_merge_driver_in_memory(&base_str, &ours_str, &theirs_str, opts)?;

    let target = output_override.or(if opts.write_in_place { Some(op) } else { None });
    if let Some(dest) = target {
        atomic_write_file(dest, report.merged.as_bytes())?;
        report.written_path = Some(dest.display().to_string());
    }

    Ok(report)
}

/// Generate copy-pasteable `.git/config` and `.gitattributes` setup instructions for the merge driver.
pub fn git_merge_driver_config_snippet(strategy: GitMergeStrategy) -> String {
    format!(
        "# Add to .git/config (or ~/.gitconfig):\n\
[merge \"obsidian-rs\"]\n\
\tname = obsidian-rs semantic Markdown + CRDT merge driver ({strat})\n\
\tdriver = obsidian-rs git-merge-driver %O %A %B --strategy {strat} --marker-size %L --path %P\n\
\n\
# Add to .gitattributes in your vault repository:\n\
*.md merge=obsidian-rs\n",
        strat = strategy.as_str()
    )
}

fn adjust_conflict_marker_width(text: &str, marker_size: usize) -> String {
    if marker_size == 7 {
        return text.to_string();
    }
    let lt = "<".repeat(marker_size);
    let eq = "=".repeat(marker_size);
    let gt = ">".repeat(marker_size);
    let pipe = "|".repeat(marker_size);

    let mut out = String::with_capacity(text.len() + 64);
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(rest) = line.strip_prefix("<<<<<<<") {
            out.push_str(&lt);
            out.push_str(rest);
        } else if line == "=======" {
            out.push_str(&eq);
        } else if let Some(rest) = line.strip_prefix(">>>>>>>") {
            out.push_str(&gt);
            out.push_str(rest);
        } else if let Some(rest) = line.strip_prefix("|||||||") {
            out.push_str(&pipe);
            out.push_str(rest);
        } else {
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn semantic_driver_returns_0_for_disjoint_and_1_for_conflict() {
        let base = "---\ntags:\n  - core\nstatus: draft\n---\n# Intro\nLine 1\n\n# Plan\nStep 1\n";
        let ours = "---\ntags:\n  - core\n  - rust\nstatus: active\n---\n# Intro\nLine 1 updated\n\n# Plan\nStep 1\n";
        let theirs = "---\ntags:\n  - core\n  - sync\nstatus: draft\n---\n# Intro\nLine 1\n\n# Plan\nStep 1 updated\n";

        let clean =
            run_git_merge_driver_in_memory(base, ours, theirs, &GitMergeDriverOptions::default())
                .expect("semantic clean");
        assert_eq!(clean.exit_code, 0);
        assert!(clean.clean);
        assert!(clean.merged.contains("rust"));
        assert!(clean.merged.contains("sync"));
        assert!(clean.merged.contains("Line 1 updated"));
        assert!(clean.merged.contains("Step 1 updated"));

        let conflict_theirs = "---\ntags:\n  - core\nstatus: archived\n---\n# Intro\nLine 1 conflict\n\n# Plan\nStep 1\n";
        let opts = GitMergeDriverOptions {
            marker_size: 9,
            ..GitMergeDriverOptions::default()
        };
        let conf = run_git_merge_driver_in_memory(base, ours, conflict_theirs, &opts)
            .expect("semantic conflict");
        assert_eq!(conf.exit_code, 1);
        assert!(conf.has_conflicts);
        assert!(conf.merged.contains("<<<<<<<<< ours"));
        assert!(conf.merged.contains("========="));
        assert!(conf.merged.contains(">>>>>>>>> theirs"));
    }

    #[test]
    fn crdt_driver_always_exits_0_and_converges() {
        let base = "---\nstatus: draft\ntags: [a]\n---\nHello world\n";
        let ours = "---\nstatus: active\ntags: [a, b]\n---\nHello from ours\n";
        let theirs = "---\nstatus: review\ntags: [a, c]\n---\nHello from theirs\n";
        let opts = GitMergeDriverOptions {
            strategy: GitMergeStrategy::Crdt,
            ..GitMergeDriverOptions::default()
        };
        let res = run_git_merge_driver_in_memory(base, ours, theirs, &opts).expect("crdt merge");
        assert_eq!(res.exit_code, 0);
        assert!(res.clean);
        assert!(!res.merged.contains("<<<<<<<"));
        assert!(res.merged.contains("b"));
        assert!(res.merged.contains("c"));
    }

    proptest! {
        #[test]
        fn proptest_git_merge_driver_exit_codes_consistent(
            base_line in "[a-zA-Z0-9 ]{0,40}",
            ours_line in "[a-zA-Z0-9 ]{0,40}",
            theirs_line in "[a-zA-Z0-9 ]{0,40}",
            marker_size in 3usize..15usize,
        ) {
            let base = format!("# Note\n{base_line}\n");
            let ours = format!("# Note\n{ours_line}\n");
            let theirs = format!("# Note\n{theirs_line}\n");

            let sem_opts = GitMergeDriverOptions {
                strategy: GitMergeStrategy::Semantic,
                marker_size,
                ..GitMergeDriverOptions::default()
            };
            let sem = run_git_merge_driver_in_memory(&base, &ours, &theirs, &sem_opts).expect("sem");
            prop_assert_eq!(sem.exit_code, if sem.has_conflicts { 1 } else { 0 });
            prop_assert_eq!(sem.clean, !sem.has_conflicts);

            let crdt_opts = GitMergeDriverOptions {
                strategy: GitMergeStrategy::Crdt,
                ..GitMergeDriverOptions::default()
            };
            let crdt = run_git_merge_driver_in_memory(&base, &ours, &theirs, &crdt_opts).expect("crdt");
            prop_assert_eq!(crdt.exit_code, 0);
            prop_assert!(crdt.clean);
            prop_assert!(!crdt.merged.contains("<<<<<<<"));
        }
    }
}
