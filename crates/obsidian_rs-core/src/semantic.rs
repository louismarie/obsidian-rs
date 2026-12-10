use crate::discovery::{resolve_note_path, tokenize_terms};
use crate::error::VaultError;
use crate::index_vault;
use crate::parser::{normalize_vault_path, strip_md_extension, strip_obsidian_comments, Note};
use crate::refactor::build_unified_diff;
use crate::store::VaultStore;
use crate::templates::{atomic_write_file, resolve_confined_vault_path};
use crate::yaml::split_frontmatter_and_body;
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Configuration controlling TF-IDF term & bigram vector construction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticConfig {
    /// Include consecutive token bigrams (`"term1 term2"`) alongside unigrams (default: `true`).
    pub include_bigrams: bool,
    /// Relative weight multiplier applied to bigrams compared to unigrams (default: `0.65`).
    pub bigram_weight: f64,
    /// Weight multiplier for note stem/title tokens (default: `2.5`).
    pub title_weight: f64,
    /// Weight multiplier for YAML alias tokens (default: `2.0`).
    pub alias_weight: f64,
    /// Weight multiplier for heading tokens (default: `1.5`).
    pub heading_weight: f64,
    /// Weight multiplier for tag tokens (default: `1.5`).
    pub tag_weight: f64,
    /// Weight multiplier for body text tokens (default: `1.0`).
    pub body_weight: f64,
}

impl Default for SemanticConfig {
    fn default() -> Self {
        Self {
            include_bigrams: true,
            bigram_weight: 0.65,
            title_weight: 2.5,
            alias_weight: 2.0,
            heading_weight: 1.5,
            tag_weight: 1.5,
            body_weight: 1.0,
        }
    }
}

/// Configuration for hybrid BM25/FTS5 + TF-IDF unigram/bigram cosine RRF search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticSearchConfig {
    /// Maximum number of fused hits returned (default: `20`).
    pub limit: usize,
    /// Reciprocal Rank Fusion smoothing constant `k` (default: `60.0`).
    pub rrf_k: f64,
    /// Weight applied to the BM25 / SQLite FTS5 ranker (default: `1.0`).
    pub bm25_weight: f64,
    /// Weight applied to the TF-IDF unigram+bigram cosine ranker (default: `1.0`).
    pub tfidf_weight: f64,
    /// Maximum number of shared concepts attached to each hit (default: `5`).
    pub max_shared_concepts: usize,
    /// Vectorization settings.
    pub semantic: SemanticConfig,
}

impl Default for SemanticSearchConfig {
    fn default() -> Self {
        Self {
            limit: 20,
            rrf_k: 60.0,
            bm25_weight: 1.0,
            tfidf_weight: 1.0,
            max_shared_concepts: 5,
            semantic: SemanticConfig::default(),
        }
    }
}

/// Single fused result returned by `hybrid_semantic_search` / `SemanticIndex::hybrid_search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticSearchHit {
    pub path: String,
    pub name: String,
    pub rrf_score: f64,
    pub bm25_score: Option<f64>,
    pub bm25_rank: Option<usize>,
    pub tfidf_cosine: Option<f64>,
    pub tfidf_rank: Option<usize>,
    pub shared_concepts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    pub tags: Vec<String>,
}

/// Configuration for `find_similar_notes` (`obsidian-rs similar <note>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarNotesConfig {
    /// Maximum number of similar notes to return (default: `10`).
    pub top: usize,
    /// Minimum cosine similarity threshold (default: `0.0001`).
    pub min_score: f64,
    /// Maximum number of shared-concept terms/bigrams explaining each match (default: `6`).
    pub max_shared_concepts: usize,
    /// Vectorization settings.
    pub semantic: SemanticConfig,
}

impl Default for SimilarNotesConfig {
    fn default() -> Self {
        Self {
            top: 10,
            min_score: 0.0001,
            max_shared_concepts: 6,
            semantic: SemanticConfig::default(),
        }
    }
}

/// Single concept (unigram or bigram) contributing to cosine similarity between two notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedConcept {
    pub term: String,
    pub contribution: f64,
    pub is_bigram: bool,
}

/// Single ranked similar-note entry returned by `find_similar_notes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarNoteHit {
    pub path: String,
    pub name: String,
    pub cosine_similarity: f64,
    pub shared_concepts: Vec<SharedConcept>,
    pub shared_tags: Vec<String>,
    pub already_linked: bool,
}

/// Full deterministic report returned by `find_similar_notes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarNotesReport {
    pub source_path: String,
    pub source_name: String,
    pub candidates_evaluated: usize,
    pub similar: Vec<SimilarNoteHit>,
}

/// Configuration for `suggest_links` (`obsidian-rs suggest-links`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestLinksConfig {
    /// Minimum similarity score threshold for semantic-only recommendations (default: `0.25`).
    pub min_score: f64,
    /// Maximum number of suggestions returned per source note (default: `10`).
    pub max_suggestions_per_note: usize,
    /// Minimum character length of a target title/alias to trigger unlinked-mention matching (default: `3`).
    pub min_term_len: usize,
    /// Emit inline unlinked-mention suggestions where note names/aliases appear in safe body text (default: `true`).
    pub include_mentions: bool,
    /// Emit semantic-only recommendations for closely related unlinked notes above `min_score` (default: `true`).
    pub include_semantic_only: bool,
    /// Vectorization settings.
    pub semantic: SemanticConfig,
}

impl Default for SuggestLinksConfig {
    fn default() -> Self {
        Self {
            min_score: 0.25,
            max_suggestions_per_note: 10,
            min_term_len: 3,
            include_mentions: true,
            include_semantic_only: true,
            semantic: SemanticConfig::default(),
        }
    }
}

/// Classification of why a wikilink insertion was suggested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSuggestionKind {
    UnlinkedMention,
    SemanticRelated,
    MentionAndSemantic,
}

/// A single safe wikilink recommendation between two unlinked notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkSuggestion {
    pub source_path: String,
    pub target_path: String,
    pub target_name: String,
    pub kind: LinkSuggestionKind,
    pub score: f64,
    pub cosine_similarity: f64,
    pub shared_concepts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_start: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_end: Option<usize>,
    pub proposed_wikilink: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_excerpt: Option<String>,
}

/// Deterministic report produced by `suggest_links`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestLinksReport {
    pub notes_analyzed: usize,
    pub min_score: f64,
    pub total_suggestions: usize,
    pub mention_suggestions: usize,
    pub semantic_suggestions: usize,
    pub suggestions: Vec<LinkSuggestion>,
}

/// Plan produced by `apply_link_suggestions_in_memory`.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestLinksApplyPlan {
    pub report: SuggestLinksReport,
    pub applied_count: usize,
    pub files_modified: Vec<String>,
    pub updated_contents: BTreeMap<String, String>,
    pub unified_diff: String,
}

/// Summary returned by `suggest_links_in_vault` (dry-run or applied on disk).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestLinksApplyReport {
    pub dry_run: bool,
    pub applied_count: usize,
    pub files_modified: Vec<String>,
    pub report: SuggestLinksReport,
    pub unified_diff: String,
}

/// L2-normalized sparse TF-IDF vector representation of a single note.
#[derive(Debug, Clone)]
pub struct NoteVector {
    pub path: String,
    pub name: String,
    /// L2-normalized TF-IDF weights keyed deterministically by unigram/bigram string.
    pub weights: BTreeMap<String, f64>,
    /// Raw unigram term counts used for BM25 scoring.
    pub raw_tf: BTreeMap<String, usize>,
    /// Total unigram document length.
    pub doc_len: usize,
}

/// Pure-Rust, zero-external-API local semantic TF-IDF unigram+bigram index over a `VaultIndex`.
#[derive(Debug, Clone)]
pub struct SemanticIndex {
    config: SemanticConfig,
    vectors: BTreeMap<String, NoteVector>,
    /// Compact `u32`-keyed L2-normalized vectors in ascending lexicographic term-ID order
    /// for cache-friendly, bit-for-bit symmetric cosine similarity.
    compact_vectors: BTreeMap<String, Vec<(u32, f64)>>,
    df: BTreeMap<String, usize>,
    raw_df: BTreeMap<String, usize>,
    avg_doc_len: f64,
}

#[inline]
fn round6(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 1_000_000.0).round() / 1_000_000.0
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
            | "been"
            | "being"
            | "only"
            | "such"
            | "more"
            | "most"
            | "some"
            | "very"
            | "just"
            | "over"
            | "does"
            | "did"
            | "should"
            | "would"
            | "could"
            | "each"
            | "other"
    )
}

fn filter_semantic_tokens(raw: Vec<String>) -> Vec<String> {
    let filtered: Vec<String> = raw
        .iter()
        .filter(|t| t.chars().count() >= 2 && !is_stopword(t))
        .cloned()
        .collect();
    if filtered.is_empty() {
        raw
    } else {
        filtered
    }
}

/// Remove fenced code blocks from Markdown text before semantic body tokenization so
/// boilerplate syntax tokens do not drown out conceptual prose (retaining inline prose).
fn strip_fenced_code_blocks_for_semantics(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((fch, flen)) = in_fence {
            let count = trimmed.chars().take_while(|&c| c == fch).count();
            let rest = trimmed.get(count..).unwrap_or("").trim();
            if count >= flen && rest.is_empty() {
                in_fence = None;
            }
            continue;
        }
        if let Some((fch, flen)) = detect_fence_open(trimmed) {
            in_fence = Some((fch, flen));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn detect_fence_open(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn add_weighted_tokens(
    tokens: &[String],
    weight: f64,
    include_bigrams: bool,
    bigram_weight: f64,
    weighted_tf: &mut BTreeMap<String, f64>,
    raw_tf: &mut BTreeMap<String, usize>,
    doc_len: &mut usize,
) {
    for tok in tokens {
        *weighted_tf.entry(tok.clone()).or_insert(0.0) += weight;
        *raw_tf.entry(tok.clone()).or_insert(0) += 1;
        *doc_len += 1;
    }
    if include_bigrams && tokens.len() >= 2 {
        let bw = weight * bigram_weight;
        for pair in tokens.windows(2) {
            if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
                if a != b {
                    let bigram = format!("{a} {b}");
                    *weighted_tf.entry(bigram).or_insert(0.0) += bw;
                }
            }
        }
    }
}

struct RawNoteTerms {
    path: String,
    name: String,
    weighted_tf: BTreeMap<String, f64>,
    raw_tf: BTreeMap<String, usize>,
    doc_len: usize,
}

fn extract_note_terms(note: &Note, config: &SemanticConfig) -> RawNoteTerms {
    let mut weighted_tf: BTreeMap<String, f64> = BTreeMap::new();
    let mut raw_tf: BTreeMap<String, usize> = BTreeMap::new();
    let mut doc_len = 0usize;

    let name_tokens = filter_semantic_tokens(tokenize_terms(&note.name));
    add_weighted_tokens(
        &name_tokens,
        config.title_weight,
        config.include_bigrams,
        config.bigram_weight,
        &mut weighted_tf,
        &mut raw_tf,
        &mut doc_len,
    );

    for alias in &note.aliases {
        let alias_tokens = filter_semantic_tokens(tokenize_terms(alias));
        add_weighted_tokens(
            &alias_tokens,
            config.alias_weight,
            config.include_bigrams,
            config.bigram_weight,
            &mut weighted_tf,
            &mut raw_tf,
            &mut doc_len,
        );
    }

    for tag in &note.tags {
        let tag_tokens = filter_semantic_tokens(tokenize_terms(tag));
        add_weighted_tokens(
            &tag_tokens,
            config.tag_weight,
            config.include_bigrams,
            config.bigram_weight,
            &mut weighted_tf,
            &mut raw_tf,
            &mut doc_len,
        );
    }

    for heading in &note.headings {
        let h_tokens = filter_semantic_tokens(tokenize_terms(&heading.text));
        add_weighted_tokens(
            &h_tokens,
            config.heading_weight,
            config.include_bigrams,
            config.bigram_weight,
            &mut weighted_tf,
            &mut raw_tf,
            &mut doc_len,
        );
    }

    let stripped_comments = if note.content.contains("%%") {
        std::borrow::Cow::Owned(strip_obsidian_comments(&note.content))
    } else {
        std::borrow::Cow::Borrowed(note.content.as_str())
    };
    let (_, body) = split_frontmatter_and_body(&stripped_comments);
    let prose = strip_fenced_code_blocks_for_semantics(&body);
    let body_tokens = filter_semantic_tokens(tokenize_terms(&prose));
    add_weighted_tokens(
        &body_tokens,
        config.body_weight,
        config.include_bigrams,
        config.bigram_weight,
        &mut weighted_tf,
        &mut raw_tf,
        &mut doc_len,
    );

    RawNoteTerms {
        path: note.path.clone(),
        name: note.name.clone(),
        weighted_tf,
        raw_tf,
        doc_len,
    }
}

impl SemanticIndex {
    /// Build a normalized TF-IDF unigram+bigram semantic index using default configuration.
    pub fn build(index: &VaultIndex) -> Self {
        Self::build_with_config(index, SemanticConfig::default())
    }

    /// Build a normalized TF-IDF unigram+bigram semantic index with custom weights.
    pub fn build_with_config(index: &VaultIndex, config: SemanticConfig) -> Self {
        let mut raw_docs: Vec<RawNoteTerms> = Vec::with_capacity(index.notes.len());
        let mut df: BTreeMap<String, usize> = BTreeMap::new();
        let mut raw_df: BTreeMap<String, usize> = BTreeMap::new();
        let mut total_len = 0usize;

        for note in index.notes.values() {
            let doc = extract_note_terms(note, &config);
            total_len += doc.doc_len;
            for term in doc.weighted_tf.keys() {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
            for term in doc.raw_tf.keys() {
                *raw_df.entry(term.clone()).or_insert(0) += 1;
            }
            raw_docs.push(doc);
        }

        let n_docs = raw_docs.len();
        let avg_doc_len = if n_docs == 0 {
            1.0
        } else {
            (total_len as f64 / n_docs as f64).max(1.0)
        };

        let mut term_ids: BTreeMap<&str, u32> = BTreeMap::new();
        for (idx_id, term) in df.keys().enumerate() {
            term_ids.insert(term.as_str(), idx_id as u32);
        }

        let mut vectors: BTreeMap<String, NoteVector> = BTreeMap::new();
        let mut compact_vectors: BTreeMap<String, Vec<(u32, f64)>> = BTreeMap::new();
        let n_f = n_docs as f64;
        for doc in raw_docs {
            let mut raw_weights: BTreeMap<String, f64> = BTreeMap::new();
            let mut norm_sq = 0.0f64;
            for (term, freq) in &doc.weighted_tf {
                if *freq > 0.0 {
                    let term_df = df.get(term).copied().unwrap_or(0) as f64;
                    let idf = ((n_f + 1.0) / (term_df + 1.0)).ln() + 1.0;
                    let w = (1.0 + freq.ln()) * idf;
                    if w > 0.0 && w.is_finite() {
                        norm_sq += w * w;
                        raw_weights.insert(term.clone(), w);
                    }
                }
            }
            let norm = norm_sq.sqrt();
            let mut weights: BTreeMap<String, f64> = BTreeMap::new();
            let mut compact: Vec<(u32, f64)> = Vec::with_capacity(raw_weights.len());
            if norm > 1e-12 {
                for (term, w) in raw_weights {
                    let nw = w / norm;
                    if let Some(&tid) = term_ids.get(term.as_str()) {
                        compact.push((tid, nw));
                    }
                    weights.insert(term, nw);
                }
            }
            compact_vectors.insert(doc.path.clone(), compact);
            vectors.insert(
                doc.path.clone(),
                NoteVector {
                    path: doc.path,
                    name: doc.name,
                    weights,
                    raw_tf: doc.raw_tf,
                    doc_len: doc.doc_len,
                },
            );
        }

        Self {
            config,
            vectors,
            compact_vectors,
            df,
            raw_df,
            avg_doc_len,
        }
    }

    /// Number of indexed notes.
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    /// Whether the semantic index contains zero notes.
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// Access the L2-normalized vector for a vault-relative note path.
    pub fn vector(&self, path: &str) -> Option<&NoteVector> {
        self.vectors.get(path)
    }

    fn idf_tfidf(&self, term: &str) -> f64 {
        let n = self.vectors.len() as f64;
        let df = self.df.get(term).copied().unwrap_or(0) as f64;
        ((n + 1.0) / (df + 1.0)).ln() + 1.0
    }

    fn idf_bm25(&self, term: &str) -> f64 {
        let n = self.vectors.len() as f64;
        let df = self.raw_df.get(term).copied().unwrap_or(0) as f64;
        (((n - df + 0.5) / (df + 0.5)) + 1.0).ln().max(0.01)
    }

    /// Build an L2-normalized sparse TF-IDF query vector (unigrams + optional bigrams).
    pub fn query_vector(&self, query: &str) -> BTreeMap<String, f64> {
        let tokens = filter_semantic_tokens(tokenize_terms(query));
        if tokens.is_empty() {
            return BTreeMap::new();
        }
        let mut q_tf: BTreeMap<String, f64> = BTreeMap::new();
        for tok in &tokens {
            *q_tf.entry(tok.clone()).or_insert(0.0) += 1.0;
        }
        if self.config.include_bigrams && tokens.len() >= 2 {
            for pair in tokens.windows(2) {
                if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
                    if a != b {
                        let bg = format!("{a} {b}");
                        *q_tf.entry(bg).or_insert(0.0) += self.config.bigram_weight;
                    }
                }
            }
        }
        let mut raw_weights: BTreeMap<String, f64> = BTreeMap::new();
        let mut norm_sq = 0.0f64;
        for (term, freq) in q_tf {
            if freq > 0.0 {
                let w = (1.0 + freq.ln()) * self.idf_tfidf(&term);
                if w > 0.0 && w.is_finite() {
                    norm_sq += w * w;
                    raw_weights.insert(term, w);
                }
            }
        }
        let norm = norm_sq.sqrt();
        if norm <= 1e-12 {
            return BTreeMap::new();
        }
        raw_weights
            .into_iter()
            .map(|(k, v)| (k, v / norm))
            .collect()
    }

    /// Exact, deterministic cosine similarity between two notes in `[0.0, 1.0]`.
    /// Because compact vectors are stored in ascending lexicographic term-ID order,
    /// `cosine_similarity(a, b) == cosine_similarity(b, a)` holds bit-for-bit.
    pub fn cosine_similarity(&self, path_a: &str, path_b: &str) -> f64 {
        let (Some(va), Some(vb)) = (
            self.compact_vectors.get(path_a),
            self.compact_vectors.get(path_b),
        ) else {
            return 0.0;
        };
        dot_compact_sorted(va, vb)
    }

    /// Top shared concepts (unigrams & bigrams) contributing to similarity between two notes.
    pub fn shared_concepts(
        &self,
        path_a: &str,
        path_b: &str,
        max_concepts: usize,
    ) -> Vec<SharedConcept> {
        let (Some(va), Some(vb)) = (self.vectors.get(path_a), self.vectors.get(path_b)) else {
            return Vec::new();
        };
        shared_concepts_between_vecs(&va.weights, &vb.weights, max_concepts)
    }

    fn rank_bm25_in_memory(&self, query_tokens: &[String]) -> Vec<(String, f64)> {
        if query_tokens.is_empty() || self.vectors.is_empty() {
            return Vec::new();
        }
        let k1 = 1.5f64;
        let b = 0.75f64;
        let mut unique_q: BTreeSet<&str> = BTreeSet::new();
        for tok in query_tokens {
            unique_q.insert(tok.as_str());
        }

        let mut scored: Vec<(String, f64)> = Vec::new();
        for (path, vec) in &self.vectors {
            let dl = vec.doc_len as f64;
            let mut sum = 0.0f64;
            for &qt in &unique_q {
                let tf = vec.raw_tf.get(qt).copied().unwrap_or(0) as f64;
                if tf > 0.0 {
                    let idf = self.idf_bm25(qt);
                    let denom = tf + k1 * (1.0 - b + b * (dl / self.avg_doc_len));
                    sum += idf * ((tf * (k1 + 1.0)) / denom.max(1e-9));
                }
            }
            if sum > 0.0 {
                scored.push((path.clone(), round6(sum)));
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored
    }

    /// Execute hybrid BM25 (SQLite FTS5 when `store` is supplied, else in-memory BM25) +
    /// normalized TF-IDF unigram/bigram cosine search fused with Reciprocal Rank Fusion (RRF).
    pub fn hybrid_search(
        &self,
        index: &VaultIndex,
        store: Option<&VaultStore>,
        query: &str,
        config: &SemanticSearchConfig,
    ) -> Result<Vec<SemanticSearchHit>, VaultError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || config.limit == 0 || index.notes.is_empty() {
            return Ok(Vec::new());
        }
        let rrf_k = if config.rrf_k > 0.0 && config.rrf_k.is_finite() {
            config.rrf_k
        } else {
            60.0
        };

        let query_tokens = filter_semantic_tokens(tokenize_terms(trimmed));
        let q_vec = self.query_vector(trimmed);

        // 1. BM25 / FTS5 ranker
        let mut bm25_snippets: BTreeMap<String, String> = BTreeMap::new();
        let bm25_ranked: Vec<(String, f64)> = if config.bm25_weight > 0.0 {
            if let Some(st) = store {
                let fetch_limit = (config.limit.saturating_mul(6)).max(100);
                // Try direct FTS5 query first; if FTS5 rejects punctuation, retry with tokenized OR query.
                let fts_hits = match st.search_fts(trimmed, fetch_limit) {
                    Ok(h) if !h.is_empty() => Ok(h),
                    Ok(_) | Err(_) if !query_tokens.is_empty() => {
                        let safe_or = query_tokens.join(" OR ");
                        st.search_fts(&safe_or, fetch_limit)
                    }
                    other => other,
                };
                match fts_hits {
                    Ok(hits) if !hits.is_empty() => {
                        let mut out = Vec::with_capacity(hits.len());
                        for h in hits {
                            if index.notes.contains_key(&h.path) {
                                bm25_snippets.insert(h.path.clone(), h.snippet);
                                out.push((h.path, round6(h.score)));
                            }
                        }
                        out
                    }
                    _ => self.rank_bm25_in_memory(&query_tokens),
                }
            } else {
                self.rank_bm25_in_memory(&query_tokens)
            }
        } else {
            Vec::new()
        };

        // 2. Normalized TF-IDF unigram+bigram cosine ranker
        let mut tfidf_ranked: Vec<(String, f64, Vec<String>)> = Vec::new();
        if config.tfidf_weight > 0.0 && !q_vec.is_empty() {
            for (path, vec) in &self.vectors {
                let cos = dot_normalized(&q_vec, &vec.weights);
                if cos > 0.0 {
                    let concepts = shared_concepts_between_vecs(
                        &q_vec,
                        &vec.weights,
                        config.max_shared_concepts,
                    )
                    .into_iter()
                    .map(|c| c.term)
                    .collect();
                    tfidf_ranked.push((path.clone(), cos, concepts));
                }
            }
            tfidf_ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        // 3. Reciprocal Rank Fusion
        #[derive(Default)]
        struct Acc {
            rrf: f64,
            bm25_score: Option<f64>,
            bm25_rank: Option<usize>,
            tfidf_cosine: Option<f64>,
            tfidf_rank: Option<usize>,
            shared_concepts: Vec<String>,
        }

        let mut fused: BTreeMap<String, Acc> = BTreeMap::new();
        for (idx_pos, (path, score)) in bm25_ranked.into_iter().enumerate() {
            let rank = idx_pos + 1;
            let entry = fused.entry(path).or_default();
            entry.rrf += config.bm25_weight / (rrf_k + rank as f64);
            entry.bm25_score = Some(score);
            entry.bm25_rank = Some(rank);
        }
        for (idx_pos, (path, cos, concepts)) in tfidf_ranked.into_iter().enumerate() {
            let rank = idx_pos + 1;
            let entry = fused.entry(path).or_default();
            entry.rrf += config.tfidf_weight / (rrf_k + rank as f64);
            entry.tfidf_cosine = Some(cos);
            entry.tfidf_rank = Some(rank);
            entry.shared_concepts = concepts;
        }

        let mut hits: Vec<SemanticSearchHit> = Vec::with_capacity(fused.len());
        for (path, acc) in fused {
            let Some(note) = index.notes.get(&path) else {
                continue;
            };
            let snippet = bm25_snippets
                .remove(&path)
                .or_else(|| build_context_snippet(&note.content, &query_tokens));
            hits.push(SemanticSearchHit {
                path: note.path.clone(),
                name: note.name.clone(),
                rrf_score: round6(acc.rrf),
                bm25_score: acc.bm25_score,
                bm25_rank: acc.bm25_rank,
                tfidf_cosine: acc.tfidf_cosine,
                tfidf_rank: acc.tfidf_rank,
                shared_concepts: acc.shared_concepts,
                snippet,
                tags: note.tags.iter().cloned().collect(),
            });
        }

        hits.sort_by(|a, b| {
            b.rrf_score
                .total_cmp(&a.rrf_score)
                .then_with(|| {
                    b.tfidf_cosine
                        .unwrap_or(0.0)
                        .total_cmp(&a.tfidf_cosine.unwrap_or(0.0))
                })
                .then_with(|| a.path.cmp(&b.path))
        });
        hits.truncate(config.limit);
        Ok(hits)
    }

    /// Rank top-N semantically similar notes to `target` using TF-IDF unigram+bigram cosine
    /// similarity with shared-concept explanation.
    pub fn similar_notes(
        &self,
        index: &VaultIndex,
        target: &str,
        config: &SimilarNotesConfig,
    ) -> Result<SimilarNotesReport, VaultError> {
        let source_path = resolve_note_path(index, target)?;
        let source_note = index.notes.get(&source_path).ok_or_else(|| {
            VaultError::Semantic(format!("note missing from index: {source_path}"))
        })?;

        let source_outgoing = index.graph.outgoing_links.get(&source_path);
        let source_incoming = index.graph.backlinks.get(&source_path);

        let mut candidates_evaluated = 0usize;
        let mut hits: Vec<SimilarNoteHit> = Vec::new();

        for (cand_path, cand_note) in &index.notes {
            if cand_path == &source_path {
                continue;
            }
            candidates_evaluated += 1;
            let cos = self.cosine_similarity(&source_path, cand_path);
            if cos < config.min_score || cos <= 0.0 {
                continue;
            }
            let concepts =
                self.shared_concepts(&source_path, cand_path, config.max_shared_concepts);
            let shared_tags: Vec<String> = source_note
                .tags
                .intersection(&cand_note.tags)
                .cloned()
                .collect();
            let already_linked = source_outgoing.is_some_and(|s| s.contains(cand_path))
                || source_incoming.is_some_and(|s| s.contains(cand_path));
            hits.push(SimilarNoteHit {
                path: cand_path.clone(),
                name: cand_note.name.clone(),
                cosine_similarity: cos,
                shared_concepts: concepts,
                shared_tags,
                already_linked,
            });
        }

        hits.sort_by(|a, b| {
            b.cosine_similarity
                .total_cmp(&a.cosine_similarity)
                .then_with(|| a.path.cmp(&b.path))
        });
        hits.truncate(config.top);

        Ok(SimilarNotesReport {
            source_path: source_note.path.clone(),
            source_name: source_note.name.clone(),
            candidates_evaluated,
            similar: hits,
        })
    }

    /// Discover unlinked notes that explicitly mention or semantically relate to existing notes/aliases
    /// and propose safe `[[wikilink]]` insertions without duplicating existing links or touching
    /// frontmatter, code blocks, inline code, links, URLs, math, HTML tags, or Obsidian comments.
    pub fn suggest_links(
        &self,
        index: &VaultIndex,
        config: &SuggestLinksConfig,
    ) -> SuggestLinksReport {
        // Count note stems so we automatically disambiguate duplicate stems with full path.
        let mut stem_counts: BTreeMap<String, usize> = BTreeMap::new();
        for note in index.notes.values() {
            *stem_counts.entry(note.name.to_lowercase()).or_insert(0) += 1;
        }

        // Build deterministic mention dictionary: (lowercase_phrase -> Vec<TargetCandidate>)
        // Prefer longer phrases first to avoid partial matches inside multi-word titles.
        #[derive(Clone)]
        struct TargetPhrase {
            phrase_lower: String,
            target_path: String,
            target_name: String,
            is_alias: bool,
        }

        let mut phrases_by_lower: BTreeMap<String, Vec<TargetPhrase>> = BTreeMap::new();
        for note in index.notes.values() {
            if note.name.chars().count() >= config.min_term_len {
                let lower = note.name.to_lowercase();
                if !is_stopword(&lower) {
                    phrases_by_lower
                        .entry(lower.clone())
                        .or_default()
                        .push(TargetPhrase {
                            phrase_lower: lower,
                            target_path: note.path.clone(),
                            target_name: note.name.clone(),
                            is_alias: false,
                        });
                }
            }
            for alias in &note.aliases {
                let trimmed = alias.trim();
                if trimmed.chars().count() >= config.min_term_len {
                    let lower = trimmed.to_lowercase();
                    if !is_stopword(&lower) {
                        phrases_by_lower
                            .entry(lower.clone())
                            .or_default()
                            .push(TargetPhrase {
                                phrase_lower: lower,
                                target_path: note.path.clone(),
                                target_name: note.name.clone(),
                                is_alias: true,
                            });
                    }
                }
            }
        }

        // Only keep unambiguous phrases (unique target_path) so we never propose ambiguous auto-links.
        let mut mention_targets: Vec<TargetPhrase> = Vec::new();
        for (_lower, mut entries) in phrases_by_lower {
            entries.sort_by(|a, b| {
                a.target_path
                    .cmp(&b.target_path)
                    .then_with(|| a.is_alias.cmp(&b.is_alias))
            });
            entries.dedup_by(|a, b| a.target_path == b.target_path);
            if entries.len() == 1 {
                if let Some(entry) = entries.into_iter().next() {
                    mention_targets.push(entry);
                }
            }
        }
        // Sort longest phrase first, then lexicographically for deterministic priority.
        mention_targets.sort_by(|a, b| {
            b.phrase_lower
                .len()
                .cmp(&a.phrase_lower.len())
                .then_with(|| a.phrase_lower.cmp(&b.phrase_lower))
                .then_with(|| a.target_path.cmp(&b.target_path))
        });

        // Index mention targets by their leading alphanumeric word so prose segments only
        // inspect targets whose leading word actually appears in the segment.
        let mut targets_by_first_word: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut fallback_target_indices: Vec<usize> = Vec::new();
        for (idx_t, cand) in mention_targets.iter().enumerate() {
            if let Some(first_word) = first_alnum_word(&cand.phrase_lower) {
                targets_by_first_word
                    .entry(first_word)
                    .or_default()
                    .push(idx_t);
            } else {
                fallback_target_indices.push(idx_t);
            }
        }

        let mut all_suggestions: Vec<LinkSuggestion> = Vec::new();

        for (source_path, source_note) in &index.notes {
            let already_linked: BTreeSet<&str> = index
                .graph
                .outgoing_links
                .get(source_path)
                .map(|s| s.iter().map(String::as_str).collect())
                .unwrap_or_default();

            let mut per_target: BTreeMap<String, LinkSuggestion> = BTreeMap::new();

            // Phase 1: Safe unlinked mention scan
            if config.include_mentions && !mention_targets.is_empty() {
                let safe_ranges = compute_safe_prose_ranges(&source_note.content);
                let mut claimed_spans: Vec<(usize, usize)> = Vec::new();

                for (seg_start, seg_end) in safe_ranges {
                    let Some(segment) = source_note.content.get(seg_start..seg_end) else {
                        continue;
                    };
                    if segment.trim().is_empty() {
                        continue;
                    }
                    let (seg_lower, lower_to_orig) = lowercase_with_byte_map(segment);

                    // Collect only candidate indices whose first word occurs in this segment.
                    let mut candidate_indices: Vec<usize> = fallback_target_indices.clone();
                    let seg_words = extract_alnum_words_set(&seg_lower);
                    for w in &seg_words {
                        if let Some(indices) = targets_by_first_word.get(w) {
                            candidate_indices.extend_from_slice(indices);
                        }
                    }
                    if candidate_indices.is_empty() {
                        continue;
                    }
                    // Preserve longest-first deterministic priority order.
                    candidate_indices.sort_unstable();
                    candidate_indices.dedup();

                    for cand_idx in candidate_indices {
                        let Some(cand) = mention_targets.get(cand_idx) else {
                            continue;
                        };
                        if cand.target_path == *source_path
                            || already_linked.contains(cand.target_path.as_str())
                            || per_target.contains_key(&cand.target_path)
                        {
                            continue;
                        }
                        if let Some((rel_start, rel_end)) = find_word_boundary_match(
                            &seg_lower,
                            &cand.phrase_lower,
                            &lower_to_orig,
                            segment,
                        ) {
                            let abs_start = seg_start + rel_start;
                            let abs_end = seg_start + rel_end;
                            if spans_overlap(&claimed_spans, abs_start, abs_end) {
                                continue;
                            }
                            let Some(matched_raw) = source_note.content.get(abs_start..abs_end)
                            else {
                                continue;
                            };
                            let cos = self.cosine_similarity(source_path, &cand.target_path);
                            let concepts: Vec<String> = self
                                .shared_concepts(source_path, &cand.target_path, 4)
                                .into_iter()
                                .map(|c| c.term)
                                .collect();
                            let kind = if cos >= config.min_score {
                                LinkSuggestionKind::MentionAndSemantic
                            } else {
                                LinkSuggestionKind::UnlinkedMention
                            };
                            let score = round6((0.55 + 0.45 * cos).clamp(0.0, 1.0));
                            let proposed = format_proposed_wikilink(
                                &cand.target_path,
                                &cand.target_name,
                                Some(matched_raw),
                                &stem_counts,
                            );
                            let line = byte_offset_to_line_1based(&source_note.content, abs_start);
                            let excerpt = line_excerpt(&source_note.content, abs_start);

                            claimed_spans.push((abs_start, abs_end));
                            per_target.insert(
                                cand.target_path.clone(),
                                LinkSuggestion {
                                    source_path: source_path.clone(),
                                    target_path: cand.target_path.clone(),
                                    target_name: cand.target_name.clone(),
                                    kind,
                                    score,
                                    cosine_similarity: cos,
                                    shared_concepts: concepts,
                                    matched_text: Some(matched_raw.to_string()),
                                    line: Some(line),
                                    byte_start: Some(abs_start),
                                    byte_end: Some(abs_end),
                                    proposed_wikilink: proposed,
                                    context_excerpt: Some(excerpt),
                                },
                            );
                        }
                    }
                }
            }

            // Phase 2: Semantic cosine similarity recommendations for unlinked notes
            if config.include_semantic_only {
                for (cand_path, cand_note) in &index.notes {
                    if cand_path == source_path
                        || already_linked.contains(cand_path.as_str())
                        || per_target.contains_key(cand_path)
                    {
                        continue;
                    }
                    let cos = self.cosine_similarity(source_path, cand_path);
                    if cos < config.min_score || cos <= 0.0 {
                        continue;
                    }
                    let concepts: Vec<String> = self
                        .shared_concepts(source_path, cand_path, 5)
                        .into_iter()
                        .map(|c| c.term)
                        .collect();
                    let proposed =
                        format_proposed_wikilink(cand_path, &cand_note.name, None, &stem_counts);
                    per_target.insert(
                        cand_path.clone(),
                        LinkSuggestion {
                            source_path: source_path.clone(),
                            target_path: cand_path.clone(),
                            target_name: cand_note.name.clone(),
                            kind: LinkSuggestionKind::SemanticRelated,
                            score: cos,
                            cosine_similarity: cos,
                            shared_concepts: concepts,
                            matched_text: None,
                            line: None,
                            byte_start: None,
                            byte_end: None,
                            proposed_wikilink: proposed,
                            context_excerpt: None,
                        },
                    );
                }
            }

            let mut note_suggestions: Vec<LinkSuggestion> = per_target.into_values().collect();
            note_suggestions.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| a.kind.cmp(&b.kind))
                    .then_with(|| a.target_path.cmp(&b.target_path))
            });
            note_suggestions.truncate(config.max_suggestions_per_note);
            all_suggestions.extend(note_suggestions);
        }

        all_suggestions.sort_by(|a, b| {
            a.source_path
                .cmp(&b.source_path)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.target_path.cmp(&b.target_path))
        });

        let mention_suggestions = all_suggestions
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    LinkSuggestionKind::UnlinkedMention | LinkSuggestionKind::MentionAndSemantic
                )
            })
            .count();
        let semantic_suggestions = all_suggestions
            .iter()
            .filter(|s| matches!(s.kind, LinkSuggestionKind::SemanticRelated))
            .count();

        SuggestLinksReport {
            notes_analyzed: index.notes.len(),
            min_score: config.min_score,
            total_suggestions: all_suggestions.len(),
            mention_suggestions,
            semantic_suggestions,
            suggestions: all_suggestions,
        }
    }
}

/// Exact deterministic dot product of two sorted compact `(term_id, weight)` L2-normalized vectors.
fn dot_compact_sorted(a: &[(u32, f64)], b: &[(u32, f64)]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut dot = 0.0f64;
    while let (Some(&(ka, va)), Some(&(kb, vb))) = (a.get(i), b.get(j)) {
        match ka.cmp(&kb) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                dot += va * vb;
                i += 1;
                j += 1;
            }
        }
    }
    round6(dot.clamp(0.0, 1.0))
}

fn first_alnum_word(s: &str) -> Option<String> {
    let mut word = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            word.push(ch);
        } else if !word.is_empty() {
            break;
        }
    }
    if word.is_empty() {
        None
    } else {
        Some(word)
    }
}

fn extract_alnum_words_set(s: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            cur.push(ch);
        } else if !cur.is_empty() {
            set.insert(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        set.insert(cur);
    }
    set
}

/// Exact deterministic dot product of two L2-normalized `BTreeMap` vectors in `[0.0, 1.0]`.
fn dot_normalized(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut iter_a = a.iter().peekable();
    let mut iter_b = b.iter().peekable();
    let mut dot = 0.0f64;
    while let (Some((ka, va)), Some((kb, vb))) = (iter_a.peek(), iter_b.peek()) {
        match ka.cmp(kb) {
            std::cmp::Ordering::Less => {
                iter_a.next();
            }
            std::cmp::Ordering::Greater => {
                iter_b.next();
            }
            std::cmp::Ordering::Equal => {
                dot += (*va) * (*vb);
                iter_a.next();
                iter_b.next();
            }
        }
    }
    round6(dot.clamp(0.0, 1.0))
}

fn shared_concepts_between_vecs(
    a: &BTreeMap<String, f64>,
    b: &BTreeMap<String, f64>,
    max_concepts: usize,
) -> Vec<SharedConcept> {
    if a.is_empty() || b.is_empty() || max_concepts == 0 {
        return Vec::new();
    }
    let mut iter_a = a.iter().peekable();
    let mut iter_b = b.iter().peekable();
    let mut concepts: Vec<SharedConcept> = Vec::new();
    while let (Some((ka, va)), Some((kb, vb))) = (iter_a.peek(), iter_b.peek()) {
        match ka.cmp(kb) {
            std::cmp::Ordering::Less => {
                iter_a.next();
            }
            std::cmp::Ordering::Greater => {
                iter_b.next();
            }
            std::cmp::Ordering::Equal => {
                let prod = (*va) * (*vb);
                if prod > 0.0 {
                    concepts.push(SharedConcept {
                        term: (*ka).clone(),
                        contribution: round6(prod),
                        is_bigram: ka.contains(' '),
                    });
                }
                iter_a.next();
                iter_b.next();
            }
        }
    }
    concepts.sort_by(|x, y| {
        y.contribution
            .total_cmp(&x.contribution)
            .then_with(|| x.term.cmp(&y.term))
    });
    concepts.truncate(max_concepts);
    concepts
}

fn format_proposed_wikilink(
    target_path: &str,
    target_name: &str,
    matched_text: Option<&str>,
    stem_counts: &BTreeMap<String, usize>,
) -> String {
    let ambiguous = stem_counts
        .get(&target_name.to_lowercase())
        .copied()
        .unwrap_or(0)
        > 1;
    let link_target = if ambiguous {
        strip_md_extension(target_path)
    } else {
        target_name
    };
    match matched_text {
        Some(matched) if !ambiguous && matched == target_name => format!("[[{link_target}]]"),
        Some(matched) => format!("[[{link_target}|{matched}]]"),
        None => format!("[[{link_target}]]"),
    }
}

fn build_context_snippet(content: &str, query_tokens: &[String]) -> Option<String> {
    let (_, body) = split_frontmatter_and_body(content);
    let mut fallback: Option<String> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(truncate_chars(trimmed, 160));
        }
        let lower = trimmed.to_lowercase();
        if query_tokens.iter().any(|t| lower.contains(t.as_str())) {
            return Some(truncate_chars(trimmed, 160));
        }
    }
    fallback
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn spans_overlap(spans: &[(usize, usize)], start: usize, end: usize) -> bool {
    spans.iter().any(|&(s, e)| start < e && s < end)
}

fn byte_offset_to_line_1based(content: &str, byte_offset: usize) -> usize {
    let prefix = content.get(..byte_offset).unwrap_or("");
    prefix.bytes().filter(|&b| b == b'\n').count() + 1
}

fn line_excerpt(content: &str, byte_offset: usize) -> String {
    let prefix = content.get(..byte_offset).unwrap_or("");
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let suffix = content.get(byte_offset..).unwrap_or("");
    let line_end = suffix
        .find('\n')
        .map(|i| byte_offset + i)
        .unwrap_or(content.len());
    let line = content
        .get(line_start..line_end)
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim();
    truncate_chars(line, 160)
}

/// Convert `segment` to lowercase while maintaining a byte-index mapping from every UTF-8 byte
/// boundary in `lower` back to the exact byte offset in `segment`.
fn lowercase_with_byte_map(segment: &str) -> (String, Vec<usize>) {
    let mut lower = String::with_capacity(segment.len());
    let mut map: Vec<usize> = Vec::with_capacity(segment.len() + 1);
    for (orig_idx, ch) in segment.char_indices() {
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let encoded = lc.encode_utf8(&mut buf);
            for _ in 0..encoded.len() {
                map.push(orig_idx);
            }
            lower.push_str(encoded);
        }
    }
    map.push(segment.len());
    (lower, map)
}

fn find_word_boundary_match(
    seg_lower: &str,
    phrase_lower: &str,
    lower_to_orig: &[usize],
    orig_segment: &str,
) -> Option<(usize, usize)> {
    if phrase_lower.is_empty() || phrase_lower.len() > seg_lower.len() {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = seg_lower.get(search_from..)?.find(phrase_lower) {
        let lower_start = search_from + rel;
        let lower_end = lower_start + phrase_lower.len();

        let orig_start = *lower_to_orig.get(lower_start)?;
        let orig_end = *lower_to_orig.get(lower_end)?;

        if orig_segment.is_char_boundary(orig_start) && orig_segment.is_char_boundary(orig_end) {
            let prev_char = orig_segment
                .get(..orig_start)
                .and_then(|s| s.chars().next_back());
            let next_char = orig_segment.get(orig_end..).and_then(|s| s.chars().next());
            let left_ok = prev_char.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '#');
            let right_ok = next_char.is_none_or(|c| !c.is_alphanumeric() && c != '_');
            if left_ok && right_ok {
                return Some((orig_start, orig_end));
            }
        }
        // Advance past at least one char in `seg_lower`.
        let step = seg_lower
            .get(lower_start..)
            .and_then(|s| s.chars().next())
            .map(char::len_utf8)
            .unwrap_or(1);
        search_from = lower_start + step;
    }
    None
}

/// Compute exact byte ranges of safe prose inside a Markdown note where `[[wikilink]]`
/// insertion is guaranteed NOT to touch:
/// - YAML frontmatter (`--- ... ---`)
/// - Fenced code blocks (```` ``` ```` / `~~~`)
/// - Inline code spans (`` `...` ``)
/// - Existing wikilinks `[[...]]` & embeds `![[...]]`
/// - Existing Markdown links `[...](...)` & images `![...](...)`
/// - URLs (`http://`, `https://`, `obsidian://`, `mailto:`)
/// - Obsidian comments (`%%...%%`)
/// - Inline/block math (`$...$`, `$$...$$`)
/// - HTML tags (`<...>`)
/// - Hashtags (`#tag`)
fn compute_safe_prose_ranges(content: &str) -> Vec<(usize, usize)> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut protected = vec![false; len];

    // 1. Protect YAML frontmatter if present at byte 0.
    let body_start = find_frontmatter_end_byte(content);
    for slot in protected.iter_mut().take(body_start) {
        *slot = true;
    }

    // 2. Protect fenced code blocks and $$ display math blocks line by line.
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_display_math = false;
    let mut pos = body_start;
    while pos < len {
        let line_end = content
            .get(pos..)
            .and_then(|s| s.find('\n'))
            .map(|i| pos + i + 1)
            .unwrap_or(len);
        let line = content
            .get(pos..line_end)
            .unwrap_or("")
            .trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();

        if let Some((fch, flen)) = in_fence {
            mark_range(&mut protected, pos, line_end);
            let count = trimmed.chars().take_while(|&c| c == fch).count();
            let rest = trimmed.get(count..).unwrap_or("").trim();
            if count >= flen && rest.is_empty() {
                in_fence = None;
            }
            pos = line_end;
            continue;
        }

        if in_display_math {
            mark_range(&mut protected, pos, line_end);
            if trimmed.starts_with("$$") {
                in_display_math = false;
            }
            pos = line_end;
            continue;
        }

        if let Some((fch, flen)) = detect_fence_open(trimmed) {
            mark_range(&mut protected, pos, line_end);
            in_fence = Some((fch, flen));
            pos = line_end;
            continue;
        }

        if trimmed == "$$" {
            mark_range(&mut protected, pos, line_end);
            in_display_math = true;
            pos = line_end;
            continue;
        }

        pos = line_end;
    }

    // 3. Protect inline constructs: inline code, %%comments%%, $math$, ![[...]], [[...]],
    //    [...](...), URLs, HTML tags, and #tags.
    let mut i = body_start;
    while i < len {
        if protected.get(i).copied().unwrap_or(true) {
            i += 1;
            continue;
        }

        let b = bytes.get(i).copied().unwrap_or(0);

        // Escaped char
        if b == b'\\' && i + 1 < len {
            mark_range(&mut protected, i, i + 2);
            i += 2;
            continue;
        }

        // Inline code span (`...`)
        if b == b'`' {
            let ticks = bytes
                .get(i..)
                .map(|s| s.iter().take_while(|&&c| c == b'`').count())
                .unwrap_or(1);
            let mut j = i + ticks;
            let mut found_end = None;
            while j + ticks <= len {
                if bytes
                    .get(j..j + ticks)
                    .is_some_and(|s| s.iter().all(|&c| c == b'`'))
                {
                    // Ensure exact tick run length
                    let after_ok = bytes.get(j + ticks).copied() != Some(b'`');
                    let before_ok = j == i + ticks || bytes.get(j - 1).copied() != Some(b'`');
                    if after_ok && before_ok {
                        found_end = Some(j + ticks);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end) = found_end {
                mark_range(&mut protected, i, end);
                i = end;
                continue;
            }
        }

        // Obsidian comment %%...%%
        if b == b'%' && bytes.get(i + 1).copied() == Some(b'%') {
            if let Some(rel) = content.get(i + 2..).and_then(|s| s.find("%%")) {
                let end = i + 2 + rel + 2;
                mark_range(&mut protected, i, end);
                i = end;
                continue;
            } else {
                mark_range(&mut protected, i, len);
                break;
            }
        }

        // Inline / block math $...$ or $$...$$
        if b == b'$' {
            let is_double = bytes.get(i + 1).copied() == Some(b'$');
            if is_double {
                if let Some(rel) = content.get(i + 2..).and_then(|s| s.find("$$")) {
                    let end = i + 2 + rel + 2;
                    mark_range(&mut protected, i, end);
                    i = end;
                    continue;
                }
            } else if let Some(rel) = content
                .get(i + 1..)
                .and_then(|s| s.find(['$', '\n']))
                .filter(|&r| bytes.get(i + 1 + r).copied() == Some(b'$') && r > 0)
            {
                let end = i + 1 + rel + 1;
                mark_range(&mut protected, i, end);
                i = end;
                continue;
            }
        }

        // Embed ![[...]] or Wikilink [[...]]
        if (b == b'!'
            && bytes.get(i + 1).copied() == Some(b'[')
            && bytes.get(i + 2).copied() == Some(b'['))
            || (b == b'[' && bytes.get(i + 1).copied() == Some(b'['))
        {
            let prefix_len = if b == b'!' { 3 } else { 2 };
            if let Some(rel) = content.get(i + prefix_len..).and_then(|s| s.find("]]")) {
                let end = i + prefix_len + rel + 2;
                mark_range(&mut protected, i, end);
                i = end;
                continue;
            }
        }

        // Markdown link/image [label](url) or ![alt](url)
        if b == b'[' || (b == b'!' && bytes.get(i + 1).copied() == Some(b'[')) {
            let open = if b == b'!' { i + 1 } else { i };
            if let Some(close_rel) = content.get(open + 1..).and_then(|s| s.find(']')) {
                let close_bracket = open + 1 + close_rel;
                if bytes.get(close_bracket + 1).copied() == Some(b'(') {
                    if let Some(paren_rel) =
                        content.get(close_bracket + 2..).and_then(|s| s.find(')'))
                    {
                        let end = close_bracket + 2 + paren_rel + 1;
                        mark_range(&mut protected, i, end);
                        i = end;
                        continue;
                    }
                }
            }
        }

        // URLs (http://, https://, obsidian://, mailto:)
        if let Some(rest) = content.get(i..) {
            if rest.starts_with("https://")
                || rest.starts_with("http://")
                || rest.starts_with("obsidian://")
                || rest.starts_with("mailto:")
            {
                let end_rel = rest
                    .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | '"' | '\''))
                    .unwrap_or(rest.len());
                mark_range(&mut protected, i, i + end_rel);
                i += end_rel.max(1);
                continue;
            }
        }

        // HTML tag <tag ...> (and matching </tag> span for inline raw HTML containers)
        if b == b'<'
            && bytes
                .get(i + 1)
                .is_some_and(|&c| c.is_ascii_alphabetic() || c == b'/' || c == b'!')
        {
            if let Some(rel) = content.get(i + 1..).and_then(|s| s.find('>')) {
                let tag_end = i + 1 + rel + 1;
                let tag_inner = content.get(i + 1..i + 1 + rel).unwrap_or("");
                let tag_name: String = tag_inner
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                let mut end = tag_end;
                if matches!(
                    tag_name.as_str(),
                    "a" | "span" | "code" | "pre" | "script" | "style"
                ) && !tag_inner.trim_end().ends_with('/')
                {
                    let close_tag = format!("</{tag_name}>");
                    if let Some(close_rel) = content
                        .get(tag_end..)
                        .and_then(|s| s.to_ascii_lowercase().find(&close_tag))
                    {
                        end = tag_end + close_rel + close_tag.len();
                    }
                }
                mark_range(&mut protected, i, end);
                i = end;
                continue;
            }
        }

        // Hashtag #tag/subtag
        if b == b'#'
            && (i == body_start
                || bytes
                    .get(i.saturating_sub(1))
                    .is_none_or(|&c| !c.is_ascii_alphanumeric()))
            && bytes
                .get(i + 1)
                .is_some_and(|&c| c.is_ascii_alphabetic() || c == b'_' || c >= 0x80)
        {
            let mut j = i + 1;
            while j < len {
                let ch_b = bytes.get(j).copied().unwrap_or(0);
                if ch_b.is_ascii_alphanumeric()
                    || matches!(ch_b, b'_' | b'-' | b'/')
                    || ch_b >= 0x80
                {
                    j += 1;
                } else {
                    break;
                }
            }
            mark_range(&mut protected, i, j);
            i = j;
            continue;
        }

        i += 1;
    }

    // Collect contiguous unprotected ranges aligned to char boundaries.
    let mut ranges = Vec::new();
    let mut cur_start: Option<usize> = None;
    for idx in body_start..len {
        let is_prot = protected.get(idx).copied().unwrap_or(true);
        match (cur_start, is_prot) {
            (None, false) => {
                if content.is_char_boundary(idx) {
                    cur_start = Some(idx);
                }
            }
            (Some(s), true) => {
                if content.is_char_boundary(idx) && idx > s {
                    ranges.push((s, idx));
                }
                cur_start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = cur_start {
        if len > s {
            ranges.push((s, len));
        }
    }
    ranges
}

fn mark_range(flags: &mut [bool], start: usize, end: usize) {
    let clamped_end = end.min(flags.len());
    if start < clamped_end {
        for slot in flags.iter_mut().take(clamped_end).skip(start) {
            *slot = true;
        }
    }
}

fn find_frontmatter_end_byte(content: &str) -> usize {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let bom_len = content.len() - stripped.len();
    let first_line_end = stripped.find('\n').map(|i| i + 1).unwrap_or(stripped.len());
    let first_line = stripped
        .get(..first_line_end)
        .unwrap_or("")
        .trim_end_matches(['\r', '\n']);
    if first_line != "---" {
        return 0;
    }
    let mut offset = first_line_end;
    while offset < stripped.len() {
        let next_end = stripped
            .get(offset..)
            .and_then(|s| s.find('\n'))
            .map(|i| offset + i + 1)
            .unwrap_or(stripped.len());
        let line = stripped
            .get(offset..next_end)
            .unwrap_or("")
            .trim_end_matches(['\r', '\n']);
        if line == "---" || line == "..." {
            return bom_len + next_end;
        }
        offset = next_end;
    }
    0
}

/// Convenience wrapper for in-memory hybrid BM25 + TF-IDF cosine RRF search.
pub fn hybrid_semantic_search(
    index: &VaultIndex,
    query: &str,
    config: &SemanticSearchConfig,
) -> Vec<SemanticSearchHit> {
    let sem = SemanticIndex::build_with_config(index, config.semantic.clone());
    sem.hybrid_search(index, None, query, config)
        .unwrap_or_default()
}

/// Convenience wrapper for hybrid SQLite FTS5 BM25 + TF-IDF cosine RRF search.
pub fn hybrid_semantic_search_with_store(
    index: &VaultIndex,
    store: Option<&VaultStore>,
    query: &str,
    config: &SemanticSearchConfig,
) -> Result<Vec<SemanticSearchHit>, VaultError> {
    let sem = SemanticIndex::build_with_config(index, config.semantic.clone());
    sem.hybrid_search(index, store, query, config)
}

/// Convenience wrapper for `obsidian-rs similar <note>`.
pub fn find_similar_notes(
    index: &VaultIndex,
    target: &str,
    config: &SimilarNotesConfig,
) -> Result<SimilarNotesReport, VaultError> {
    let sem = SemanticIndex::build_with_config(index, config.semantic.clone());
    sem.similar_notes(index, target, config)
}

/// Convenience wrapper for `obsidian-rs suggest-links`.
pub fn suggest_links(index: &VaultIndex, config: &SuggestLinksConfig) -> SuggestLinksReport {
    let sem = SemanticIndex::build_with_config(index, config.semantic.clone());
    sem.suggest_links(index, config)
}

/// Plan and apply all inline unlinked-mention `[[wikilink]]` insertions safely in memory,
/// never touching frontmatter, code blocks, inline code, or existing links.
pub fn apply_link_suggestions_in_memory(
    files: &BTreeMap<String, String>,
    config: &SuggestLinksConfig,
) -> SuggestLinksApplyPlan {
    let mut norm_files: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in files {
        norm_files.insert(normalize_vault_path(k), v.clone());
    }
    let index = index_vault(&norm_files);
    let report = suggest_links(&index, config);

    let mut edits_by_file: BTreeMap<String, Vec<(usize, usize, String)>> = BTreeMap::new();
    for sug in &report.suggestions {
        if let (Some(start), Some(end)) = (sug.byte_start, sug.byte_end) {
            edits_by_file
                .entry(sug.source_path.clone())
                .or_default()
                .push((start, end, sug.proposed_wikilink.clone()));
        }
    }

    let mut updated_contents = norm_files.clone();
    let mut files_modified = Vec::new();
    let mut applied_count = 0usize;
    let mut unified_diff = String::new();

    for (path, mut edits) in edits_by_file {
        let Some(original) = norm_files.get(&path) else {
            continue;
        };
        // Sort ascending, deduplicate overlapping spans, then apply back-to-front.
        edits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        let mut non_overlapping: Vec<(usize, usize, String)> = Vec::new();
        let mut last_end = 0usize;
        for (start, end, repl) in edits {
            if start >= last_end
                && end <= original.len()
                && original.is_char_boundary(start)
                && original.is_char_boundary(end)
            {
                non_overlapping.push((start, end, repl));
                last_end = end;
            }
        }
        if non_overlapping.is_empty() {
            continue;
        }

        let mut updated = original.clone();
        for (start, end, repl) in non_overlapping.into_iter().rev() {
            updated.replace_range(start..end, &repl);
            applied_count += 1;
        }
        if updated != *original {
            unified_diff.push_str(&build_unified_diff(&path, original, &updated));
            files_modified.push(path.clone());
            updated_contents.insert(path, updated);
        }
    }

    SuggestLinksApplyPlan {
        report,
        applied_count,
        files_modified,
        updated_contents,
        unified_diff,
    }
}

/// Run `suggest-links` against a vault directory on disk, optionally applying safe inline
/// unlinked-mention insertions atomically when `apply == true`.
pub fn suggest_links_in_vault(
    vault_dir: &Path,
    config: &SuggestLinksConfig,
    apply: bool,
) -> Result<SuggestLinksApplyReport, VaultError> {
    if !vault_dir.is_dir() {
        return Err(VaultError::InvalidVaultDir(vault_dir.to_path_buf()));
    }
    let idx = crate::fs::index_directory(vault_dir)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (path, note) in &idx.notes {
        files.insert(path.clone(), note.content.clone());
    }
    let plan = apply_link_suggestions_in_memory(&files, config);
    if apply {
        for rel_path in &plan.files_modified {
            let (_, abs_path) = resolve_confined_vault_path(vault_dir, rel_path)?;
            if let Some(new_content) = plan.updated_contents.get(rel_path) {
                atomic_write_file(&abs_path, new_content.as_bytes())?;
            }
        }
    }
    // Verify disk readability check avoided unless needed; keep fs import used cleanly.
    let _ = fs::metadata(vault_dir);
    Ok(SuggestLinksApplyReport {
        dry_run: !apply,
        applied_count: plan.applied_count,
        files_modified: plan.files_modified,
        report: plan.report,
        unified_diff: plan.unified_diff,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_vault() -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert(
            "Rust Systems.md".to_string(),
            "---\naliases: [Rust Lang, Rustaceans]\ntags: [rust, systems]\n---\n# Rust Systems\nMemory safety and borrow checker zero-cost abstractions in systems programming.\n".to_string(),
        );
        files.insert(
            "Borrow Checker.md".to_string(),
            "---\ntags: [rust, compilers]\n---\n# Borrow Checker\nLifetimes enforce memory safety without garbage collection. Rust Systems uses ownership rules.\n".to_string(),
        );
        files.insert(
            "Cooking Pasta.md".to_string(),
            "---\ntags: [food]\n---\n# Cooking Pasta\nBoil salted water and simmer tomato basil sauce.\n".to_string(),
        );
        files.insert(
            "Compiler Notes.md".to_string(),
            "---\ntitle: Rust Systems\n---\n# Compiler Notes\nWe study Rust Lang and lifetimes in modern compilers.\n\n```rust\n// Rust Systems and Borrow Checker inside code block must stay untouched!\nlet x = \"Rust Lang\";\n```\n\nInline code `Borrow Checker` and existing [[Rust Systems]] link stay safe.\n%% Rust Systems comment %%\n".to_string(),
        );
        files
    }

    #[test]
    fn hybrid_search_combines_bm25_and_tfidf_bigrams() {
        let files = sample_vault();
        let idx = index_vault(&files);
        let hits = hybrid_semantic_search(
            &idx,
            "memory safety borrow checker",
            &SemanticSearchConfig::default(),
        );
        assert!(!hits.is_empty());
        assert!(hits[0].path == "Borrow Checker.md" || hits[0].path == "Rust Systems.md");
        assert!(hits[0].rrf_score > 0.0);
        assert!(hits[0].tfidf_cosine.unwrap_or(0.0) > 0.0);
        assert!(hits[0].bm25_score.unwrap_or(0.0) > 0.0);
        assert!(!hits[0].shared_concepts.is_empty());
        // Pasta should not outrank Rust notes
        assert!(hits.iter().all(|h| h.path != "Cooking Pasta.md"));
    }

    #[test]
    fn similar_notes_symmetry_and_shared_concepts() {
        let files = sample_vault();
        let idx = index_vault(&files);
        let sem = SemanticIndex::build(&idx);
        let ab = sem.cosine_similarity("Rust Systems.md", "Borrow Checker.md");
        let ba = sem.cosine_similarity("Borrow Checker.md", "Rust Systems.md");
        assert_eq!(ab, ba);
        assert!(ab > 0.0 && ab <= 1.0);
        assert_eq!(
            sem.cosine_similarity("Rust Systems.md", "Rust Systems.md"),
            1.0
        );

        let report = find_similar_notes(&idx, "Rust Systems", &SimilarNotesConfig::default())
            .expect("similar notes");
        assert_eq!(report.source_path, "Rust Systems.md");
        assert!(!report.similar.is_empty());
        assert_eq!(report.similar[0].path, "Borrow Checker.md");
        assert!(!report.similar[0].shared_concepts.is_empty());
    }

    #[test]
    fn suggest_links_protects_frontmatter_code_blocks_and_existing_links() {
        let files = sample_vault();
        let plan = apply_link_suggestions_in_memory(&files, &SuggestLinksConfig::default());

        // Borrow Checker.md mentions "Rust Systems" in body prose and isn't linked yet!
        let bc = plan.updated_contents.get("Borrow Checker.md").expect("bc");
        assert!(bc.contains("[[Rust Systems]]"));

        // Compiler Notes.md ALREADY links [[Rust Systems]], so it MUST NOT suggest Rust Systems again,
        // nor touch frontmatter, fenced code, inline code, or %%comments%%!
        let cn = plan.updated_contents.get("Compiler Notes.md").expect("cn");
        assert!(cn.starts_with("---\ntitle: Rust Systems\n---\n"));
        assert!(cn
            .contains("// Rust Systems and Borrow Checker inside code block must stay untouched!"));
        assert!(cn.contains("Inline code `Borrow Checker`"));
        assert!(cn.contains("%% Rust Systems comment %%"));
        // And Rust Systems is NOT duplicated as a suggestion for Compiler Notes.md
        assert!(!plan.report.suggestions.iter().any(|s| {
            s.source_path == "Compiler Notes.md" && s.target_path == "Rust Systems.md"
        }));
    }

    proptest! {
        #[test]
        fn cosine_similarity_is_symmetric_and_bounded(
            a in "[a-zA-Z0-9 ]{0,120}",
            b in "[a-zA-Z0-9 ]{0,120}",
            c in "[a-zA-Z0-9 ]{0,120}",
        ) {
            let mut files = BTreeMap::new();
            files.insert("A.md".to_string(), a);
            files.insert("B.md".to_string(), b);
            files.insert("C.md".to_string(), c);
            let idx = index_vault(&files);
            let sem = SemanticIndex::build(&idx);
            let ab = sem.cosine_similarity("A.md", "B.md");
            let ba = sem.cosine_similarity("B.md", "A.md");
            prop_assert_eq!(ab, ba);
            prop_assert!((0.0..=1.0).contains(&ab));
            let aa = sem.cosine_similarity("A.md", "A.md");
            prop_assert!((0.0..=1.0).contains(&aa));
        }

        #[test]
        fn suggest_links_never_corrupts_frontmatter_or_fenced_code(
            code_body in "[a-zA-Z0-9 _\\-]{0,80}",
            prose in "[a-zA-Z0-9 ,\\.]{0,80}",
        ) {
            let mut files = BTreeMap::new();
            files.insert("AlphaTarget.md".to_string(), "# AlphaTarget\nCore concept alpha target.\n".to_string());
            let fm = "---\ntitle: AlphaTarget\ntags: [AlphaTarget]\n---\n";
            let fence = format!("```rust\n// AlphaTarget {code_body}\n```\n");
            let note = format!("{fm}{prose}\n\n{fence}\n`AlphaTarget` and %% AlphaTarget %%\n");
            files.insert("Source.md".to_string(), note);

            let plan = apply_link_suggestions_in_memory(&files, &SuggestLinksConfig::default());
            let updated = plan.updated_contents.get("Source.md").expect("source");
            prop_assert!(updated.starts_with(fm));
            prop_assert!(updated.contains(&fence));
            prop_assert!(updated.contains("`AlphaTarget`"));
            prop_assert!(updated.contains("%% AlphaTarget %%"));
        }
    }
}
