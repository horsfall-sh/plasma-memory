// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Pieces of a fact, each with a vector of its own beside the vector of the whole. A long fact is then also
//! found by one of its sentences.
//!
//! - **Numbers only.** A piece is a row of `fact_vectors` under its fact's number,
//!   piece 1 and up; the whole is piece 0. Its text is cut from the fact's text
//!   whenever it is needed, and is kept nowhere.
//! - **A name of its own.** The rows stand under the model's name with the rule of
//!   the cut behind it, so what reads whole vectors sees no piece.
//! - **A fact of one piece has no row here**: its whole vector is that piece.

use crate::nearest;
use crate::sqlstore::{self, Db, Fault};
use std::collections::{HashMap, HashSet};

/// Sentences are joined while the piece stays under this many characters.
const PIECE_CHARS: usize = 400;

/// The text of each piece. Cut after `.`, `;`, `!` or `?` with white space behind
/// it and at line ends, then joined again up to the size. No sentence is cut.
pub fn parts(text: &str) -> Vec<String> {
    joined(&sentences(text), PIECE_CHARS).unwrap_or_else(|| vec![text.to_string()])
}

/// White space after the end of a sentence belongs to no sentence, nor do line
/// ends. Any other white space stays, as it was written.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut from, mut before) = (0, None);
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let after_end = c.is_whitespace() && matches!(before, Some('.' | ';' | '!' | '?'));
        if after_end || c == '\n' {
            out.push(&text[from..at]);
            let goes_on = |c: char| {
                if after_end { c.is_whitespace() } else { c == '\n' }
            };
            from = at + c.len_utf8();
            before = Some(c);
            while let Some((at, c)) = chars.next_if(|&(_, c)| goes_on(c)) {
                from = at + c.len_utf8();
                before = Some(c);
            }
        } else {
            before = Some(c);
        }
    }
    out.push(&text[from..]);
    out
}

/// `None` if there is nothing but white space.
fn joined(sentences: &[&str], size: usize) -> Option<Vec<String>> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for s in sentences {
        let long = s.chars().count();
        match out.last_mut() {
            Some((piece, chars)) if *chars + long < size => {
                piece.push(' ');
                piece.push_str(s);
                *chars += 1 + long;
            }
            _ if s.trim().is_empty() => {}
            _ => out.push(((*s).to_string(), long)),
        }
    }
    (!out.is_empty()).then(|| out.into_iter().map(|(piece, _)| piece).collect())
}

/// The name the pieces' vectors stand under, from that of the whole ones.
pub fn model(whole: &str) -> String {
    format!("{whole}/p{PIECE_CHARS}")
}

/// The pieces that need a vector, by number: none for a fact of one piece.
pub fn of(text: &str) -> Vec<(i64, String)> {
    let parts = parts(text);
    if parts.len() < 2 {
        return Vec::new();
    }
    (1..).zip(parts).collect()
}

/// Which pieces of these facts have a vector, by the fact's id. The two levels of
/// a piece are written together, so the short one is looked for.
pub async fn there<D: Db>(
    db: &D,
    ids: &[&str],
    whole_model: &str,
    dims: usize,
) -> Result<HashMap<String, HashSet<i64>>, Fault> {
    let mut out: HashMap<String, HashSet<i64>> = HashMap::new();
    for row in sqlstore::vectors_of(db, ids, nearest::COARSE, &model(whole_model)).await? {
        if row.vector.len() == dims {
            out.entry(row.id).or_default().insert(row.piece);
        }
    }
    Ok(out)
}

/// What a fact has when a save comes back to it: the numbers of its whole vector,
/// and the pieces that have none.
#[derive(Debug, Default, PartialEq)]
pub struct Held {
    pub whole: Option<Vec<f32>>,
    pub missing: Vec<(i64, String)>,
}

/// [`Held`] of the record `id`. One that this store does not have with this text,
/// or that is hidden, has nothing and lacks no piece.
pub async fn held<D: Db>(db: &D, id: &str, text: &str, whole_model: &str, dims: usize) -> Result<Held, Fault> {
    let hash = sqlstore::text_hash(text);
    let fact = sqlstore::fact(db, id).await?;
    if !fact.is_some_and(|f| f.text_hash == hash && !f.is_hidden()) {
        return Ok(Held::default());
    }
    let whole = sqlstore::vectors_of(db, &[id], nearest::FINE, whole_model).await?;
    let whole = whole.iter().find(|r| r.piece == 0);
    let numbers = whole.and_then(|r| nearest::floats(&r.vector, r.dims));
    let made = there(db, &[id], whole_model, dims).await?.remove(id);
    let made = made.unwrap_or_default();
    let mut missing = of(text);
    missing.retain(|(piece, _)| !made.contains(piece));
    Ok(Held {
        whole: numbers.filter(|n| n.len() == dims),
        missing,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sqlstore::tests::{Lite, run, store};
    use crate::sqlstore::{Among, CLAIMED, Line, NewFact};

    const MODEL: &str = "a-model/00000000";
    const NUMBERS: [f32; 3] = [0.1, 0.2, 0.3];

    fn cut(text: &str, size: usize) -> Vec<String> {
        joined(&sentences(text), size).unwrap_or_else(|| vec![text.to_string()])
    }

    /// A text of `n` pieces, each with a word of its own.
    pub fn long_text(n: usize) -> String {
        let piece = |i| format!("made-up piece {i} {}.", "x".repeat(380));
        (1..=n).map(piece).collect::<Vec<_>>().join(" ")
    }

    fn saved(lite: &Lite, id: &str, text: &str) {
        let new = NewFact {
            id,
            scope: "garden",
            kind: "finding",
            text,
            subject: "",
            relation: "",
            skey: "",
            concerns: "",
            source: "",
            as_of: 0,
            confidence: 1.0,
            extra: "{}",
            older: &[],
        };
        let line = Line {
            at: 5,
            who: "ada",
            proof: CLAIMED,
            kid: "",
            door: "token",
            ledger_id: "",
            why: "",
        };
        run(sqlstore::save(lite, &new, &line, |_| Ok(()))).expect("a save");
    }

    /// What a second program with the same rule gives for the same texts.
    #[test]
    fn a_text_is_cut_at_the_ends_of_its_sentences() {
        let short = "One made-up fact. It has two sentences.";
        assert_eq!(cut(short, 400), [short]);
        let mix = "First; second! Third?  Fourth.\n\nFifth line\n\n  sixth line. v1.2 stays; e.g.x too";
        let want = [
            "First; second!",
            "Third? Fourth.",
            "Fifth line",
            "  sixth line.",
            "v1.2 stays;",
            "e.g.x too",
        ];
        assert_eq!(cut(mix, 20), want);
        assert_eq!(cut("   \n ", 400), ["   \n "]);
        assert_eq!(cut("\n\nabc. \n def\n", 8), ["abc. def"]);
        let lines = "one \n\n two.\n\nthree.\t\tfour";
        assert_eq!(cut(lines, 6), ["one ", " two.", "three.", "four"]);
    }

    #[test]
    fn the_size_counts_characters_and_a_long_sentence_stays_whole() {
        let lengths = |text: &str| -> Vec<usize> { cut(text, 400).iter().map(|p| p.chars().count()).collect() };
        let two = |a: usize, b: usize| format!("{}. {}. c", "a".repeat(a), "b".repeat(b));
        assert_eq!(lengths(&two(198, 199)), [400, 1]);
        assert_eq!(lengths(&two(199, 199)), [200, 202]);
        assert_eq!(lengths(&format!("{} y. z", "x".repeat(450))), [453, 1]);
        let wide = format!("{}. {}.\nEnd", "ä".repeat(250), "ö".repeat(140));
        assert_eq!(lengths(&wide), [397]);
    }

    #[test]
    fn a_fact_of_one_piece_needs_no_vector_of_its_own_for_it() {
        assert!(of("One made-up fact. It has two sentences.").is_empty());
        let three = of(&long_text(3));
        let numbers: Vec<i64> = three.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert!(three[1].1.starts_with("made-up piece 2 "));
        assert_ne!(model(MODEL), MODEL);
        assert_ne!(model(MODEL), model("b-model/00000000"));
    }

    #[test]
    fn a_save_that_was_cut_off_between_two_pieces_goes_on_with_the_ones_not_there() {
        let lite = store();
        let text = long_text(3);
        saved(&lite, "a", &text);
        let held = |text: &str| run(held(&lite, "a", text, MODEL, 3)).expect("a look");
        assert_eq!(held(&text).whole, None);
        assert_eq!(held(&text).missing, of(&text));

        let pieces = model(MODEL);
        let whole = (0, MODEL, &NUMBERS[..]);
        let second = (2, pieces.as_str(), &NUMBERS[..]);
        let put = run(crate::writes::vectors(&lite, "a", &text, &[whole, second]));
        assert_eq!(put, Ok(true));
        let now = held(&text);
        assert_eq!(now.whole, Some(NUMBERS.to_vec()));
        let numbers: Vec<i64> = now.missing.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1, 3]);

        // Another model, another length, another text: nothing of it counts.
        assert_eq!(run(super::held(&lite, "a", &text, "b", 3)).expect("a look").whole, None);
        assert_eq!(
            run(super::held(&lite, "a", &text, MODEL, 4)).expect("a look").whole,
            None
        );
        assert_eq!(held("another text"), Held::default());
        let hide = "UPDATE facts SET hidden_at = 9 WHERE id = 'a'";
        lite.conn.execute(hide, []).expect("a hidden fact");
        assert_eq!(held(&text), Held::default());
    }

    /// A fact's vectors: that of the whole, then one for each piece.
    fn give(lite: &Lite, id: &str, text: &str, whole: [f32; 3], pieces: &[[f32; 3]]) {
        let name = model(MODEL);
        let mut given = vec![(0, MODEL, &whole[..])];
        given.extend((1..).zip(pieces).map(|(n, p)| (n, name.as_str(), &p[..])));
        assert_eq!(run(crate::writes::vectors(lite, id, text, &given)), Ok(true));
    }

    /// The ids of both lists for the question `[1, 0, 0]`.
    fn found(lite: &Lite, among: Among) -> Option<(Vec<String>, Vec<String>)> {
        let name = model(MODEL);
        let models = (MODEL, name.as_str());
        let near = sqlstore::near_facts(lite, "garden", among, models, &[1.0, 0.0, 0.0], 10);
        let lists = run(near).expect("a search")?;
        Some((lists.whole, lists.pieces))
    }

    fn change(lite: &Lite, sql: &str) {
        assert_eq!(lite.conn.execute(sql, []), Ok(1), "{sql}");
    }

    #[test]
    fn a_long_fact_is_found_by_its_nearest_piece() {
        let lite = store();
        assert_eq!(found(&lite, Among::Live), None);
        let long = long_text(3);
        saved(&lite, "long", &long);
        saved(&lite, "short", "a made-up lamp");
        // The question is far from the whole and close to the third piece.
        let far = [0.1, 1.0, 0.0];
        give(&lite, "long", &long, far, &[far, far, [1.0, 0.1, 0.0]]);
        give(&lite, "short", "a made-up lamp", [1.0, 0.5, 0.0], &[]);
        let ids = |all: [&str; 2]| all.map(String::from).to_vec();
        let want = (ids(["short", "long"]), ids(["long", "short"]));
        assert_eq!(found(&lite, Among::Live), Some(want));
    }

    /// The store compares. Here every fact is compared by the book, and both lists must
    /// hold the same facts in the same order, with the later of two equally near first.
    #[test]
    fn the_store_finds_what_a_plain_comparison_finds() {
        let lite = store();
        let made = |seed: f32| [1.0, 2.0, 3.0].map(|k: f32| (seed * k * 1.7).sin());
        let question = [0.3, -0.9, 0.4];
        let score = |v: &[f32; 3]| nearest::likeness(&question, v).expect("comparable");
        let (mut wholes, mut pieces) = (Vec::new(), Vec::new());
        for n in 0..70_u8 {
            let (id, text) = (format!("fact-{n}"), format!("a made-up lamp {n}"));
            // The last ten have the vectors of ten before them.
            let seed = f32::from(if n < 60 { n } else { n - 30 });
            let whole = made(seed + 1.0);
            let cut = [100.0, 200.0, 300.0].map(|from| made(from + seed));
            let cut = if n % 2 == 0 { &cut[..] } else { &[] };
            saved(&lite, &id, &text);
            give(&lite, &id, &text, whole, cut);
            let best = cut.iter().map(score).reduce(f64::max);
            wholes.push((score(&whole), n, id.clone()));
            pieces.push((best.unwrap_or(score(&whole)), n, id));
        }
        let first = |mut all: Vec<(f64, u8, String)>| -> Vec<String> {
            all.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
            all.into_iter().take(30).map(|f| f.2).collect()
        };
        let by_id = wholes.iter().map(|f| (f.2.clone(), f.0));
        let scores: HashMap<String, f64> = by_id.collect();
        let (wholes, pieces) = (first(wholes), first(pieces));
        assert_ne!(wholes, pieces);
        let name = model(MODEL);
        let near = |models: (&str, &str)| {
            let near = sqlstore::near_facts(&lite, "garden", Among::Live, models, &question, 30);
            run(near).expect("a search").expect("two lists")
        };
        let got = near((MODEL, &name));
        assert_eq!((&got.whole, &got.pieces), (&wholes, &pieces));
        let book = |id: &String| scores[id.as_str()];
        let far = |(id, alike): (&String, &f64)| (book(id) - alike).abs();
        assert_eq!(got.alike.len(), got.whole.len());
        assert!(got.whole.iter().zip(&got.alike).map(far).all(|d| d < 1e-5));
        // Without a name for the pieces there is no list of them.
        let got = near((MODEL, ""));
        assert_eq!((got.whole, got.pieces), (wholes, Vec::new()));
    }

    #[test]
    fn a_fact_whose_pieces_are_not_made_yet_counts_with_its_whole_vector() {
        let lite = store();
        let long = long_text(2);
        saved(&lite, "long", &long);
        give(&lite, "long", &long, NUMBERS, &[]);
        let once = vec!["long".to_string()];
        let want = (once.clone(), once);
        assert_eq!(found(&lite, Among::Live), Some(want));
    }

    #[test]
    fn a_replaced_or_hidden_fact_is_not_found_by_a_piece() {
        let lite = store();
        let long = long_text(2);
        saved(&lite, "gone", &long);
        saved(&lite, "stays", "a made-up lamp");
        give(&lite, "gone", &long, NUMBERS, &[[1.0, 0.0, 0.0]; 2]);
        give(&lite, "stays", "a made-up lamp", [0.0, 1.0, 0.0], &[]);
        let ids = |all: &[&str]| -> Vec<String> { all.iter().map(|i| (*i).into()).collect() };
        let both = ids(&["gone", "stays"]);
        assert_eq!(found(&lite, Among::Live), Some((both.clone(), both.clone())));

        change(&lite, "UPDATE facts SET retired_at = 9 WHERE id = 'gone'");
        let one = ids(&["stays"]);
        assert_eq!(found(&lite, Among::Live), Some((one.clone(), one.clone())));
        // A recall of the history has it still, by its piece as well.
        assert_eq!(found(&lite, Among::All), Some((both.clone(), both)));

        change(&lite, "UPDATE facts SET hidden_at = 9 WHERE id = 'gone'");
        assert_eq!(found(&lite, Among::All), Some((one.clone(), one)));
    }

    #[test]
    fn a_piece_of_a_text_the_fact_no_longer_has_is_not_compared() {
        let lite = store();
        let long = long_text(2);
        saved(&lite, "a", &long);
        give(&lite, "a", &long, [0.0, 1.0, 0.0], &[[1.0, 0.0, 0.0]; 2]);
        change(&lite, "UPDATE facts SET text_hash = 'new' WHERE id = 'a'");
        assert_eq!(found(&lite, Among::All), None);
    }
}
