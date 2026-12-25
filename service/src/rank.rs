// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The ranking steps after the search. Each was kept because it won answers on a
//! set of questions, not because it sounded right:
//!
//! - a replaced fact goes behind the live ones;
//! - facts that are about the same thing keep their places but fill them newest first;
//! - of two facts that share enough words the older one is left out;
//! - a long record is shortened to the pieces that hold the question's words.
//!
//! Whole words are compared, not stems: two forms of a word do not count as one.

use std::collections::{BTreeSet, HashMap, HashSet};

/// How many results the steps work on.
pub const DEPTH: usize = 20;
/// How many more are read, so that replaced facts moved back still leave
/// [`DEPTH`] to work on.
pub const SPARE: usize = 40;
/// A fact of fewer words than this is left out by [`Steps::older_out`] only for
/// one that holds every word of the question that it holds itself: two short
/// sentences share many words and may still be about two things.
const SHORT: usize = 20;

/// How many records a recall gives at least, if it found them, however far they are
/// from the question.
const LEAST: usize = 2;

/// The settings of the steps. The default is how every recall runs; only a test
/// call sets others.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steps {
    /// How many results the steps work on.
    pub depth: usize,
    /// Two facts are about the same thing when the words they share are at least
    /// this part of the words either has.
    pub same_thing: f64,
    /// Of the live facts about one thing, leave out those older than the newest.
    pub drop_older: bool,
    /// Leave a fact out when one before it is as new or newer and the words they
    /// share are at least this part of the words either has. 0 leaves none out.
    pub older_out: f64,
    /// Leave a record out that is farther from the question than the nearest one by
    /// more than this ([`near_enough`]). 0 leaves none out, which
    /// is the default: a shorter answer also loses some of the right ones.
    pub far_out: f64,
    /// The first so many of the search by words stay, however far they are.
    pub first_words: usize,
}

impl Default for Steps {
    fn default() -> Self {
        Steps {
            depth: DEPTH,
            same_thing: 0.4,
            drop_older: false,
            older_out: 0.25,
            far_out: 0.0,
            first_words: 2,
        }
    }
}

/// Words that say nothing about a subject. The same list as the recall's.
pub const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "has", "have", "how", "i",
    "in", "is", "it", "its", "of", "on", "or", "our", "the", "this", "to", "was", "we", "what", "when", "where",
    "which", "who", "why", "will", "with", "did", "should", "would", "could", "there", "their", "they", "them", "then",
    "than", "that", "these", "those", "into", "out", "about", "over", "under", "use", "used", "using", "get", "got",
    "any", "all", "not", "no", "yes", "vs", "via", "per",
];

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(str::to_lowercase)
}

/// The question without its stopwords, or as it came if nothing else is left.
pub fn question(asked: &str) -> String {
    let kept: Vec<String> = words(asked).filter(|w| !STOPWORDS.contains(&w.as_str())).collect();
    if kept.is_empty() {
        asked.to_string()
    } else {
        kept.join(" ")
    }
}

/// A word without its ending, for the words of a question and what holds them.
fn stem(word: &str) -> &str {
    if word.chars().count() <= 4 {
        return word;
    }
    ["ing", "ed", "es", "s"]
        .into_iter()
        .find_map(|end| word.strip_suffix(end))
        .unwrap_or(word)
}

/// The stems a question asks for.
fn asked_for(asked: &str) -> HashSet<String> {
    words(&question(asked)).map(|w| stem(&w).to_string()).collect()
}

/// The words two texts share, as a part of the words either has.
fn share(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    let both = a.intersection(b).count();
    both as f64 / (a.len() + b.len() - both).max(1) as f64
}

/// What the steps look at, of one candidate.
pub struct Candidate<'a> {
    pub replaced: bool,
    /// A turn of a session. It tells what was said then, which no newer record
    /// makes untrue: `older_out` passes it over.
    pub turn: bool,
    pub as_of: i64,
    pub text: &'a str,
}

/// The new order of candidates given best first: their places in `found`, at
/// most `steps.depth` of them. The second list has those that `drop_older` and
/// `older_out` leave out.
pub fn order(found: &[Candidate<'_>], asked: &str, steps: &Steps) -> (Vec<usize>, Vec<usize>) {
    let mut kept: Vec<usize> = (0..found.len()).collect();
    kept.sort_by_key(|&i| found[i].replaced);
    kept.truncate(steps.depth);

    let terms: Vec<HashSet<String>> = kept
        .iter()
        .map(|&i| {
            words(found[i].text)
                .filter(|w| !STOPWORDS.contains(&w.as_str()))
                .collect()
        })
        .collect();
    // Each place points at the first place of its group; a link joins two groups.
    let mut group: Vec<usize> = (0..kept.len()).collect();
    for i in 0..kept.len() {
        for j in i + 1..kept.len() {
            if group[i] != group[j] && share(&terms[i], &terms[j]) >= steps.same_thing {
                let (from, to) = (group[j], group[i]);
                for g in group.iter_mut().filter(|g| **g == from) {
                    *g = to;
                }
            }
        }
    }

    // From here on a candidate is named by its place in `kept`, as in `terms`.
    let at = |p: usize| &found[kept[p]];
    let mut out: Vec<Option<usize>> = vec![None; kept.len()];
    let mut left_out = Vec::new();
    for name in 0..kept.len() {
        let places: Vec<usize> = (0..kept.len()).filter(|&p| group[p] == name).collect();
        let mut newest = places.clone();
        // Stable: facts of one date keep the order the search gave them. A
        // replaced fact never takes a place from a live one.
        newest.sort_by_key(|&p| (at(p).replaced, std::cmp::Reverse(at(p).as_of)));
        if steps.drop_older
            && let Some(&first) = newest.first()
        {
            let older = |p: &usize| !at(*p).replaced && at(*p).as_of < at(first).as_of;
            left_out.extend(newest.iter().copied().filter(older));
            newest.retain(|p| !older(p));
        }
        for (place, p) in places.into_iter().zip(newest) {
            out[place] = Some(p);
        }
    }

    let ask = asked_for(asked);
    let asked_words = |t: &HashSet<String>| -> HashSet<String> {
        let stems = t.iter().map(|w| stem(w).to_string());
        stems.filter(|w| ask.contains(w)).collect()
    };
    let holds: Vec<HashSet<String>> = terms.iter().map(asked_words).collect();
    let mut given: Vec<usize> = Vec::new();
    for p in out.into_iter().flatten() {
        let told_newer = |&q: &usize| {
            !at(q).turn
                && at(q).as_of >= at(p).as_of
                && share(&terms[p], &terms[q]) >= steps.older_out
                && (terms[p].len() >= SHORT || holds[p].is_subset(&holds[q]))
        };
        if steps.older_out > 0.0 && !at(p).turn && given.iter().any(told_newer) {
            left_out.push(p);
        } else {
            given.push(p);
        }
    }
    let found_at = |places: Vec<usize>| places.into_iter().map(|p| kept[p]).collect();
    (found_at(given), found_at(left_out))
}

/// Of the records a recall would give, best first, those that are near enough to the
/// question, in the same order. `farther` says by how much a record's cosine distance to the question is
/// more than that of the nearest one, or nothing if the search by meaning did not give
/// it; `by_words` is its place in the search by words, the first being 0. If fewer than
/// [`LEAST`] are near enough, the first ones are given.
pub fn near_enough(
    given: Vec<usize>,
    farther: impl Fn(usize) -> Option<f64>,
    by_words: impl Fn(usize) -> Option<usize>,
    steps: &Steps,
) -> Vec<usize> {
    if steps.far_out <= 0.0 {
        return given;
    }
    let stays = |i: usize| {
        farther(i).is_some_and(|by| by <= steps.far_out) || by_words(i).is_some_and(|place| place < steps.first_words)
    };
    let near: Vec<usize> = given.iter().copied().filter(|&i| stays(i)).collect();
    if near.len() < LEAST {
        given.into_iter().take(LEAST).collect()
    } else {
        near
    }
}

/// The most characters a piece of a record has. A longer one is split at its last
/// space from [`SPLIT_FROM`] on.
const PIECE: usize = 400;
const SPLIT_FROM: usize = 200;

/// Where the character number `n` of a text begins; its end if it has fewer.
fn offset(text: &str, n: usize) -> usize {
    text.char_indices().nth(n).map_or(text.len(), |(at, _)| at)
}

/// A text in pieces. One ends after `.`, `;`, `!` or `?` with a space behind it,
/// and at the end of a line; the space between two pieces is in neither.
fn pieces(text: &str) -> Vec<&str> {
    let mut whole = Vec::new();
    let (mut from, mut at, mut before) = (0, 0, ' ');
    while let Some(c) = text[at..].chars().next() {
        let gap = |c: char| match before {
            '.' | ';' | '!' | '?' => c.is_whitespace(),
            _ => c == '\n',
        };
        if gap(c) {
            whole.push(&text[from..at]);
            at = text.len() - text[at..].trim_start_matches(gap).len();
            from = at;
            before = ' ';
        } else {
            at += c.len_utf8();
            before = c;
        }
    }
    whole.push(&text[from..]);

    let mut out = Vec::new();
    for mut piece in whole {
        loop {
            let most = offset(piece, PIECE);
            if most == piece.len() {
                break;
            }
            let least = offset(piece, SPLIT_FROM);
            let end = piece[least..most].rfind(' ').map_or(most, |i| least + i);
            out.push(&piece[..end]);
            piece = &piece[end..];
        }
        if !piece.trim().is_empty() {
            out.push(piece);
        }
    }
    out
}

/// At most `most` characters of a text, chosen by the question: its first piece,
/// and then the pieces that hold the question's words, while they fit. A word
/// counts for less the more pieces hold it. The pieces keep the order of the
/// text, with ` … ` where something between two of them is missing.
pub fn passage(text: &str, asked: &str, most: usize) -> String {
    let pieces = pieces(text);
    let ask = asked_for(asked);
    let asked_words = |piece: &&str| -> BTreeSet<String> {
        let stems = words(piece).map(|w| stem(&w).to_string());
        stems.filter(|w| ask.contains(w)).collect()
    };
    let holds: Vec<BTreeSet<String>> = pieces.iter().map(asked_words).collect();
    let mut held_by: HashMap<&str, usize> = HashMap::new();
    for word in holds.iter().flatten() {
        *held_by.entry(word).or_default() += 1;
    }
    let mut best: Vec<(f64, usize)> = Vec::new();
    for (i, held) in holds.iter().enumerate().skip(1) {
        if !held.is_empty() {
            let worth: f64 = held.iter().map(|w| 1.0 / held_by[w.as_str()] as f64).sum();
            // Of two worth the same, the earlier one.
            best.push((worth + 1e-6 * (pieces.len() - i) as f64, i));
        }
    }
    best.sort_by(|a, b| b.0.total_cmp(&a.0));

    let chars = |i: usize| pieces[i].chars().count();
    let mut used = pieces.first().map_or(0, |_| chars(0).min(most));
    let mut kept = BTreeSet::new();
    for (_, i) in best {
        // Three characters for what stands between two pieces.
        if used + chars(i) + 3 <= most {
            kept.insert(i);
            used += chars(i) + 3;
        }
    }
    let mut out = pieces.first().map_or(String::new(), |p| p.to_string());
    let mut last = 0;
    for i in kept {
        out.push_str(if i > last + 1 { " … " } else { " " });
        out.push_str(pieces[i]);
        last = i;
    }
    out.truncate(offset(&out, most));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps with nothing left out.
    const ALL: Steps = Steps {
        depth: DEPTH,
        same_thing: 0.4,
        drop_older: false,
        older_out: 0.0,
        far_out: 0.0,
        first_words: 0,
    };

    /// The order of a recall that leaves nothing out.
    fn order(found: &[Candidate<'_>]) -> Vec<usize> {
        let (order, left_out) = super::order(found, "pump", &ALL);
        assert!(left_out.is_empty());
        order
    }

    /// What a recall gives and what it leaves out.
    fn sifted(found: &[Candidate<'_>], asked: &str) -> (Vec<usize>, Vec<usize>) {
        super::order(found, asked, &Steps::default())
    }

    #[test]
    fn a_test_call_sets_the_depth_and_what_counts_as_the_same_thing() {
        let found = [
            c(false, 1, "the pump in the cellar runs dry"),
            c(false, 5, "a meter hangs in the hall"),
            c(false, 9, "the pump in the cellar runs wet"),
        ];
        let with = |depth, same_thing| {
            let steps = Steps {
                depth,
                same_thing,
                ..ALL
            };
            super::order(&found, "pump", &steps).0
        };
        assert_eq!(with(20, 0.4), vec![2, 1, 0]);
        // Three of five words are shared.
        assert_eq!(with(20, 0.6), vec![2, 1, 0]);
        assert_eq!(with(20, 0.61), vec![0, 1, 2]);
        assert_eq!(with(2, 0.4), vec![0, 1]);
    }

    #[test]
    fn a_test_call_leaves_out_the_older_of_two_live_facts_on_one_thing() {
        let found = [
            c(false, 1, "the pump in the cellar runs dry"),
            c(false, 5, "a meter hangs in the hall"),
            c(false, 9, "the pump in the cellar runs wet"),
            c(false, 9, "the pump in the cellar runs hot"),
            c(true, 0, "the pump in the cellar runs cold"),
        ];
        let steps = Steps {
            drop_older: true,
            ..ALL
        };
        // Two of one date both stay, and so does a replaced one: only a question
        // for the history has it.
        assert_eq!(super::order(&found, "pump", &steps), (vec![2, 1, 3, 4], vec![0]));
        assert_eq!(super::order(&[], "pump", &steps), (vec![], vec![]));
    }

    #[test]
    fn a_record_far_from_the_question_is_left_out() {
        // Records 0 to 4; the search by meaning did not give the fourth and the fifth.
        let farther = |i: usize| [Some(0.0), Some(0.08), Some(0.081), None, None][i];
        let given = || vec![4, 2, 1, 3, 0];
        let with = |words: &[usize], far_out, first_words| {
            let steps = Steps {
                far_out,
                first_words,
                ..ALL
            };
            let place = |i: usize| words.iter().position(|&w| w == i);
            near_enough(given(), farther, place, &steps)
        };
        assert_eq!(with(&[], 0.08, 2), [1, 0]);
        // The first two by words stay, the third does not; the order is the same.
        assert_eq!(with(&[3, 2, 4], 0.08, 2), [2, 1, 3, 0]);
        assert_eq!(with(&[3, 2, 4], 0.08, 0), [1, 0]);
        assert_eq!(with(&[], 0.09, 2), [2, 1, 0]);
        // Only one is near enough: the first two are given, near or not.
        assert_eq!(with(&[], 0.01, 2), [4, 2]);
        // Switched off.
        assert_eq!(with(&[], 0.0, 0), given());
        assert_eq!(near_enough(given(), farther, |_| None, &Steps::default()), given());
        let none = near_enough(vec![], farther, |_| None, &Steps { far_out: 0.08, ..ALL });
        assert!(none.is_empty());
    }

    fn c(replaced: bool, as_of: i64, text: &str) -> Candidate<'_> {
        Candidate {
            replaced,
            turn: false,
            as_of,
            text,
        }
    }

    #[test]
    fn a_fact_is_left_out_for_a_newer_one_that_shares_enough_words() {
        let dry = "the cellar pump runs dry at night";
        // Two of six words are shared with it, two of eight, and none.
        let stands = "a pump stands in the cellar";
        let house = "one cellar of the house has a pump and a lamp";
        let meter = "a meter hangs in the hall";
        let found = [
            c(false, 9, dry),
            c(false, 1, stands),
            c(false, 1, house),
            c(false, 5, meter),
        ];
        assert_eq!(sifted(&found, "pump"), (vec![0, 3], vec![1, 2]));
        assert_eq!(super::order(&found, "pump", &ALL), (vec![0, 1, 2, 3], vec![]));
        // One of the same date goes too; an older one leaves nothing out.
        let even = [c(false, 2, dry), c(false, 2, stands)];
        assert_eq!(sifted(&even, "pump"), (vec![0], vec![1]));
        let late = [c(false, 1, dry), c(false, 2, stands)];
        assert_eq!(sifted(&late, "pump"), (vec![0, 1], vec![]));
    }

    #[test]
    fn a_short_fact_stays_when_the_newer_one_lacks_a_word_of_the_question() {
        let lamp = "the made-up lamp is on the fifth made-up node";
        let candle = "a made-up candle is on the first made-up node";
        // Five words each, and `more` words that both have.
        let asked = |question, more: &str| {
            let (lamp, candle) = (format!("{lamp} {more}"), format!("{candle} {more}"));
            sifted(&[c(false, 1, &lamp), c(false, 9, &candle)], question)
        };
        let lamps = "which node are the made-up lamps on?";
        assert_eq!(asked(lamps, ""), (vec![1, 0], vec![]));
        assert_eq!(asked("a made-up node", ""), (vec![1], vec![0]));
        // A long one goes: its words are enough to tell what it is about.
        let more = "copper valve tank meter boiler stair door wall roof floor gate hall garden pipe";
        assert_eq!(asked(lamps, more), (vec![1, 0], vec![]));
        let more = format!("{more} chimney");
        assert_eq!(asked(lamps, &more), (vec![1], vec![0]));
    }

    #[test]
    fn a_turn_of_a_session_is_neither_left_out_nor_a_reason_to_leave_one_out() {
        let text = "the pump in the cellar runs dry";
        let turn = |as_of| Candidate {
            turn: true,
            ..c(false, as_of, text)
        };
        let found = [c(false, 9, text), turn(1)];
        assert_eq!(sifted(&found, "pump"), (vec![0, 1], vec![]));
        let found = [turn(9), c(false, 1, text)];
        assert_eq!(sifted(&found, "pump"), (vec![0, 1], vec![]));
    }

    /// What a second program with the same rule gives for each, character by character.
    #[test]
    fn a_long_record_is_shortened_as_it_was_measured() {
        #[derive(serde::Deserialize)]
        struct Case {
            question: String,
            cap: usize,
            text: String,
            want: String,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!("../testdata/passage-cases.json")).expect("cases");
        assert_eq!(cases.len(), 60);
        for (i, case) in cases.iter().enumerate() {
            let got = passage(&case.text, &case.question, case.cap);
            assert_eq!(got, case.want, "case {i}");
        }
    }

    #[test]
    fn a_passage_has_the_first_piece_and_those_with_the_questions_words() {
        let text = "The boiler is old. It was painted twice.\nThe pump runs at night; \
                    the lamp does not! Nobody knows why.";
        let of = |asked: &str, most| passage(text, asked, most);
        let pump = "The boiler is old. … The pump runs at night;";
        assert_eq!(of("when do the pumps run?", 60), pump);
        let lamp = "The boiler is old. … the lamp does not!";
        assert_eq!(of("the lamp", 60), lamp);
        // Two pieces side by side have a space between them.
        let both = "The boiler is old. It was painted twice. The pump runs at night;";
        assert_eq!(of("painted pump", 70), both);
        // No word of the question, no room, and less room than the first piece.
        assert_eq!(of("zebra", 60), "The boiler is old.");
        assert_eq!(of("pump", 20), "The boiler is old.");
        assert_eq!(of("pump", 10), "The boiler");
        assert_eq!(passage("", "pump", 10), "");
        assert_eq!(passage(" \n ", "pump", 10), "");
        assert_eq!(passage("né lamp", "lamp", 2), "né");
    }

    #[test]
    fn a_long_piece_is_split_at_a_space() {
        let lens = |t: &str| -> Vec<usize> {
            let pieces = pieces(t);
            pieces.iter().map(|p| p.chars().count()).collect()
        };
        let (e, b, c) = ("é".repeat(250), "b".repeat(100), "c".repeat(100));
        assert_eq!(lens(&format!("{e} {b} {c}")), [351, 101]);
        // No space from 200 on: in the middle of the word.
        assert_eq!(lens(&"é".repeat(900)), [400, 400, 100]);
        assert_eq!(lens(&"é".repeat(400)), [400]);
        assert_eq!(
            pieces("v1.5 is one. \n two\n\n  three"),
            ["v1.5 is one.", "two", "  three"]
        );
    }

    #[test]
    fn the_newer_of_two_facts_on_one_thing_takes_the_better_place() {
        let found = [
            c(false, 1, "the pump in the cellar runs dry"),
            c(false, 5, "a meter hangs in the hall"),
            c(false, 9, "the pump in the cellar runs wet"),
        ];
        assert_eq!(order(&found), vec![2, 1, 0]);
    }

    #[test]
    fn a_replaced_fact_goes_behind_every_live_one() {
        let found = [
            c(true, 9, "the pump in the cellar runs dry"),
            c(false, 1, "the pump in the cellar runs wet"),
            c(false, 1, "a meter hangs in the hall"),
        ];
        assert_eq!(order(&found), vec![1, 2, 0]);
    }

    #[test]
    fn facts_on_different_things_keep_the_order_of_the_search() {
        let found = [
            c(false, 1, "the valve on the roof sticks"),
            c(false, 9, "a meter hangs in the hall"),
        ];
        assert_eq!(order(&found), vec![0, 1]);
    }

    #[test]
    fn no_more_than_the_depth_comes_back() {
        let texts: Vec<String> = (0..DEPTH + 5).map(|i| format!("made{i} up{i}")).collect();
        let found: Vec<Candidate<'_>> = texts.iter().map(|t| c(false, 0, t)).collect();
        assert_eq!(order(&found), (0..DEPTH).collect::<Vec<_>>());
    }

    #[test]
    fn a_question_loses_its_stopwords_unless_that_is_all_it_has() {
        assert_eq!(question("Which pump is in the CELLAR?"), "pump cellar");
        assert_eq!(question("what is it"), "what is it");
    }
}
