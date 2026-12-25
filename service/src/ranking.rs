// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The settings of one recall and how the lists of its searches become one.
//!
//! The values are measured ones. Age changes no score by default: with a decay
//! of 30 days a true answer of four months ago lost to anything written today.
//! What is outdated goes by being replaced, not by being old.

use serde_json::json;

use crate::{RECALL_BODY_CHARS, RECALL_MAX, ontology, rank};

/// The most characters of one record in a recall, and how many more it may have
/// before it is shortened at all.
const RECORD_CHARS: usize = 1500;
pub(crate) const RECORD_SPARE: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RankingParams {
    pub knn_weight: f64,
    /// Of the list of facts by their best piece, where there is one.
    pub piece_weight: f64,
    pub text_weight: f64,
    pub rrf_k: f64,
    /// 0 or non-finite ⇒ no time decay.
    pub half_life_days: f64,
    /// Weight never falls below this (1.0 ⇒ decay disabled).
    pub decay_floor: f64,
    /// 0 ⇒ confidence ignored; c ⇒ factor = 1 - c·(1 - confidence).
    pub confidence_weight: f64,
    pub stopwords: bool,
    /// How many records a recall looks at. `None`: four times the limit.
    pub pool: Option<usize>,
    pub steps: rank::Steps,
    /// The most characters of one record's text (see `shown` in `lib.rs`).
    pub record_chars: usize,
    /// The cut of the whole answer.
    pub answer_chars: usize,
}

impl Default for RankingParams {
    fn default() -> Self {
        RankingParams {
            knn_weight: 1.0,
            piece_weight: 1.0,
            text_weight: 0.5,
            rrf_k: 5.0,
            half_life_days: 0.0,
            decay_floor: 1.0,
            confidence_weight: 0.0,
            stopwords: true,
            pool: None,
            steps: rank::Steps::default(),
            record_chars: RECORD_CHARS,
            answer_chars: RECALL_BODY_CHARS,
        }
    }
}

impl RankingParams {
    pub fn from_override(o: Option<&ontology::RankingOverride>) -> Self {
        let mut p = RankingParams::default();
        if let Some(o) = o {
            let clamp01 = |x: f64| x.clamp(0.0, 1.0);
            if let Some(v) = o.knn_weight {
                p.knn_weight = v.clamp(0.0, 10.0);
            }
            if let Some(v) = o.piece_weight {
                p.piece_weight = v.clamp(0.0, 10.0);
            }
            if let Some(v) = o.text_weight {
                p.text_weight = v.clamp(0.0, 10.0);
            }
            if let Some(v) = o.rrf_k {
                p.rrf_k = v.clamp(1.0, 1000.0);
            }
            if let Some(v) = o.half_life_days {
                p.half_life_days = v.max(0.0);
            }
            if let Some(v) = o.decay_floor {
                p.decay_floor = clamp01(v);
            }
            if let Some(v) = o.confidence_weight {
                p.confidence_weight = clamp01(v);
            }
            if let Some(v) = o.stopwords {
                p.stopwords = v;
            }
            p.pool = o.pool.map(|v| v.clamp(1, RECALL_MAX * 4));
            if let Some(v) = o.depth {
                p.steps.depth = v.clamp(1, RECALL_MAX);
            }
            if let Some(v) = o.same_thing {
                p.steps.same_thing = v.clamp(0.05, 1.0);
            }
            if let Some(v) = o.drop_older {
                p.steps.drop_older = v;
            }
            if let Some(v) = o.older_out {
                p.steps.older_out = clamp01(v);
            }
            if let Some(v) = o.far_out {
                p.steps.far_out = v.clamp(0.0, 2.0);
            }
            if let Some(v) = o.first_words {
                p.steps.first_words = v.min(RECALL_MAX);
            }
            if let Some(v) = o.record_chars {
                p.record_chars = v.clamp(20, RECALL_BODY_CHARS);
            }
            if let Some(v) = o.answer_chars {
                p.answer_chars = v.clamp(500, 20_000);
            }
        }
        p
    }

    /// The same settings for a search by words alone.
    pub fn by_words(self) -> Self {
        RankingParams {
            knn_weight: 0.0,
            piece_weight: 0.0,
            text_weight: 1.0,
            ..self
        }
    }

    /// How many records a recall for `limit` looks at.
    pub fn looks_at(&self, limit: usize) -> usize {
        self.pool.map_or(limit.saturating_mul(4), |pool| pool.max(limit))
    }

    /// Whether age or confidence changes a score at all.
    pub fn weighs(&self) -> bool {
        self.confidence_weight > 0.0 || (self.half_life_days > 0.0 && self.decay_floor < 1.0)
    }

    /// What a record's age and confidence leave of its score.
    pub fn weight(&self, kind: &str, as_of: i64, confidence: f64, now: i64) -> f64 {
        let kind = serde_json::from_value::<ontology::EntityType>(json!(kind));
        let exempt = kind.is_ok_and(|k| k.decay_exempt());
        self.decay(as_of, now, exempt) * self.confidence_factor(confidence as f32)
    }

    /// The settings in force, as the answer to a test call names them.
    pub fn told(&self, limit: usize) -> String {
        format!(
            "\n(test settings: knn_weight={} piece_weight={} text_weight={} rrf_k={} stopwords={} half_life_days={} \
             decay_floor={} confidence_weight={} pool={} depth={} same_thing={} drop_older={} older_out={} far_out={} first_words={} record_chars={} answer_chars={})",
            self.knn_weight,
            self.piece_weight,
            self.text_weight,
            self.rrf_k,
            self.stopwords,
            self.half_life_days,
            self.decay_floor,
            self.confidence_weight,
            self.looks_at(limit),
            self.steps.depth,
            self.steps.same_thing,
            self.steps.drop_older,
            self.steps.older_out,
            self.steps.far_out,
            self.steps.first_words,
            self.record_chars,
            self.answer_chars,
        )
    }

    fn decay(&self, created_at: i64, now: i64, exempt: bool) -> f64 {
        if exempt
            || self.decay_floor >= 1.0
            || self.half_life_days.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
            || !self.half_life_days.is_finite()
        {
            return 1.0;
        }
        let age_days = (now - created_at).max(0) as f64 / 86_400.0;
        self.decay_floor + (1.0 - self.decay_floor) * 0.5f64.powf(age_days / self.half_life_days)
    }

    fn confidence_factor(&self, confidence: f32) -> f64 {
        1.0 - self.confidence_weight * (1.0 - (confidence as f64).clamp(0.0, 1.0))
    }
}

/// Reciprocal rank fusion with a weight for each list: weight × 1/(k + rank).
pub fn rrf_weighted(lanes: &[(Vec<String>, f64)], k: f64) -> Vec<(String, f64)> {
    use std::collections::HashMap;
    let mut scores: HashMap<String, f64> = HashMap::new();
    let mut first_seen: HashMap<String, usize> = HashMap::new();
    let mut order = 0usize;
    for (lane, w) in lanes {
        for (rank, key) in lane.iter().enumerate() {
            *scores.entry(key.clone()).or_insert(0.0) += w / (k + rank as f64 + 1.0);
            first_seen.entry(key.clone()).or_insert_with(|| {
                order += 1;
                order
            });
        }
    }
    let mut v: Vec<(String, f64)> = scores.into_iter().filter(|(_, s)| *s > 0.0).collect();
    // Deterministic: score desc, then first appearance.
    v.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(first_seen[&a.0].cmp(&first_seen[&b.0]))
    });
    v
}
