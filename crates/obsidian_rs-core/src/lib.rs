#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultIndex {
    pub note_count: usize,
    pub resolved_links: usize,
    pub unresolved_links: Vec<String>,
    pub tags: Vec<String>,
    pub open_tasks: usize,
    pub done_tasks: usize,
}

pub fn index_vault(files: &BTreeMap<String, String>) -> VaultIndex {
    let mut known_titles: BTreeSet<String> = BTreeSet::new();
    let mut aliases_map: BTreeSet<String> = BTreeSet::new();
    let mut tags: BTreeSet<String> = BTreeSet::new();
    let mut raw_links: Vec<String> = Vec::new();
    let mut open_tasks = 0usize;
    let mut done_tasks = 0usize;

    for (path, content) in files {
        if let Some(stem) = path.rsplit('/').next().and_then(|f| f.strip_suffix(".md")) {
            known_titles.insert(stem.to_lowercase());
        }
        let lines: Vec<&str> = content.lines().collect();
        let mut body_start = 0usize;
        if lines.first().copied() == Some("---") {
            for (idx, line) in lines.iter().enumerate().skip(1) {
                if *line == "---" {
                    body_start = idx + 1;
                    break;
                }
                if let Some(rest) = line.strip_prefix("tags:") {
                    for t in rest
                        .trim()
                        .trim_matches(|c| c == '[' || c == ']')
                        .split(',')
                    {
                        let clean = t.trim().trim_start_matches('#');
                        if !clean.is_empty() {
                            tags.insert(clean.to_string());
                        }
                    }
                } else if let Some(rest) = line.strip_prefix("aliases:") {
                    for a in rest
                        .trim()
                        .trim_matches(|c| c == '[' || c == ']')
                        .split(',')
                    {
                        let clean = a.trim();
                        if !clean.is_empty() {
                            aliases_map.insert(clean.to_lowercase());
                        }
                    }
                }
            }
        }

        for line in &lines[body_start..] {
            let trimmed = line.trim();
            if trimmed.starts_with("- [ ] ") {
                open_tasks += 1;
            } else if trimmed.starts_with("- [x] ") || trimmed.starts_with("- [X] ") {
                done_tasks += 1;
            }

            // Parse wikilinks [[target|alias]] ignoring embeds ![[...]]
            let mut rest = *line;
            while let Some(pos) = rest.find("[[") {
                let is_embed = pos > 0 && rest.as_bytes()[pos - 1] == b'!';
                rest = &rest[pos + 2..];
                if let Some(end) = rest.find("]]") {
                    if !is_embed {
                        let inner = &rest[..end];
                        let target = inner
                            .split('|')
                            .next()
                            .unwrap_or("")
                            .split('#')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !target.is_empty() {
                            raw_links.push(target.to_string());
                        }
                    }
                    rest = &rest[end + 2..];
                } else {
                    break;
                }
            }

            // Parse inline #tags outside inline backticks
            let mut in_code = false;
            let bytes = line.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    in_code = !in_code;
                    i += 1;
                    continue;
                }
                if !in_code && bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || matches!(bytes[end], b'/' | b'-' | b'_'))
                    {
                        end += 1;
                    }
                    if end > start {
                        tags.insert(line[start..end].to_string());
                    }
                    i = end;
                    continue;
                }
                i += 1;
            }
        }
    }

    let mut resolved_links = 0usize;
    let mut unresolved: BTreeSet<String> = BTreeSet::new();
    for link in raw_links {
        let lower = link.to_lowercase();
        if known_titles.contains(&lower) || aliases_map.contains(&lower) {
            resolved_links += 1;
        } else {
            unresolved.insert(link);
        }
    }

    VaultIndex {
        note_count: files.len(),
        resolved_links,
        unresolved_links: unresolved.into_iter().collect(),
        tags: tags.into_iter().collect(),
        open_tasks,
        done_tasks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn resolves_aliases_and_ignores_code_tags() {
        let mut m = BTreeMap::new();
        m.insert(
            "A.md".into(),
            "---\naliases: [Alpha]\n---\nLink [[Alpha]] `#fake` #real/tag\n".into(),
        );
        let idx = index_vault(&m);
        assert_eq!(idx.resolved_links, 1);
        assert_eq!(idx.tags, vec!["real/tag"]);
    }

    proptest! {
        #[test]
        fn never_panics_on_random_markdown(body in ".*") {
            let mut m = BTreeMap::new();
            m.insert("Note.md".into(), body);
            let idx = index_vault(&m);
            prop_assert_eq!(idx.note_count, 1);
        }
    }
}
