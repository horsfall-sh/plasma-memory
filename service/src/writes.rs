// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The writes of the service, each safe to send twice: a save, a turn, a delete
//! or a bring-back, and what closes a candidate.

use crate::sqlstore::{
    self, CANDIDATE, Closing, Db, Done, Fact, Fault, Given, Line, NewFact, Promotion, Saved, Touched,
};

/// The name a vector is stored under: what the model is asked by, and eight
/// characters of the hash of the text put before every record. With another
/// model or another such text the vectors of before are not read.
pub fn vector_model(model: &str, doc_prefix: &str) -> String {
    format!("{model}/{}", &sqlstore::text_hash(doc_prefix)[..8])
}

/// The vectors `given` for the record `id`, if the store has it with this text.
/// `false`, not a fault, when it has not, or when the record is hidden.
pub async fn vectors<D: Db>(db: &D, id: &str, text: &str, given: &[Given<'_>]) -> Result<bool, Fault> {
    let hash = sqlstore::text_hash(text);
    match sqlstore::fact(db, id).await? {
        Some(f) if f.text_hash == hash => sqlstore::give_vectors(db, f.n, &hash, given).await,
        _ => Ok(false),
    }
}

/// One save. The tables are made if they are missing. Here and below, `judge`
/// sees what the write would touch before anything is written.
pub async fn first<D: Db>(
    db: &D,
    new: &NewFact<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Saved, Fault> {
    sqlstore::init(db).await?;
    sqlstore::save(db, new, line, judge).await
}

/// One turn of a session: the record `id`, of kind `episode`, with no subject
/// key, so it replaces nothing.
// Each argument is one field of a turn.
#[allow(clippy::too_many_arguments)]
pub async fn episode<D: Db>(
    db: &D,
    id: &str,
    scope: &str,
    session_id: &str,
    created_at: i64,
    text: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Saved, Fault> {
    let extra = serde_json::json!({ "session_id": session_id }).to_string();
    let new = NewFact {
        id,
        scope,
        kind: "episode",
        text,
        subject: "",
        relation: "",
        skey: "",
        concerns: "",
        source: "",
        as_of: created_at,
        confidence: 1.0,
        extra: &extra,
        older: &[],
    };
    first(db, &new, line, judge).await
}

/// A delete (`hide`) or a bring-back of the record `id`. `None`: the store
/// holds no such record, and nothing is written.
pub async fn mark<D: Db>(
    db: &D,
    hide: bool,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Option<Done>, Fault> {
    sqlstore::init(db).await?;
    if sqlstore::fact(db, id).await?.is_none() {
        return Ok(None);
    }
    let done = if hide {
        sqlstore::hide(db, id, line, judge).await?
    } else {
        sqlstore::restore(db, id, line, judge).await?
    };
    Ok(Some(done))
}

/// The record `id` as the store holds it, with the state a candidate is in.
async fn standing<D: Db>(db: &D, id: &str) -> Result<Option<(Fact, String)>, Fault> {
    sqlstore::init(db).await?;
    let Some(f) = sqlstore::fact(db, id).await? else {
        return Ok(None);
    };
    let state = sqlstore::state_of(&f.extra)?;
    Ok(Some((f, state)))
}

/// A promotion the rights allowed. The answer is the ids it replaced, or `None`
/// if the store holds no such record. One that is promoted already is left as it
/// is, so the same call may be sent again.
pub async fn promote<D: Db>(
    db: &D,
    id: &str,
    by: &Promotion<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Option<Vec<String>>, Fault> {
    match standing(db, id).await? {
        None => return Ok(None),
        Some((f, state)) if state == "promoted" && !f.is_retired() && !f.is_hidden() => {
            return Ok(Some(Vec::new()));
        }
        Some(_) => {}
    }
    sqlstore::promote(db, id, by, line, judge).await.map(Some)
}

/// The same for a candidate that is closed and not promoted. `false`: the store
/// holds no such record.
pub async fn resolve<D: Db>(db: &D, id: &str, how: &Closing<'_>, line: &Line<'_>) -> Result<bool, Fault> {
    match standing(db, id).await? {
        None => return Ok(false),
        Some((f, state)) if state == how.resolution && f.kind.starts_with(CANDIDATE) => {
            return Ok(true);
        }
        Some(_) => {}
    }
    sqlstore::resolve(db, id, how, line).await?;
    Ok(true)
}

/// The same for one promotion that is undone. The answer is the ids it brought
/// back, or `None` if the store holds no such record.
pub async fn rollback<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Option<Vec<String>>, Fault> {
    match standing(db, id).await? {
        None => return Ok(None),
        Some((_, state)) if state == "rolled_back" => return Ok(Some(Vec::new())),
        Some(_) => {}
    }
    sqlstore::rollback(db, id, line, judge).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlstore::tests::{run, store as empty};

    #[test]
    fn another_model_or_another_text_before_the_record_is_another_name() {
        let today = vector_model("a-model", "text: ");
        assert_eq!(today, vector_model("a-model", "text: "));
        assert!(today.starts_with("a-model/"));
        assert_eq!(today.len(), "a-model/".len() + 8);
        assert_ne!(today, vector_model("b-model", "text: "));
        assert_ne!(today, vector_model("a-model", ""));
    }

    #[test]
    fn a_vector_goes_to_a_record_that_stands_with_this_text_and_to_no_other() {
        let lite = empty();
        let line = Line {
            at: 5,
            who: "ada",
            proof: sqlstore::CLAIMED,
            kid: "",
            door: "token",
            ledger_id: "",
            why: "",
        };
        let words = |id: &str| format!("the text of {id}");
        for (id, kind) in [
            ("fact", "finding"),
            ("open", "candidate/finding"),
            ("turn", "episode"),
            ("hidden", "finding"),
        ] {
            let new = NewFact {
                id,
                scope: "garden",
                kind,
                text: &words(id),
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
            run(sqlstore::save(&lite, &new, &line, |_| Ok(()))).expect("a save");
        }
        run(sqlstore::hide(&lite, "hidden", &line, |_| Ok(()))).expect("a delete");
        let give = |id: &str, text: &str| {
            let numbers = [0.1, 0.2, 0.3];
            let given = [(0, "a-model/00000000", &numbers[..])];
            run(vectors(&lite, id, text, &given))
        };
        assert_eq!(give("fact", "another text"), Ok(false));
        assert_eq!(give("hidden", &words("hidden")), Ok(false));
        assert_eq!(give("not there", "a text"), Ok(false));
        assert_eq!(lite.count("SELECT count(*) FROM fact_vectors"), 0);
        assert_eq!(give("fact", &words("fact")), Ok(true));
        assert_eq!(give("open", &words("open")), Ok(true));
        assert_eq!(give("turn", &words("turn")), Ok(true));
        // Three records, each at both levels.
        assert_eq!(lite.count("SELECT count(*) FROM fact_vectors"), 6);
    }
}
