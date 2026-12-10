use crate::error::VaultError;
use crate::parser::Note;
use crate::store::sha256_hex;
use crate::templates::{add_days_iso_date, parse_iso_date};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Direction of a parsed flashcard (`Forward` for basic/forward cards, `Reverse` for the reverse side of `:::` / `??`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlashcardDirection {
    Forward,
    Reverse,
}

impl FlashcardDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            FlashcardDirection::Forward => "forward",
            FlashcardDirection::Reverse => "reverse",
        }
    }

    pub fn parse_str(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("reverse") {
            FlashcardDirection::Reverse
        } else {
            FlashcardDirection::Forward
        }
    }
}

/// Syntax variant from which a flashcard was extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlashcardKind {
    /// Inline single-line `Question :: Answer`
    InlineBasic,
    /// Inline single-line bidirectional `Question ::: Answer`
    InlineBidirectional,
    /// Multiline `Question\n?\nAnswer` inside a `#flashcards` note or block
    MultilineBasic,
    /// Multiline bidirectional `Question\n??\nAnswer` inside a `#flashcards` note or block
    MultilineBidirectional,
}

impl FlashcardKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            FlashcardKind::InlineBasic => "inline-basic",
            FlashcardKind::InlineBidirectional => "inline-bidirectional",
            FlashcardKind::MultilineBasic => "multiline-basic",
            FlashcardKind::MultilineBidirectional => "multiline-bidirectional",
        }
    }

    pub fn parse_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "inline-bidirectional" => FlashcardKind::InlineBidirectional,
            "multiline-basic" => FlashcardKind::MultilineBasic,
            "multiline-bidirectional" => FlashcardKind::MultilineBidirectional,
            _ => FlashcardKind::InlineBasic,
        }
    }
}

/// A flashcard extracted from a Markdown note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flashcard {
    /// Deterministic stable card ID derived from `(note_path, direction, front, back)`.
    pub card_id: String,
    pub note_path: String,
    pub line: usize,
    pub deck: String,
    pub front: String,
    pub back: String,
    pub direction: FlashcardDirection,
    pub kind: FlashcardKind,
}

/// Persistent SM-2 spaced-repetition scheduling state for a single flashcard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sm2State {
    pub repetitions: u32,
    pub interval_days: u32,
    pub ease_factor: f64,
    /// Next review due date (`YYYY-MM-DD`).
    pub due_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reviewed: Option<String>,
    pub lapses: u32,
}

impl Sm2State {
    /// Create initial SM-2 state for a brand-new card due on `initial_due_date` (`YYYY-MM-DD`).
    pub fn new(initial_due_date: &str) -> Result<Self, VaultError> {
        let (y, m, d) = parse_iso_date(initial_due_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid due date: {e}")))?;
        Ok(Self {
            repetitions: 0,
            interval_days: 0,
            ease_factor: 2.5,
            due_date: format!("{y:04}-{m:02}-{d:02}"),
            last_reviewed: None,
            lapses: 0,
        })
    }

    /// Apply a deterministic SuperMemo SM-2 review step with quality rating `0..=5` on `review_date` (`YYYY-MM-DD`).
    /// - `quality < 3`: resets `repetitions = 0`, `interval_days = 1`, increments `lapses`, updates `ease_factor` with `1.3` floor.
    /// - `quality >= 3`:
    ///   - rep 0 -> `interval_days = 1`
    ///   - rep 1 -> `interval_days = 6`
    ///   - rep >= 2 -> `interval_days = round(prev_interval * ease_factor).max(1)`
    ///   - updates `ease_factor = max(1.3, ef + (0.1 - (5 - q) * (0.08 + (5 - q) * 0.02)))`
    /// - computes exact `due_date = review_date + interval_days`.
    pub fn apply_review(&self, quality: u8, review_date: &str) -> Result<Self, VaultError> {
        if quality > 5 {
            return Err(VaultError::Flashcard(format!(
                "SM-2 quality rating must be in 0..=5, got {quality}"
            )));
        }
        let (y, m, d) = parse_iso_date(review_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid review_date: {e}")))?;
        let canonical_review = format!("{y:04}-{m:02}-{d:02}");

        let q = f64::from(quality);
        let diff = 5.0 - q;
        let base_ef = if self.ease_factor.is_finite() {
            self.ease_factor.max(1.3)
        } else {
            2.5
        };
        let new_ef = round4((base_ef + (0.1 - diff * (0.08 + diff * 0.02))).max(1.3));

        let (new_reps, new_interval, new_lapses) = if quality < 3 {
            (0u32, 1u32, self.lapses.saturating_add(1))
        } else {
            let interval = match self.repetitions {
                0 => 1u32,
                1 => 6u32,
                _ => {
                    let scaled = (f64::from(self.interval_days.max(1)) * base_ef).round();
                    scaled.clamp(1.0, 36_500.0) as u32
                }
            };
            (self.repetitions.saturating_add(1), interval, self.lapses)
        };

        let next_due = add_days_iso_date(&canonical_review, i64::from(new_interval))
            .map_err(|e| VaultError::Flashcard(format!("failed to compute due_date: {e}")))?;

        Ok(Self {
            repetitions: new_reps,
            interval_days: new_interval,
            ease_factor: new_ef,
            due_date: next_due,
            last_reviewed: Some(canonical_review),
            lapses: new_lapses,
        })
    }
}

/// Complete persisted flashcard record combining card content and SM-2 schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlashcardRecord {
    pub card_id: String,
    pub note_path: String,
    pub deck: String,
    pub front: String,
    pub back: String,
    pub direction: FlashcardDirection,
    pub state: Sm2State,
}

/// Summary counts returned after syncing vault notes into SQLite WAL flashcard storage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashcardSyncStats {
    pub total_cards: usize,
    pub added: usize,
    pub updated: usize,
    pub pruned: usize,
    pub decks: Vec<String>,
}

/// Aggregate spaced-repetition deck metrics as of a given ISO date.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlashcardDeckStats {
    pub as_of_date: String,
    pub total_cards: usize,
    pub due_cards: usize,
    pub new_cards: usize,
    pub mature_cards: usize,
    pub average_ease_factor: f64,
    pub per_deck_due: BTreeMap<String, usize>,
}

/// Compute deterministic stable flashcard ID from `(note_path, direction, front, back)`.
pub fn compute_flashcard_id(
    note_path: &str,
    direction: FlashcardDirection,
    front: &str,
    back: &str,
) -> String {
    let payload = format!(
        "{note_path}\0{}\0{}\0{}",
        direction.as_str(),
        front.trim(),
        back.trim()
    );
    let full = sha256_hex(payload.as_bytes());
    full.get(0..16).unwrap_or(&full).to_string()
}

/// Extract all inline (`Q :: A`, `Q ::: A`) and multiline (`?` / `??` under `#flashcards`)
/// flashcards from a parsed note while strictly ignoring YAML frontmatter and fenced code blocks.
pub fn parse_flashcards_from_note(note: &Note) -> Vec<Flashcard> {
    let tags: Vec<String> = note.tags.iter().cloned().collect();
    parse_flashcards_from_markdown(&note.path, &note.content, &tags)
}

/// Extract all flashcards from every note in a `VaultIndex` in deterministic path/line order.
pub fn extract_vault_flashcards(index: &VaultIndex) -> Vec<Flashcard> {
    let mut all = Vec::new();
    for note in index.notes.values() {
        all.extend(parse_flashcards_from_note(note));
    }
    all
}

/// Extract inline & multiline flashcards from raw Markdown content.
pub fn parse_flashcards_from_markdown(
    note_path: &str,
    content: &str,
    note_tags: &[String],
) -> Vec<Flashcard> {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = stripped.lines().collect();
    let n = lines.len();

    // Determine note-level default deck from frontmatter/note tags (`#flashcards` or `#flashcards/<deck>`)
    let mut note_level_deck: Option<String> = None;
    for tag in note_tags {
        if let Some(deck) = extract_deck_from_tag(tag) {
            note_level_deck = Some(deck);
            break;
        }
    }

    // Skip YAML frontmatter if present at line 0
    let mut i = 0usize;
    if lines.first().is_some_and(|l| l.trim() == "---") {
        let mut j = 1usize;
        while j < n {
            if lines.get(j).is_some_and(|l| {
                let t = l.trim();
                t == "---" || t == "..."
            }) {
                i = j + 1;
                break;
            }
            j += 1;
        }
    }

    let mut cards: Vec<Flashcard> = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut active_deck: Option<String> = note_level_deck.clone();
    let mut in_flashcard_block = note_level_deck.is_some();

    while i < n {
        let line = lines.get(i).copied().unwrap_or("");
        let trimmed = line.trim();

        // Track fenced code blocks (` ``` ` / `~~~`)
        if let Some((fc, flen)) = detect_fence_marker(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = fc;
                fence_len = flen;
                i += 1;
                continue;
            } else if fc == fence_char && flen >= fence_len && trimmed.chars().all(|c| c == fc) {
                in_fence = false;
                i += 1;
                continue;
            }
        }
        if in_fence {
            i += 1;
            continue;
        }

        // Check for `#flashcards` or `#flashcards/<deck>` block marker on a standalone or heading line
        if let Some(deck) = find_flashcards_tag_in_line(trimmed) {
            active_deck = Some(deck);
            in_flashcard_block = true;
            // If line is ONLY the tag or a heading introducing a flashcard section, advance
            if is_pure_tag_or_heading(trimmed) {
                i += 1;
                continue;
            }
        }

        // Check if this line starts a multiline flashcard (`Question\n?\nAnswer` or `Question\n??\nAnswer`)
        if in_flashcard_block && !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some(next_line) = lines.get(i + 1) {
                let next_trim = next_line.trim();
                if next_trim == "?" || next_trim == "??" {
                    let is_bi = next_trim == "??";
                    let question = strip_flashcard_tags(trimmed);
                    let start_line = i + 1;
                    let mut answer_lines: Vec<&str> = Vec::new();
                    let mut k = i + 2;
                    while k < n {
                        let al = lines.get(k).copied().unwrap_or("");
                        let at = al.trim();
                        if at.is_empty() || detect_fence_marker(at).is_some() {
                            break;
                        }
                        if at.starts_with('#') && at.contains(' ') {
                            break;
                        }
                        answer_lines.push(at);
                        k += 1;
                    }
                    let answer = strip_flashcard_tags(&answer_lines.join("\n"));
                    if !question.is_empty() && !answer.is_empty() {
                        let deck = active_deck.clone().unwrap_or_else(|| "default".to_string());
                        push_card_pair(
                            &mut cards, note_path, start_line, &deck, &question, &answer, is_bi,
                            true,
                        );
                    }
                    i = k;
                    continue;
                }
            }
        }

        // Check for inline single-line flashcards (`Question ::: Answer` or `Question :: Answer`)
        if let Some((front, back, is_bi, inline_deck)) = parse_inline_flashcard_line(trimmed) {
            let deck = inline_deck
                .or_else(|| active_deck.clone())
                .unwrap_or_else(|| "default".to_string());
            push_card_pair(
                &mut cards,
                note_path,
                i + 1,
                &deck,
                &front,
                &back,
                is_bi,
                false,
            );
        }

        i += 1;
    }

    cards
}

#[allow(clippy::too_many_arguments)]
fn push_card_pair(
    out: &mut Vec<Flashcard>,
    note_path: &str,
    line: usize,
    deck: &str,
    front: &str,
    back: &str,
    bidirectional: bool,
    multiline: bool,
) {
    let kind = match (multiline, bidirectional) {
        (false, false) => FlashcardKind::InlineBasic,
        (false, true) => FlashcardKind::InlineBidirectional,
        (true, false) => FlashcardKind::MultilineBasic,
        (true, true) => FlashcardKind::MultilineBidirectional,
    };
    out.push(Flashcard {
        card_id: compute_flashcard_id(note_path, FlashcardDirection::Forward, front, back),
        note_path: note_path.to_string(),
        line,
        deck: deck.to_string(),
        front: front.to_string(),
        back: back.to_string(),
        direction: FlashcardDirection::Forward,
        kind,
    });
    if bidirectional {
        out.push(Flashcard {
            card_id: compute_flashcard_id(note_path, FlashcardDirection::Reverse, back, front),
            note_path: note_path.to_string(),
            line,
            deck: deck.to_string(),
            front: back.to_string(),
            back: front.to_string(),
            direction: FlashcardDirection::Reverse,
            kind,
        });
    }
}

fn parse_inline_flashcard_line(trimmed: &str) -> Option<(String, String, bool, Option<String>)> {
    if trimmed.is_empty() || trimmed.starts_with("<!--") {
        return None;
    }
    // Strip optional leading list bullet (`- `, `* `)
    let cleaned = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .unwrap_or(trimmed)
        .trim();

    // Never confuse Dataview bracketed inline fields `[key:: val]` or `(key:: val)` with flashcards
    if (cleaned.starts_with('[') && cleaned.ends_with(']'))
        || (cleaned.starts_with('(') && cleaned.ends_with(')'))
    {
        return None;
    }

    // Find separator outside inline code spans (`...`)
    if let Some((lhs, rhs)) = split_outside_code(cleaned, " ::: ") {
        let deck = find_flashcards_tag_in_line(rhs).or_else(|| find_flashcards_tag_in_line(lhs));
        let front = strip_flashcard_tags(lhs);
        let back = strip_flashcard_tags(rhs);
        if !front.is_empty() && !back.is_empty() {
            return Some((front, back, true, deck));
        }
    }

    // Require whitespace on both sides (` :: `) so Dataview `key:: value` is NOT misclassified!
    if let Some((lhs, rhs)) = split_outside_code(cleaned, " :: ") {
        let deck = find_flashcards_tag_in_line(rhs).or_else(|| find_flashcards_tag_in_line(lhs));
        let front = strip_flashcard_tags(lhs);
        let back = strip_flashcard_tags(rhs);
        if !front.is_empty() && !back.is_empty() {
            return Some((front, back, false, deck));
        }
    }

    None
}

fn split_outside_code<'a>(line: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let bytes = line.as_bytes();
    let sep_bytes = sep.as_bytes();
    if bytes.len() < sep_bytes.len() {
        return None;
    }
    let mut in_code = false;
    let mut i = 0usize;
    while i + sep_bytes.len() <= bytes.len() {
        if bytes.get(i) == Some(&b'`') {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if !in_code && bytes.get(i..i + sep_bytes.len()) == Some(sep_bytes) {
            let lhs = line.get(0..i)?;
            let rhs = line.get(i + sep_bytes.len()..)?;
            return Some((lhs, rhs));
        }
        i += 1;
    }
    None
}

fn detect_fence_marker(trimmed: &str) -> Option<(char, usize)> {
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

fn extract_deck_from_tag(tag: &str) -> Option<String> {
    let clean = tag.trim().trim_start_matches('#');
    let lower = clean.to_lowercase();
    if lower == "flashcards" {
        Some("default".to_string())
    } else if let Some(rest) = lower.strip_prefix("flashcards/") {
        let deck = rest.trim_matches('/');
        if deck.is_empty() {
            Some("default".to_string())
        } else {
            Some(deck.to_string())
        }
    } else {
        None
    }
}

fn find_flashcards_tag_in_line(line: &str) -> Option<String> {
    for tok in line.split_whitespace() {
        if tok.starts_with('#') {
            let clean = tok.trim_end_matches([',', '.', ';', ':']);
            if let Some(deck) = extract_deck_from_tag(clean) {
                return Some(deck);
            }
        }
    }
    None
}

fn is_pure_tag_or_heading(trimmed: &str) -> bool {
    if trimmed.starts_with("# ")
        || trimmed.starts_with("## ")
        || trimmed.starts_with("### ")
        || trimmed.starts_with("#### ")
    {
        return true;
    }
    trimmed
        .split_whitespace()
        .all(|tok| tok.starts_with('#') && tok.len() > 1)
}

fn strip_flashcard_tags(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for tok in text.split_whitespace() {
        let clean = tok.trim_end_matches([',', '.', ';', ':']);
        if tok.starts_with('#') && extract_deck_from_tag(clean).is_some() {
            continue;
        }
        kept.push(tok);
    }
    kept.join(" ")
}

#[inline]
fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_inline_bidirectional_and_multiline_flashcards_ignoring_code_and_dataview() {
        let md = concat!(
            "---\n",
            "tags: [flashcards/rust]\n",
            "---\n",
            "status:: done\n",
            "[priority:: high]\n",
            "What is Rust's ownership rule? :: Each value has a single owner.\n",
            "Lifetimes ::: Borrow checker annotations\n",
            "```rust\n",
            "// Ignored :: inside code block\n",
            "```\n",
            "#flashcards/algorithms\n",
            "What is the complexity of Tarjan's SCC?\n",
            "?\n",
            "O(V + E)\n\n",
            "BFS\n",
            "??\n",
            "Breadth-First Search\n",
        );

        let cards =
            parse_flashcards_from_markdown("Study/Rust.md", md, &["flashcards/rust".into()]);
        // 1 inline basic + 2 inline bidirectional + 1 multiline basic + 2 multiline bidirectional = 6 cards
        assert_eq!(cards.len(), 6);
        assert_eq!(cards.first().map(|c| c.deck.as_str()), Some("rust"));
        assert_eq!(
            cards.first().map(|c| c.front.as_str()),
            Some("What is Rust's ownership rule?")
        );
        assert_eq!(
            cards.get(1).map(|c| c.direction),
            Some(FlashcardDirection::Forward)
        );
        assert_eq!(
            cards.get(2).map(|c| c.direction),
            Some(FlashcardDirection::Reverse)
        );
        assert_eq!(
            cards.get(2).map(|c| c.front.as_str()),
            Some("Borrow checker annotations")
        );
        assert_eq!(cards.get(3).map(|c| c.deck.as_str()), Some("algorithms"));
        assert_eq!(cards.get(3).map(|c| c.back.as_str()), Some("O(V + E)"));
        assert_eq!(
            cards.get(5).map(|c| c.front.as_str()),
            Some("Breadth-First Search")
        );
    }

    #[test]
    fn sm2_scheduling_progresses_intervals_and_resets_on_lapse() {
        let s0 = Sm2State::new("2026-12-10").ok();
        let s0 = s0.unwrap_or(Sm2State {
            repetitions: 0,
            interval_days: 0,
            ease_factor: 2.5,
            due_date: String::new(),
            last_reviewed: None,
            lapses: 0,
        });
        let s1 = s0.apply_review(5, "2026-12-10").ok();
        let s1 = s1.unwrap_or_else(|| s0.clone());
        assert_eq!(s1.repetitions, 1);
        assert_eq!(s1.interval_days, 1);
        assert_eq!(s1.due_date, "2026-12-11");
        assert!((s1.ease_factor - 2.6).abs() < 1e-4);

        let s2 = s1.apply_review(4, "2026-12-11").ok();
        let s2 = s2.unwrap_or_else(|| s1.clone());
        assert_eq!(s2.repetitions, 2);
        assert_eq!(s2.interval_days, 6);
        assert_eq!(s2.due_date, "2026-12-17");

        let s3 = s2.apply_review(4, "2026-12-17").ok();
        let s3 = s3.unwrap_or_else(|| s2.clone());
        assert_eq!(s3.repetitions, 3);
        assert_eq!(s3.interval_days, 16); // round(6 * 2.6) = 16
        assert_eq!(s3.due_date, "2027-01-02");

        // Lapse (quality = 1) resets repetitions to 0 and interval to 1
        let s4 = s3.apply_review(1, "2027-01-02").ok();
        let s4 = s4.unwrap_or_else(|| s3.clone());
        assert_eq!(s4.repetitions, 0);
        assert_eq!(s4.interval_days, 1);
        assert_eq!(s4.lapses, 1);
        assert_eq!(s4.due_date, "2027-01-03");
        assert!(s4.ease_factor >= 1.3);
    }

    proptest! {
        #[test]
        fn proptest_sm2_invariants_hold_over_arbitrary_review_sequences(
            ratings in proptest::collection::vec(0u8..=5u8, 1..40),
        ) {
            let mut state = Sm2State::new("2026-01-01").unwrap_or(Sm2State {
                repetitions: 0,
                interval_days: 0,
                ease_factor: 2.5,
                due_date: "2026-01-01".into(),
                last_reviewed: None,
                lapses: 0,
            });
            for q in ratings {
                let review_date = state.due_date.clone();
                let next = state.apply_review(q, &review_date);
                prop_assert!(next.is_ok());
                if let Ok(ns) = next {
                    prop_assert!(ns.ease_factor.is_finite() && ns.ease_factor >= 1.3);
                    prop_assert!(ns.interval_days >= 1);
                    prop_assert!(ns.due_date > review_date);
                    if q < 3 {
                        prop_assert_eq!(ns.repetitions, 0);
                        prop_assert_eq!(ns.interval_days, 1);
                    } else {
                        prop_assert_eq!(ns.repetitions, state.repetitions + 1);
                    }
                    state = ns;
                }
            }
        }
    }
}
