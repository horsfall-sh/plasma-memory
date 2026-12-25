// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The nightly check of the vectors: it finds the records whose vector is not
//! proper, or one of whose pieces has none, and gives each what it lacks. A save
//! whose vector did not come in time gets it here.
//!
//! - **It writes vectors and one line a night**, never a text, an owner or a date.
//! - **A page at a time**, by the store's own numbers, so a night that is cut
//!   off loses nothing. Every call says how many texts the model may get.
//! - **A vector is kept as soon as it is there**, so a call that is cut off
//!   loses the one text it was at.
//! - **A model that gives nothing ends the page.** The next one starts after
//!   the fact it was asked for.
//! - **No text leaves**: ids, codes and counts.
//!
//! It has a door and a token of its own: with the setting `check_door` empty,
//! `/check` is a path that does not exist. No tool reaches it.

use crate::config::{CHECKER, from_hex, same};
use crate::reply::{self, Reply, json_resp, said};
use crate::spindb::SpinDb;
use crate::sqlstore::{self, CLAIMED, Db, Fact, Fault, Flaw, Line};
use crate::{MAX_BODY_BYTES, now_secs, pieces, settings};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use spin_sdk::http::{Request, StatusCode};
use std::collections::BTreeMap;
use std::time::Duration;

pub const PATH: &str = "/check";
pub const HEADER: &str = "x-memory-check";

/// The facts in one page, and the most texts one call may send to the model.
const PAGE: i64 = 200;
const MOST_TEXTS: usize = 16;
/// A fact that is begun gets all it lacks, past the call's number too, but no
/// more than this many texts of it are sent in one call.
const MOST_OF_ONE: usize = 64;
/// How long the model has for one text.
const TEXT_WAIT: Duration = Duration::from_secs(10);

const DOOR: &str = "check";

/// Why a fact keeps its fault: the call only looks; it has more pieces than one
/// call makes; the model gave no vector; the fact was hidden, or got another
/// text, while the model worked.
const NOT_ASKED: &str = "not_asked";
const LIMIT: &str = "limit";
const NO_VECTOR: &str = "model";
const CHANGED: &str = "changed";

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Op {
    /// One page of facts, from the one after number `after` on. Those with a
    /// fault are mended until `texts` texts were sent; with 0 they are only named.
    Mend { after: i64, texts: usize },
    /// The night is over: its numbers go into the audit, and those of the night
    /// before come back.
    Done { found: i64, fixed: i64, left: i64 },
}

/// Whether the door opens: its setting holds the hash of a token, and the one
/// header of the request holds that token.
fn open(setting: &str, shown: &[Option<String>]) -> bool {
    let (Some(kept), [Some(token)]) = (from_hex(setting), shown) else {
        return false;
    };
    same(&Sha256::digest(token.as_bytes()).into(), &kept)
}

/// The answer to a request at [`PATH`], or `None` where the door is shut.
/// `shown` is each value of the header [`HEADER`], `None` for one that is not text.
pub async fn answer(req: Request, shown: &[Option<String>]) -> Option<Reply> {
    let setting = settings::optional("check_door").await.unwrap_or_else(|e| {
        eprintln!("settings: {e}");
        String::new()
    });
    if !open(&setting, shown) {
        return None;
    }
    let refuse = |status, why: &str| Some(said(status, why));
    let body = match Limited::new(req.into_body(), MAX_BODY_BYTES).collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) if e.is::<LengthLimitError>() => {
            return refuse(StatusCode::PAYLOAD_TOO_LARGE, "body too large");
        }
        Err(_) => return refuse(StatusCode::BAD_REQUEST, "body read error"),
    };
    let Ok(op) = serde_json::from_slice::<Op>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "not a call of this door");
    };
    if matches!(op, Op::Mend { texts, .. } if texts > MOST_TEXTS) {
        return refuse(StatusCode::BAD_REQUEST, "too many texts for one call");
    }
    Some(match act(op).await {
        Ok(v) => json_resp(&v),
        Err(e) => said(StatusCode::BAD_GATEWAY, &e),
    })
}

fn new_fault(fault: Fault) -> String {
    reply::fault("the check stopped", &fault)
}

async fn act(op: Op) -> Result<Value, String> {
    let db = SpinDb::open().await.map_err(new_fault)?;
    sqlstore::init(&db).await.map_err(new_fault)?;
    match op {
        Op::Mend { after, texts } => {
            let model = settings::vector_model().await?;
            let pass = Pass {
                after,
                texts,
                model: &model,
                dims: settings::dims().await?,
            };
            let ask = async |_: &str, _: i64, text: &str| from_model(text).await;
            mend(&db, &pass, ask).await
        }
        Op::Done { found, fixed, left } => night(&db, now_secs(), [found, fixed, left]).await,
    }
}

/// What the model gives for a record's text, or for a piece of it.
async fn from_model(text: &str) -> Option<Vec<f32>> {
    let made = async { settings::vector_in(TEXT_WAIT, &settings::doc_text(text).await?).await };
    made.await.inspect_err(|e| eprintln!("vector check: {e}")).ok()
}

/// Which facts a page is of, and what their vectors must be like.
struct Pass<'a> {
    after: i64,
    /// The most texts for the model, or 0 to look only.
    texts: usize,
    model: &'a str,
    dims: usize,
}

/// One page. `make` gives the numbers for a record's id, the number of a piece
/// (0 for the whole) and its text. The answer says where the next page starts
/// (`next`, null after the last fact), how many facts were looked at, the faults
/// by name, how many texts the model was sent, how many facts are mended, and each
/// one that is not, with the reason. Replaced facts are in it as well: a recall of
/// the history gives them, and a change of the model must reach them too.
async fn mend<D: Db>(
    db: &D,
    pass: &Pass<'_>,
    make: impl AsyncFn(&str, i64, &str) -> Option<Vec<f32>>,
) -> Result<Value, String> {
    let Pass {
        after,
        texts,
        model,
        dims,
    } = *pass;
    let page = sqlstore::check_vectors(db, after, PAGE, true, model, dims)
        .await
        .map_err(new_fault)?;
    let ids: Vec<&str> = page.iter().map(|one| one.id.as_str()).collect();
    let there = pieces::there(db, &ids, model, dims).await.map_err(new_fault)?;
    let mut found: BTreeMap<&str, i64> = BTreeMap::new();
    let mut left: Vec<Value> = Vec::new();
    let (mut looked, mut sent, mut fixed, mut last) = (0, 0, 0, after);
    let mut ended = false;
    for one in &page {
        if ended || (texts > 0 && sent >= texts) {
            break;
        }
        looked += 1;
        last = one.n;
        let fact = sqlstore::fact(db, &one.id)
            .await
            .map_err(new_fault)?
            .filter(|f| !f.is_hidden());
        // Only the text says how many pieces there must be.
        let mut missing = fact.as_ref().map(|f| pieces::of(&f.text)).unwrap_or_default();
        if let Some(there) = there.get(&one.id) {
            missing.retain(|(piece, _)| !there.contains(piece));
        }
        let lacks = (!missing.is_empty()).then_some(Flaw::Pieces);
        let Some(flaw) = one.flaw.or(lacks) else {
            continue;
        };
        *found.entry(flaw.name()).or_insert(0) += 1;
        let keeps = match &fact {
            _ if texts == 0 => Some(NOT_ASKED),
            None => Some(CHANGED),
            Some(fact) => {
                let whole = one.flaw.map(|_| (0, fact.text.as_str()));
                let missing = missing.iter().map(|(piece, text)| (*piece, text.as_str()));
                let wanted: Vec<(i64, &str)> = whole.into_iter().chain(missing).collect();
                give(db, fact, model, &wanted, &make, &mut sent).await?
            }
        };
        ended = keeps == Some(NO_VECTOR);
        match keeps {
            Some(why) => left.push(json!([one.id, flaw.name(), why])),
            None => fixed += 1,
        }
    }
    let more = looked < page.len() || page.len() as i64 == PAGE;
    Ok(json!({
        "next": more.then_some(last), "looked": looked, "found": found,
        "sent": sent, "fixed": fixed, "left": left,
    }))
}

/// Give a fact the vector of each text it lacks one for, and keep each as soon as
/// it is there. `sent` counts the texts the model was asked for. The answer is why
/// the fact keeps its fault, or `None` if it has everything now.
async fn give<D: Db>(
    db: &D,
    fact: &Fact,
    model: &str,
    wanted: &[(i64, &str)],
    make: &impl AsyncFn(&str, i64, &str) -> Option<Vec<f32>>,
    sent: &mut usize,
) -> Result<Option<&'static str>, String> {
    let of_pieces = pieces::model(model);
    for (asked, &(piece, text)) in wanted.iter().enumerate() {
        if asked == MOST_OF_ONE {
            return Ok(Some(LIMIT));
        }
        *sent += 1;
        let Some(numbers) = make(&fact.id, piece, text).await else {
            return Ok(Some(NO_VECTOR));
        };
        let name = if piece == 0 { model } else { of_pieces.as_str() };
        let given = [(piece, name, &numbers[..])];
        let kept = sqlstore::give_vectors(db, fact.n, &fact.text_hash, &given)
            .await
            .map_err(new_fault)?;
        if !kept {
            return Ok(Some(CHANGED));
        }
    }
    Ok(None)
}

/// Write the line of a night that ended at `at`. The answer has the line before
/// it, or null: when that night was, and how many facts it left.
async fn night<D: Db>(db: &D, at: i64, [found, fixed, left]: [i64; 3]) -> Result<Value, String> {
    let why = format!("found={found} fixed={fixed} left={left}");
    let line = Line {
        at,
        who: CHECKER,
        proof: CLAIMED,
        kid: "",
        door: DOOR,
        ledger_id: "",
        why: &why,
    };
    let before = sqlstore::checked(db, &line).await.map_err(new_fault)?;
    let before = before.map(|(at, why)| json!({ "at": at, "left": left_of(&why) }));
    Ok(json!({ "before": before }))
}

/// How many facts a night's line says were left.
fn left_of(why: &str) -> Option<i64> {
    why.rsplit_once("left=")?.1.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pieces::tests::long_text;
    use crate::sqlstore::NewFact;
    use crate::sqlstore::tests::{Lite, lines, run, store as empty};
    use std::cell::Cell;

    const MODEL: &str = "a-model/00000000";
    const NUMBERS: [f32; 3] = [0.1, 0.2, 0.3];

    fn line(at: i64) -> Line<'static> {
        Line {
            at,
            who: "ada",
            proof: CLAIMED,
            kid: "",
            door: "token",
            ledger_id: "",
            why: "",
        }
    }

    /// A store of facts without a vector, under these ids.
    fn store(ids: &[&str]) -> Lite {
        let lite = empty();
        for id in ids {
            save(&lite, id, &format!("the text of {id}"));
        }
        lite
    }

    fn save(lite: &Lite, id: &str, text: &str) {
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
        run(sqlstore::save(lite, &new, &line(5), |_| Ok(()))).expect("a save");
    }

    /// The pieces of a fact that have a vector.
    fn pieces_of(lite: &Lite, id: &str) -> Vec<i64> {
        let ids = [id];
        let there = pieces::there(lite, &ids, MODEL, NUMBERS.len());
        let there = run(there).expect("a look").remove(id).unwrap_or_default();
        let mut there: Vec<i64> = there.into_iter().collect();
        there.sort_unstable();
        there
    }

    fn page(lite: &Lite, after: i64, texts: usize, make: &impl AsyncFn(&str, i64, &str) -> Option<Vec<f32>>) -> Value {
        let pass = Pass {
            after,
            texts,
            model: MODEL,
            dims: NUMBERS.len(),
        };
        run(mend(lite, &pass, make)).expect("a page")
    }

    async fn well(_: &str, _: i64, _: &str) -> Option<Vec<f32>> {
        Some(NUMBERS.to_vec())
    }

    #[test]
    fn a_night_that_reaches_its_limit_goes_on_where_it_stopped() {
        let lite = store(&["a", "b", "c"]);
        let first = page(&lite, 0, 2, &well);
        assert_eq!(first["fixed"], 2);
        assert_eq!(first["found"], json!({ "none": 2 }));
        assert_eq!(first["looked"], 2);
        let next = first["next"].as_i64().expect("there is more");

        // What a night at its limit does not reach is only looked at.
        let rest = page(&lite, next, 0, &well);
        assert_eq!(rest["left"], json!([["c", "none", "not_asked"]]));
        assert_eq!(rest["sent"], 0);
        assert_eq!(rest["next"], Value::Null);

        // The next night finds that one alone, and the night after it none.
        let second = page(&lite, 0, 2, &well);
        assert_eq!(second["fixed"], 1);
        assert_eq!(second["looked"], 3);
        assert_eq!(second["next"], Value::Null);
        let third = page(&lite, 0, 2, &well);
        assert_eq!(third["found"], json!({}));
        assert_eq!(third["sent"], 0);
    }

    #[test]
    fn a_model_that_gives_nothing_ends_the_page_after_one_text() {
        let lite = store(&["a", "b", "c"]);
        let asked = Cell::new(0);
        let away = async |_: &str, _: i64, _: &str| {
            asked.set(asked.get() + 1);
            None::<Vec<f32>>
        };
        let first = page(&lite, 0, 4, &away);
        assert_eq!(asked.get(), 1);
        assert_eq!(first["left"], json!([["a", "none", "model"]]));
        let next = first["next"].as_i64().expect("there is more");
        assert_eq!(page(&lite, next, 4, &away)["left"][0][0], "b");
    }

    #[test]
    fn a_fact_that_changes_while_the_model_works_gets_no_vector_of_the_old_text() {
        let lite = store(&["a", "b"]);
        let meanwhile = async |id: &str, _: i64, _: &str| {
            let sql = match id {
                "a" => "UPDATE facts SET text_hash = 'new' WHERE id = 'a'",
                _ => "UPDATE facts SET hidden_at = 9 WHERE id = 'b'",
            };
            lite.conn.execute(sql, []).expect("another save");
            Some(NUMBERS.to_vec())
        };
        let both = page(&lite, 0, 4, &meanwhile);
        let want = json!([["a", "none", "changed"], ["b", "none", "changed"]]);
        assert_eq!(both["left"], want);
        assert_eq!(both["fixed"], 0);
        assert_eq!(lite.count("SELECT count(*) FROM fact_vectors"), 0);
    }

    #[test]
    fn a_piece_without_its_vector_is_a_fault_and_only_that_piece_is_made() {
        let lite = store(&["short"]);
        save(&lite, "long", &long_text(3));
        let first = page(&lite, 0, 16, &well);
        assert_eq!(first["found"], json!({ "none": 2 }));
        assert_eq!((&first["sent"], &first["fixed"]), (&json!(5), &json!(2)));
        assert_eq!(pieces_of(&lite, "short"), [0_i64; 0]);
        assert_eq!(pieces_of(&lite, "long"), [1, 2, 3]);

        let gone = "DELETE FROM fact_vectors WHERE piece = 2";
        lite.conn.execute(gone, []).expect("a lost piece");
        let look = page(&lite, 0, 0, &well);
        assert_eq!(look["left"], json!([["long", "pieces", "not_asked"]]));
        let asked = Cell::new(0);
        let second = async |_: &str, piece: i64, text: &str| {
            asked.set(piece);
            assert!(text.starts_with("made-up piece 2 "));
            Some(NUMBERS.to_vec())
        };
        let mended = page(&lite, 0, 16, &second);
        assert_eq!(mended["found"], json!({ "pieces": 1 }));
        assert_eq!((&mended["sent"], &mended["fixed"]), (&json!(1), &json!(1)));
        assert_eq!(asked.get(), 2);
        assert_eq!(page(&lite, 0, 16, &well)["found"], json!({}));
    }

    #[test]
    fn a_fact_that_is_begun_gets_all_its_pieces_past_the_number_of_the_call() {
        let lite = empty();
        save(&lite, "long", &long_text(5));
        save(&lite, "next", "the text of next");
        let first = page(&lite, 0, 1, &well);
        assert_eq!((&first["sent"], &first["fixed"]), (&json!(6), &json!(1)));
        assert_eq!(first["looked"], 1);
        let rest = page(&lite, first["next"].as_i64().expect("more"), 1, &well);
        assert_eq!(rest["fixed"], 1);
    }

    #[test]
    fn a_fact_of_more_than_64_pieces_takes_two_walks() {
        let lite = empty();
        save(&lite, "long", &long_text(70));
        let first = page(&lite, 0, 4, &well);
        assert_eq!(first["sent"], 64);
        assert_eq!(first["left"], json!([["long", "none", "limit"]]));
        assert_eq!(pieces_of(&lite, "long").len(), 63);
        let second = page(&lite, 0, 4, &well);
        assert_eq!(second["found"], json!({ "pieces": 1 }));
        assert_eq!((&second["sent"], &second["fixed"]), (&json!(7), &json!(1)));
        assert_eq!(pieces_of(&lite, "long").len(), 70);
    }

    #[test]
    fn a_model_that_stops_between_two_pieces_loses_none_that_was_made() {
        let lite = empty();
        save(&lite, "long", &long_text(3));
        let stops = async |_: &str, piece: i64, _: &str| (piece < 2).then(|| NUMBERS.to_vec());
        let first = page(&lite, 0, 4, &stops);
        assert_eq!(first["left"], json!([["long", "none", "model"]]));
        assert_eq!(first["sent"], 3);
        assert_eq!(pieces_of(&lite, "long"), [1]);
        let second = page(&lite, 0, 4, &well);
        assert_eq!((&second["sent"], &second["fixed"]), (&json!(2), &json!(1)));
    }

    #[test]
    fn replaced_facts_are_in_a_page_and_hidden_ones_are_not() {
        let lite = store(&["old", "new", "gone"]);
        for set in ["retired_at = 7 WHERE id = 'old'", "hidden_at = 7 WHERE id = 'gone'"] {
            let sql = format!("UPDATE facts SET {set}");
            lite.conn.execute(&sql, []).expect("a changed fact");
        }
        let all = page(&lite, 0, 4, &well);
        assert_eq!((&all["looked"], &all["fixed"]), (&json!(2), &json!(2)));
    }

    #[test]
    fn the_night_before_comes_back_with_what_it_left() {
        let lite = store(&["a"]);
        let first = run(night(&lite, 1_000, [3, 2, 1])).expect("a line");
        assert_eq!(first, json!({ "before": null }));
        let second = run(night(&lite, 2_000, [1, 1, 0])).expect("a line");
        assert_eq!(second, json!({ "before": { "at": 1_000, "left": 1 } }));
        let mut ours = lines(&lite);
        ours.retain(|l| l.act == sqlstore::VECTOR_CHECK);
        assert_eq!(ours.len(), 2);
        assert!(ours.iter().all(|l| l.who == CHECKER && l.id.is_empty()));
        assert_eq!(left_of("found=1"), None);
    }

    #[test]
    fn the_door_is_shut_unless_the_one_token_fits() {
        let hash = |token: &str| -> String {
            let hash = Sha256::digest(token.as_bytes());
            hash.iter().map(|b| format!("{b:02x}")).collect()
        };
        let one = |token: &str| vec![Some(token.to_string())];
        let set = hash("made-up token");
        assert!(open(&set, &one("made-up token")));
        assert!(!open(&set, &one("another")));
        assert!(!open(&set, &[]));
        assert!(!open(&set, &[None]));
        assert!(!open(&set, &[one("made-up token"), one("made-up token")].concat()));
        // Not set, and set to the token itself: neither opens.
        assert!(!open("", &one("")));
        assert!(!open("made-up token", &one("made-up token")));
    }

    #[test]
    fn a_call_is_read_and_anything_else_is_not_guessed() {
        let read = |body: &str| serde_json::from_str::<Op>(body);
        let mend = read(r#"{"op":"mend","after":7,"texts":4}"#).expect("a call");
        assert_eq!(mend, Op::Mend { after: 7, texts: 4 });
        assert!(read(r#"{"op":"done","found":1,"fixed":1,"left":0}"#).is_ok());
        for wrong in [
            r#"{"op":"mend","after":7}"#,
            r#"{"op":"mend","after":7,"texts":-1}"#,
            r#"{"op":"mend","after":7,"texts":4,"replaced":true}"#,
            r#"{"op":"done","found":1}"#,
            r#"{"op":"erase"}"#,
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
