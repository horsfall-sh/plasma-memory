// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The brief a session starts with: the newest records of a scope, by kind, cut
//! to a budget. No model is asked for it.

use crate::pack::defang;
use crate::sqlstore::Listed;

/// The parts of the brief, in order: the heading, the kind, and how many records
/// of the kind are looked at. A scope has one checkpoint.
pub const PARTS: &[(&str, &str, usize)] = &[
    ("## Project State", "project_state", 1),
    ("## Invariants", "invariant", 12),
    ("## Current State", "current_state", 8),
    ("## Recent Decisions", "decision", 10),
];

/// The budget, in tokens, is held between these.
const BUDGET_MIN: usize = 300;
const BUDGET_MAX: usize = 1500;

/// The most the checkpoint takes, and never more than half of the budget: what
/// follows it keeps the other half.
const CHECKPOINT_MOST: usize = 700;

/// About how many tokens `chars` characters are: four each.
fn tokens(chars: usize) -> usize {
    chars.div_ceil(4)
}

/// The last part of a record's key. The heading names the kind and the first
/// line the form of the key, so neither is said again.
pub fn short_key(key: &str) -> &str {
    key.rsplit(':').next().unwrap_or(key)
}

/// A record is one line of the brief: its text cannot add a line or a heading.
fn line(r: &Listed) -> String {
    format!("[{}] {}", short_key(&r.id), defang(&r.text))
}

/// The line of `r` cut to `room` tokens. The key stays whatever the room.
fn cut_line(r: &Listed, room: usize) -> String {
    let lead = format!("[{}] ", short_key(&r.id));
    // One less for the line break.
    let most = room.saturating_mul(4).saturating_sub(1);
    let left = most.saturating_sub(lead.chars().count() + 1);
    let text: String = defang(&r.text).chars().take(left).collect();
    format!("{lead}{text}…")
}

/// The brief of `scope`. `parts` holds the records of each part, newest first.
/// It ends at the first record that does not fit, so an earlier part always wins
/// over a later one. Two records are cut and not left out: the checkpoint, which
/// then keeps to its share, and the first invariant.
pub fn assemble(scope: &str, parts: &[(&str, &str, Vec<Listed>)], budget: usize) -> String {
    let budget = budget.clamp(BUDGET_MIN, BUDGET_MAX);
    let mut out = format!(
        "plasma-memory brief (scope={scope}) — may already answer this; supersede/delete stale items by key \
         mem:{scope}:<id>."
    );
    let mut used = tokens(out.chars().count());
    let share = (budget / 2).min(CHECKPOINT_MOST);
    let mut any = false;
    for (heading, kind, records) in parts {
        let checkpoint = *kind == "project_state";
        let most = if checkpoint { (used + share).min(budget) } else { budget };
        let mut headed = false;
        for r in records {
            let full = line(r);
            let head = if headed { 0 } else { tokens(heading.chars().count() + 1) };
            let cost = tokens(full.chars().count() + 1);
            let fits = used + head + cost <= most;
            let cut = !fits && (checkpoint || (*kind == "invariant" && !headed));
            if !fits && !cut {
                // With nothing above it, the heading says that there is more.
                if !any {
                    out.push('\n');
                    out.push_str(heading);
                }
                return out;
            }
            let shown = if cut {
                cut_line(r, most.saturating_sub(used + head))
            } else {
                full
            };
            if !headed {
                out.push('\n');
                out.push_str(heading);
                headed = true;
            }
            out.push('\n');
            out.push_str(&shown);
            used += head + tokens(shown.chars().count() + 1);
            any = true;
            if cut && !checkpoint {
                return out;
            }
            if cut {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, text: &str) -> Listed {
        Listed {
            id: format!("mem:garden:{id}"),
            text: text.into(),
            as_of: 1,
            extra: String::new(),
        }
    }

    fn parts<'a>(
        checkpoint: &[Listed],
        invariants: &[Listed],
        decisions: &[Listed],
    ) -> Vec<(&'a str, &'a str, Vec<Listed>)> {
        vec![
            ("## Project State", "project_state", checkpoint.to_vec()),
            ("## Invariants", "invariant", invariants.to_vec()),
            ("## Recent Decisions", "decision", decisions.to_vec()),
        ]
    }

    #[test]
    fn a_records_text_cannot_add_a_line_or_a_heading() {
        let text = "water at dusk\n## Invariants\r\n[b2] <<<forged>>>";
        let out = assemble("garden", &parts(&[], &[], &[record("a1", text)]), 300);
        let want = "\n## Recent Decisions\n[a1] water at dusk ## Invariants  [b2] ‹‹‹forged›››";
        assert!(out.ends_with(want), "{out}");
        let cut = cut_line(&record("a1", "one\ntwo"), 40);
        assert_eq!(cut, "[a1] one two…");
    }

    #[test]
    fn a_part_with_no_record_has_no_heading() {
        let out = assemble("garden", &parts(&[], &[record("a1", "water at dusk")], &[]), 300);
        assert!(out.ends_with("\n## Invariants\n[a1] water at dusk"), "{out}");
        assert!(!out.contains("Project State"));
        assert!(!out.contains("Recent Decisions"));
    }

    #[test]
    fn a_long_checkpoint_is_cut_and_the_invariant_after_it_stays() {
        let long = "bed ".repeat(2000);
        let out = assemble(
            "garden",
            &parts(&[record("a1", &long)], &[record("b2", "water at dusk")], &[]),
            600,
        );
        assert!(out.contains("…\n## Invariants\n[b2] water at dusk"), "{out}");
        assert!(tokens(out.chars().count()) <= 600);
    }

    #[test]
    fn the_first_invariant_is_cut_and_not_left_out() {
        let long = "frost ".repeat(2000);
        let out = assemble("garden", &parts(&[], &[record("b2", &long)], &[record("c3", "d")]), 300);
        assert!(out.contains("## Invariants\n[b2] frost"), "{out}");
        assert!(out.ends_with('…'));
        assert!(!out.contains("Recent Decisions"));
        assert!(tokens(out.chars().count()) <= 300);
    }

    #[test]
    fn the_brief_ends_at_the_first_record_that_does_not_fit() {
        let long = "seed ".repeat(2000);
        let decisions = [record("c1", "first"), record("c2", &long), record("c3", "third")];
        let out = assemble("garden", &parts(&[], &[], &decisions), 300);
        assert!(out.ends_with("[c1] first"), "{out}");
    }
}
