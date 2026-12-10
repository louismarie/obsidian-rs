use crate::error::VaultError;
use crate::graph::LinkResolver;
use crate::parser::{normalize_vault_path, Note};
use crate::store::VaultStore;
use crate::yaml::split_frontmatter_and_body;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Configuration for hybrid BM25 + TF-IDF cosine + fuzzy subsequence Reciprocal Rank Fusion search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HybridSearchConfig {
    /// Maximum number of fused hits returned (default: 20).
    pub limit: usize,
    /// Reciprocal Rank Fusion smoothing constant `k` (default: 60.0).
    pub rrf_k: f64,
    /// Weight applied to the BM25 / SQLite FTS5 ranker (default: 1.0).
    pub bm25_weight: f64,
    /// Weight applied to the TF-IDF cosine similarity ranker (default: 1.0).
    pub tfidf_weight: f64,
    /// Weight applied to the fuzzy title/alias/path/heading ranker (default: 1.0).
    pub fuzzy_weight: f64,
}

impl Default for HybridSearchConfig {
    fn default() -> Self {
        Self {
            limit: 20,
            rrf_k: 60.0,
            bm25_weight: 1.0,
            tfidf_weight: 1.0,
            fuzzy_weight: 1.0,
        }
    }
}

/// Single fused result returned by `hybrid_search` / `hybrid_search_with_store`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HybridSearchHit {
    pub path: String,
    pub name: String,
    pub rrf_score: f64,
    pub bm25_score: Option<f64>,
    pub bm25_rank: Option<usize>,
    pub tfidf_score: Option<f64>,
    pub tfidf_rank: Option<usize>,
    pub fuzzy_score: Option<f64>,
    pub fuzzy_rank: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    pub tags: Vec<String>,
}

/// Single ranked candidate returned by the sub-5ms fuzzy Quick Switcher.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickSwitchHit {
    pub path: String,
    pub name: String,
    pub score: f64,
    /// Which metadata field produced the winning score: `"name"`, `"alias"`, `"path"`, or `"heading"`.
    pub matched_field: String,
    pub matched_text: String,
    /// Zero-based character positions matched inside `matched_text`.
    pub match_positions: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_slug: Option<String>,
}

/// Configuration for `find_related_notes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelatedNotesConfig {
    /// Maximum number of related notes returned (default: 10).
    pub top: usize,
    /// Weight for direct links and shared 1-hop link overlap (default: 0.35).
    pub link_weight: f64,
    /// Weight for 2-hop undirected Jaccard graph similarity (default: 0.20).
    pub two_hop_weight: f64,
    /// Weight for shared tag similarity (default: 0.20).
    pub tag_weight: f64,
    /// Weight for TF-IDF term cosine overlap (default: 0.25).
    pub tfidf_weight: f64,
    /// Minimum combined score threshold (default: 0.0001).
    pub min_score: f64,
}

impl Default for RelatedNotesConfig {
    fn default() -> Self {
        Self {
            top: 10,
            link_weight: 0.35,
            two_hop_weight: 0.20,
            tag_weight: 0.20,
            tfidf_weight: 0.25,
            min_score: 0.0001,
        }
    }
}

/// Single related-note entry with decomposed explainability scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelatedNoteHit {
    pub path: String,
    pub name: String,
    pub score: f64,
    /// `"mutual"`, `"outgoing"`, `"incoming"`, or `"none"`.
    pub direct_link: String,
    pub link_score: f64,
    pub shared_links: Vec<String>,
    pub two_hop_jaccard: f64,
    pub tag_score: f64,
    pub shared_tags: Vec<String>,
    pub tfidf_cosine: f64,
    pub shared_terms: Vec<String>,
}

/// Full report returned by `find_related_notes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelatedNotesReport {
    pub source_path: String,
    pub source_name: String,
    pub candidates_evaluated: usize,
    pub related: Vec<RelatedNoteHit>,
}

/// Fast ASCII subsequence pre-check to reject non-matches without allocating `Vec<char>`.
#[inline]
fn ascii_subsequence_possible(query_lower_ascii: &[u8], candidate: &str) -> bool {
    if query_lower_ascii.is_empty() {
        return true;
    }
    let mut qi = 0usize;
    let qlen = query_lower_ascii.len();
    for &b in candidate.as_bytes() {
        if let Some(&qb) = query_lower_ascii.get(qi) {
            if b.to_ascii_lowercase() == qb {
                qi += 1;
                if qi == qlen {
                    return true;
                }
            }
        }
    }
    false
}

/// Deterministic fuzzy subsequence matcher inspired by Obsidian Quick Switcher & fzf.
/// Returns `Some((score, matched_char_indices))` when all non-whitespace query characters
/// appear in order inside `candidate` (case-insensitive), or `None` otherwise.
pub fn fuzzy_subsequence_score(query: &str, candidate: &str) -> Option<(f64, Vec<usize>)> {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return Some((1.0, Vec::new()));
    }
    if candidate.is_empty() {
        return None;
    }

    let q_compact: Vec<char> = q_trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q_compact.is_empty() {
        return Some((1.0, Vec::new()));
    }

    // Fast rejection path when query is pure ASCII
    if q_trimmed.is_ascii() && candidate.is_ascii() {
        let q_bytes: Vec<u8> = q_trimmed
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .map(|b| b.to_ascii_lowercase())
            .collect();
        if !ascii_subsequence_possible(&q_bytes, candidate) {
            return None;
        }
    }

    let cand_orig: Vec<char> = candidate.chars().collect();
    let cand_lower: Vec<char> = cand_orig
        .iter()
        .map(|&c| c.to_lowercase().next().unwrap_or(c))
        .collect();

    if q_compact.len() > cand_lower.len() {
        return None;
    }

    // Exact case-insensitive equality check
    let q_full_lower = q_trimmed.to_lowercase();
    let c_full_lower = candidate.to_lowercase();
    if c_full_lower == q_full_lower {
        let positions: Vec<usize> = (0..cand_orig.len()).collect();
        return Some((1000.0 + (q_compact.len() as f64) * 10.0, positions));
    }

    // DP / greedy-with-boundary-preference subsequence alignment
    // For typical note titles/paths (<= 160 chars), use optimal DP scoring over boundaries & runs;
    // for very long candidates fall back to fast boundary-aware greedy alignment.
    let positions = if cand_lower.len() <= 192 && q_compact.len() <= 64 {
        align_subsequence_dp(&q_compact, &cand_orig, &cand_lower)?
    } else {
        align_subsequence_greedy(&q_compact, &cand_lower)?
    };

    let mut score = 0.0f64;
    let mut prev_pos: Option<usize> = None;
    let mut consecutive_run = 0usize;

    for (mi, &pos) in positions.iter().enumerate() {
        // Base point per matched character
        score += 12.0;

        // Word-boundary, separator, and camelCase bonuses
        if pos == 0 {
            score += 24.0;
        } else if let (Some(&prev_ch), Some(&cur_ch)) = (cand_orig.get(pos - 1), cand_orig.get(pos))
        {
            if matches!(prev_ch, '/' | '\\' | '-' | '_' | ' ' | '.' | ':') {
                score += 20.0;
            } else if prev_ch.is_lowercase() && cur_ch.is_uppercase() {
                score += 18.0;
            }
        }

        // Consecutive character run bonus
        if let Some(pp) = prev_pos {
            if pos == pp + 1 {
                consecutive_run += 1;
                score += 14.0 + (consecutive_run.min(8) as f64) * 3.0;
            } else {
                consecutive_run = 0;
                let gap = pos.saturating_sub(pp + 1);
                score -= (gap.min(20) as f64) * 0.75;
            }
        } else if mi == 0 {
            // Early match bonus
            score += (16.0 - (pos.min(16) as f64)) * 0.75;
        }
        prev_pos = Some(pos);
    }

    // Prefix & exact substring boosts
    if c_full_lower.starts_with(&q_full_lower) {
        score += 180.0;
    } else if c_full_lower.contains(&q_full_lower) {
        score += 95.0;
    }

    // Compactness bonus: prefer tighter match spans and shorter candidates
    if let (Some(&first), Some(&last)) = (positions.first(), positions.last()) {
        let span = last.saturating_sub(first) + 1;
        let density = (q_compact.len() as f64) / (span.max(1) as f64);
        score += density * 30.0;
    }
    score -= (cand_orig.len() as f64) * 0.15;

    Some((round6(score.max(0.01)), positions))
}

fn align_subsequence_greedy(query: &[char], cand_lower: &[char]) -> Option<Vec<usize>> {
    let mut positions = Vec::with_capacity(query.len());
    let mut ci = 0usize;
    for &qc in query {
        let mut found = None;
        while ci < cand_lower.len() {
            if cand_lower.get(ci) == Some(&qc) {
                found = Some(ci);
                ci += 1;
                break;
            }
            ci += 1;
        }
        positions.push(found?);
    }
    Some(positions)
}

fn align_subsequence_dp(
    query: &[char],
    cand_orig: &[char],
    cand_lower: &[char],
) -> Option<Vec<usize>> {
    let m = query.len();
    let n = cand_lower.len();
    if m == 0 {
        return Some(Vec::new());
    }
    // Precompute boundary bonus per candidate position
    let mut boundary_bonus = vec![0i32; n];
    for i in 0..n {
        if i == 0 {
            if let Some(slot) = boundary_bonus.get_mut(i) {
                *slot = 24;
            }
        } else if let (Some(&prev), Some(&cur)) = (cand_orig.get(i - 1), cand_orig.get(i)) {
            let bonus = if matches!(prev, '/' | '\\' | '-' | '_' | ' ' | '.' | ':') {
                20
            } else if prev.is_lowercase() && cur.is_uppercase() {
                18
            } else {
                0
            };
            if let Some(slot) = boundary_bonus.get_mut(i) {
                *slot = bonus;
            }
        }
    }

    const NEG_INF: i32 = i32::MIN / 4;
    // match_score[i][j] = best score matching query[0..=i] ending at cand[j]
    let mut dp = vec![vec![NEG_INF; n]; m];
    let mut parent = vec![vec![usize::MAX; n]; m];

    let q0 = *query.first()?;
    let mut any_first = false;
    for j in 0..n {
        if cand_lower.get(j) == Some(&q0) {
            let b = boundary_bonus.get(j).copied().unwrap_or(0);
            let early = (16 - (j.min(16) as i32)).max(0);
            if let Some(row) = dp.get_mut(0) {
                if let Some(cell) = row.get_mut(j) {
                    *cell = 12 + b + early;
                    any_first = true;
                }
            }
        }
    }
    if !any_first {
        return None;
    }

    for i in 1..m {
        let qi = *query.get(i)?;
        // Track best predecessor score across k < j
        let mut best_prev_score = NEG_INF;
        let mut best_prev_idx = usize::MAX;
        let mut any_row = false;

        for j in 0..n {
            if j > 0 {
                let prev_cell = dp
                    .get(i - 1)
                    .and_then(|r| r.get(j - 1))
                    .copied()
                    .unwrap_or(NEG_INF);
                // Gap penalty amortized per step by adding j to stored score
                if prev_cell > NEG_INF / 2 {
                    let adjusted = prev_cell + (j - 1) as i32;
                    if adjusted > best_prev_score {
                        best_prev_score = adjusted;
                        best_prev_idx = j - 1;
                    }
                }
            }

            if cand_lower.get(j) == Some(&qi) {
                let b = boundary_bonus.get(j).copied().unwrap_or(0);
                let mut best = NEG_INF;
                let mut best_p = usize::MAX;

                // Option 1: consecutive match from j - 1
                if j > 0 {
                    let consec = dp
                        .get(i - 1)
                        .and_then(|r| r.get(j - 1))
                        .copied()
                        .unwrap_or(NEG_INF);
                    if consec > NEG_INF / 2 {
                        let sc = consec + 12 + 18 + b;
                        if sc > best {
                            best = sc;
                            best_p = j - 1;
                        }
                    }
                }

                // Option 2: best non-consecutive predecessor k < j
                if best_prev_idx != usize::MAX {
                    let sc = best_prev_score - (j as i32) + 12 + b;
                    if sc > best {
                        best = sc;
                        best_p = best_prev_idx;
                    }
                }

                if best > NEG_INF / 2 {
                    if let Some(row) = dp.get_mut(i) {
                        if let Some(cell) = row.get_mut(j) {
                            *cell = best;
                        }
                    }
                    if let Some(prow) = parent.get_mut(i) {
                        if let Some(pcell) = prow.get_mut(j) {
                            *pcell = best_p;
                        }
                    }
                    any_row = true;
                }
            }
        }
        if !any_row {
            return None;
        }
    }

    // Backtrack from best ending index in last row
    let last_row = dp.get(m - 1)?;
    let mut best_end = usize::MAX;
    let mut best_end_score = NEG_INF;
    for (j, &sc) in last_row.iter().enumerate() {
        if sc > best_end_score {
            best_end_score = sc;
            best_end = j;
        }
    }
    if best_end == usize::MAX {
        return None;
    }

    let mut positions = vec![0usize; m];
    let mut cur = best_end;
    for i in (0..m).rev() {
        if let Some(slot) = positions.get_mut(i) {
            *slot = cur;
        }
        if i > 0 {
            let p = parent
                .get(i)
                .and_then(|r| r.get(cur))
                .copied()
                .unwrap_or(usize::MAX);
            if p == usize::MAX {
                return None;
            }
            cur = p;
        }
    }
    Some(positions)
}

/// Sub-5ms fuzzy Quick Switcher across note names, YAML `aliases`, relative paths, and headings.
pub fn quick_switch(index: &VaultIndex, query: &str, limit: usize) -> Vec<QuickSwitchHit> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return index
            .notes
            .values()
            .take(limit)
            .map(|note| QuickSwitchHit {
                path: note.path.clone(),
                name: note.name.clone(),
                score: 1.0,
                matched_field: "name".to_string(),
                matched_text: note.name.clone(),
                match_positions: Vec::new(),
                heading_slug: None,
            })
            .collect();
    }

    let ascii_query_bytes: Option<Vec<u8>> = if trimmed.is_ascii() {
        Some(
            trimmed
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .map(|b| b.to_ascii_lowercase())
                .collect(),
        )
    } else {
        None
    };

    let mut hits: Vec<QuickSwitchHit> = Vec::new();

    for note in index.notes.values() {
        let mut best: Option<QuickSwitchHit> = None;

        // 1. Note stem/name (highest multiplier: 1.35)
        if ascii_query_bytes
            .as_deref()
            .is_none_or(|qb| ascii_subsequence_possible(qb, &note.name))
        {
            if let Some((raw, pos)) = fuzzy_subsequence_score(trimmed, &note.name) {
                let weighted = round6(raw * 1.35);
                best = Some(QuickSwitchHit {
                    path: note.path.clone(),
                    name: note.name.clone(),
                    score: weighted,
                    matched_field: "name".to_string(),
                    matched_text: note.name.clone(),
                    match_positions: pos,
                    heading_slug: None,
                });
            }
        }

        // 2. YAML aliases (multiplier: 1.30)
        for alias in &note.aliases {
            if ascii_query_bytes
                .as_deref()
                .is_none_or(|qb| ascii_subsequence_possible(qb, alias))
            {
                if let Some((raw, pos)) = fuzzy_subsequence_score(trimmed, alias) {
                    let weighted = round6(raw * 1.30);
                    if best.as_ref().is_none_or(|cur| weighted > cur.score) {
                        best = Some(QuickSwitchHit {
                            path: note.path.clone(),
                            name: note.name.clone(),
                            score: weighted,
                            matched_field: "alias".to_string(),
                            matched_text: alias.clone(),
                            match_positions: pos,
                            heading_slug: None,
                        });
                    }
                }
            }
        }

        // 3. Vault-relative path (multiplier: 1.10)
        if ascii_query_bytes
            .as_deref()
            .is_none_or(|qb| ascii_subsequence_possible(qb, &note.path))
        {
            if let Some((raw, pos)) = fuzzy_subsequence_score(trimmed, &note.path) {
                let weighted = round6(raw * 1.10);
                if best.as_ref().is_none_or(|cur| weighted > cur.score) {
                    best = Some(QuickSwitchHit {
                        path: note.path.clone(),
                        name: note.name.clone(),
                        score: weighted,
                        matched_field: "path".to_string(),
                        matched_text: note.path.clone(),
                        match_positions: pos,
                        heading_slug: None,
                    });
                }
            }
        }

        // 4. Headings (multiplier: 0.92)
        for heading in &note.headings {
            if ascii_query_bytes
                .as_deref()
                .is_none_or(|qb| ascii_subsequence_possible(qb, &heading.text))
            {
                if let Some((raw, pos)) = fuzzy_subsequence_score(trimmed, &heading.text) {
                    let weighted = round6(raw * 0.92);
                    if best.as_ref().is_none_or(|cur| weighted > cur.score) {
                        best = Some(QuickSwitchHit {
                            path: note.path.clone(),
                            name: note.name.clone(),
                            score: weighted,
                            matched_field: "heading".to_string(),
                            matched_text: heading.text.clone(),
                            match_positions: pos,
                            heading_slug: Some(heading.slug.clone()),
                        });
                    }
                }
            }
        }

        if let Some(hit) = best {
            hits.push(hit);
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    hits.truncate(limit);
    hits
}

/// Tokenize text into lowercase Unicode alphanumeric words (deterministic order).
pub(crate) fn tokenize_terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            terms.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        terms.push(cur);
    }
    terms
}

/// Filter very common English/Markdown stopwords for cleaner TF-IDF term overlap,
/// keeping all terms if filtering would leave the token list empty.
fn filter_terms(raw: Vec<String>) -> Vec<String> {
    let filtered: Vec<String> = raw
        .iter()
        .filter(|t| t.len() >= 2 && !is_stopword(t))
        .cloned()
        .collect();
    if filtered.is_empty() {
        raw
    } else {
        filtered
    }
}

fn is_stopword(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "that"
            | "with"
            | "this"
            | "from"
            | "are"
            | "was"
            | "were"
            | "have"
            | "has"
            | "had"
            | "not"
            | "but"
            | "you"
            | "your"
            | "our"
            | "into"
            | "also"
            | "can"
            | "all"
            | "any"
            | "its"
            | "will"
            | "they"
            | "them"
            | "their"
            | "about"
            | "when"
            | "where"
            | "which"
            | "while"
            | "what"
            | "then"
            | "than"
    )
}

struct WeightedDocTerms {
    /// Weighted term frequencies (name/aliases 2.0, tags/headings 1.5, body 1.0)
    tf: HashMap<String, f64>,
    /// Unweighted raw term counts for BM25
    raw_tf: HashMap<String, usize>,
    /// Raw document length in tokens
    doc_len: usize,
}

fn build_note_terms(note: &Note) -> WeightedDocTerms {
    let mut tf: HashMap<String, f64> = HashMap::new();
    let mut raw_tf: HashMap<String, usize> = HashMap::new();
    let mut doc_len = 0usize;

    let add_slice = |terms: Vec<String>,
                     weight: f64,
                     tf: &mut HashMap<String, f64>,
                     raw_tf: &mut HashMap<String, usize>,
                     doc_len: &mut usize| {
        for tok in filter_terms(terms) {
            *tf.entry(tok.clone()).or_insert(0.0) += weight;
            *raw_tf.entry(tok).or_insert(0) += 1;
            *doc_len += 1;
        }
    };

    add_slice(
        tokenize_terms(&note.name),
        2.5,
        &mut tf,
        &mut raw_tf,
        &mut doc_len,
    );
    for alias in &note.aliases {
        add_slice(
            tokenize_terms(alias),
            2.2,
            &mut tf,
            &mut raw_tf,
            &mut doc_len,
        );
    }
    for tag in &note.tags {
        add_slice(tokenize_terms(tag), 1.6, &mut tf, &mut raw_tf, &mut doc_len);
    }
    for h in &note.headings {
        add_slice(
            tokenize_terms(&h.text),
            1.5,
            &mut tf,
            &mut raw_tf,
            &mut doc_len,
        );
    }
    let stripped = if note.content.contains("%%") {
        std::borrow::Cow::Owned(crate::parser::strip_obsidian_comments(&note.content))
    } else {
        std::borrow::Cow::Borrowed(note.content.as_str())
    };
    let (_, body) = split_frontmatter_and_body(&stripped);
    add_slice(
        tokenize_terms(&body),
        1.0,
        &mut tf,
        &mut raw_tf,
        &mut doc_len,
    );

    WeightedDocTerms {
        tf,
        raw_tf,
        doc_len,
    }
}

struct CorpusStats {
    notes: Vec<(String, WeightedDocTerms)>,
    df: HashMap<String, usize>,
    avg_doc_len: f64,
}

impl CorpusStats {
    fn build(index: &VaultIndex) -> Self {
        let mut notes = Vec::with_capacity(index.notes.len());
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut total_len = 0usize;

        for (path, note) in &index.notes {
            let terms = build_note_terms(note);
            total_len += terms.doc_len;
            for tok in terms.raw_tf.keys() {
                *df.entry(tok.clone()).or_insert(0) += 1;
            }
            notes.push((path.clone(), terms));
        }

        let avg_doc_len = if notes.is_empty() {
            1.0
        } else {
            (total_len as f64 / notes.len() as f64).max(1.0)
        };

        Self {
            notes,
            df,
            avg_doc_len,
        }
    }

    fn idf_tfidf(&self, term: &str) -> f64 {
        let n = self.notes.len() as f64;
        let df = self.df.get(term).copied().unwrap_or(0) as f64;
        ((n + 1.0) / (df + 1.0)).ln() + 1.0
    }

    fn idf_bm25(&self, term: &str) -> f64 {
        let n = self.notes.len() as f64;
        let df = self.df.get(term).copied().unwrap_or(0) as f64;
        (((n - df + 0.5) / (df + 0.5)) + 1.0).ln().max(0.01)
    }

    fn rank_bm25_in_memory(&self, query_terms: &[String]) -> Vec<(String, f64)> {
        if query_terms.is_empty() || self.notes.is_empty() {
            return Vec::new();
        }
        let k1 = 1.5f64;
        let b = 0.75f64;
        let mut unique_q: BTreeSet<&str> = BTreeSet::new();
        for t in query_terms {
            unique_q.insert(t.as_str());
        }

        let mut scores: Vec<(String, f64)> = Vec::new();
        for (path, doc) in &self.notes {
            let dl = doc.doc_len as f64;
            let mut sum = 0.0f64;
            for &qt in &unique_q {
                let tf = doc.raw_tf.get(qt).copied().unwrap_or(0) as f64;
                if tf > 0.0 {
                    let idf = self.idf_bm25(qt);
                    let denom = tf + k1 * (1.0 - b + b * (dl / self.avg_doc_len));
                    sum += idf * ((tf * (k1 + 1.0)) / denom.max(1e-9));
                }
            }
            if sum > 0.0 {
                scores.push((path.clone(), round6(sum)));
            }
        }
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scores
    }

    fn rank_tfidf_cosine(&self, query_terms: &[String]) -> Vec<(String, f64)> {
        if query_terms.is_empty() || self.notes.is_empty() {
            return Vec::new();
        }

        let mut q_tf: HashMap<&str, f64> = HashMap::new();
        for t in query_terms {
            *q_tf.entry(t.as_str()).or_insert(0.0) += 1.0;
        }
        let mut q_vec: HashMap<&str, f64> = HashMap::with_capacity(q_tf.len());
        let mut q_norm_sq = 0.0f64;
        for (term, freq) in q_tf {
            let w = (1.0 + freq.ln()) * self.idf_tfidf(term);
            q_norm_sq += w * w;
            q_vec.insert(term, w);
        }
        let q_norm = q_norm_sq.sqrt();
        if q_norm <= 1e-12 {
            return Vec::new();
        }

        let mut scores: Vec<(String, f64)> = Vec::new();
        for (path, doc) in &self.notes {
            let mut dot = 0.0f64;
            for (&term, &qw) in &q_vec {
                if let Some(&dfreq) = doc.tf.get(term) {
                    if dfreq > 0.0 {
                        let dw = (1.0 + dfreq.ln()) * self.idf_tfidf(term);
                        dot += qw * dw;
                    }
                }
            }
            if dot > 0.0 {
                let mut d_norm_sq = 0.0f64;
                for (term, &dfreq) in &doc.tf {
                    if dfreq > 0.0 {
                        let dw = (1.0 + dfreq.ln()) * self.idf_tfidf(term);
                        d_norm_sq += dw * dw;
                    }
                }
                let d_norm = d_norm_sq.sqrt();
                if d_norm > 1e-12 {
                    scores.push((path.clone(), round6((dot / (q_norm * d_norm)).min(1.0))));
                }
            }
        }
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scores
    }
}

/// Hybrid Reciprocal Rank Fusion search combining in-memory Okapi BM25, TF-IDF cosine similarity,
/// and fuzzy subsequence title/alias/path/heading scoring.
pub fn hybrid_search(
    index: &VaultIndex,
    query: &str,
    config: &HybridSearchConfig,
) -> Vec<HybridSearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() || config.limit == 0 || index.notes.is_empty() {
        return Vec::new();
    }

    let corpus = CorpusStats::build(index);
    let q_terms = filter_terms(tokenize_terms(trimmed));

    let bm25_list = corpus.rank_bm25_in_memory(&q_terms);
    let tfidf_list = corpus.rank_tfidf_cosine(&q_terms);
    let fuzzy_list = quick_switch(index, trimmed, index.notes.len().max(config.limit * 4));

    fuse_rrf(
        index,
        trimmed,
        &q_terms,
        &bm25_list,
        &tfidf_list,
        &fuzzy_list,
        None,
        config,
    )
}

/// Hybrid Reciprocal Rank Fusion search combining **real SQLite FTS5 BM25** from `VaultStore`,
/// TF-IDF cosine similarity, and fuzzy subsequence title/alias/path/heading scoring.
pub fn hybrid_search_with_store(
    index: &VaultIndex,
    store: &VaultStore,
    query: &str,
    config: &HybridSearchConfig,
) -> Result<Vec<HybridSearchHit>, VaultError> {
    let trimmed = query.trim();
    if trimmed.is_empty() || config.limit == 0 || index.notes.is_empty() {
        return Ok(Vec::new());
    }

    let candidate_cap = (config.limit * 10).max(200);
    let fts_hits = store.search_fts(trimmed, candidate_cap)?;

    let mut bm25_list: Vec<(String, f64)> = Vec::with_capacity(fts_hits.len());
    let mut fts_snippets: HashMap<String, String> = HashMap::with_capacity(fts_hits.len());
    for hit in fts_hits {
        bm25_list.push((hit.path.clone(), round6(hit.score)));
        if !hit.snippet.is_empty() {
            fts_snippets.insert(hit.path, hit.snippet);
        }
    }

    let corpus = CorpusStats::build(index);
    let q_terms = filter_terms(tokenize_terms(trimmed));
    let tfidf_list = corpus.rank_tfidf_cosine(&q_terms);
    let fuzzy_list = quick_switch(index, trimmed, index.notes.len().max(config.limit * 4));

    Ok(fuse_rrf(
        index,
        trimmed,
        &q_terms,
        &bm25_list,
        &tfidf_list,
        &fuzzy_list,
        Some(&fts_snippets),
        config,
    ))
}

#[allow(clippy::too_many_arguments)]
fn fuse_rrf(
    index: &VaultIndex,
    raw_query: &str,
    q_terms: &[String],
    bm25_list: &[(String, f64)],
    tfidf_list: &[(String, f64)],
    fuzzy_list: &[QuickSwitchHit],
    fts_snippets: Option<&HashMap<String, String>>,
    config: &HybridSearchConfig,
) -> Vec<HybridSearchHit> {
    let k = if config.rrf_k.is_finite() && config.rrf_k > 0.0 {
        config.rrf_k
    } else {
        60.0
    };

    #[derive(Default)]
    struct Acc {
        rrf: f64,
        bm25_score: Option<f64>,
        bm25_rank: Option<usize>,
        tfidf_score: Option<f64>,
        tfidf_rank: Option<usize>,
        fuzzy_score: Option<f64>,
        fuzzy_rank: Option<usize>,
        matched_field: Option<String>,
        matched_text: Option<String>,
    }

    let mut by_path: BTreeMap<String, Acc> = BTreeMap::new();

    for (i, (path, score)) in bm25_list.iter().enumerate() {
        let rank = i + 1;
        let entry = by_path.entry(path.clone()).or_default();
        entry.rrf += config.bm25_weight / (k + rank as f64);
        entry.bm25_score = Some(*score);
        entry.bm25_rank = Some(rank);
    }

    for (i, (path, score)) in tfidf_list.iter().enumerate() {
        let rank = i + 1;
        let entry = by_path.entry(path.clone()).or_default();
        entry.rrf += config.tfidf_weight / (k + rank as f64);
        entry.tfidf_score = Some(*score);
        entry.tfidf_rank = Some(rank);
    }

    for (i, fhit) in fuzzy_list.iter().enumerate() {
        let rank = i + 1;
        let entry = by_path.entry(fhit.path.clone()).or_default();
        entry.rrf += config.fuzzy_weight / (k + rank as f64);
        entry.fuzzy_score = Some(fhit.score);
        entry.fuzzy_rank = Some(rank);
        entry.matched_field = Some(fhit.matched_field.clone());
        entry.matched_text = Some(fhit.matched_text.clone());
    }

    let mut hits: Vec<HybridSearchHit> = Vec::with_capacity(by_path.len());
    for (path, acc) in by_path {
        let Some(note) = index.notes.get(&path) else {
            continue;
        };
        let snippet = fts_snippets
            .and_then(|m| m.get(&path).cloned())
            .or_else(|| extract_best_snippet(note, raw_query, q_terms));
        hits.push(HybridSearchHit {
            path,
            name: note.name.clone(),
            rrf_score: round6(acc.rrf),
            bm25_score: acc.bm25_score,
            bm25_rank: acc.bm25_rank,
            tfidf_score: acc.tfidf_score,
            tfidf_rank: acc.tfidf_rank,
            fuzzy_score: acc.fuzzy_score,
            fuzzy_rank: acc.fuzzy_rank,
            matched_field: acc.matched_field,
            matched_text: acc.matched_text,
            snippet,
            tags: note.tags.iter().cloned().collect(),
        });
    }

    hits.sort_by(|a, b| {
        b.rrf_score
            .total_cmp(&a.rrf_score)
            .then_with(|| a.path.cmp(&b.path))
    });
    hits.truncate(config.limit);
    hits
}

fn extract_best_snippet(note: &Note, raw_query: &str, q_terms: &[String]) -> Option<String> {
    let visible = if note.content.contains("%%") {
        std::borrow::Cow::Owned(crate::parser::strip_obsidian_comments(&note.content))
    } else {
        std::borrow::Cow::Borrowed(note.content.as_str())
    };
    let q_lower = raw_query.to_lowercase();
    let mut best_line: Option<(usize, &str)> = None;
    for line in visible.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let mut hits = 0usize;
        if lower.contains(&q_lower) {
            hits += 5;
        }
        for t in q_terms {
            if lower.contains(t.as_str()) {
                hits += 1;
            }
        }
        if hits > 0 && best_line.is_none_or(|(bh, _)| hits > bh) {
            best_line = Some((hits, trimmed));
        }
    }
    best_line.map(|(_, s)| truncate_chars(s, 180)).or_else(|| {
        visible
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && *l != "---")
            .map(|s| truncate_chars(s, 180))
    })
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Resolve a note reference (exact path, path without `.md`, shortest-path stem, or alias)
/// against an indexed vault.
pub fn resolve_note_path(index: &VaultIndex, target: &str) -> Result<String, VaultError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(VaultError::InvalidPath("empty note target".into()));
    }
    let norm = normalize_vault_path(trimmed);
    if index.notes.contains_key(&norm) {
        return Ok(norm);
    }
    let with_md = if norm.to_lowercase().ends_with(".md") {
        norm.clone()
    } else {
        format!("{norm}.md")
    };
    if index.notes.contains_key(&with_md) {
        return Ok(with_md);
    }

    let empty_attachments = BTreeSet::new();
    let resolver = LinkResolver::new(&index.notes, &empty_attachments);
    if let Some(found) = resolver.resolve("", trimmed) {
        if index.notes.contains_key(&found) {
            return Ok(found);
        }
    }
    Err(VaultError::InvalidPath(format!(
        "note not found in vault: '{target}'"
    )))
}

/// Compute related notes for `target_note` combining:
/// 1. Direct link relationship & shared 1-hop link neighborhood Jaccard similarity
/// 2. 2-hop undirected Jaccard graph similarity
/// 3. Shared tags (including hierarchical `#parent/child` prefix overlap)
/// 4. TF-IDF cosine term overlap
pub fn find_related_notes(
    index: &VaultIndex,
    target_note: &str,
    config: &RelatedNotesConfig,
) -> Result<RelatedNotesReport, VaultError> {
    let source_path = resolve_note_path(index, target_note)?;
    let source_note = index
        .notes
        .get(&source_path)
        .ok_or_else(|| VaultError::InvalidPath(format!("note not found: '{source_path}'")))?;

    if config.top == 0 || index.notes.len() <= 1 {
        return Ok(RelatedNotesReport {
            source_path,
            source_name: source_note.name.clone(),
            candidates_evaluated: 0,
            related: Vec::new(),
        });
    }

    // Build undirected 1-hop adjacency over Markdown notes
    let mut adj1: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for path in index.notes.keys() {
        adj1.entry(path.as_str()).or_default();
    }
    for (src, targets) in &index.graph.outgoing_links {
        if !index.notes.contains_key(src) {
            continue;
        }
        for dst in targets {
            if src != dst && index.notes.contains_key(dst) {
                adj1.entry(src.as_str()).or_default().insert(dst.as_str());
                adj1.entry(dst.as_str()).or_default().insert(src.as_str());
            }
        }
    }

    let src_out = index.graph.outgoing_links.get(&source_path);
    let src_in = index.graph.backlinks.get(&source_path);
    let src_n1 = adj1.get(source_path.as_str());
    let src_n2 = two_hop_neighborhood(&adj1, source_path.as_str());

    let src_tags_exact: BTreeSet<String> =
        source_note.tags.iter().map(|t| t.to_lowercase()).collect();
    let src_tags_expanded = expand_hierarchical_tags(&src_tags_exact);

    // Precompute TF-IDF vectors for source and all candidates
    let corpus = CorpusStats::build(index);
    let mut doc_tfidf: HashMap<&str, (HashMap<String, f64>, f64)> =
        HashMap::with_capacity(corpus.notes.len());
    for (path, doc) in &corpus.notes {
        let mut vec_map: HashMap<String, f64> = HashMap::with_capacity(doc.tf.len());
        let mut norm_sq = 0.0f64;
        for (term, &freq) in &doc.tf {
            if freq > 0.0 {
                let w = (1.0 + freq.ln()) * corpus.idf_tfidf(term);
                norm_sq += w * w;
                vec_map.insert(term.clone(), w);
            }
        }
        doc_tfidf.insert(path.as_str(), (vec_map, norm_sq.sqrt()));
    }

    let src_vec = doc_tfidf.get(source_path.as_str());

    let total_weight =
        (config.link_weight + config.two_hop_weight + config.tag_weight + config.tfidf_weight)
            .max(1e-9);

    let mut results: Vec<RelatedNoteHit> = Vec::new();
    let mut candidates_evaluated = 0usize;

    for (cand_path, cand_note) in &index.notes {
        if cand_path == &source_path {
            continue;
        }
        candidates_evaluated += 1;

        // 1. Direct link + 1-hop shared neighbor Jaccard
        let has_out = src_out.is_some_and(|s| s.contains(cand_path));
        let has_in = src_in.is_some_and(|s| s.contains(cand_path));
        let (direct_label, direct_bonus) = match (has_out, has_in) {
            (true, true) => ("mutual", 1.0f64),
            (true, false) => ("outgoing", 0.7f64),
            (false, true) => ("incoming", 0.7f64),
            (false, false) => ("none", 0.0f64),
        };

        let cand_n1 = adj1.get(cand_path.as_str());
        let (shared_links, n1_jaccard) = match (src_n1, cand_n1) {
            (Some(a), Some(b)) => {
                let mut shared: Vec<String> = a
                    .intersection(b)
                    .filter(|&&p| p != source_path.as_str() && p != cand_path.as_str())
                    .map(|&p| p.to_string())
                    .collect();
                shared.sort();
                let a_clean = a.iter().filter(|&&p| p != cand_path.as_str()).count();
                let b_clean = b.iter().filter(|&&p| p != source_path.as_str()).count();
                let union = a_clean + b_clean - shared.len();
                let jac = if union == 0 {
                    0.0
                } else {
                    shared.len() as f64 / union as f64
                };
                (shared, jac)
            }
            _ => (Vec::new(), 0.0),
        };
        let link_score = round6((0.55 * direct_bonus + 0.45 * n1_jaccard).min(1.0));

        // 2. 2-hop undirected Jaccard similarity
        let cand_n2 = two_hop_neighborhood(&adj1, cand_path.as_str());
        let two_hop_jaccard = round6(jaccard_str_sets(
            &src_n2,
            &cand_n2,
            source_path.as_str(),
            cand_path.as_str(),
        ));

        // 3. Shared tags (exact + hierarchical prefix overlap)
        let cand_tags_exact: BTreeSet<String> =
            cand_note.tags.iter().map(|t| t.to_lowercase()).collect();
        let cand_tags_expanded = expand_hierarchical_tags(&cand_tags_exact);
        let shared_tags: Vec<String> = src_tags_exact
            .intersection(&cand_tags_exact)
            .cloned()
            .collect();
        let tag_union = src_tags_expanded.union(&cand_tags_expanded).count();
        let tag_inter = src_tags_expanded.intersection(&cand_tags_expanded).count();
        let tag_score = if tag_union == 0 {
            0.0
        } else {
            round6(tag_inter as f64 / tag_union as f64)
        };

        // 4. TF-IDF cosine similarity + top shared terms
        let (tfidf_cosine, shared_terms) = match (src_vec, doc_tfidf.get(cand_path.as_str())) {
            (Some((sv, sn)), Some((cv, cn))) if *sn > 1e-12 && *cn > 1e-12 => {
                let mut dot = 0.0f64;
                let mut term_contribs: Vec<(String, f64)> = Vec::new();
                for (term, &sw) in sv {
                    if let Some(&cw) = cv.get(term) {
                        let prod = sw * cw;
                        dot += prod;
                        term_contribs.push((term.clone(), prod));
                    }
                }
                term_contribs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let top_terms = term_contribs.into_iter().take(6).map(|(t, _)| t).collect();
                (round6((dot / (sn * cn)).min(1.0)), top_terms)
            }
            _ => (0.0, Vec::new()),
        };

        let combined = round6(
            (config.link_weight * link_score
                + config.two_hop_weight * two_hop_jaccard
                + config.tag_weight * tag_score
                + config.tfidf_weight * tfidf_cosine)
                / total_weight,
        );

        if combined >= config.min_score {
            results.push(RelatedNoteHit {
                path: cand_path.clone(),
                name: cand_note.name.clone(),
                score: combined,
                direct_link: direct_label.to_string(),
                link_score,
                shared_links,
                two_hop_jaccard,
                tag_score,
                shared_tags,
                tfidf_cosine,
                shared_terms,
            });
        }
    }

    results.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    results.truncate(config.top);

    Ok(RelatedNotesReport {
        source_path,
        source_name: source_note.name.clone(),
        candidates_evaluated,
        related: results,
    })
}

fn two_hop_neighborhood<'a>(
    adj1: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    node: &'a str,
) -> BTreeSet<&'a str> {
    let mut visited = BTreeSet::new();
    let Some(n1) = adj1.get(node) else {
        return visited;
    };
    for &hop1 in n1 {
        if hop1 != node {
            visited.insert(hop1);
            if let Some(n2) = adj1.get(hop1) {
                for &hop2 in n2 {
                    if hop2 != node {
                        visited.insert(hop2);
                    }
                }
            }
        }
    }
    visited
}

fn jaccard_str_sets(a: &BTreeSet<&str>, b: &BTreeSet<&str>, exclude1: &str, exclude2: &str) -> f64 {
    let mut inter = 0usize;
    let mut a_cnt = 0usize;
    for &x in a {
        if x == exclude1 || x == exclude2 {
            continue;
        }
        a_cnt += 1;
        if b.contains(x) {
            inter += 1;
        }
    }
    let b_cnt = b
        .iter()
        .filter(|&&x| x != exclude1 && x != exclude2)
        .count();
    let union = a_cnt + b_cnt - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn expand_hierarchical_tags(tags: &BTreeSet<String>) -> BTreeSet<String> {
    let mut expanded = BTreeSet::new();
    for tag in tags {
        let mut prefix = String::new();
        for (i, seg) in tag.split('/').enumerate() {
            if seg.is_empty() {
                continue;
            }
            if i > 0 {
                prefix.push('/');
            }
            prefix.push_str(seg);
            expanded.insert(prefix.clone());
        }
    }
    expanded
}

#[inline]
fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_vault;
    use proptest::prelude::*;

    fn vault_from(entries: &[(&str, &str)]) -> VaultIndex {
        let mut map = BTreeMap::new();
        for (k, v) in entries {
            map.insert((*k).to_string(), (*v).to_string());
        }
        index_vault(&map)
    }

    #[test]
    fn fuzzy_quick_switcher_ranks_exact_alias_and_heading() {
        let idx = vault_from(&[
            (
                "Projects/RustEngine.md",
                "---\naliases: [Core Engine, OBRS]\n---\n# Architecture Overview\nFast engine.\n",
            ),
            (
                "Notes/Random.md",
                "# Rusty Notes\nSome text about engines.\n",
            ),
            (
                "Docs/QuickGuide.md",
                "# Quick Start\n## Reciprocal Rank Fusion\nDetails.\n",
            ),
        ]);

        let hits = quick_switch(&idx, "OBRS", 5);
        assert_eq!(
            hits.first().map(|h| h.path.as_str()),
            Some("Projects/RustEngine.md")
        );
        assert_eq!(
            hits.first().map(|h| h.matched_field.as_str()),
            Some("alias")
        );

        let heading_hits = quick_switch(&idx, "Reciprocal Rank", 5);
        assert_eq!(
            heading_hits.first().map(|h| h.path.as_str()),
            Some("Docs/QuickGuide.md")
        );
        assert_eq!(
            heading_hits.first().map(|h| h.matched_field.as_str()),
            Some("heading")
        );

        let subseq = quick_switch(&idx, "prre", 5);
        assert!(subseq.iter().any(|h| h.path == "Projects/RustEngine.md"));
    }

    #[test]
    fn hybrid_rrf_search_fuses_bm25_tfidf_and_fuzzy() {
        let idx = vault_from(&[
            (
                "Search/HybridRRF.md",
                "---\naliases: [RRF Fusion]\ntags: [search, ir]\n---\nReciprocal Rank Fusion combines BM25 and TF-IDF cosine similarity.\n",
            ),
            (
                "Search/BM25Only.md",
                "# BM25 Notes\nBM25 ranking with SQLite FTS5.\n",
            ),
            (
                "Cooking/Pasta.md",
                "# Pasta\nBoil water and add salt.\n",
            ),
        ]);

        let hits = hybrid_search(&idx, "RRF Fusion BM25", &HybridSearchConfig::default());
        assert_eq!(
            hits.first().map(|h| h.path.as_str()),
            Some("Search/HybridRRF.md")
        );
        assert!(hits.first().and_then(|h| h.bm25_rank).is_some());
        assert!(hits.first().and_then(|h| h.tfidf_rank).is_some());
        assert!(hits.iter().all(|h| h.path != "Cooking/Pasta.md"));
    }

    #[test]
    fn related_notes_combines_links_two_hop_tags_and_tfidf() {
        let idx = vault_from(&[
            (
                "Hub.md",
                "---\ntags: [rust/graph]\n---\nGraph algorithms PageRank Tarjan [[Alpha]] [[Shared]]\n",
            ),
            (
                "Alpha.md",
                "---\ntags: [rust/graph]\n---\nPageRank bridges Tarjan [[Hub]] [[Shared]] [[Beta]]\n",
            ),
            (
                "Shared.md",
                "---\ntags: [rust]\n---\nShared neighbor note [[Beta]]\n",
            ),
            (
                "Beta.md",
                "---\ntags: [rust/graph]\n---\nTwo-hop neighbor with PageRank algorithms.\n",
            ),
            (
                "Unrelated.md",
                "---\ntags: [cooking]\n---\nSourdough bread starter fermentation recipe.\n",
            ),
        ]);

        let rep = find_related_notes(&idx, "Hub", &RelatedNotesConfig::default()).ok();
        let rep = rep.unwrap_or(RelatedNotesReport {
            source_path: String::new(),
            source_name: String::new(),
            candidates_evaluated: 0,
            related: Vec::new(),
        });
        assert_eq!(rep.source_path, "Hub.md");
        assert_eq!(
            rep.related.first().map(|r| r.path.as_str()),
            Some("Alpha.md")
        );
        assert!(rep
            .related
            .iter()
            .any(|r| r.path == "Beta.md" && r.two_hop_jaccard > 0.0));
        assert!(rep.related.iter().all(|r| r.path != "Unrelated.md"));
    }

    proptest! {
        #[test]
        fn proptest_fuzzy_subsequence_never_panics_and_positions_strictly_increasing(
            query in ".{0,40}",
            candidate in ".{0,120}",
        ) {
            if let Some((score, positions)) = fuzzy_subsequence_score(&query, &candidate) {
                prop_assert!(score.is_finite() && score > 0.0);
                for win in positions.windows(2) {
                    if let (Some(&a), Some(&b)) = (win.first(), win.get(1)) {
                        prop_assert!(a < b);
                    }
                }
            }
        }
    }
}
