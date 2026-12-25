// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! A purge removes one record for good. A delete only hides; this is the other
//! step, and it is asked for by name.
//!
//! - **Only a record that is hidden already goes.** A live one stays, whatever
//!   the call says, so a purge is always the second of two decisions.
//! - **Nothing goes if the store could not write its file anew after it**,
//!   because that file is too large for the memory the store has.
//! - **One audit line stays**, with the caller and the reason and no text. It is
//!   written in the same transaction as the removal.
//! - **At the end the store writes its file anew**, so that the text is in none
//!   of its free pages. If that step fails, the record is gone all the same, the
//!   answer says that the file is not cleared, and the same call again does it.
//!
//! What is left behind: copies of the store that were made before.

use crate::sqlstore::{
    self, Db, Done, EMPTY_FIELD, Fault, Line, NO_SUCH_RECORD, Part, Touched, Val, add_line, finish, t, touched,
};
use crate::statements::{AUDIT_HAS, BEGIN, FACT_ERASE, FILE_ROOM, FTS_DROP, FTS_MERGE, QUEUE_DROP, VECTORS_ERASE};

/// The act in the audit line.
pub const ACT: &str = "purge";

/// Why a record stays: it is live, or the store's file is too large.
pub const NOT_HIDDEN: &str = "not_hidden";
pub const NO_ROOM: &str = "file_too_large";

/// What a purge did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Purged {
    /// [`Done::Already`]: an earlier purge had removed it.
    pub done: Done,
    /// Whether the store wrote its file anew afterwards.
    pub cleared: bool,
}

/// Remove the hidden record `id` for good. `judge` sees whose it is first.
/// `line.why` is the reason and stays in the audit.
pub async fn purge<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Purged, Fault> {
    let out = match room(db).await {
        Ok(()) => {
            db.exec(BEGIN, vec![]).await?;
            let done = remove(db, id, line, judge).await;
            finish(db, done).await
        }
        Err(e) => Err(e),
    };
    let done = sqlstore::with_refusal(db, line, id, out).await?;
    let cleared = match db.exec(FTS_MERGE, vec![]).await {
        Ok(()) => true,
        Err(e) => {
            eprintln!("purge: the store's file was not written anew: {}", e.code());
            false
        }
    };
    Ok(Purged { done, cleared })
}

/// Whether the store can write its file anew.
async fn room<D: Db>(db: &D) -> Result<(), Fault> {
    let rows = db.rows(FILE_ROOM, vec![]).await?;
    match rows.first().map(Vec::as_slice) {
        Some([Val::Int(used), Val::Int(most)]) if used <= most => Ok(()),
        Some([Val::Int(_), Val::Int(_)]) => Err(Fault::Refused(NO_ROOM)),
        _ => Err(Fault::Shape("the size of the file")),
    }
}

async fn remove<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Done, Fault> {
    if line.who.is_empty() || line.proof.is_empty() || line.door.is_empty() {
        return Err(Fault::Refused(EMPTY_FIELD));
    }
    let Some(f) = sqlstore::fact(db, id).await? else {
        let there = vec![t(ACT), t(id), t(line.ledger_id)];
        let gone = !db.rows(AUDIT_HAS, there).await?.is_empty();
        return if gone {
            Ok(Done::Already)
        } else {
            Err(Fault::Refused(NO_SUCH_RECORD))
        };
    };
    judge(&touched(&f, Part::Target)).map_err(Fault::Refused)?;
    if !f.is_hidden() {
        return Err(Fault::Refused(NOT_HIDDEN));
    }
    for sql in [VECTORS_ERASE, FTS_DROP, QUEUE_DROP, FACT_ERASE] {
        db.exec(sql, vec![Val::Int(f.n)]).await?;
    }
    if sqlstore::fact(db, id).await?.is_some() {
        return Err(Fault::Shape("still there after its purge"));
    }
    add_line(db, line, ACT, id, "", "").await?;
    Ok(Done::Now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pieces::{self, tests::long_text};
    use crate::sqlstore::NewFact;
    use crate::sqlstore::tests::{Lite, lines, run, store as empty};
    use crate::statements::{AUDIT_ADD, COMMIT};
    use crate::writes;

    const A: &str = "mem:garden:00000000000000a1";
    const B: &str = "mem:garden:00000000000000b2";

    /// The test store, with an answer to how large its file may be: SQLite alone
    /// gives 0 there, and the real store puts its own number in.
    struct Roomy {
        lite: Lite,
        most: i64,
    }

    impl Db for Roomy {
        async fn exec(&self, sql: &'static str, params: Vec<Val>) -> Result<(), Fault> {
            self.lite.exec(sql, params).await
        }
        async fn rows(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
            if sql == FILE_ROOM {
                return Ok(vec![vec![Val::Int(4096), Val::Int(self.most)]]);
            }
            self.lite.rows(sql, params).await
        }
    }

    fn line(at: i64) -> Line<'static> {
        Line {
            at,
            who: "librarian",
            proof: sqlstore::CLAIMED,
            kid: "",
            door: "token",
            ledger_id: "",
            why: "it held a password",
        }
    }

    fn store(texts: &[(&str, &str)]) -> Roomy {
        let lite = empty();
        for (id, text) in texts {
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
            run(sqlstore::save(&lite, &new, &line(5), |_| Ok(()))).expect("a save");
        }
        Roomy { lite, most: 1 << 20 }
    }

    fn pump_and_lamp() -> Roomy {
        store(&[(A, "the made-up pump runs"), (B, "the made-up lamp is on")])
    }

    fn hide(db: &Roomy, id: &str) {
        run(sqlstore::hide(&db.lite, id, &line(6), |_| Ok(()))).expect("a delete");
    }

    fn there(db: &Roomy, id: &str) -> bool {
        run(sqlstore::fact(&db.lite, id)).expect("a read").is_some()
    }

    fn purged(db: &Roomy, id: &str) -> Result<Purged, Fault> {
        run(purge(db, id, &line(9), |_| Ok(())))
    }

    fn acts(db: &Roomy, act: &str) -> Vec<(String, String)> {
        let of_act = lines(&db.lite).into_iter().filter(|l| l.act == act);
        of_act.map(|l| (l.id, l.code)).collect()
    }

    const NOW: Purged = Purged {
        done: Done::Now,
        cleared: true,
    };

    #[test]
    fn a_hidden_record_goes_whole_with_one_line_and_the_others_stay() {
        let db = pump_and_lamp();
        hide(&db, A);
        assert_eq!(purged(&db, A), Ok(NOW));
        assert!(!there(&db, A) && there(&db, B));
        assert_eq!(acts(&db, ACT), [(A.to_string(), String::new())]);
        let hits = run(sqlstore::search_text(&db.lite, "garden", "made-up", 9, false)).expect("a search");
        assert_eq!(hits.len(), 1);
    }

    /// One left behind would bring the text back into a search.
    #[test]
    fn no_vector_of_a_piece_is_left() {
        let (two, three) = (long_text(2), long_text(3));
        let db = store(&[(A, &two), (B, &three)]);
        let (numbers, whole) = ([0.1_f32, 0.2, 0.3], "a-model/00000000");
        let of_pieces = pieces::model(whole);
        for (id, text) in [(A, &two), (B, &three)] {
            let mut given = vec![(0, whole, &numbers[..])];
            for (piece, _) in pieces::of(text) {
                given.push((piece, of_pieces.as_str(), &numbers[..]));
            }
            assert_eq!(run(writes::vectors(&db.lite, id, text, &given)), Ok(true));
        }
        let rows = "SELECT count(*) FROM fact_vectors";
        assert_eq!(db.lite.count(rows), 2 * (3 + 4));
        hide(&db, A);
        assert_eq!(purged(&db, A), Ok(NOW));
        assert_eq!(db.lite.count(rows), 2 * 4);
    }

    #[test]
    fn a_live_record_stays_and_the_refusal_has_its_line() {
        let db = pump_and_lamp();
        assert_eq!(purged(&db, A), Err(Fault::Refused(NOT_HIDDEN)));
        assert!(there(&db, A));
        assert_eq!(acts(&db, "refuse"), [(A.to_string(), NOT_HIDDEN.to_string())]);
        let unknown = "mem:garden:00000000000000c3";
        assert_eq!(purged(&db, unknown), Err(Fault::Refused(NO_SUCH_RECORD)));
        assert!(acts(&db, ACT).is_empty());
    }

    #[test]
    fn the_judge_is_asked_before_anything_goes() {
        let db = pump_and_lamp();
        hide(&db, A);
        let no = run(purge(&db, A, &line(9), |whose| {
            assert_eq!((whose.id.as_str(), whose.first_author.as_str()), (A, "librarian"));
            Err("not_yours")
        }));
        assert_eq!(no, Err(Fault::Refused("not_yours")));
        assert!(there(&db, A));
    }

    #[test]
    fn a_file_that_could_not_be_written_anew_stops_it() {
        let mut db = pump_and_lamp();
        hide(&db, A);
        db.most = 4095;
        assert_eq!(purged(&db, A), Err(Fault::Refused(NO_ROOM)));
        assert!(there(&db, A));
        db.most = 4096;
        assert_eq!(purged(&db, A), Ok(NOW));
    }

    #[test]
    fn a_file_not_written_anew_is_said_and_the_same_call_does_it() {
        let db = pump_and_lamp();
        hide(&db, A);
        db.lite.fail_on.set(Some(FTS_MERGE));
        let first = purged(&db, A).expect("the record is gone");
        assert_eq!((first.done, first.cleared), (Done::Now, false));
        assert!(!there(&db, A));
        db.lite.fail_on.set(None);
        let second = purged(&db, A).expect("the file is cleared");
        assert_eq!((second.done, second.cleared), (Done::Already, true));
        assert_eq!(acts(&db, ACT).len(), 1);
    }

    #[test]
    fn without_its_line_or_with_a_step_that_fails_nothing_goes() {
        let db = pump_and_lamp();
        hide(&db, A);
        for sql in [AUDIT_ADD, VECTORS_ERASE, FACT_ERASE, COMMIT] {
            db.lite.fail_on.set(Some(sql));
            assert!(purged(&db, A).is_err(), "{sql}");
            db.lite.fail_on.set(None);
            assert!(there(&db, A), "{sql}");
            assert!(acts(&db, ACT).is_empty(), "{sql}");
        }
        assert_eq!(purged(&db, A), Ok(NOW));
    }
}
