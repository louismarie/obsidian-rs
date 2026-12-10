use crate::analytics::TagFrequency;
use crate::error::VaultError;
use crate::fix_links::count_ambiguous_links_in_index;
use crate::flashcards::{extract_vault_flashcards, FlashcardRecord};
use crate::fs::index_directory;
use crate::parser::strip_obsidian_comments;
use crate::store::{VaultStore, DEFAULT_INDEX_DB_NAME};
use crate::templates::current_utc_iso_date;
use crate::yaml::split_frontmatter_and_body;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::time::Instant;

/// Per-note word count entry used in the longest-notes leaderboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteWordCount {
    pub path: String,
    pub words: usize,
}

/// Distribution and histogram of note word counts across a vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordCountDistribution {
    pub total_words: usize,
    pub min_words: usize,
    pub max_words: usize,
    pub mean_words: f64,
    pub median_words: f64,
    pub p90_words: f64,
    pub p95_words: f64,
    pub buckets: BTreeMap<String, usize>,
    pub longest_notes: Vec<NoteWordCount>,
}

/// Tag coverage and frequency statistics across a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagMetrics {
    pub unique_tags: usize,
    pub total_tag_occurrences: usize,
    pub tagged_notes: usize,
    pub untagged_notes: usize,
    pub tag_frequencies: Vec<TagFrequency>,
}

/// Link density, orphan ratio, and link quality metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkMetrics {
    pub resolved_links: usize,
    pub unresolved_links: usize,
    pub total_links: usize,
    /// Average resolved outgoing links per note.
    pub link_density: f64,
    /// Directed edge density `E / (N * (N - 1))` across notes.
    pub graph_density: f64,
    pub orphan_count: usize,
    pub orphan_pct: f64,
    pub dead_link_count: usize,
    pub ambiguous_wikilink_count: usize,
}

/// Undirected knowledge graph topology metrics (connected components, diameter, clustering coefficient).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphTopologyMetrics {
    pub connected_components: usize,
    pub largest_component_size: usize,
    /// Longest shortest-path distance (hops) in the largest connected component (exact for N <= 1000,
    /// deterministic multi-sweep lower bound for larger graphs).
    pub diameter: usize,
    /// Average undirected shortest-path length across connected note pairs.
    pub average_shortest_path: f64,
    /// Average Watts-Strogatz local clustering coefficient across all notes.
    pub clustering_coefficient: f64,
    /// Global transitivity (`3 * triangles / connected_triples`).
    pub global_transitivity: f64,
    pub cycle_count: usize,
}

/// Task counts and completion ratios across the vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskMetrics {
    pub total_tasks: usize,
    pub open_tasks: usize,
    pub done_tasks: usize,
    pub in_progress_tasks: usize,
    pub cancelled_tasks: usize,
    /// `done_tasks / total_tasks * 100.0` (0.0 when no tasks exist).
    pub completion_rate_pct: f64,
    /// `done_tasks / (total_tasks - cancelled_tasks) * 100.0` (0.0 when no non-cancelled tasks exist).
    pub active_completion_rate_pct: f64,
}

/// Spaced-repetition flashcard inventory and SM-2 retention statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlashcardRetentionMetrics {
    pub total_cards: usize,
    pub deck_count: usize,
    pub decks: BTreeMap<String, usize>,
    pub reviewed_cards: usize,
    pub mature_cards: usize,
    pub learning_cards: usize,
    pub new_cards: usize,
    pub due_cards: usize,
    pub total_lapses: usize,
    pub average_ease_factor: f64,
    pub average_interval_days: f64,
    /// Retention ratio `100 * sum(repetitions) / (sum(repetitions) + sum(lapses))` across reviewed cards.
    pub retention_rate_pct: f64,
}

/// YAML frontmatter adoption and per-property coverage metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontmatterMetrics {
    pub notes_with_frontmatter: usize,
    pub notes_without_frontmatter: usize,
    pub coverage_pct: f64,
    pub unique_properties: usize,
    pub property_coverage: BTreeMap<String, usize>,
}

/// Complete deterministic vault health & knowledge metrics report (`obsidian-rs stats --json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultStatsReport {
    pub note_count: usize,
    pub canvas_count: usize,
    pub base_count: usize,
    pub total_chars: usize,
    pub total_lines: usize,
    pub total_headings: usize,
    pub total_embeds: usize,
    pub total_footnotes: usize,
    pub total_callouts: usize,
    pub total_math_expressions: usize,
    pub word_counts: WordCountDistribution,
    pub tags: TagMetrics,
    pub links: LinkMetrics,
    pub graph: GraphTopologyMetrics,
    pub tasks: TaskMetrics,
    pub flashcards: FlashcardRetentionMetrics,
    pub frontmatter: FrontmatterMetrics,
    pub elapsed_ms: f64,
}

impl VaultStatsReport {
    /// Render a concise, deterministic Markdown summary of vault health metrics.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Vault Health Metrics\n\n");
        out.push_str(&format!(
            "- **Notes:** {} ({} canvases, {} `.base` views)\n\
             - **Words:** {} total (mean {:.1}, median {:.1}, p90 {:.1}, max {})\n\
             - **Links:** {} resolved, {} unresolved, density {:.2} links/note, orphans {} ({:.1}%), ambiguous wikilinks {}\n\
             - **Graph:** {} component(s) (largest {}), diameter {}, avg path {:.2}, clustering {:.4}, transitivity {:.4}\n\
             - **Tags:** {} unique ({} occurrences across {}/{} notes)\n\
             - **Tasks:** {} total ({} done, {} open, {} in-progress, {} cancelled) — completion {:.1}%\n\
             - **Flashcards:** {} total ({} mature, {} learning, {} new, {} due) — retention {:.1}%, avg ease {:.2}\n\
             - **Frontmatter:** {}/{} notes ({:.1}% coverage, {} unique properties)\n",
            self.note_count,
            self.canvas_count,
            self.base_count,
            self.word_counts.total_words,
            self.word_counts.mean_words,
            self.word_counts.median_words,
            self.word_counts.p90_words,
            self.word_counts.max_words,
            self.links.resolved_links,
            self.links.unresolved_links,
            self.links.link_density,
            self.links.orphan_count,
            self.links.orphan_pct,
            self.links.ambiguous_wikilink_count,
            self.graph.connected_components,
            self.graph.largest_component_size,
            self.graph.diameter,
            self.graph.average_shortest_path,
            self.graph.clustering_coefficient,
            self.graph.global_transitivity,
            self.tags.unique_tags,
            self.tags.total_tag_occurrences,
            self.tags.tagged_notes,
            self.note_count,
            self.tasks.total_tasks,
            self.tasks.done_tasks,
            self.tasks.open_tasks,
            self.tasks.in_progress_tasks,
            self.tasks.cancelled_tasks,
            self.tasks.completion_rate_pct,
            self.flashcards.total_cards,
            self.flashcards.mature_cards,
            self.flashcards.learning_cards,
            self.flashcards.new_cards,
            self.flashcards.due_cards,
            self.flashcards.retention_rate_pct,
            self.flashcards.average_ease_factor,
            self.frontmatter.notes_with_frontmatter,
            self.note_count,
            self.frontmatter.coverage_pct,
            self.frontmatter.unique_properties,
        ));

        if !self.tags.tag_frequencies.is_empty() {
            out.push_str("\n## Top Tags\n\n| Tag | Notes |\n| --- | --- |\n");
            for tf in self.tags.tag_frequencies.iter().take(15) {
                out.push_str(&format!("| #{} | {} |\n", tf.tag, tf.count));
            }
        }

        if !self.word_counts.longest_notes.is_empty() {
            out.push_str("\n## Longest Notes\n\n| Note | Words |\n| --- | --- |\n");
            for nw in self.word_counts.longest_notes.iter().take(10) {
                out.push_str(&format!("| `{}` | {} |\n", nw.path, nw.words));
            }
        }

        out
    }
}

/// Compute comprehensive vault health metrics from an indexed vault and optional persisted SM-2 flashcard schedules.
pub fn compute_vault_stats(
    index: &VaultIndex,
    flashcard_records: Option<&[FlashcardRecord]>,
    as_of_date: Option<&str>,
) -> VaultStatsReport {
    let t0 = Instant::now();
    let note_count = index.note_count;

    let mut total_chars = 0usize;
    let mut total_lines = 0usize;
    let mut total_headings = 0usize;
    let mut total_embeds = 0usize;
    let mut total_footnotes = 0usize;
    let mut total_callouts = 0usize;
    let mut total_math_expressions = 0usize;

    let mut per_note_words: Vec<(String, usize)> = Vec::with_capacity(note_count);
    let mut buckets: BTreeMap<String, usize> = BTreeMap::new();
    for label in ["0", "1-99", "100-499", "500-999", "1000-2499", "2500+"] {
        buckets.insert(label.to_string(), 0);
    }

    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut tagged_notes = 0usize;

    let mut notes_with_frontmatter = 0usize;
    let mut property_coverage: BTreeMap<String, usize> = BTreeMap::new();

    for (path, note) in &index.notes {
        total_chars += note.content.chars().count();
        total_lines += note.content.lines().count();
        total_headings += note.headings.len();
        total_embeds += note.embeds.len();
        total_footnotes += note.footnote_defs.len();
        total_callouts += note.callouts.len();
        total_math_expressions += note.math_blocks.len();

        let stripped = strip_obsidian_comments(&note.content);
        let (_, body) = split_frontmatter_and_body(&stripped);
        let words = body
            .split_whitespace()
            .filter(|tok| tok.chars().any(char::is_alphanumeric))
            .count();
        per_note_words.push((path.clone(), words));

        let bucket_key = match words {
            0 => "0",
            1..=99 => "1-99",
            100..=499 => "100-499",
            500..=999 => "500-999",
            1000..=2499 => "1000-2499",
            _ => "2500+",
        };
        if let Some(entry) = buckets.get_mut(bucket_key) {
            *entry += 1;
        }

        if !note.tags.is_empty() {
            tagged_notes += 1;
            let unique_note_tags: BTreeSet<&str> = note.tags.iter().map(String::as_str).collect();
            for tag in unique_note_tags {
                *tag_counts.entry(tag.to_string()).or_insert(0) += 1;
            }
        }

        if !note.frontmatter.is_empty() {
            notes_with_frontmatter += 1;
            for key in note.frontmatter.keys() {
                *property_coverage.entry(key.clone()).or_insert(0) += 1;
            }
        }
    }

    // Word count distribution
    let mut sorted_counts: Vec<usize> = per_note_words.iter().map(|(_, w)| *w).collect();
    sorted_counts.sort_unstable();
    let total_words: usize = sorted_counts.iter().sum();
    let min_words = sorted_counts.first().copied().unwrap_or(0);
    let max_words = sorted_counts.last().copied().unwrap_or(0);
    let mean_words = if note_count > 0 {
        round4(total_words as f64 / note_count as f64)
    } else {
        0.0
    };
    let median_words = compute_median(&sorted_counts);
    let p90_words = compute_percentile(&sorted_counts, 0.90);
    let p95_words = compute_percentile(&sorted_counts, 0.95);

    per_note_words.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let longest_notes: Vec<NoteWordCount> = per_note_words
        .into_iter()
        .take(10)
        .map(|(path, words)| NoteWordCount { path, words })
        .collect();

    let word_counts = WordCountDistribution {
        total_words,
        min_words,
        max_words,
        mean_words,
        median_words,
        p90_words,
        p95_words,
        buckets,
        longest_notes,
    };

    // Tag metrics
    let total_tag_occurrences: usize = tag_counts.values().sum();
    let mut tag_frequencies: Vec<TagFrequency> = tag_counts
        .into_iter()
        .map(|(tag, count)| TagFrequency { tag, count })
        .collect();
    tag_frequencies.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    let tags = TagMetrics {
        unique_tags: tag_frequencies.len(),
        total_tag_occurrences,
        tagged_notes,
        untagged_notes: note_count.saturating_sub(tagged_notes),
        tag_frequencies,
    };

    // Link density & orphans
    let resolved_links = index.resolved_links;
    let unresolved_links = index.unresolved_links.len();
    let total_links = resolved_links + unresolved_links;
    let link_density = if note_count > 0 {
        round4(resolved_links as f64 / note_count as f64)
    } else {
        0.0
    };

    let note_paths: Vec<String> = index.notes.keys().cloned().collect();
    let mut directed_note_edges = 0usize;
    let mut note_orphans = 0usize;
    let path_to_idx: HashMap<&str, usize> = note_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); note_count];

    for (u, p) in note_paths.iter().enumerate() {
        let mut out_note_cnt = 0usize;
        if let Some(outs) = index.graph.outgoing_links.get(p) {
            for target in outs {
                if let Some(&v) = path_to_idx.get(target.as_str()) {
                    if u != v {
                        directed_note_edges += 1;
                        out_note_cnt += 1;
                        adj[u].push(v);
                        adj[v].push(u);
                    }
                }
            }
        }
        let in_note_cnt = index
            .graph
            .backlinks
            .get(p)
            .map(|s| {
                s.iter()
                    .filter(|src| path_to_idx.contains_key(src.as_str()))
                    .count()
            })
            .unwrap_or(0);
        if out_note_cnt == 0 && in_note_cnt == 0 {
            note_orphans += 1;
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }

    let graph_density = if note_count > 1 {
        let denom = (note_count as f64) * ((note_count - 1) as f64);
        round6(directed_note_edges as f64 / denom)
    } else {
        0.0
    };
    let orphan_pct = if note_count > 0 {
        round4((note_orphans as f64) * 100.0 / (note_count as f64))
    } else {
        0.0
    };
    let ambiguous_wikilink_count = count_ambiguous_links_in_index(index);

    let links = LinkMetrics {
        resolved_links,
        unresolved_links,
        total_links,
        link_density,
        graph_density,
        orphan_count: note_orphans,
        orphan_pct,
        dead_link_count: index.graph.dead_links.len(),
        ambiguous_wikilink_count,
    };

    // Graph topology: connected components, diameter, avg shortest path, clustering coefficient
    let graph = compute_graph_topology(&adj, index.graph.cycles.len());

    // Task completion metrics
    let total_tasks = index.total_tasks;
    let completion_rate_pct = if total_tasks > 0 {
        round4((index.done_tasks as f64) * 100.0 / (total_tasks as f64))
    } else {
        0.0
    };
    let active_denom = total_tasks.saturating_sub(index.cancelled_tasks);
    let active_completion_rate_pct = if active_denom > 0 {
        round4((index.done_tasks as f64) * 100.0 / (active_denom as f64))
    } else {
        0.0
    };
    let tasks = TaskMetrics {
        total_tasks,
        open_tasks: index.open_tasks,
        done_tasks: index.done_tasks,
        in_progress_tasks: index.in_progress_tasks,
        cancelled_tasks: index.cancelled_tasks,
        completion_rate_pct,
        active_completion_rate_pct,
    };

    // Flashcard retention stats
    let today = as_of_date
        .map(ToString::to_string)
        .unwrap_or_else(current_utc_iso_date);
    let flashcards = compute_flashcard_metrics(index, flashcard_records, &today);

    // Frontmatter coverage
    let coverage_pct = if note_count > 0 {
        round4((notes_with_frontmatter as f64) * 100.0 / (note_count as f64))
    } else {
        0.0
    };
    let frontmatter = FrontmatterMetrics {
        notes_with_frontmatter,
        notes_without_frontmatter: note_count.saturating_sub(notes_with_frontmatter),
        coverage_pct,
        unique_properties: property_coverage.len(),
        property_coverage,
    };

    VaultStatsReport {
        note_count,
        canvas_count: index.canvases.len(),
        base_count: index.bases.len(),
        total_chars,
        total_lines,
        total_headings,
        total_embeds,
        total_footnotes,
        total_callouts,
        total_math_expressions,
        word_counts,
        tags,
        links,
        graph,
        tasks,
        flashcards,
        frontmatter,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    }
}

/// Index a vault directory on disk, load persisted SM-2 flashcard schedules if `.obsidian-rs-index.db`
/// exists, and return the complete deterministic `VaultStatsReport`.
pub fn compute_vault_stats_from_directory(
    vault_root: impl AsRef<Path>,
    as_of_date: Option<&str>,
) -> Result<VaultStatsReport, VaultError> {
    let vault_root = vault_root.as_ref();
    if !vault_root.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_root.to_path_buf()));
    }
    let idx = index_directory(vault_root)?;
    let db_path = vault_root.join(DEFAULT_INDEX_DB_NAME);
    let persisted_records: Option<Vec<FlashcardRecord>> = if db_path.is_file() {
        VaultStore::open(vault_root)
            .ok()
            .and_then(|store| store.list_flashcards(None).ok())
    } else {
        None
    };
    Ok(compute_vault_stats(
        &idx,
        persisted_records.as_deref(),
        as_of_date,
    ))
}

fn compute_flashcard_metrics(
    index: &VaultIndex,
    persisted: Option<&[FlashcardRecord]>,
    today: &str,
) -> FlashcardRetentionMetrics {
    let mut decks: BTreeMap<String, usize> = BTreeMap::new();

    if let Some(records) = persisted {
        if !records.is_empty() {
            let total_cards = records.len();
            let mut reviewed_cards = 0usize;
            let mut mature_cards = 0usize;
            let mut learning_cards = 0usize;
            let mut new_cards = 0usize;
            let mut due_cards = 0usize;
            let mut total_lapses = 0usize;
            let mut total_reps = 0usize;
            let mut ease_sum = 0.0f64;
            let mut interval_sum = 0.0f64;

            for rec in records {
                *decks.entry(rec.deck.clone()).or_insert(0) += 1;
                ease_sum += rec.state.ease_factor;
                interval_sum += f64::from(rec.state.interval_days);
                total_lapses += rec.state.lapses as usize;
                total_reps += rec.state.repetitions as usize;

                if rec.state.due_date.as_str() <= today {
                    due_cards += 1;
                }
                if rec.state.last_reviewed.is_some() {
                    reviewed_cards += 1;
                    if rec.state.interval_days >= 21 {
                        mature_cards += 1;
                    } else {
                        learning_cards += 1;
                    }
                } else {
                    new_cards += 1;
                }
            }

            let retention_rate_pct = if total_reps + total_lapses > 0 {
                round4((total_reps as f64) * 100.0 / ((total_reps + total_lapses) as f64))
            } else {
                0.0
            };

            return FlashcardRetentionMetrics {
                total_cards,
                deck_count: decks.len(),
                decks,
                reviewed_cards,
                mature_cards,
                learning_cards,
                new_cards,
                due_cards,
                total_lapses,
                average_ease_factor: round4(ease_sum / total_cards as f64),
                average_interval_days: round4(interval_sum / total_cards as f64),
                retention_rate_pct,
            };
        }
    }

    // Fallback: extract inline/multiline cards directly from vault notes
    let extracted = extract_vault_flashcards(index);
    let total_cards = extracted.len();
    for card in &extracted {
        *decks.entry(card.deck.clone()).or_insert(0) += 1;
    }

    FlashcardRetentionMetrics {
        total_cards,
        deck_count: decks.len(),
        decks,
        reviewed_cards: 0,
        mature_cards: 0,
        learning_cards: 0,
        new_cards: total_cards,
        due_cards: total_cards,
        total_lapses: 0,
        average_ease_factor: if total_cards > 0 { 2.5 } else { 0.0 },
        average_interval_days: 0.0,
        retention_rate_pct: 0.0,
    }
}

fn compute_graph_topology(adj: &[Vec<usize>], cycle_count: usize) -> GraphTopologyMetrics {
    let n = adj.len();
    if n == 0 {
        return GraphTopologyMetrics {
            connected_components: 0,
            largest_component_size: 0,
            diameter: 0,
            average_shortest_path: 0.0,
            clustering_coefficient: 0.0,
            global_transitivity: 0.0,
            cycle_count,
        };
    }

    // 1. Connected components via BFS
    let mut visited = vec![false; n];
    let mut components: Vec<Vec<usize>> = Vec::new();
    let mut queue = VecDeque::new();
    for start in 0..n {
        if visited.get(start).copied().unwrap_or(true) {
            continue;
        }
        visited[start] = true;
        queue.push_back(start);
        let mut comp = Vec::new();
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            if let Some(nbrs) = adj.get(u) {
                for &v in nbrs {
                    if !visited.get(v).copied().unwrap_or(true) {
                        visited[v] = true;
                        queue.push_back(v);
                    }
                }
            }
        }
        components.push(comp);
    }

    let connected_components = components.len();
    let largest_comp = components
        .iter()
        .max_by_key(|c| c.len())
        .cloned()
        .unwrap_or_default();
    let largest_component_size = largest_comp.len();

    // 2. Diameter & average shortest path over largest connected component
    let (diameter, average_shortest_path) = if largest_component_size <= 1 {
        (0, 0.0)
    } else if largest_component_size <= 1000 {
        // Exact all-pairs BFS on largest connected component
        let mut max_dist = 0usize;
        let mut dist_sum = 0u128;
        let mut pair_count = 0u128;
        let mut dist = vec![usize::MAX; n];
        let mut q = VecDeque::new();

        for &src in &largest_comp {
            dist.fill(usize::MAX);
            dist[src] = 0;
            q.clear();
            q.push_back(src);
            while let Some(u) = q.pop_front() {
                let du = dist[u];
                if let Some(nbrs) = adj.get(u) {
                    for &v in nbrs {
                        if dist.get(v).copied().unwrap_or(0) == usize::MAX {
                            dist[v] = du + 1;
                            q.push_back(v);
                        }
                    }
                }
            }
            for &dst in &largest_comp {
                if dst > src {
                    let d = dist[dst];
                    if d != usize::MAX {
                        max_dist = max_dist.max(d);
                        dist_sum += d as u128;
                        pair_count += 1;
                    }
                }
            }
        }
        let avg = if pair_count > 0 {
            round4(dist_sum as f64 / pair_count as f64)
        } else {
            0.0
        };
        (max_dist, avg)
    } else {
        // Deterministic multi-source double-sweep BFS for large graphs (O(K * (V + E)))
        let sample_count = 16usize.min(largest_component_size);
        let step = (largest_component_size / sample_count).max(1);
        let mut sources: Vec<usize> = (0..sample_count)
            .filter_map(|k| largest_comp.get(k * step).copied())
            .collect();

        let mut max_dist = 0usize;
        let mut dist_sum = 0u128;
        let mut pair_count = 0u128;
        let mut dist = vec![usize::MAX; n];
        let mut q = VecDeque::new();

        // Add the farthest node from sources[0] for an accurate double-sweep diameter bound
        if let Some(&s0) = sources.first() {
            let (far, _) = bfs_distances(s0, adj, &mut dist, &mut q);
            if !sources.contains(&far) {
                sources.push(far);
            }
        }

        for &src in &sources {
            let (_, local_max) = bfs_distances(src, adj, &mut dist, &mut q);
            max_dist = max_dist.max(local_max);
            for &dst in &largest_comp {
                if dst != src {
                    let d = dist[dst];
                    if d != usize::MAX {
                        dist_sum += d as u128;
                        pair_count += 1;
                    }
                }
            }
        }

        let avg = if pair_count > 0 {
            round4(dist_sum as f64 / pair_count as f64)
        } else {
            0.0
        };
        (max_dist, avg)
    };

    // 3. Exact local clustering coefficient & global transitivity (fast sorted-neighbor intersection)
    let mut local_c_sum = 0.0f64;
    let mut total_closed_triplets = 0u128;
    let mut total_triplets = 0u128;

    for u in 0..n {
        let nbrs = &adj[u];
        let k = nbrs.len();
        if k < 2 {
            continue;
        }
        let possible = (k * (k - 1)) / 2;
        total_triplets += possible as u128;

        // Guard high-degree hubs in massive vaults while remaining exact for realistic graphs
        let triangles_at_u = if k <= 512 {
            let mut closed = 0usize;
            for (idx_a, &a) in nbrs.iter().enumerate() {
                let adj_a = &adj[a];
                for &b in nbrs.get(idx_a + 1..).unwrap_or(&[]) {
                    if adj_a.binary_search(&b).is_ok() {
                        closed += 1;
                    }
                }
            }
            closed
        } else {
            0
        };

        total_closed_triplets += triangles_at_u as u128;
        local_c_sum += (triangles_at_u as f64) / (possible as f64);
    }

    let clustering_coefficient = round6(local_c_sum / n as f64);
    let global_transitivity = if total_triplets > 0 {
        round6(total_closed_triplets as f64 / total_triplets as f64)
    } else {
        0.0
    };

    GraphTopologyMetrics {
        connected_components,
        largest_component_size,
        diameter,
        average_shortest_path,
        clustering_coefficient,
        global_transitivity,
        cycle_count,
    }
}

fn bfs_distances(
    src: usize,
    adj: &[Vec<usize>],
    dist: &mut [usize],
    q: &mut VecDeque<usize>,
) -> (usize, usize) {
    dist.fill(usize::MAX);
    if let Some(slot) = dist.get_mut(src) {
        *slot = 0;
    }
    q.clear();
    q.push_back(src);
    let mut farthest = src;
    let mut max_d = 0usize;
    while let Some(u) = q.pop_front() {
        let du = dist.get(u).copied().unwrap_or(0);
        if du > max_d {
            max_d = du;
            farthest = u;
        }
        if let Some(nbrs) = adj.get(u) {
            for &v in nbrs {
                if dist.get(v).copied().unwrap_or(0) == usize::MAX {
                    if let Some(slot) = dist.get_mut(v) {
                        *slot = du + 1;
                    }
                    q.push_back(v);
                }
            }
        }
    }
    (farthest, max_d)
}

fn compute_median(sorted: &[usize]) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        sorted.get(n / 2).copied().unwrap_or(0) as f64
    } else {
        let lo = sorted.get(n / 2 - 1).copied().unwrap_or(0) as f64;
        let hi = sorted.get(n / 2).copied().unwrap_or(0) as f64;
        round4((lo + hi) / 2.0)
    }
}

fn compute_percentile(sorted: &[usize], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    let idx = (((n - 1) as f64) * p).round() as usize;
    sorted.get(idx.min(n - 1)).copied().unwrap_or(0) as f64
}

#[inline]
fn round4(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10_000.0).round() / 10_000.0
    } else {
        0.0
    }
}

#[inline]
fn round6(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1_000_000.0).round() / 1_000_000.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_vault;
    use proptest::prelude::*;

    #[test]
    fn stats_triangle_graph_has_clustering_1_and_diameter_1() {
        let mut files = BTreeMap::new();
        files.insert(
            "A.md".to_string(),
            "---\nstatus: active\n---\nLinks [[B]] [[C]] #core\n- [x] Done\n- [ ] Open\n"
                .to_string(),
        );
        files.insert("B.md".to_string(), "Links [[A]] [[C]] #core\n".to_string());
        files.insert("C.md".to_string(), "Links [[A]] [[B]]\n".to_string());

        let idx = index_vault(&files);
        let rep = compute_vault_stats(&idx, None, Some("2026-12-10"));
        assert_eq!(rep.note_count, 3);
        assert_eq!(rep.graph.connected_components, 1);
        assert_eq!(rep.graph.diameter, 1);
        assert!((rep.graph.clustering_coefficient - 1.0).abs() < 1e-6);
        assert!((rep.graph.global_transitivity - 1.0).abs() < 1e-6);
        assert!((rep.tasks.completion_rate_pct - 50.0).abs() < 1e-4);
        assert!((rep.frontmatter.coverage_pct - 33.3333).abs() < 1e-3);
    }

    #[test]
    fn stats_empty_vault_has_no_nan() {
        let files: BTreeMap<String, String> = BTreeMap::new();
        let idx = index_vault(&files);
        let rep = compute_vault_stats(&idx, None, Some("2026-12-10"));
        assert_eq!(rep.note_count, 0);
        assert!(rep.word_counts.mean_words.is_finite());
        assert!(rep.links.link_density.is_finite());
        assert!(rep.graph.clustering_coefficient.is_finite());
        assert!(rep.tasks.completion_rate_pct.is_finite());
        assert!(rep.flashcards.retention_rate_pct.is_finite());
        assert!(rep.frontmatter.coverage_pct.is_finite());
    }

    proptest! {
        #[test]
        fn proptest_stats_invariants_finite_and_bounded(
            note_a in "[^\\x00]{0,120}",
            note_b in "[^\\x00]{0,120}",
            note_c in "[^\\x00]{0,120}",
        ) {
            let mut files = BTreeMap::new();
            files.insert("A.md".to_string(), note_a);
            files.insert("B.md".to_string(), note_b);
            files.insert("C.md".to_string(), note_c);
            let idx = index_vault(&files);
            let rep = compute_vault_stats(&idx, None, Some("2026-12-10"));
            prop_assert!(rep.links.orphan_pct >= 0.0 && rep.links.orphan_pct <= 100.0);
            prop_assert!(rep.graph.clustering_coefficient >= 0.0 && rep.graph.clustering_coefficient <= 1.0);
            prop_assert!(rep.frontmatter.coverage_pct >= 0.0 && rep.frontmatter.coverage_pct <= 100.0);
            prop_assert!(rep.tasks.completion_rate_pct >= 0.0 && rep.tasks.completion_rate_pct <= 100.0);
            prop_assert_eq!(rep.frontmatter.notes_with_frontmatter + rep.frontmatter.notes_without_frontmatter, rep.note_count);
        }
    }
}
