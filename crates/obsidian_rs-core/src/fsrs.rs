use crate::error::VaultError;
use crate::flashcards::{compute_flashcard_id, Flashcard, FlashcardDirection, FlashcardKind};
use crate::parser::Note;
use crate::templates::{add_days_iso_date, days_between_iso_dates, parse_iso_date};
use crate::VaultIndex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Exact FSRS-4.5 forgetting-curve power exponent `C = -0.5`.
pub const FSRS_4_5_DECAY: f64 = -0.5;

/// Exact FSRS-4.5 forgetting-curve scale factor `F = 19 / 81`, chosen so that
/// `R(t = S, S) = (1 + F * S / S)^C = (100 / 81)^(-0.5) = 0.90`.
pub const FSRS_4_5_FACTOR: f64 = 19.0 / 81.0;

/// Official FSRS-4.5 default 17-parameter weight vector (`w[0..17]`).
pub const FSRS_4_5_DEFAULT_WEIGHTS: [f64; 17] = [
    0.4872, 1.4003, 3.7145, 13.8206, // w[0..4]: initial stability S_0(G)
    5.1618, 1.2298, 0.8975, 0.031, // w[4..8]: initial difficulty & mean reversion
    1.6474, 0.1367, 1.0461, // w[8..11]: recall stability growth
    2.1072, 0.0793, 0.3246, 1.587, // w[11..15]: lapse / forget stability
    0.2272, 2.8755, // w[15]: hard penalty, w[16]: easy bonus
];

/// Default FSRS-4.5 desired retention target (`90%`).
pub const FSRS_DEFAULT_RETENTION: f64 = 0.90;

/// Default maximum scheduled review interval in days (100 years).
pub const FSRS_DEFAULT_MAX_INTERVAL: u32 = 36_500;

/// Lower stability floor in days (prevents division by zero and degenerate curves).
pub const FSRS_MIN_STABILITY: f64 = 0.01;

/// Upper stability cap in days.
pub const FSRS_MAX_STABILITY: f64 = 36_500.0;

/// Minimum FSRS difficulty bound.
pub const FSRS_MIN_DIFFICULTY: f64 = 1.0;

/// Maximum FSRS difficulty bound.
pub const FSRS_MAX_DIFFICULTY: f64 = 10.0;

/// Standard 4-point FSRS recall rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsrsRating {
    /// Complete lapse / forgotten (`1`).
    Again = 1,
    /// Recalled with significant difficulty (`2`).
    Hard = 2,
    /// Normal successful recall (`3`).
    Good = 3,
    /// Effortless recall (`4`).
    Easy = 4,
}

impl FsrsRating {
    /// All four FSRS ratings in canonical ascending order.
    pub const ALL: [FsrsRating; 4] = [
        FsrsRating::Again,
        FsrsRating::Hard,
        FsrsRating::Good,
        FsrsRating::Easy,
    ];

    /// Numeric FSRS grade (`1..=4`).
    pub fn as_u8(self) -> u8 {
        match self {
            FsrsRating::Again => 1,
            FsrsRating::Hard => 2,
            FsrsRating::Good => 3,
            FsrsRating::Easy => 4,
        }
    }

    /// Canonical lowercase label (`"again"`, `"hard"`, `"good"`, `"easy"`).
    pub fn as_str(self) -> &'static str {
        match self {
            FsrsRating::Again => "again",
            FsrsRating::Hard => "hard",
            FsrsRating::Good => "good",
            FsrsRating::Easy => "easy",
        }
    }

    /// Parse numeric grade `1..=4`.
    pub fn from_u8(v: u8) -> Result<Self, VaultError> {
        match v {
            1 => Ok(FsrsRating::Again),
            2 => Ok(FsrsRating::Hard),
            3 => Ok(FsrsRating::Good),
            4 => Ok(FsrsRating::Easy),
            _ => Err(VaultError::Flashcard(format!(
                "invalid FSRS rating {v}: expected 1 (again), 2 (hard), 3 (good), or 4 (easy)"
            ))),
        }
    }

    /// Parse string label (`again|hard|good|easy` or `1|2|3|4`, case-insensitive).
    pub fn parse_str(raw: &str) -> Result<Self, VaultError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "again" | "1" => Ok(FsrsRating::Again),
            "hard" | "2" => Ok(FsrsRating::Hard),
            "good" | "3" => Ok(FsrsRating::Good),
            "easy" | "4" => Ok(FsrsRating::Easy),
            other => Err(VaultError::Flashcard(format!(
                "invalid FSRS rating '{other}': expected again, hard, good, easy (or 1..4)"
            ))),
        }
    }
}

/// Lifecycle phase of an FSRS-4.5 flashcard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsrsPhase {
    New,
    Learning,
    Review,
    Relearning,
}

impl FsrsPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            FsrsPhase::New => "new",
            FsrsPhase::Learning => "learning",
            FsrsPhase::Review => "review",
            FsrsPhase::Relearning => "relearning",
        }
    }

    pub fn parse_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "learning" => FsrsPhase::Learning,
            "review" => FsrsPhase::Review,
            "relearning" => FsrsPhase::Relearning,
            _ => FsrsPhase::New,
        }
    }
}

/// Tunable FSRS-4.5 model parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsParameters {
    pub weights: [f64; 17],
    pub desired_retention: f64,
    pub max_interval_days: u32,
}

impl Default for FsrsParameters {
    fn default() -> Self {
        Self {
            weights: FSRS_4_5_DEFAULT_WEIGHTS,
            desired_retention: FSRS_DEFAULT_RETENTION,
            max_interval_days: FSRS_DEFAULT_MAX_INTERVAL,
        }
    }
}

impl FsrsParameters {
    /// Construct default FSRS-4.5 parameters with a custom desired retention target in `(0.01, 0.99]`.
    pub fn with_retention(desired_retention: f64) -> Result<Self, VaultError> {
        let params = Self {
            desired_retention,
            ..Self::default()
        };
        params.validate()?;
        Ok(params)
    }

    /// Validate that all weights and desired retention are finite and within safe mathematical bounds.
    pub fn validate(&self) -> Result<(), VaultError> {
        if !self.desired_retention.is_finite()
            || self.desired_retention <= 0.0
            || self.desired_retention >= 1.0
        {
            return Err(VaultError::Flashcard(format!(
                "FSRS desired_retention must be strictly in (0, 1), got {}",
                self.desired_retention
            )));
        }
        if self.max_interval_days == 0 {
            return Err(VaultError::Flashcard(
                "FSRS max_interval_days must be >= 1".to_string(),
            ));
        }
        for (idx, w) in self.weights.iter().enumerate() {
            if !w.is_finite() {
                return Err(VaultError::Flashcard(format!(
                    "FSRS weight w[{idx}] is not finite"
                )));
            }
        }
        Ok(())
    }
}

/// Persistent FSRS-4.5 scheduling state for a single flashcard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsState {
    pub phase: FsrsPhase,
    /// Memory stability `S` in days (time for retrievability to decay from 100% to 90%).
    pub stability: f64,
    /// Card difficulty `D` in `[1.0, 10.0]` (`0.0` before the first review).
    pub difficulty: f64,
    /// Elapsed days between the two most recent reviews.
    pub elapsed_days: u32,
    /// Current scheduled interval in days.
    pub scheduled_days: u32,
    /// Total number of reviews completed.
    pub reps: u32,
    /// Total number of lapses (`Again` on a previously reviewed card).
    pub lapses: u32,
    /// Next review due date (`YYYY-MM-DD`).
    pub due_date: String,
    /// Date of the most recent review (`YYYY-MM-DD`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reviewed: Option<String>,
}

/// Preview of all four FSRS-4.5 rating outcomes (`Again`, `Hard`, `Good`, `Easy`) for a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsRatingOptions {
    pub review_date: String,
    pub retrievability: f64,
    pub again: FsrsState,
    pub hard: FsrsState,
    pub good: FsrsState,
    pub easy: FsrsState,
}

/// Complete persisted FSRS-4.5 flashcard record combining source metadata and scheduling state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsCardRecord {
    pub card_id: String,
    pub note_path: String,
    pub line: usize,
    pub deck: String,
    pub front: String,
    pub back: String,
    pub direction: FlashcardDirection,
    pub kind: FlashcardKind,
    pub state: FsrsState,
    /// Retrievability `R(t, S)` computed on demand as of a query date (`1.0` for new/unreviewed cards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrievability: Option<f64>,
}

/// Immutable audit log entry for an individual FSRS-4.5 review event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsReviewLogEntry {
    pub card_id: String,
    pub rating: FsrsRating,
    pub review_date: String,
    pub elapsed_days: u32,
    pub prev_stability: f64,
    pub new_stability: f64,
    pub prev_difficulty: f64,
    pub new_difficulty: f64,
    pub retrievability: f64,
    pub scheduled_days: u32,
}

/// One day in the deterministic FSRS-4.5 review-load forecast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsrsForecastDay {
    /// Offset from `as_of_date` (`0` = today, `1` = tomorrow, ..., `29` = day +29).
    pub day_offset: u32,
    /// ISO calendar date (`YYYY-MM-DD`).
    pub date: String,
    /// Total cards due on this day (day `0` includes overdue backlog + new cards due today).
    pub due_count: usize,
    /// Unreviewed new cards due on this day.
    pub new_count: usize,
    /// Previously reviewed cards scheduled for this day.
    pub review_count: usize,
    /// Overdue cards carried into day `0` (`due_date < as_of_date`).
    pub overdue_count: usize,
    /// Running cumulative due count from day `0` through `day_offset`.
    pub cumulative_due: usize,
    /// Mean predicted retrievability across reviewed cards as of this forecast date.
    pub projected_avg_retrievability: f64,
}

/// Aggregate FSRS-4.5 deck metrics & 30-day review-load forecast as of an ISO date.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FsrsDeckStats {
    pub as_of_date: String,
    pub desired_retention: f64,
    pub total_cards: usize,
    pub due_cards: usize,
    pub overdue_cards: usize,
    pub new_cards: usize,
    pub learning_cards: usize,
    pub review_cards: usize,
    pub relearning_cards: usize,
    pub mature_cards: usize,
    pub total_reps: u64,
    pub total_lapses: u64,
    pub average_stability: f64,
    pub average_difficulty: f64,
    pub average_retrievability: f64,
    pub per_deck_total: BTreeMap<String, usize>,
    pub per_deck_due: BTreeMap<String, usize>,
    pub forecast_30d: Vec<FsrsForecastDay>,
}

/// Compute exact FSRS-4.5 retrievability `R(t, S) = (1 + F * t / S)^C`.
///
/// Guarantees:
/// - For any finite `t >= 0` and finite `S > 0`, `R` is strictly in `(0.0, 1.0]`.
/// - `R(0, S) == 1.0`.
/// - `R(S, S) == 0.90` (exact to floating-point precision).
/// - Monotonically non-increasing with `t`, monotonically non-decreasing with `S`.
pub fn fsrs_retrievability(elapsed_days: f64, stability: f64) -> f64 {
    if !stability.is_finite() || stability <= 0.0 {
        return 0.0;
    }
    let t = if elapsed_days.is_finite() {
        elapsed_days.max(0.0)
    } else {
        0.0
    };
    let base = 1.0 + FSRS_4_5_FACTOR * (t / stability);
    if !base.is_finite() || base <= 0.0 {
        return f64::MIN_POSITIVE;
    }
    let r = base.powf(FSRS_4_5_DECAY);
    if !r.is_finite() || r <= 0.0 {
        f64::MIN_POSITIVE
    } else {
        r.clamp(f64::MIN_POSITIVE, 1.0)
    }
}

/// Compute the optimal FSRS-4.5 next interval in days for stability `S` and `desired_retention`:
///
/// `I(S, r_d) = round((S / F) * (r_d^(1 / C) - 1))`, clamped to `[1, max_interval]`.
///
/// At `desired_retention = 0.90`, `r_d^(1 / C) - 1 = 0.90^(-2) - 1 = 19/81 = F`, so `I = round(S)`.
pub fn fsrs_next_interval(stability: f64, desired_retention: f64, max_interval: u32) -> u32 {
    let s = if stability.is_finite() {
        stability.max(FSRS_MIN_STABILITY)
    } else {
        FSRS_MIN_STABILITY
    };
    let r = if desired_retention.is_finite() {
        desired_retention.clamp(0.01, 0.99)
    } else {
        FSRS_DEFAULT_RETENTION
    };
    let raw = (s / FSRS_4_5_FACTOR) * (r.powf(1.0 / FSRS_4_5_DECAY) - 1.0);
    let max_ivl = f64::from(max_interval.max(1));
    if !raw.is_finite() {
        return max_interval.max(1);
    }
    raw.round().clamp(1.0, max_ivl) as u32
}

/// Initial stability `S_0(G) = w[G - 1]` for a brand-new card.
pub fn fsrs_initial_stability(rating: FsrsRating, w: &[f64; 17]) -> f64 {
    let idx = usize::from(rating.as_u8().saturating_sub(1));
    w.get(idx)
        .copied()
        .unwrap_or(FSRS_MIN_STABILITY)
        .clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY)
}

/// Initial difficulty `D_0(G) = clamp(w[4] - (G - 3) * w[5], 1.0, 10.0)` for FSRS-4.5.
pub fn fsrs_initial_difficulty(rating: FsrsRating, w: &[f64; 17]) -> f64 {
    let g = f64::from(rating.as_u8());
    let d0 = w[4] - (g - 3.0) * w[5];
    clamp_difficulty(d0)
}

/// FSRS-4.5 difficulty update with mean reversion toward `D_0(Good) = w[4]`:
/// `D' = clamp(w[7] * w[4] + (1 - w[7]) * (D - w[6] * (G - 3)), 1.0, 10.0)`.
pub fn fsrs_next_difficulty(current_d: f64, rating: FsrsRating, w: &[f64; 17]) -> f64 {
    let d = clamp_difficulty(current_d);
    let g = f64::from(rating.as_u8());
    let next_raw = d - w[6] * (g - 3.0);
    let reverted = w[7] * w[4] + (1.0 - w[7]) * next_raw;
    clamp_difficulty(reverted)
}

/// FSRS-4.5 recall stability update (`Hard`, `Good`, or `Easy`):
/// `S'_r = S * (1 + exp(w[8]) * (11 - D) * S^(-w[9]) * (exp(w[10] * (1 - R)) - 1) * hard_penalty * easy_bonus)`.
pub fn fsrs_next_recall_stability(
    difficulty: f64,
    stability: f64,
    retrievability: f64,
    rating: FsrsRating,
    w: &[f64; 17],
) -> f64 {
    let d = clamp_difficulty(difficulty);
    let s = stability.clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY);
    let r = retrievability.clamp(f64::MIN_POSITIVE, 1.0);
    let hard_penalty = if rating == FsrsRating::Hard {
        w[15]
    } else {
        1.0
    };
    let easy_bonus = if rating == FsrsRating::Easy {
        w[16]
    } else {
        1.0
    };
    let sinc_factor = w[8].exp() * (11.0 - d) * s.powf(-w[9]) * ((w[10] * (1.0 - r)).exp() - 1.0);
    let gain = (sinc_factor * hard_penalty * easy_bonus).max(0.0);
    let next_s = s * (1.0 + gain);
    if !next_s.is_finite() {
        FSRS_MAX_STABILITY
    } else {
        next_s.clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY)
    }
}

/// FSRS-4.5 post-lapse (forget) stability update (`Again`):
/// `S'_f = min(S, w[11] * D^(-w[12]) * ((S + 1)^w[13] - 1) * exp(w[14] * (1 - R)))`.
pub fn fsrs_next_forget_stability(
    difficulty: f64,
    stability: f64,
    retrievability: f64,
    w: &[f64; 17],
) -> f64 {
    let d = clamp_difficulty(difficulty);
    let s = stability.clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY);
    let r = retrievability.clamp(f64::MIN_POSITIVE, 1.0);
    let sf = w[11] * d.powf(-w[12]) * ((s + 1.0).powf(w[13]) - 1.0) * (w[14] * (1.0 - r)).exp();
    if !sf.is_finite() {
        FSRS_MIN_STABILITY
    } else {
        sf.min(s).clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY)
    }
}

impl FsrsState {
    /// Create initial FSRS-4.5 state for a brand-new card due on `initial_due_date` (`YYYY-MM-DD`).
    pub fn new(initial_due_date: &str) -> Result<Self, VaultError> {
        let (y, m, d) = parse_iso_date(initial_due_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid initial due date: {e}")))?;
        Ok(Self {
            phase: FsrsPhase::New,
            stability: 0.0,
            difficulty: 0.0,
            elapsed_days: 0,
            scheduled_days: 0,
            reps: 0,
            lapses: 0,
            due_date: format!("{y:04}-{m:02}-{d:02}"),
            last_reviewed: None,
        })
    }

    /// Compute current retrievability `R(t, S)` as of `as_of_date` (`YYYY-MM-DD`).
    /// Returns `1.0` for brand-new unreviewed cards.
    pub fn retrievability_on(&self, as_of_date: &str) -> Result<f64, VaultError> {
        let _ = parse_iso_date(as_of_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
        if self.reps == 0 || self.stability <= 0.0 {
            return Ok(1.0);
        }
        let elapsed = match self.last_reviewed.as_deref() {
            Some(prev) => days_between_iso_dates(prev, as_of_date)?.max(0) as f64,
            None => 0.0,
        };
        Ok(round6(fsrs_retrievability(elapsed, self.stability)))
    }

    /// Apply a single FSRS-4.5 review rating (`Again`, `Hard`, `Good`, or `Easy`) on `review_date`
    /// (`YYYY-MM-DD`) and return both the updated state and an audit log entry.
    pub fn apply_review(
        &self,
        rating: FsrsRating,
        review_date: &str,
        params: &FsrsParameters,
    ) -> Result<(Self, FsrsReviewLogEntry), VaultError> {
        params.validate()?;
        let (y, m, d) = parse_iso_date(review_date)
            .map_err(|e| VaultError::Flashcard(format!("invalid review_date: {e}")))?;
        let canonical_date = format!("{y:04}-{m:02}-{d:02}");
        let w = &params.weights;

        let is_first = self.reps == 0 || self.phase == FsrsPhase::New || self.stability <= 0.0;
        let elapsed_days_u32 = if is_first {
            0u32
        } else {
            match self.last_reviewed.as_deref() {
                Some(prev) => {
                    let delta = days_between_iso_dates(prev, &canonical_date)?.max(0);
                    delta.min(i64::from(u32::MAX)) as u32
                }
                None => 0u32,
            }
        };

        let retrievability = if is_first {
            1.0
        } else {
            fsrs_retrievability(f64::from(elapsed_days_u32), self.stability)
        };

        let (raw_new_s, raw_new_d, scheduled_days, next_phase, next_lapses) = if is_first {
            let s0 = fsrs_initial_stability(rating, w);
            let d0 = fsrs_initial_difficulty(rating, w);
            let hard_ivl = fsrs_next_interval(
                fsrs_initial_stability(FsrsRating::Hard, w),
                params.desired_retention,
                params.max_interval_days,
            );
            let good_ivl = fsrs_next_interval(
                fsrs_initial_stability(FsrsRating::Good, w),
                params.desired_retention,
                params.max_interval_days,
            )
            .max(hard_ivl);
            let easy_ivl = fsrs_next_interval(
                fsrs_initial_stability(FsrsRating::Easy, w),
                params.desired_retention,
                params.max_interval_days,
            )
            .max(good_ivl);
            let (ivl, phase) = match rating {
                FsrsRating::Again => (1u32, FsrsPhase::Learning),
                FsrsRating::Hard => (hard_ivl, FsrsPhase::Learning),
                FsrsRating::Good => (good_ivl, FsrsPhase::Review),
                FsrsRating::Easy => (easy_ivl, FsrsPhase::Review),
            };
            (s0, d0, ivl, phase, self.lapses)
        } else {
            let prev_d = clamp_difficulty(self.difficulty);
            let prev_s = self.stability.clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY);
            let new_d = fsrs_next_difficulty(prev_d, rating, w);
            match rating {
                FsrsRating::Again => {
                    let new_s = fsrs_next_forget_stability(prev_d, prev_s, retrievability, w);
                    let lapses = if self.phase == FsrsPhase::Review {
                        self.lapses.saturating_add(1)
                    } else {
                        self.lapses
                    };
                    (new_s, new_d, 1u32, FsrsPhase::Relearning, lapses)
                }
                FsrsRating::Hard | FsrsRating::Good | FsrsRating::Easy => {
                    let s_hard = fsrs_next_recall_stability(
                        prev_d,
                        prev_s,
                        retrievability,
                        FsrsRating::Hard,
                        w,
                    );
                    let s_good = fsrs_next_recall_stability(
                        prev_d,
                        prev_s,
                        retrievability,
                        FsrsRating::Good,
                        w,
                    );
                    let s_easy = fsrs_next_recall_stability(
                        prev_d,
                        prev_s,
                        retrievability,
                        FsrsRating::Easy,
                        w,
                    );
                    let ivl_hard = fsrs_next_interval(
                        s_hard,
                        params.desired_retention,
                        params.max_interval_days,
                    );
                    let ivl_good = fsrs_next_interval(
                        s_good,
                        params.desired_retention,
                        params.max_interval_days,
                    )
                    .max(ivl_hard);
                    let ivl_easy = fsrs_next_interval(
                        s_easy,
                        params.desired_retention,
                        params.max_interval_days,
                    )
                    .max(ivl_good);
                    let (new_s, ivl) = match rating {
                        FsrsRating::Hard => (s_hard, ivl_hard),
                        FsrsRating::Good => (s_good, ivl_good),
                        FsrsRating::Easy => (s_easy, ivl_easy),
                        FsrsRating::Again => (s_hard, 1u32),
                    };
                    (new_s, new_d, ivl, FsrsPhase::Review, self.lapses)
                }
            }
        };

        let new_stability = round4(raw_new_s.clamp(FSRS_MIN_STABILITY, FSRS_MAX_STABILITY));
        let new_difficulty = round4(clamp_difficulty(raw_new_d));
        let next_due = add_days_iso_date(&canonical_date, i64::from(scheduled_days))
            .map_err(|e| VaultError::Flashcard(format!("failed to compute FSRS due_date: {e}")))?;

        let updated = Self {
            phase: next_phase,
            stability: new_stability,
            difficulty: new_difficulty,
            elapsed_days: elapsed_days_u32,
            scheduled_days,
            reps: self.reps.saturating_add(1),
            lapses: next_lapses,
            due_date: next_due,
            last_reviewed: Some(canonical_date.clone()),
        };

        let log = FsrsReviewLogEntry {
            card_id: String::new(),
            rating,
            review_date: canonical_date,
            elapsed_days: elapsed_days_u32,
            prev_stability: round4(self.stability),
            new_stability,
            prev_difficulty: round4(self.difficulty),
            new_difficulty,
            retrievability: round6(retrievability),
            scheduled_days,
        };

        Ok((updated, log))
    }

    /// Preview all four possible rating transitions (`Again`, `Hard`, `Good`, `Easy`) on `review_date`.
    pub fn preview_ratings(
        &self,
        review_date: &str,
        params: &FsrsParameters,
    ) -> Result<FsrsRatingOptions, VaultError> {
        let (again, log) = self.apply_review(FsrsRating::Again, review_date, params)?;
        let (hard, _) = self.apply_review(FsrsRating::Hard, review_date, params)?;
        let (good, _) = self.apply_review(FsrsRating::Good, review_date, params)?;
        let (easy, _) = self.apply_review(FsrsRating::Easy, review_date, params)?;
        Ok(FsrsRatingOptions {
            review_date: log.review_date,
            retrievability: log.retrievability,
            again,
            hard,
            good,
            easy,
        })
    }
}

/// Compute aggregate FSRS-4.5 deck statistics and a deterministic `horizon_days` (default `30`)
/// review-load forecast from a slice of persisted `FsrsCardRecord` entries.
pub fn compute_fsrs_deck_stats(
    cards: &[FsrsCardRecord],
    as_of_date: &str,
    desired_retention: f64,
    horizon_days: u32,
) -> Result<FsrsDeckStats, VaultError> {
    let (y, m, d) = parse_iso_date(as_of_date)
        .map_err(|e| VaultError::Flashcard(format!("invalid as_of_date: {e}")))?;
    let canonical = format!("{y:04}-{m:02}-{d:02}");
    let horizon = horizon_days.clamp(1, 365);

    let mut due_cards = 0usize;
    let mut overdue_cards = 0usize;
    let mut new_cards = 0usize;
    let mut learning_cards = 0usize;
    let mut review_cards = 0usize;
    let mut relearning_cards = 0usize;
    let mut mature_cards = 0usize;
    let mut total_reps = 0u64;
    let mut total_lapses = 0u64;
    let mut stability_sum = 0.0f64;
    let mut difficulty_sum = 0.0f64;
    let mut retrievability_sum = 0.0f64;
    let mut reviewed_count = 0usize;

    let mut per_deck_total: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_deck_due: BTreeMap<String, usize> = BTreeMap::new();

    // Pre-build forecast buckets indexed by day_offset (0..horizon)
    let mut day_new = vec![0usize; horizon as usize];
    let mut day_review = vec![0usize; horizon as usize];
    let mut day_overdue = vec![0usize; horizon as usize];

    for rec in cards {
        *per_deck_total.entry(rec.deck.clone()).or_insert(0) += 1;
        total_reps = total_reps.saturating_add(u64::from(rec.state.reps));
        total_lapses = total_lapses.saturating_add(u64::from(rec.state.lapses));

        match rec.state.phase {
            FsrsPhase::New => new_cards += 1,
            FsrsPhase::Learning => learning_cards += 1,
            FsrsPhase::Review => review_cards += 1,
            FsrsPhase::Relearning => relearning_cards += 1,
        }

        if rec.state.reps > 0 && rec.state.stability > 0.0 {
            reviewed_count += 1;
            stability_sum += rec.state.stability;
            difficulty_sum += rec.state.difficulty;
            let r = rec.state.retrievability_on(&canonical)?;
            retrievability_sum += r;
            if rec.state.stability >= 21.0 {
                mature_cards += 1;
            }
        }

        if rec.state.due_date <= canonical {
            due_cards += 1;
            *per_deck_due.entry(rec.deck.clone()).or_insert(0) += 1;
            if rec.state.due_date < canonical {
                overdue_cards += 1;
                if let Some(slot) = day_overdue.first_mut() {
                    *slot += 1;
                }
            }
            if rec.state.reps == 0 {
                if let Some(slot) = day_new.first_mut() {
                    *slot += 1;
                }
            } else if let Some(slot) = day_review.first_mut() {
                *slot += 1;
            }
        } else if let Ok(offset) = days_between_iso_dates(&canonical, &rec.state.due_date) {
            if offset > 0 && offset < i64::from(horizon) {
                let idx = offset as usize;
                if rec.state.reps == 0 {
                    if let Some(slot) = day_new.get_mut(idx) {
                        *slot += 1;
                    }
                } else if let Some(slot) = day_review.get_mut(idx) {
                    *slot += 1;
                }
            }
        }
    }

    let mut forecast_30d = Vec::with_capacity(horizon as usize);
    let mut cumulative_due = 0usize;
    for day_offset in 0..horizon {
        let idx = day_offset as usize;
        let date = add_days_iso_date(&canonical, i64::from(day_offset))?;
        let new_count = day_new.get(idx).copied().unwrap_or(0);
        let review_count = day_review.get(idx).copied().unwrap_or(0);
        let overdue_count = day_overdue.get(idx).copied().unwrap_or(0);
        let due_count = new_count + review_count;
        cumulative_due += due_count;

        let mut day_r_sum = 0.0f64;
        let mut day_r_cnt = 0usize;
        for rec in cards {
            if rec.state.reps > 0 && rec.state.stability > 0.0 {
                if let Ok(r) = rec.state.retrievability_on(&date) {
                    day_r_sum += r;
                    day_r_cnt += 1;
                }
            }
        }
        let projected_avg_retrievability = if day_r_cnt == 0 {
            1.0
        } else {
            round4(day_r_sum / (day_r_cnt as f64))
        };

        forecast_30d.push(FsrsForecastDay {
            day_offset,
            date,
            due_count,
            new_count,
            review_count,
            overdue_count,
            cumulative_due,
            projected_avg_retrievability,
        });
    }

    let avg_stability = if reviewed_count == 0 {
        0.0
    } else {
        round4(stability_sum / (reviewed_count as f64))
    };
    let avg_difficulty = if reviewed_count == 0 {
        0.0
    } else {
        round4(difficulty_sum / (reviewed_count as f64))
    };
    let avg_retrievability = if reviewed_count == 0 {
        1.0
    } else {
        round4(retrievability_sum / (reviewed_count as f64))
    };

    Ok(FsrsDeckStats {
        as_of_date: canonical,
        desired_retention: round4(desired_retention),
        total_cards: cards.len(),
        due_cards,
        overdue_cards,
        new_cards,
        learning_cards,
        review_cards,
        relearning_cards,
        mature_cards,
        total_reps,
        total_lapses,
        average_stability: avg_stability,
        average_difficulty: avg_difficulty,
        average_retrievability: avg_retrievability,
        per_deck_total,
        per_deck_due,
        forecast_30d,
    })
}

/// Extract flashcards strictly from `#flashcards` / `#flashcards/<deck>` notes and sections in a
/// `VaultIndex`, preserving exact 1-based source file paths and line numbers while skipping YAML
/// frontmatter, fenced code blocks, inline code spans, comments, and Dataview inline fields.
pub fn extract_fsrs_flashcards(index: &VaultIndex) -> Vec<Flashcard> {
    let mut all = Vec::new();
    for note in index.notes.values() {
        all.extend(parse_fsrs_flashcards_from_note(note));
    }
    all
}

/// Extract `#flashcards`-scoped flashcards from a single parsed `Note`.
pub fn parse_fsrs_flashcards_from_note(note: &Note) -> Vec<Flashcard> {
    let tags: Vec<String> = note.tags.iter().cloned().collect();
    parse_fsrs_flashcards_from_markdown(&note.path, &note.content, &tags)
}

/// Extract inline (`Question :: Answer`), reversed/bidirectional (`Term ::: Definition`), and
/// multiline (`Question\n?\nAnswer`, `Question\n??\nAnswer`) flashcards from `#flashcards` notes
/// or `#flashcards` sections while preserving exact 1-based source line numbers and skipping
/// YAML frontmatter, fenced code blocks (` ``` ` / `~~~`), Obsidian `%% ... %%` comments, HTML
/// comments, inline code spans, and Dataview inline fields (`key:: val`, `[key:: val]`, `(key:: val)`).
pub fn parse_fsrs_flashcards_from_markdown(
    note_path: &str,
    content: &str,
    note_tags: &[String],
) -> Vec<Flashcard> {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = stripped.lines().collect();
    let n = lines.len();

    // Check YAML frontmatter tags first (and `note_tags` passed in by caller)
    let mut fm_end = 0usize;
    let mut fm_deck: Option<String> = None;
    if lines.first().is_some_and(|l| l.trim() == "---") {
        let mut j = 1usize;
        while j < n {
            let cur = lines.get(j).copied().unwrap_or("");
            let t = cur.trim();
            if t == "---" || t == "..." {
                fm_end = j + 1;
                break;
            }
            if fm_deck.is_none() {
                if let Some(d) = extract_flashcards_deck_from_fm_line(t) {
                    fm_deck = Some(d);
                }
            }
            j += 1;
        }
    }

    // Only treat `note_tags` as note-level if the tag actually came from frontmatter OR the note
    // contains `#flashcards` in frontmatter; if frontmatter had no `#flashcards`, inline `#flashcards`
    // tags in the body activate the section where they appear (preventing premature extraction
    // before the `#flashcards` heading, while still supporting callers that pass frontmatter tags
    // externally).
    let mut note_level_deck = fm_deck;
    if note_level_deck.is_none() && fm_end == 0 {
        for tag in note_tags {
            if let Some(deck) = extract_deck_from_tag(tag) {
                // Only treat as whole-note tag if the body does not explicitly declare a section
                // tag later, OR if the caller explicitly tagged the note externally.
                let body_has_explicit_tag = lines
                    .iter()
                    .any(|l| find_flashcards_tag_in_line(l.trim()).is_some());
                if !body_has_explicit_tag {
                    note_level_deck = Some(deck);
                    break;
                }
            }
        }
    }

    let mut cards: Vec<Flashcard> = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut in_obsidian_comment = false;
    let mut in_html_comment = false;
    let mut active_deck: Option<String> = note_level_deck.clone();
    let mut in_flashcard_scope = note_level_deck.is_some();

    let mut i = fm_end;
    while i < n {
        let line = lines.get(i).copied().unwrap_or("");
        let trimmed = line.trim();

        // Track fenced code blocks (` ``` ` / `~~~`)
        if !in_obsidian_comment && !in_html_comment {
            if let Some((fc, flen)) = detect_fence_marker(trimmed) {
                if !in_fence {
                    in_fence = true;
                    fence_char = fc;
                    fence_len = flen;
                    i += 1;
                    continue;
                } else if fc == fence_char && flen >= fence_len && trimmed.chars().all(|c| c == fc)
                {
                    in_fence = false;
                    i += 1;
                    continue;
                }
            }
        }
        if in_fence {
            i += 1;
            continue;
        }

        // Track multiline Obsidian `%% ... %%` comments
        if in_obsidian_comment {
            if trimmed.contains("%%") {
                in_obsidian_comment = false;
            }
            i += 1;
            continue;
        }
        if trimmed.starts_with("%%") {
            let rest = trimmed.get(2..).unwrap_or("");
            if !rest.contains("%%") {
                in_obsidian_comment = true;
            }
            i += 1;
            continue;
        }

        // Track multiline HTML `<!-- ... -->` comments
        if in_html_comment {
            if trimmed.contains("-->") {
                in_html_comment = false;
            }
            i += 1;
            continue;
        }
        if trimmed.starts_with("<!--") {
            if !trimmed.contains("-->") {
                in_html_comment = true;
            }
            i += 1;
            continue;
        }

        // Check for `#flashcards` or `#flashcards/<deck>` section/heading marker
        let line_tag_deck = find_flashcards_tag_in_line(trimmed);
        if let Some(deck) = line_tag_deck.clone() {
            if is_pure_tag_or_heading(trimmed) {
                active_deck = Some(deck);
                in_flashcard_scope = true;
                i += 1;
                continue;
            }
        }

        // Check for multiline flashcard (`Question\n?\nAnswer` or `Question\n??\nAnswer`)
        if in_flashcard_scope && !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some(next_line) = lines.get(i + 1) {
                let next_trim = next_line.trim();
                if next_trim == "?" || next_trim == "??" {
                    let is_bi = next_trim == "??";
                    let start_line = i + 1;
                    let card_deck = line_tag_deck
                        .clone()
                        .or_else(|| active_deck.clone())
                        .unwrap_or_else(|| "default".to_string());
                    let question = strip_flashcard_tags(trimmed);
                    let mut answer_lines: Vec<&str> = Vec::new();
                    let mut k = i + 2;
                    while k < n {
                        let al = lines.get(k).copied().unwrap_or("");
                        let at = al.trim();
                        if at.is_empty()
                            || detect_fence_marker(at).is_some()
                            || at.starts_with("%%")
                            || at.starts_with("<!--")
                        {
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
                        push_card_pair(
                            &mut cards, note_path, start_line, &card_deck, &question, &answer,
                            is_bi, true,
                        );
                    }
                    i = k;
                    continue;
                }
            }
        }

        // Check for inline single-line flashcards (`Question ::: Answer` or `Question :: Answer`)
        // Strictly requires either `#flashcards` note/section scope OR an inline `#flashcards` tag on the card line.
        if in_flashcard_scope || line_tag_deck.is_some() {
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
            } else if let Some(deck) = line_tag_deck {
                // Standalone prose line introducing `#flashcards` tag (e.g. `Deck: #flashcards/math`)
                active_deck = Some(deck);
                in_flashcard_scope = true;
            }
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
    if trimmed.is_empty() || trimmed.starts_with("<!--") || trimmed.starts_with("%%") {
        return None;
    }
    let cleaned = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .unwrap_or(trimmed)
        .trim();

    if (cleaned.starts_with('[') && cleaned.ends_with(']'))
        || (cleaned.starts_with('(') && cleaned.ends_with(')'))
    {
        return None;
    }

    if let Some((lhs, rhs)) = split_outside_code(cleaned, " ::: ") {
        let deck = find_flashcards_tag_in_line(rhs).or_else(|| find_flashcards_tag_in_line(lhs));
        let front = strip_flashcard_tags(lhs);
        let back = strip_flashcard_tags(rhs);
        if !front.is_empty() && !back.is_empty() {
            return Some((front, back, true, deck));
        }
    }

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

fn extract_flashcards_deck_from_fm_line(trimmed: &str) -> Option<String> {
    // Matches `tags: [flashcards/rust]`, `tags: flashcards`, or `- flashcards/rust`
    for raw_tok in trimmed.split([' ', '\t', ',', '[', ']', '"', '\'']) {
        let tok = raw_tok.trim();
        if tok.is_empty() || tok == "tags:" || tok == "tag:" || tok == "-" {
            continue;
        }
        if let Some(deck) = extract_deck_from_tag(tok) {
            return Some(deck);
        }
    }
    None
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
fn clamp_difficulty(d: f64) -> f64 {
    if !d.is_finite() {
        5.0
    } else {
        d.clamp(FSRS_MIN_DIFFICULTY, FSRS_MAX_DIFFICULTY)
    }
}

#[inline]
fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

#[inline]
fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn fsrs_4_5_retrievability_and_interval_exact_identities() {
        // R(0, S) == 1.0
        assert!((fsrs_retrievability(0.0, 10.0) - 1.0).abs() < 1e-12);
        // R(S, S) == 0.90 exactly for any S > 0
        for &s in &[0.5, 1.0, 3.7145, 13.8206, 120.0] {
            let r = fsrs_retrievability(s, s);
            assert!(
                (r - 0.90).abs() < 1e-12,
                "R(S, S) should be 0.90, got {r} for S={s}"
            );
        }
        // At desired_retention = 0.90, next_interval(S) == round(S)
        assert_eq!(fsrs_next_interval(3.7145, 0.90, 36_500), 4);
        assert_eq!(fsrs_next_interval(13.8206, 0.90, 36_500), 14);
        // Higher retention target shrinks interval; lower retention target grows interval
        let ivl_95 = fsrs_next_interval(20.0, 0.95, 36_500);
        let ivl_90 = fsrs_next_interval(20.0, 0.90, 36_500);
        let ivl_85 = fsrs_next_interval(20.0, 0.85, 36_500);
        assert!(ivl_95 < ivl_90 && ivl_90 < ivl_85);
    }

    #[test]
    fn fsrs_4_5_progression_lapse_and_rating_monotonicity() {
        let params = FsrsParameters::default();
        let s0 = match FsrsState::new("2026-12-10") {
            Ok(s) => s,
            Err(e) => panic!("state init failed: {e}"),
        };
        let preview0 = match s0.preview_ratings("2026-12-10", &params) {
            Ok(p) => p,
            Err(e) => panic!("preview0 failed: {e}"),
        };
        assert_eq!(preview0.again.scheduled_days, 1);
        assert_eq!(preview0.hard.scheduled_days, 1);
        assert_eq!(preview0.good.scheduled_days, 4);
        assert_eq!(preview0.easy.scheduled_days, 14);
        assert!(preview0.again.stability < preview0.hard.stability);
        assert!(preview0.hard.stability < preview0.good.stability);
        assert!(preview0.good.stability < preview0.easy.stability);
        assert!(preview0.again.difficulty > preview0.hard.difficulty);
        assert!(preview0.hard.difficulty > preview0.good.difficulty);
        assert!(preview0.good.difficulty > preview0.easy.difficulty);

        // Advance with Good -> Good -> Again (lapse)
        let s1 = preview0.good;
        assert_eq!(s1.due_date, "2026-12-14");
        let preview1 = match s1.preview_ratings("2026-12-14", &params) {
            Ok(p) => p,
            Err(e) => panic!("preview1 failed: {e}"),
        };
        assert!(preview1.again.scheduled_days <= preview1.hard.scheduled_days);
        assert!(preview1.hard.scheduled_days <= preview1.good.scheduled_days);
        assert!(preview1.good.scheduled_days <= preview1.easy.scheduled_days);
        assert!(preview1.good.stability > s1.stability);

        let lapsed = preview1.again;
        assert_eq!(lapsed.phase, FsrsPhase::Relearning);
        assert_eq!(lapsed.lapses, 1);
        assert_eq!(lapsed.scheduled_days, 1);
        assert!(lapsed.stability < s1.stability);
    }

    #[test]
    fn fsrs_extractor_preserves_exact_line_numbers_and_requires_flashcards_tag() {
        let md = concat!(
            "---\n",                                          // line 1
            "tags: [flashcards/rust]\n",                      // line 2
            "---\n",                                          // line 3
            "status:: done\n",                                // line 4 (Dataview)
            "Ownership :: Single owner per value\n",          // line 5
            "Borrowing ::: Shared or exclusive references\n", // line 6
            "```rust\n",                                      // line 7
            "// Ignored :: inside code block\n",              // line 8
            "```\n",                                          // line 9
            "What is Drop?\n",                                // line 10
            "?\n",                                            // line 11
            "Deterministic destructor trait\n",               // line 12
        );
        let cards = parse_fsrs_flashcards_from_markdown("Rust.md", md, &["flashcards/rust".into()]);
        assert_eq!(cards.len(), 4);
        assert_eq!(
            cards.first().map(|c| (c.line, c.front.as_str())),
            Some((5, "Ownership"))
        );
        assert_eq!(
            cards.get(1).map(|c| (c.line, c.direction)),
            Some((6, FlashcardDirection::Forward))
        );
        assert_eq!(
            cards
                .get(2)
                .map(|c| (c.line, c.direction, c.front.as_str())),
            Some((
                6,
                FlashcardDirection::Reverse,
                "Shared or exclusive references"
            ))
        );
        assert_eq!(
            cards.get(3).map(|c| (c.line, c.kind, c.back.as_str())),
            Some((
                10,
                FlashcardKind::MultilineBasic,
                "Deterministic destructor trait"
            ))
        );

        // Non-flashcard note with ` :: ` must NOT extract spurious cards
        let plain = "# Haskell Notes\nadd :: Int -> Int -> Int\n";
        let none = parse_fsrs_flashcards_from_markdown("Haskell.md", plain, &[]);
        assert!(none.is_empty());
    }

    #[test]
    fn fsrs_30_day_forecast_accounts_for_overdue_new_and_future_due_cards() {
        let params = FsrsParameters::default();
        let new_state = match FsrsState::new("2026-12-10") {
            Ok(s) => s,
            Err(e) => panic!("{e}"),
        };
        let (good_state, _) = match new_state.apply_review(FsrsRating::Good, "2026-12-10", &params)
        {
            Ok(v) => v,
            Err(e) => panic!("{e}"),
        };
        let overdue_state = FsrsState {
            due_date: "2026-12-08".to_string(),
            ..good_state.clone()
        };
        let cards = vec![
            FsrsCardRecord {
                card_id: "c1".into(),
                note_path: "A.md".into(),
                line: 2,
                deck: "rust".into(),
                front: "Q1".into(),
                back: "A1".into(),
                direction: FlashcardDirection::Forward,
                kind: FlashcardKind::InlineBasic,
                state: new_state,
                retrievability: None,
            },
            FsrsCardRecord {
                card_id: "c2".into(),
                note_path: "A.md".into(),
                line: 3,
                deck: "rust".into(),
                front: "Q2".into(),
                back: "A2".into(),
                direction: FlashcardDirection::Forward,
                kind: FlashcardKind::InlineBasic,
                state: good_state,
                retrievability: None,
            },
            FsrsCardRecord {
                card_id: "c3".into(),
                note_path: "A.md".into(),
                line: 4,
                deck: "rust".into(),
                front: "Q3".into(),
                back: "A3".into(),
                direction: FlashcardDirection::Forward,
                kind: FlashcardKind::InlineBasic,
                state: overdue_state,
                retrievability: None,
            },
        ];
        let stats = match compute_fsrs_deck_stats(&cards, "2026-12-10", 0.90, 30) {
            Ok(s) => s,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(stats.forecast_30d.len(), 30);
        assert_eq!(stats.due_cards, 2);
        assert_eq!(stats.overdue_cards, 1);
        assert_eq!(stats.forecast_30d.first().map(|d| d.due_count), Some(2));
        // c2 is due on 2026-12-14 -> day_offset 4
        assert_eq!(stats.forecast_30d.get(4).map(|d| d.due_count), Some(1));
        assert_eq!(stats.forecast_30d.last().map(|d| d.cumulative_due), Some(3));
    }

    proptest! {
        #[test]
        fn proptest_fsrs_4_5_monotonicity_and_bounds(
            ratings in proptest::collection::vec(1u8..=4u8, 1..30),
            extra_days in proptest::collection::vec(0u16..=45u16, 1..30),
            retention_pct in 70u8..=97u8,
        ) {
            let retention = f64::from(retention_pct) / 100.0;
            let params = match FsrsParameters::with_retention(retention) {
                Ok(p) => p,
                Err(_) => return Ok(()),
            };
            let mut state = match FsrsState::new("2026-01-01") {
                Ok(s) => s,
                Err(_) => return Ok(()),
            };
            for (idx, r_u8) in ratings.iter().enumerate() {
                let extra = extra_days.get(idx).copied().unwrap_or(0);
                let review_date = match add_days_iso_date(&state.due_date, i64::from(extra)) {
                    Ok(d) => d,
                    Err(_) => break,
                };
                let preview = state.preview_ratings(&review_date, &params);
                prop_assert!(preview.is_ok());
                if let Ok(p) = preview {
                    // Retrievability strictly in (0, 1]
                    prop_assert!(p.retrievability > 0.0 && p.retrievability <= 1.0);

                    // Monotonic intervals: Easy >= Good >= Hard >= Again >= 1
                    prop_assert!(p.again.scheduled_days >= 1);
                    prop_assert!(p.hard.scheduled_days >= p.again.scheduled_days);
                    prop_assert!(p.good.scheduled_days >= p.hard.scheduled_days);
                    prop_assert!(p.easy.scheduled_days >= p.good.scheduled_days);

                    // Monotonic stability: Easy >= Good >= Hard >= Again >= MIN_STABILITY
                    prop_assert!(p.again.stability >= FSRS_MIN_STABILITY);
                    prop_assert!(p.hard.stability >= p.again.stability);
                    prop_assert!(p.good.stability >= p.hard.stability);
                    prop_assert!(p.easy.stability >= p.good.stability);

                    // Difficulty bounds [1.0, 10.0] and reverse monotonicity
                    for st in [&p.again, &p.hard, &p.good, &p.easy] {
                        prop_assert!(st.difficulty >= FSRS_MIN_DIFFICULTY && st.difficulty <= FSRS_MAX_DIFFICULTY);
                        prop_assert!(st.stability.is_finite() && st.stability <= FSRS_MAX_STABILITY);
                        prop_assert!(st.due_date > review_date);
                    }
                    prop_assert!(p.easy.difficulty <= p.good.difficulty);
                    prop_assert!(p.good.difficulty <= p.hard.difficulty);
                    prop_assert!(p.hard.difficulty <= p.again.difficulty);

                    let chosen = match r_u8 {
                        1 => p.again,
                        2 => p.hard,
                        3 => p.good,
                        _ => p.easy,
                    };
                    state = chosen;
                }
            }
        }

        #[test]
        fn proptest_fsrs_retrievability_always_in_unit_interval(
            elapsed in 0.0f64..100_000.0f64,
            stability in 0.01f64..36_500.0f64,
        ) {
            let r = fsrs_retrievability(elapsed, stability);
            prop_assert!(r.is_finite());
            prop_assert!(r > 0.0 && r <= 1.0);
            let r_later = fsrs_retrievability(elapsed + 1.0, stability);
            prop_assert!(r_later <= r + 1e-12);
        }
    }
}
