// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The store's tables and the service's calls on them: facts, their full text, the audit, the queue for
//! vectors and the vectors themselves.
//!
//! What holds here, whatever sits behind [`Db`]:
//!
//! - **No statement is put together at run time.** Every statement is a
//!   constant in `statements.rs` and [`Db`] takes nothing else, so the store process
//!   can allow these texts by exact match and refuse all others
//!   ([`statement_list`]). A list of ids or words travels as one value.
//! - **An act and its audit line are one transaction.** If the line cannot be
//!   written, the act is undone.
//! - **A delete hides and never removes** ([`hide`]). The row stays; its full
//!   text and its place in the queue go, so it is found by nothing but its id.
//! - **A keyed save keeps what it replaces** ([`save`]). The older record is
//!   marked as replaced, with when, by whom and by which record.
//! - **The author is the one in the line**, never a field of the record the
//!   caller typed. The line says how the name is known: [`CLAIMED`] when the
//!   caller only said it, the proof's name when a token proved it.
//! - **The count of changed rows is never asked.** Over the wire the store
//!   answers 0 for it (the bus measured this), so every outcome is read back
//!   inside the transaction.
//!
//! The decision whether the caller may do it stays with the service: [`save`],
//! [`hide`] and [`restore`] read the rows the act would touch inside the
//! transaction, hand them to the caller's judge, and write only on its yes.
//! One writer holds the store from `BEGIN IMMEDIATE` on, so no row can appear
//! between that read and the write.
//!
//! The Spin side of [`Db`] is in `spindb.rs`.
//!
//! The one thing that removes a record is a purge (`purge.rs`).

use crate::nearest;
use crate::rank;
use crate::ranking::RankingParams;
use crate::record;
use crate::statements::*;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// The schema this code serves. A store that says another one is refused.
pub const SCHEMA_V: &str = "b1";

/// How the author of a line is known when nobody proved it.
pub const CLAIMED: &str = "claimed";

pub const EMPTY_FIELD: &str = "empty_field";
pub const NO_SUCH_RECORD: &str = "no_such_record";
pub const HIDDEN_RECORD: &str = "hidden_record";
pub const ID_TAKEN: &str = "id_taken";
pub const ALREADY_LIVE: &str = "already_live";
pub const KEY_TAKEN: &str = "key_taken";
pub const SCHEMA_VERSION: &str = "schema_version";
pub const MIXED_WORK: &str = "mixed_work";

/// One value in or out of the store.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

pub(crate) fn t(s: &str) -> Val {
    Val::Text(s.to_string())
}

/// Why a call did not do its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The store did not answer, or refused the statement. The text is the
    /// engine's own and is for the service's log only, never for the caller.
    Down(String),
    /// A row did not have the shape the tables promise.
    Shape(&'static str),
    /// The act was refused and nothing was written but the refusal's line.
    Refused(&'static str),
}

impl Fault {
    /// The code a caller may see.
    pub fn code(&self) -> &'static str {
        match self {
            Fault::Down(_) => "store_down",
            Fault::Shape(_) => "store_shape",
            Fault::Refused(code) => code,
        }
    }
}

/// The store, as this file needs it: run one of this file's statements.
///
/// `sql` is `&'static str` on purpose: only a constant can be passed.
#[allow(async_fn_in_trait)]
pub trait Db {
    async fn exec(&self, sql: &'static str, params: Vec<Val>) -> Result<(), Fault>;
    async fn rows(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault>;
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

pub(crate) fn int(r: &[Val], i: usize) -> Result<i64, Fault> {
    match r.get(i) {
        Some(Val::Int(v)) => Ok(*v),
        _ => Err(Fault::Shape("int")),
    }
}

fn real(r: &[Val], i: usize) -> Result<f64, Fault> {
    match r.get(i) {
        Some(Val::Real(v)) => Ok(*v),
        Some(Val::Int(v)) => Ok(*v as f64),
        _ => Err(Fault::Shape("real")),
    }
}

pub(crate) fn text(r: &[Val], i: usize) -> Result<String, Fault> {
    match r.get(i) {
        Some(Val::Text(s)) => Ok(s.clone()),
        _ => Err(Fault::Shape("text")),
    }
}

fn blob(r: &[Val], i: usize) -> Result<Vec<u8>, Fault> {
    match r.get(i) {
        Some(Val::Blob(b)) => Ok(b.clone()),
        _ => Err(Fault::Shape("blob")),
    }
}

/// A fact as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub n: i64,
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub text: String,
    pub text_hash: String,
    pub subject: String,
    pub relation: String,
    pub skey: String,
    pub concerns: String,
    pub source: String,
    pub as_of: i64,
    pub saved_at: i64,
    pub author: String,
    pub first_author: String,
    pub author_proof: String,
    pub author_kid: String,
    pub ledger_id: String,
    pub confidence: f64,
    pub replaces: String,
    pub replaced_by: String,
    pub retired_at: i64,
    pub retired_by: String,
    pub retired_why: String,
    pub hidden_at: i64,
    pub hidden_by: String,
    pub hidden_why: String,
    pub extra: String,
}

impl Fact {
    pub fn is_hidden(&self) -> bool {
        self.hidden_at != 0
    }
    pub fn is_retired(&self) -> bool {
        self.retired_at != 0
    }
}

pub(crate) fn fact_from(r: &[Val]) -> Result<Fact, Fault> {
    Ok(Fact {
        n: int(r, 0)?,
        id: text(r, 1)?,
        scope: text(r, 2)?,
        kind: text(r, 3)?,
        text: text(r, 4)?,
        text_hash: text(r, 5)?,
        subject: text(r, 6)?,
        relation: text(r, 7)?,
        skey: text(r, 8)?,
        concerns: text(r, 9)?,
        source: text(r, 10)?,
        as_of: int(r, 11)?,
        saved_at: int(r, 12)?,
        author: text(r, 13)?,
        first_author: text(r, 14)?,
        author_proof: text(r, 15)?,
        author_kid: text(r, 16)?,
        ledger_id: text(r, 17)?,
        confidence: real(r, 18)?,
        replaces: text(r, 19)?,
        replaced_by: text(r, 20)?,
        retired_at: int(r, 21)?,
        retired_by: text(r, 22)?,
        retired_why: text(r, 23)?,
        hidden_at: int(r, 24)?,
        hidden_by: text(r, 25)?,
        hidden_why: text(r, 26)?,
        extra: text(r, 27)?,
    })
}

/// A record to save. Nothing in it names the author: that is in the [`Line`].
#[derive(Debug, Clone)]
pub struct NewFact<'a> {
    /// The id callers see. The service makes it from scope, kind and text.
    pub id: &'a str,
    pub scope: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub subject: &'a str,
    pub relation: &'a str,
    /// The key of a keyed record (scope, subject and relation, normalised by
    /// the service), or `""` for a record with no key.
    pub skey: &'a str,
    pub concerns: &'a str,
    pub source: &'a str,
    pub as_of: i64,
    pub confidence: f64,
    /// The fields the store only carries, as one JSON object.
    pub extra: &'a str,
    /// Records this one replaces besides the live ones of its key.
    pub older: &'a [String],
}

/// Who acts, when, through which door, and how the name is known.
#[derive(Debug, Clone)]
pub struct Line<'a> {
    pub at: i64,
    pub who: &'a str,
    /// [`CLAIMED`], or the name of the proof a signed request carried.
    pub proof: &'a str,
    /// The id of the key that signed, or `""`.
    pub kid: &'a str,
    pub door: &'a str,
    pub ledger_id: &'a str,
    /// The reason the caller gave, for a delete or a bring-back; else `""`.
    pub why: &'a str,
}

/// What an act does to a row it touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// A live record with the same key: the save marks it as replaced.
    Replaced,
    /// The record with this very text, live already, replaced earlier, still a
    /// candidate or about something else: the save makes it the live one, as it
    /// says now.
    Back,
    /// The record a delete or a bring-back names.
    Target,
}

/// A row an act would touch, as the judge sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    pub id: String,
    pub author: String,
    pub first_author: String,
    /// How that record's author is known.
    pub proof: String,
    /// When the record was deleted, in Unix seconds; 0 while it is live.
    pub hidden_at: i64,
    pub part: Part,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// A new record. `replaced` holds the ids it replaced.
    New { n: i64, replaced: Vec<String> },
    /// A record that was there is the live one now ([`Part::Back`]).
    Back { n: i64, replaced: Vec<String> },
    /// The same live record was already there: it has the save's date and words
    /// now, and nothing was replaced.
    Same,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    Now,
    /// It was in that state before; nothing changed.
    Already,
}

/// One line of the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
// No caller in the service yet.
#[allow(dead_code)]
pub struct AuditLine {
    pub seq: i64,
    pub at: i64,
    pub act: String,
    pub id: String,
    pub who: String,
    pub proof: String,
    pub door: String,
    pub ledger_id: String,
    pub code: String,
    pub why: String,
    pub prior: String,
}

/// One full-text match.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub n: i64,
    pub id: String,
    /// From [`search_text`], smaller is better. From a ranked search it is the
    /// score of the joined lists, and larger is better.
    pub score: f64,
    /// When it was replaced; 0 while it is live.
    pub retired_at: i64,
    pub as_of: i64,
    pub text: String,
    pub kind: String,
    /// The record that replaced it, or `""`. With the history also the record
    /// that stands for this one ([`elected`]).
    pub replaced_by: String,
    pub subject: String,
    pub relation: String,
}

impl Hit {
    pub fn is_retired(&self) -> bool {
        self.retired_at != 0
    }

    /// Another record stands in its place.
    pub fn is_replaced(&self) -> bool {
        self.is_retired() || !self.replaced_by.is_empty()
    }
}

impl From<Fact> for Hit {
    fn from(f: Fact) -> Hit {
        Hit {
            n: f.n,
            id: f.id,
            score: 0.0,
            retired_at: f.retired_at,
            as_of: f.as_of,
            text: f.text,
            kind: f.kind,
            replaced_by: f.replaced_by,
            subject: f.subject,
            relation: f.relation,
        }
    }
}

/// Which versions of a fact a recall gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// The live ones. Checkpoints (`project_state`) are left out: they belong
    /// to the session brief.
    Now,
    /// All of them, the replaced ones behind the live ones.
    All,
    /// Those that were live at this second. The end of a version is exclusive.
    At(i64),
}

/// A vector to store for a fact's own text.
#[derive(Debug, Clone)]
pub struct NewVector<'a> {
    pub fact_n: i64,
    pub piece: i64,
    pub level: &'a str,
    pub model: &'a str,
    pub dims: i64,
    /// The hash of the text the vector was made from.
    pub text_hash: &'a str,
    pub vector: &'a [u8],
}

/// A stored vector of a fact that is not hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorRow {
    pub fact_n: i64,
    pub id: String,
    pub piece: i64,
    pub dims: i64,
    pub vector: Vec<u8>,
}

/// How a worker takes work: who it is, the time now, how long it holds the
/// work, how many facts at most, and after how many tries a fact is left alone.
#[derive(Debug, Clone, Copy)]
// No caller in the service yet.
#[allow(dead_code)]
pub struct Hold<'a> {
    pub owner: &'a str,
    pub now: i64,
    pub secs: i64,
    pub how_many: i64,
    pub max_tries: i64,
}

/// A fact that waits for its vectors, as a worker takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
// No caller in the service yet.
#[allow(dead_code)]
pub struct Work {
    pub fact_n: i64,
    pub id: String,
    pub text: String,
    pub text_hash: String,
    /// How often it was taken, this time included.
    pub tries: i64,
}

/// A fact in the queue that was tried too often. `last_error` is a code.
#[derive(Debug, Clone, PartialEq, Eq)]
// No caller in the service yet.
#[allow(dead_code)]
pub struct Stuck {
    pub fact_n: i64,
    pub id: String,
    pub tries: i64,
    pub last_error: String,
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

/// The hash that ties a vector to the text it was made from.
pub fn text_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A full-text question made from free text: its words, each as a quoted
/// string, any of them. Nothing the caller types reaches the engine as
/// syntax, because only letters and digits are kept. At most 32 words.
pub fn match_expr(question: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for word in question.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.is_empty() || words.contains(&word) {
            continue;
        }
        words.push(word);
        if words.len() == 32 {
            break;
        }
    }
    words
        .iter()
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// End a transaction: keep the work if it went well, undo it if not. A
/// failed `COMMIT` is undone too and answers as the fault it was.
pub(crate) async fn finish<D: Db, T>(db: &D, done: Result<T, Fault>) -> Result<T, Fault> {
    match done {
        Ok(v) => match db.exec(COMMIT, vec![]).await {
            Ok(()) => Ok(v),
            Err(e) => {
                let _ = db.exec(ROLLBACK, vec![]).await;
                Err(e)
            }
        },
        Err(e) => {
            let _ = db.exec(ROLLBACK, vec![]).await;
            Err(e)
        }
    }
}

/// Make the tables if they are missing, then check the schema's name. A store
/// with another schema is refused; a new one is given this schema's name.
pub async fn init<D: Db>(db: &D) -> Result<(), Fault> {
    for statement in SCHEMA {
        db.exec(statement, vec![]).await?;
    }
    db.exec(BEGIN, vec![]).await?;
    let done = gate(db).await;
    finish(db, done).await
}

async fn gate<D: Db>(db: &D) -> Result<(), Fault> {
    let rows = db.rows(META_GET, vec![t("schema_v")]).await?;
    match rows.first() {
        None => db.exec(META_ADD, vec![t("schema_v"), t(SCHEMA_V)]).await,
        Some(row) => {
            if text(row, 0)? == SCHEMA_V {
                Ok(())
            } else {
                Err(Fault::Refused(SCHEMA_VERSION))
            }
        }
    }
}

pub(crate) async fn add_line<D: Db>(
    db: &D,
    line: &Line<'_>,
    act: &str,
    id: &str,
    code: &str,
    prior: &str,
) -> Result<(), Fault> {
    db.exec(
        AUDIT_ADD,
        vec![
            Val::Int(line.at),
            t(act),
            t(id),
            t(line.who),
            t(line.proof),
            t(line.door),
            t(line.ledger_id),
            t(code),
            t(line.why),
            t(prior),
        ],
    )
    .await
}

/// Write the line of a refusal, in a transaction of its own (the act's own
/// was undone). Also for a refusal the service decided before it asked the
/// store.
pub async fn refused<D: Db>(db: &D, line: &Line<'_>, id: &str, code: &str) -> Result<(), Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = add_line(db, line, "refuse", id, code, "").await;
    finish(db, done).await
}

/// After an act: if it was refused, write the refusal's line. If that line
/// cannot be written the answer is the store's fault, not the refusal; the act
/// did not happen either way.
pub(crate) async fn with_refusal<D: Db, T>(
    db: &D,
    line: &Line<'_>,
    id: &str,
    out: Result<T, Fault>,
) -> Result<T, Fault> {
    if let Err(Fault::Refused(code)) = &out {
        refused(db, line, id, code).await?;
    }
    out
}

/// Read one record by its id, hidden or not. The caller decides what a hidden
/// one may show.
pub async fn fact<D: Db>(db: &D, id: &str) -> Result<Option<Fact>, Fault> {
    let rows = db.rows(FACT_BY_ID, vec![t(id)]).await?;
    match rows.first() {
        None => Ok(None),
        Some(row) => Ok(Some(fact_from(row)?)),
    }
}

pub(crate) fn touched(f: &Fact, part: Part) -> Touched {
    Touched {
        id: f.id.clone(),
        author: f.author.clone(),
        first_author: f.first_author.clone(),
        proof: f.author_proof.clone(),
        hidden_at: f.hidden_at,
        part,
    }
}

struct Prior {
    n: i64,
    seen: Touched,
}

async fn live_keyed<D: Db>(db: &D, scope: &str, skey: &str, but: &str) -> Result<Vec<Prior>, Fault> {
    let mut out = Vec::new();
    if skey.is_empty() {
        return Ok(out);
    }
    for row in db.rows(LIVE_KEYED, vec![t(scope), t(skey), t(but)]).await? {
        out.push(Prior {
            n: int(&row, 0)?,
            seen: Touched {
                id: text(&row, 1)?,
                author: text(&row, 2)?,
                first_author: text(&row, 3)?,
                proof: text(&row, 4)?,
                // Only live records come from this statement.
                hidden_at: 0,
                part: Part::Replaced,
            },
        });
    }
    Ok(out)
}

/// The records an act replaces: the live ones of the key, then those of `older`
/// that are live too. A candidate and an episode are never among them.
async fn replaced_by_act<D: Db>(
    db: &D,
    scope: &str,
    skey: &str,
    id: &str,
    older: &[String],
) -> Result<Vec<Prior>, Fault> {
    let mut out = live_keyed(db, scope, skey, id).await?;
    for named in older {
        if named == id || out.iter().any(|p| &p.seen.id == named) {
            continue;
        }
        let Some(f) = fact(db, named).await? else {
            continue;
        };
        let record = f.kind != "episode" && !f.kind.starts_with(CANDIDATE);
        if record && f.scope == scope && !f.is_retired() && !f.is_hidden() {
            out.push(Prior {
                n: f.n,
                seen: touched(&f, Part::Replaced),
            });
        }
    }
    Ok(out)
}

/// The key of a record, for the two types that hold one, or `""`.
pub fn skey_of(scope: &str, kind: &str, subject: &str, relation: &str) -> String {
    let keyed = matches!(kind, "current_state" | "project_state");
    if !keyed || subject.is_empty() || relation.is_empty() {
        return String::new();
    }
    format!("{scope}|{subject}|{relation}")
}

/// Save a record, with its full text, its place in the queue for a vector and
/// its audit line, in one transaction.
///
/// A record with a key replaces the live records of that key: they stay, each
/// marked with when, by whom and by which record it was replaced. Text that is
/// there already keeps its record, which takes what the save says, its date
/// too, and keeps what the save leaves out: one that is live as the save wants
/// it is only that ([`Saved::Same`]); one replaced earlier is live again, a
/// candidate becomes a live record, one with another key moves to the new one
/// ([`Saved::Back`]). A candidate saved again stays in its state; one with the
/// text of a live record is refused. `judge` sees every row the save would touch
/// before anything is written; its refusal undoes the transaction and is
/// logged with its code.
pub async fn save<D: Db>(
    db: &D,
    new: &NewFact<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Saved, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = save_in(db, new, line, judge).await;
    let out = finish(db, done).await;
    with_refusal(db, line, new.id, out).await
}

async fn save_in<D: Db>(
    db: &D,
    new: &NewFact<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Saved, Fault> {
    let needed = [new.id, new.scope, new.kind, new.text, line.who, line.proof, line.door];
    if needed.iter().any(|s| s.is_empty()) {
        return Err(Fault::Refused(EMPTY_FIELD));
    }
    let own = fact(db, new.id).await?;
    let mut seen: Vec<Touched> = Vec::new();
    let mut about = About {
        subject: new.subject.to_string(),
        relation: new.relation.to_string(),
        skey: new.skey.to_string(),
    };
    let mut same = false;
    if let Some(f) = &own {
        if f.is_hidden() {
            return Err(Fault::Refused(HIDDEN_RECORD));
        }
        let was = f.kind.strip_prefix(CANDIDATE);
        let asks = new.kind.strip_prefix(CANDIDATE);
        let same_type = was.unwrap_or(&f.kind) == asks.unwrap_or(new.kind);
        if f.scope != new.scope || !same_type || f.text != new.text {
            return Err(Fault::Refused(ID_TAKEN));
        }
        if asks.is_some() && was.is_none() {
            return Err(Fault::Refused(ALREADY_LIVE));
        }
        about = about.over(f, new);
        let unmoved = f.subject == about.subject && f.relation == about.relation;
        same = was.is_none() && !f.is_retired() && unmoved && f.skey == about.skey;
        seen.push(touched(f, Part::Back));
    }
    let priors = replaced_by_act(db, new.scope, &about.skey, new.id, new.older).await?;
    let same = same && priors.is_empty();
    // The rights question was asked about the key the save names. One it does not
    // name comes from the text that was there, and replaces nobody's record.
    let unnamed = new.skey.is_empty() && !about.skey.is_empty();
    if unnamed && priors.iter().any(|p| !new.older.contains(&p.seen.id)) {
        return Err(Fault::Refused(KEY_TAKEN));
    }
    seen.extend(priors.iter().map(|p| p.seen.clone()));
    judge(&seen).map_err(Fault::Refused)?;

    let replaced: Vec<String> = priors.iter().map(|p| p.seen.id.clone()).collect();
    let replaces = replaced.first().cloned().unwrap_or_default();
    let n = match &own {
        Some(f) => {
            let extra = extra_over(f, new)?;
            let [who, source, ledger_id] = said_by(f, new, line);
            db.exec(
                FACT_BACK,
                vec![
                    Val::Int(f.n),
                    Val::Int(line.at),
                    t(if same { &f.replaces } else { &replaces }),
                    t(who),
                    t(&f.author_proof),
                    t(&f.author_kid),
                    t(ledger_id),
                    t(source),
                    Val::Int(new.as_of),
                    Val::Real(new.confidence),
                    t(&extra),
                ],
            )
            .await?;
            let now_about = vec![
                Val::Int(f.n),
                t(new.kind),
                t(&about.subject),
                t(&about.relation),
                t(&about.skey),
            ];
            db.exec(FACT_ABOUT, now_about).await?;
            if f.subject != about.subject {
                db.exec(FTS_DROP, vec![Val::Int(f.n)]).await?;
                let words = vec![Val::Int(f.n), t(&f.text), t(&about.subject), t(&f.concerns)];
                db.exec(FTS_ADD, words).await?;
            }
            f.n
        }
        None => {
            let hash = text_hash(new.text);
            let first_author = match priors.first() {
                Some(p) => p.seen.first_author.clone(),
                None => line.who.to_string(),
            };
            db.exec(
                FACT_ADD,
                vec![
                    t(new.id),
                    t(new.scope),
                    t(new.kind),
                    t(new.text),
                    t(&hash),
                    t(new.subject),
                    t(new.relation),
                    t(new.skey),
                    t(new.concerns),
                    t(new.source),
                    Val::Int(new.as_of),
                    Val::Int(line.at),
                    t(line.who),
                    t(&first_author),
                    t(line.proof),
                    t(line.kid),
                    t(line.ledger_id),
                    Val::Real(new.confidence),
                    t(&replaces),
                    t(new.extra),
                ],
            )
            .await?;
            let rows = db.rows(FACT_N, vec![t(new.id)]).await?;
            let n = match rows.first() {
                Some(row) => int(row, 0)?,
                None => return Err(Fault::Shape("saved row not found")),
            };
            db.exec(FTS_ADD, vec![Val::Int(n), t(new.text), t(new.subject), t(new.concerns)])
                .await?;
            db.exec(QUEUE_ADD, vec![Val::Int(n), t(&hash), Val::Int(line.at)])
                .await?;
            n
        }
    };
    for p in &priors {
        db.exec(
            FACT_RETIRE,
            vec![Val::Int(p.n), Val::Int(line.at), t(line.who), t("replaced"), t(new.id)],
        )
        .await?;
    }
    if same {
        add_line(db, line, "save", new.id, "same", "").await?;
        return Ok(Saved::Same);
    }
    let act = if seen.is_empty() { "save" } else { "change" };
    add_line(db, line, act, new.id, "", &replaced.join(" ")).await?;
    Ok(match own {
        Some(_) => Saved::Back { n, replaced },
        None => Saved::New { n, replaced },
    })
}

/// What a record is about, and the key that gives.
struct About {
    subject: String,
    relation: String,
    skey: String,
}

impl About {
    /// The same for text that is there already as `f`: what the save leaves out
    /// stays as it was, and the key follows.
    fn over(mut self, f: &Fact, new: &NewFact<'_>) -> About {
        if self.subject.is_empty() {
            self.subject = f.subject.clone();
        }
        if self.relation.is_empty() {
            self.relation = f.relation.clone();
        }
        if self.skey.is_empty() {
            self.skey = skey_of(new.scope, new.kind, &self.subject, &self.relation);
        }
        self
    }
}

/// The author, the source and the ledger entry of text saved again, by the
/// rule for a second save. A name that was only claimed gives way to the new one. A
/// writer the service had checked stays, and a save from nobody checked leaves
/// the source and the entry too. How the author is known is never the save's
/// to change: text nobody signed is not proven by a later signature.
fn said_by<'a>(f: &'a Fact, new: &NewFact<'a>, line: &Line<'a>) -> [&'a str; 3] {
    let checked = f.author_proof != CLAIMED || !f.ledger_id.is_empty();
    match (checked, line.ledger_id.is_empty()) {
        (false, _) => [line.who, new.source, line.ledger_id],
        (true, false) => [&f.author, new.source, line.ledger_id],
        (true, true) => [&f.author, &f.source, &f.ledger_id],
    }
}

/// The `extra` of text saved again: what the save says over what was there. A
/// candidate saved as a live record is a candidate in no state any more; a
/// candidate saved again keeps the state it is in.
fn extra_over(f: &Fact, new: &NewFact<'_>) -> Result<String, Fault> {
    let mut extra = members(&f.extra)?;
    if f.kind.starts_with(CANDIDATE) && !new.kind.starts_with(CANDIDATE) {
        extra.remove("resolution");
    }
    for (name, value) in members(new.extra)? {
        let state_kept = name == "resolution" && extra.contains_key(&name);
        if !value.is_null() && !state_kept {
            extra.insert(name, value);
        }
    }
    Ok(serde_json::Value::Object(extra).to_string())
}

/// Delete, as the store does it: the record is hidden and stays. Its full text
/// and its place in the queue go; its vectors stay but are read by nothing
/// while it is hidden. `line.why` is the reason and goes into the row and the
/// audit line.
pub async fn hide<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Done, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = hide_in(db, id, line, judge).await;
    let out = finish(db, done).await;
    with_refusal(db, line, id, out).await
}

async fn hide_in<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Done, Fault> {
    if line.who.is_empty() || line.proof.is_empty() || line.door.is_empty() {
        return Err(Fault::Refused(EMPTY_FIELD));
    }
    let f = fact(db, id).await?.ok_or(Fault::Refused(NO_SUCH_RECORD))?;
    judge(&touched(&f, Part::Target)).map_err(Fault::Refused)?;
    if f.is_hidden() {
        add_line(db, line, "delete", id, "already", "").await?;
        return Ok(Done::Already);
    }
    db.exec(
        FACT_HIDE,
        vec![Val::Int(f.n), Val::Int(line.at), t(line.who), t(line.why)],
    )
    .await?;
    db.exec(FTS_DROP, vec![Val::Int(f.n)]).await?;
    db.exec(QUEUE_DROP, vec![Val::Int(f.n)]).await?;
    add_line(db, line, "delete", id, "", "").await?;
    Ok(Done::Now)
}

/// Bring a hidden record back: it is found again by full text, and it waits
/// for a vector if it has none of its text. A record that held a key is not
/// brought back while another live record holds that key.
pub async fn restore<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Done, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = restore_in(db, id, line, judge).await;
    let out = finish(db, done).await;
    with_refusal(db, line, id, out).await
}

async fn restore_in<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Done, Fault> {
    if line.who.is_empty() || line.proof.is_empty() || line.door.is_empty() {
        return Err(Fault::Refused(EMPTY_FIELD));
    }
    let f = fact(db, id).await?.ok_or(Fault::Refused(NO_SUCH_RECORD))?;
    judge(&touched(&f, Part::Target)).map_err(Fault::Refused)?;
    if !f.is_hidden() {
        add_line(db, line, "restore", id, "already", "").await?;
        return Ok(Done::Already);
    }
    if !f.is_retired() && !live_keyed(db, &f.scope, &f.skey, &f.id).await?.is_empty() {
        return Err(Fault::Refused(KEY_TAKEN));
    }
    db.exec(FACT_SHOW, vec![Val::Int(f.n)]).await?;
    db.exec(FTS_ADD, vec![Val::Int(f.n), t(&f.text), t(&f.subject), t(&f.concerns)])
        .await?;
    db.exec(QUEUE_ADD, vec![Val::Int(f.n), t(&f.text_hash), Val::Int(line.at)])
        .await?;
    add_line(db, line, "restore", id, "", "").await?;
    Ok(Done::Now)
}

/// The full-text step of a recall: the best matches of the question's words in
/// one scope, best first. Hidden records, candidates and turn episodes are
/// never among them. With
/// `live_only` the replaced ones and the checkpoints are left out too; without
/// it they come along, marked, and the ranking puts the replaced ones below
/// what replaced them.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn search_text<D: Db>(
    db: &D,
    scope: &str,
    question: &str,
    limit: i64,
    live_only: bool,
) -> Result<Vec<Hit>, Fault> {
    matches_of(db, scope, question, limit, live_only, false).await
}

async fn matches_of<D: Db>(
    db: &D,
    scope: &str,
    question: &str,
    limit: i64,
    live_only: bool,
    episodes: bool,
) -> Result<Vec<Hit>, Fault> {
    let expr = match_expr(question);
    if expr.is_empty() || limit <= 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for row in db
        .rows(
            SEARCH_TEXT,
            vec![
                t(&expr),
                t(scope),
                Val::Int(i64::from(live_only)),
                Val::Int(limit),
                Val::Int(i64::from(episodes)),
            ],
        )
        .await?
    {
        out.push(Hit {
            n: int(&row, 0)?,
            id: text(&row, 1)?,
            score: real(&row, 2)?,
            retired_at: int(&row, 3)?,
            as_of: int(&row, 4)?,
            text: text(&row, 5)?,
            kind: text(&row, 6)?,
            replaced_by: text(&row, 7)?,
            subject: text(&row, 8)?,
            relation: text(&row, 9)?,
        });
    }
    Ok(out)
}

/// One record for each subject and relation: the
/// newest, whatever its type. With the history the others stay, each marked
/// with the one that stands for it, and a live record goes before a replaced
/// one. A record without a subject or a relation stands for itself. Only what
/// the search found is compared.
fn elected(scope: &str, found: Vec<Hit>, when: When) -> Vec<Hit> {
    let key = |h: &Hit| record::state_key(scope, &h.subject, &h.relation);
    let mut first: HashMap<String, (bool, i64, String)> = HashMap::new();
    for h in &found {
        let Some(k) = key(h) else { continue };
        let live = when != When::All || !h.is_retired();
        let place = (live, h.as_of, h.id.clone());
        if first.get(&k).is_none_or(|best| *best < place) {
            first.insert(k, place);
        }
    }
    let mut out = Vec::with_capacity(found.len());
    for mut h in found {
        let best = key(&h).and_then(|k| first.get(&k));
        if let Some((_, _, id)) = best.filter(|(_, _, id)| *id != h.id) {
            if when != When::All {
                continue;
            }
            if h.replaced_by.is_empty() {
                h.replaced_by = id.clone();
            }
        }
        out.push(h);
    }
    out
}

/// What a search by meaning outside this store found, and how its list is joined
/// with this store's search by words: each list gives a record its weight divided
/// by `rrf_k` + the record's place, and the sum decides.
#[derive(Debug, Clone, Copy)]
pub struct Near<'a> {
    /// Best first. Only the ids are taken from that search.
    pub ids: &'a [String],
    /// How alike the question each of `ids` is ([`Lists::alike`]); empty if that search
    /// did not say, and then no record is left out as too far from the question.
    pub alike: &'a [f64],
    /// The same for the facts nearest by one of their pieces ([`crate::pieces`]).
    pub pieces: &'a [String],
    pub rank: RankingParams,
    /// The time now, from which a record's age counts.
    pub now: i64,
}

/// [`search_joined`] with the search by words alone, and no setting changed.
#[cfg(test)]
pub async fn search_ranked<D: Db>(
    db: &D,
    scope: &str,
    question: &str,
    limit: usize,
    episodes: bool,
    when: When,
) -> Result<Vec<Hit>, Fault> {
    let near = Near {
        ids: &[],
        alike: &[],
        pieces: &[],
        rank: RankingParams::default().by_words(),
        now: 0,
    };
    let (hits, _) = search_joined(db, scope, question, limit, episodes, when, &near).await?;
    Ok(hits)
}

/// Whether a recall may give this record: what `SEARCH_TEXT` leaves out, for one
/// that is read by its id.
fn recalled(f: &Fact, scope: &str, live_only: bool, episodes: bool) -> bool {
    f.scope == scope
        && !f.is_hidden()
        && !f.kind.starts_with(CANDIDATE)
        && (episodes || f.kind != "episode")
        && (!live_only || (!f.is_retired() && f.kind != "project_state"))
}

/// `found` in the order of its scores, each times what the record's age and
/// confidence leave of it. Only a test call asks for this.
async fn weighed<D: Db>(db: &D, found: Vec<Hit>, near: &Near<'_>) -> Result<Vec<Hit>, Fault> {
    let mut out = Vec::with_capacity(found.len());
    for h in found {
        // The search by words does not give the confidence.
        let sure = if near.rank.confidence_weight > 0.0 {
            fact(db, &h.id).await?.map_or(1.0, |f| f.confidence)
        } else {
            1.0
        };
        let score = h.score * near.rank.weight(&h.kind, h.as_of, sure, near.now);
        out.push(Hit { score, ..h });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(out)
}

/// The text search joined with `near`, and the ranking steps of [`rank`] on the
/// joined list: facts about one thing come newest first, and replaced ones, where
/// [`When`] asks for them, behind the live ones. Every record is given as this
/// store has it; an id it does not have, or may not give, is passed over. Past
/// the depth of the steps the order of the joined list holds. Last, of the `limit` best,
/// those far from the question are left out ([`rank::near_enough`]).
///
/// A record that only `near` has is read by its id, one statement each: the
/// store allows no statement for many. The second value counts the ids of `near`
/// that were looked for and that this store has no record of, deleted or not.
pub async fn search_joined<D: Db>(
    db: &D,
    scope: &str,
    question: &str,
    limit: usize,
    episodes: bool,
    when: When,
    near: &Near<'_>,
) -> Result<(Vec<Hit>, usize), Fault> {
    if limit == 0 {
        return Ok((Vec::new(), 0));
    }
    let wide = (near.rank.steps.depth.max(rank::DEPTH) + rank::SPARE) as i64;
    let asked = rank::question(question);
    let live_only = when == When::Now;
    let by_words = matches_of(db, scope, &asked, wide, live_only, episodes).await?;
    let word_ids = by_words.iter().map(|h| h.id.clone()).collect();
    let mut by_words: HashMap<String, Hit> = by_words.into_iter().map(|h| (h.id.clone(), h)).collect();
    let lists = [
        (near.ids.to_vec(), near.rank.knn_weight),
        (near.pieces.to_vec(), near.rank.piece_weight),
        (word_ids, near.rank.text_weight),
    ];
    // As many as a recall looks at. `elected` keeps the
    // newest record of a subject and relation: one from far down the word list
    // would drop the best match and then be too far down to be given itself.
    let most = if near.ids.is_empty() {
        usize::MAX
    } else {
        near.rank.looks_at(limit)
    };
    let mut found = Vec::new();
    let mut unknown = 0;
    for (id, score) in crate::ranking::rrf_weighted(&lists, near.rank.rrf_k) {
        if found.len() == most {
            break;
        }
        let hit = match by_words.remove(&id) {
            Some(hit) => hit,
            None => match fact(db, &id).await? {
                Some(f) if recalled(&f, scope, live_only, episodes) => Hit::from(f),
                Some(_) => continue,
                None => {
                    unknown += 1;
                    continue;
                }
            },
        };
        if let When::At(t) = when
            && (hit.as_of > t || (hit.retired_at != 0 && hit.retired_at <= t))
        {
            continue;
        }
        found.push(Hit { score, ..hit });
    }
    let mut found = elected(scope, found, when);
    if near.rank.weighs() {
        found = weighed(db, found, near).await?;
    }
    let candidates: Vec<rank::Candidate<'_>> = found
        .iter()
        .map(|h| rank::Candidate {
            replaced: when == When::All && h.is_replaced(),
            turn: h.kind == "episode",
            as_of: h.as_of,
            text: &h.text,
        })
        .collect();
    // A question for the history, or for one day, has the older facts too, and the far
    // ones.
    let mut steps = near.rank.steps;
    if !live_only {
        steps.older_out = 0.0;
    }
    let (mut places, left_out) = rank::order(&candidates, &asked, &steps);
    let mut rest: Vec<usize> = (0..found.len())
        .filter(|i| !places.contains(i) && !left_out.contains(i))
        .collect();
    rest.sort_by_key(|&i| candidates[i].replaced);
    places.extend(rest);
    places.truncate(limit);
    if live_only && let Some(nearest) = near.alike.first() {
        let farther = |i: usize| {
            let place = near.ids.iter().position(|id| *id == found[i].id)?;
            Some(nearest - near.alike.get(place)?)
        };
        let by_words = |i: usize| lists[2].0.iter().position(|id| *id == found[i].id);
        places = rank::near_enough(places, farther, by_words, &near.rank.steps);
    }
    let hits = places.into_iter().map(|i| found[i].clone()).collect();
    Ok((hits, unknown))
}

/// One record as a listing gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub text: String,
    pub as_of: i64,
    /// The rest of the record, as JSON text; `""` where the listing has none.
    pub extra: String,
}

/// One lane of a scope, counted without the deleted records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// `episodic`, `curated` or `candidate`. An empty lane is not listed.
    pub name: String,
    pub count: i64,
    pub oldest: i64,
    pub newest: i64,
}

pub async fn lanes<D: Db>(db: &D, scope: &str) -> Result<Vec<Lane>, Fault> {
    db.rows(LANES, vec![t(scope)])
        .await?
        .iter()
        .map(|row| {
            Ok(Lane {
                name: text(row, 0)?,
                count: int(row, 1)?,
                oldest: int(row, 2)?,
                newest: int(row, 3)?,
            })
        })
        .collect()
}

/// The live records of one kind, newest first.
pub async fn newest_of<D: Db>(db: &D, scope: &str, kind: &str, limit: usize) -> Result<Vec<Listed>, Fault> {
    let params = vec![t(scope), t(kind), Val::Int(limit as i64)];
    db.rows(KIND_NEWEST, params)
        .await?
        .iter()
        .map(|row| {
            Ok(Listed {
                id: text(row, 0)?,
                text: text(row, 1)?,
                as_of: int(row, 2)?,
                extra: String::new(),
            })
        })
        .collect()
}

/// The turn episodes from `since` on, oldest first. Deleted ones are not there.
pub async fn episodes_since<D: Db>(db: &D, scope: &str, since: i64, limit: usize) -> Result<Vec<Listed>, Fault> {
    let params = vec![t(scope), Val::Int(since), Val::Int(limit as i64)];
    db.rows(EPISODES_SINCE, params)
        .await?
        .iter()
        .map(|row| {
            Ok(Listed {
                id: text(row, 0)?,
                text: text(row, 1)?,
                as_of: int(row, 2)?,
                extra: text(row, 3)?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------

/// A candidate is a record whose kind is this and then the type it asks to be.
/// It is saved like any record, with no key, so it replaces nothing; its
/// `extra` says `"resolution": "open"`. No search gives it back.
pub const CANDIDATE: &str = "candidate/";

pub const NOT_CANDIDATE: &str = "not_candidate";
pub const RESOLVED: &str = "already_resolved";
pub const HUMAN_ONLY: &str = "human_only";
pub const INVARIANT_PRIOR: &str = "invariant_prior";
pub const NOT_PROMOTED: &str = "not_promoted";
pub const REPLACED_SINCE: &str = "replaced_since";

pub(crate) fn members(extra: &str) -> Result<serde_json::Map<String, serde_json::Value>, Fault> {
    serde_json::from_str(extra).map_err(|_| Fault::Shape("extra is not an object"))
}

/// The record `id` as an open candidate, with its members and the type it asks
/// to be.
async fn open_candidate<D: Db>(
    db: &D,
    id: &str,
) -> Result<(Fact, serde_json::Map<String, serde_json::Value>, String), Fault> {
    let f = fact(db, id).await?.ok_or(Fault::Refused(NO_SUCH_RECORD))?;
    if f.is_hidden() {
        return Err(Fault::Refused(HIDDEN_RECORD));
    }
    let asked = f
        .kind
        .strip_prefix(CANDIDATE)
        .ok_or(Fault::Refused(NOT_CANDIDATE))?
        .to_string();
    let extra = members(&f.extra)?;
    if extra.get("resolution").and_then(|v| v.as_str()) != Some("open") {
        return Err(Fault::Refused(RESOLVED));
    }
    Ok((f, extra, asked))
}

/// What a promotion says besides who and when.
#[derive(Debug, Clone, Default)]
pub struct Promotion<'a> {
    pub run_id: &'a str,
    /// What the gates found, for the record.
    pub gate: &'a str,
    /// More sessions the fact was found in.
    pub lineage: &'a [String],
    /// Records it replaces besides the live ones of its key.
    pub older: &'a [String],
}

/// Make an open candidate a live record of the type it asked for, dated now. A
/// current state with a subject and a relation replaces the live records of
/// that key, unless an invariant says something about it. `judge` sees them
/// first. The answer is the ids it replaced.
pub async fn promote<D: Db>(
    db: &D,
    id: &str,
    by: &Promotion<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Vec<String>, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = promote_in(db, id, by, line, judge).await;
    let out = finish(db, done).await;
    with_refusal(db, line, id, out).await
}

async fn promote_in<D: Db>(
    db: &D,
    id: &str,
    by: &Promotion<'_>,
    line: &Line<'_>,
    judge: impl FnOnce(&[Touched]) -> Result<(), &'static str>,
) -> Result<Vec<String>, Fault> {
    let (f, mut extra, kind) = open_candidate(db, id).await?;
    // The types a person alone may make live .
    if crate::record::human_only_type(&kind) {
        return Err(Fault::Refused(HUMAN_ONLY));
    }
    let mut skey = String::new();
    let mut priors = Vec::new();
    if kind == "current_state" && !f.subject.is_empty() && !f.relation.is_empty() {
        let about = vec![t(&f.scope), t(&f.subject), t(&f.relation), t(id)];
        if !db.rows(INVARIANT_ABOUT, about).await?.is_empty() {
            return Err(Fault::Refused(INVARIANT_PRIOR));
        }
        skey = skey_of(&f.scope, &kind, &f.subject, &f.relation);
        priors = replaced_by_act(db, &f.scope, &skey, id, by.older).await?;
    }
    let seen: Vec<Touched> = priors.iter().map(|p| p.seen.clone()).collect();
    judge(&seen).map_err(Fault::Refused)?;
    let replaced: Vec<String> = seen.iter().map(|s| s.id.clone()).collect();
    let why = format!("promoted:{}", by.run_id);
    for p in &priors {
        let params = vec![Val::Int(p.n), Val::Int(line.at), t(line.who), t(&why), t(id)];
        db.exec(FACT_RETIRE, params).await?;
    }
    extra.insert("resolution".into(), "promoted".into());
    extra.insert("promotion_run".into(), by.run_id.into());
    extra.insert("gate".into(), by.gate.into());
    let from = extra.get("derived_from").and_then(|v| v.as_str());
    let from = crate::record::merge_lineage(from.unwrap_or(""), by.lineage);
    extra.insert("derived_from".into(), from.into());
    extra.insert("distilled_at".into(), f.as_of.into());
    extra.insert("promoted_by".into(), line.who.into());
    let extra = serde_json::Value::Object(extra).to_string();
    let replaces = replaced.first().cloned().unwrap_or_default();
    let params = vec![
        Val::Int(f.n),
        t(&kind),
        t(&skey),
        t(&extra),
        Val::Int(line.at),
        t(&replaces),
    ];
    db.exec(FACT_STATE, params).await?;
    add_line(db, line, "promote", id, "", &replaced.join(" ")).await?;
    Ok(replaced)
}

/// How a candidate is closed without a promotion.
#[derive(Debug, Clone, Default)]
pub struct Closing<'a> {
    pub run_id: &'a str,
    /// `rejected` or `duplicate`.
    pub resolution: &'a str,
    pub reason: &'a str,
    /// The record it says the same as, or `""`.
    pub duplicate_of: &'a str,
}

/// Close an open candidate without promoting it. It stays.
pub async fn resolve<D: Db>(db: &D, id: &str, how: &Closing<'_>, line: &Line<'_>) -> Result<(), Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = resolve_in(db, id, how, line).await;
    let out = finish(db, done).await;
    with_refusal(db, line, id, out).await
}

async fn resolve_in<D: Db>(db: &D, id: &str, how: &Closing<'_>, line: &Line<'_>) -> Result<(), Fault> {
    let (f, mut extra, _) = open_candidate(db, id).await?;
    extra.insert("resolution".into(), how.resolution.into());
    extra.insert("resolution_run".into(), how.run_id.into());
    extra.insert("resolution_reason".into(), how.reason.into());
    extra.insert("duplicate_of".into(), how.duplicate_of.into());
    extra.insert("resolved_by".into(), line.who.into());
    let extra = serde_json::Value::Object(extra).to_string();
    let params = vec![
        Val::Int(f.n),
        t(&f.kind),
        t(&f.skey),
        t(&extra),
        Val::Int(f.as_of),
        t(&f.replaces),
    ];
    db.exec(FACT_STATE, params).await?;
    add_line(db, line, how.resolution, id, "", "").await
}

/// The state a record's `extra` says a candidate is in, or `""`.
pub fn state_of(extra: &str) -> Result<String, Fault> {
    let extra = members(extra)?;
    let state = extra.get("resolution").and_then(|v| v.as_str());
    Ok(state.unwrap_or("").to_string())
}

/// The invariant that says something about `subject` and `relation` in `scope`,
/// other than the record `but`.
pub async fn invariant_about<D: Db>(
    db: &D,
    scope: &str,
    subject: &str,
    relation: &str,
    but: &str,
) -> Result<Option<String>, Fault> {
    let about = vec![t(scope), t(subject), t(relation), t(but)];
    let rows = db.rows(INVARIANT_ABOUT, about).await?;
    rows.first().map(|row| text(row, 0)).transpose()
}

/// The records of `scope` that the run `run_id` promoted and that are not
/// deleted, oldest first.
pub async fn promoted_by_run<D: Db>(db: &D, scope: &str, run_id: &str) -> Result<Vec<String>, Fault> {
    let rows = db.rows(PROMOTED_BY_RUN, vec![t(scope), t(run_id)]).await?;
    rows.iter().map(|row| text(row, 0)).collect()
}

/// Undo one promotion: the record is a candidate again (`rolled_back`) and what
/// that promotion replaced is live again, the deleted ones excepted. A record
/// deleted or replaced since is not rolled back. The answer is the ids brought
/// back.
pub async fn rollback<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Vec<String>, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = rollback_in(db, id, line, judge).await;
    let out = finish(db, done).await;
    with_refusal(db, line, id, out).await
}

async fn rollback_in<D: Db>(
    db: &D,
    id: &str,
    line: &Line<'_>,
    judge: impl FnOnce(&Touched) -> Result<(), &'static str>,
) -> Result<Vec<String>, Fault> {
    let f = fact(db, id).await?.ok_or(Fault::Refused(NO_SUCH_RECORD))?;
    judge(&touched(&f, Part::Target)).map_err(Fault::Refused)?;
    if f.is_hidden() {
        return Err(Fault::Refused(HIDDEN_RECORD));
    }
    let mut extra = members(&f.extra)?;
    if extra.get("resolution").and_then(|v| v.as_str()) != Some("promoted") {
        return Err(Fault::Refused(NOT_PROMOTED));
    }
    if f.is_retired() {
        return Err(Fault::Refused(REPLACED_SINCE));
    }
    let run_id = extra.get("promotion_run").and_then(|v| v.as_str());
    let why = format!("promoted:{}", run_id.unwrap_or(""));
    let mut back = Vec::new();
    for row in db.rows(REPLACED_BY, vec![t(id), t(&why)]).await? {
        db.exec(FACT_UNRETIRE, vec![Val::Int(int(&row, 0)?)]).await?;
        back.push(text(&row, 1)?);
    }
    extra.insert("resolution".into(), "rolled_back".into());
    extra.insert("rolled_back_by".into(), line.who.into());
    let extra = serde_json::Value::Object(extra).to_string();
    let kind = format!("{CANDIDATE}{}", f.kind);
    let params = vec![Val::Int(f.n), t(&kind), t(""), t(&extra), Val::Int(f.as_of), t("")];
    db.exec(FACT_STATE, params).await?;
    add_line(db, line, "rollback", id, "", &back.join(" ")).await?;
    Ok(back)
}

/// One candidate as the listing gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub text: String,
    pub as_of: i64,
    pub extra: String,
    pub kind: String,
    pub subject: String,
    pub relation: String,
    pub confidence: f64,
}

/// The candidates in one state (`open`, `promoted`, `rejected`, `duplicate`,
/// `rolled_back`) or in every one (`all`), oldest first.
pub async fn candidates<D: Db>(db: &D, scope: &str, resolution: &str, limit: usize) -> Result<Vec<Candidate>, Fault> {
    let params = vec![t(scope), t(resolution), Val::Int(limit as i64)];
    db.rows(CANDIDATES, params)
        .await?
        .iter()
        .map(|row| {
            Ok(Candidate {
                id: text(row, 0)?,
                text: text(row, 1)?,
                as_of: int(row, 2)?,
                extra: text(row, 3)?,
                kind: text(row, 4)?,
                subject: text(row, 5)?,
                relation: text(row, 6)?,
                confidence: real(row, 7)?,
            })
        })
        .collect()
}

/// How many candidates of a scope are in each state. A state nobody is in is
/// not listed.
pub async fn resolutions<D: Db>(db: &D, scope: &str) -> Result<Vec<(String, i64)>, Fault> {
    db.rows(RESOLUTIONS, vec![t(scope)])
        .await?
        .iter()
        .map(|row| Ok((text(row, 0)?, int(row, 1)?)))
        .collect()
}

/// Is the fact waiting for a vector, and for which text?
// No caller in the service yet.
#[allow(dead_code)]
pub async fn queued<D: Db>(db: &D, fact_n: i64) -> Result<Option<String>, Fault> {
    let rows = db.rows(QUEUE_HAS, vec![Val::Int(fact_n)]).await?;
    match rows.first() {
        None => Ok(None),
        Some(row) => Ok(Some(text(row, 0)?)),
    }
}

/// Store a vector for a fact's own text. It is written only while the fact
/// still has the text the vector was made from and is not hidden; the answer
/// says whether it is there now.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn vector_put<D: Db>(db: &D, v: &NewVector<'_>) -> Result<bool, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = vector_put_in(db, v).await;
    finish(db, done).await
}

async fn vector_put_in<D: Db>(db: &D, v: &NewVector<'_>) -> Result<bool, Fault> {
    db.exec(
        VECTOR_PUT,
        vec![
            Val::Int(v.fact_n),
            Val::Int(v.piece),
            t(v.level),
            t(v.model),
            Val::Int(v.dims),
            Val::Blob(v.vector.to_vec()),
            t(v.text_hash),
        ],
    )
    .await?;
    let there = db
        .rows(
            VECTOR_HAS,
            vec![
                Val::Int(v.fact_n),
                Val::Int(v.piece),
                t(v.level),
                t(v.model),
                t(v.text_hash),
            ],
        )
        .await?;
    Ok(!there.is_empty())
}

/// The numbers the model gave for one piece of a fact's text, with the piece's
/// number (0 is the whole text) and the name they are kept under.
pub type Given<'a> = (i64, &'a str, &'a [f32]);

/// Both levels of each vector, all in one step: every one is kept or none is.
/// `false`, and nothing kept, if the fact has another text now or is hidden.
pub async fn give_vectors<D: Db>(db: &D, fact_n: i64, text_hash: &str, given: &[Given<'_>]) -> Result<bool, Fault> {
    let kept: Vec<[Vec<u8>; 2]> = given
        .iter()
        .map(|(_, _, numbers)| [nearest::bytes_of(numbers), nearest::coarse(numbers)])
        .collect();
    let mut rows = Vec::with_capacity(2 * given.len());
    for (&(piece, model, numbers), kept) in given.iter().zip(&kept) {
        let levels = nearest::levels(numbers.len());
        for ((level, dims, _), vector) in levels.into_iter().zip(kept) {
            rows.push(NewVector {
                fact_n,
                piece,
                level,
                model,
                dims: dims as i64,
                text_hash,
                vector,
            });
        }
    }
    work_done(db, &rows).await
}

/// [`give_vectors`] for the whole text alone.
#[cfg(test)]
pub async fn give_vector<D: Db>(
    db: &D,
    fact_n: i64,
    text_hash: &str,
    model: &str,
    numbers: &[f32],
) -> Result<bool, Fault> {
    give_vectors(db, fact_n, text_hash, &[(0, model, numbers)]).await
}

/// Which facts of a scope a search by meaning is over. Turns are in none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Among {
    /// What a plain recall gives: no replaced fact and no checkpoint.
    Live,
    /// These as well.
    All,
    /// What a plain recall gives, and the turns.
    LiveTurns,
    /// All of them, and the turns.
    AllTurns,
    /// The open candidates, which no recall gives.
    Open,
}

impl Among {
    const fn name(self) -> &'static str {
        match self {
            Among::Live => "live",
            Among::All => "all",
            Among::LiveTurns => "live-turns",
            Among::AllTurns => "all-turns",
            Among::Open => "open",
        }
    }
}

/// Of how many facts the fine vectors are compared, for `how_many` asked for. One byte a
/// number moves a distance by up to 0.0023; the tenth and the forty-eighth place were
/// at least 0.0165 apart in 451 questions, the fortieth and that one only 0.0006.
pub const fn wide(how_many: usize) -> usize {
    let twice = how_many.saturating_mul(2);
    if twice > 48 { twice } else { 48 }
}

/// The facts nearest to a question, best first in each list.
#[derive(Debug, Default, PartialEq)]
pub struct Lists {
    /// By their whole vectors.
    pub whole: Vec<String>,
    /// How alike the question each of `whole` is, from -1 to 1.
    pub alike: Vec<f64>,
    /// By the best of their pieces; empty if these are not asked for.
    pub pieces: Vec<String>,
}

/// The `how_many` facts nearest to a question's vector, in each list. The store
/// compares, so no vector crosses to here; it leaves out one that cannot be compared,
/// which the nightly check finds. `models` names the whole vectors and those of the
/// pieces, or nothing if these are not asked for. `None` if no fact has a whole vector
/// that can be compared, which says nothing about what is near ([`has_any`]).
pub async fn near_facts<D: Db>(
    db: &D,
    scope: &str,
    among: Among,
    models: (&str, &str),
    question: &[f32],
    how_many: usize,
) -> Result<Option<Lists>, Fault> {
    let most = |n: usize| Val::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let asked = vec![
        t(scope),
        t(among.name()),
        t(models.0),
        t(models.1),
        most(wide(how_many)),
        Val::Blob(nearest::bytes_of(question)),
        most(how_many),
    ];
    let mut out = Lists::default();
    for row in db.rows(NEAREST, asked).await? {
        let id = text(&row, 1)?;
        if text(&row, 0)? == "whole" {
            out.whole.push(id);
            out.alike.push(real(&row, 2)?);
        } else {
            out.pieces.push(id);
        }
    }
    Ok((!out.whole.is_empty()).then_some(out))
}

/// What is wrong with the vectors of a fact, in the order it is looked for. The
/// last is no fault of the whole vector, and [`check_vectors`] does not find it:
/// how many pieces a fact has is known from its text alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flaw {
    /// Made by the right model from the right text, but not as long as it must be.
    Size,
    /// Made from a text the fact no longer has.
    OldText,
    OtherModel,
    /// One of the two levels is there, the other is not.
    Kind,
    /// No vector at all.
    Missing,
    /// The whole vector is right, one of a piece is not there.
    Pieces,
}

impl Flaw {
    pub const fn name(self) -> &'static str {
        match self {
            Flaw::Size => "size",
            Flaw::OldText => "old_text",
            Flaw::OtherModel => "other_model",
            Flaw::Kind => "kind",
            Flaw::Missing => "none",
            Flaw::Pieces => "pieces",
        }
    }
}

/// What the store says of one stored vector, without its numbers.
struct Known {
    level: String,
    model: String,
    dims: i64,
    bytes: i64,
    text_hash: String,
}

/// What is wrong with a fact's vectors, if anything is: a proper fact has, for
/// each level, a vector of `model` that was made from the text of `text_hash`
/// and is as long as one of `dims` numbers must be.
fn flaw_of(known: &[Known], text_hash: &str, model: &str, dims: usize) -> Option<Flaw> {
    let levels = nearest::levels(dims);
    let right = |k: &&Known| k.model == model && k.text_hash == text_hash;
    let fits = |k: &Known| {
        levels
            .iter()
            .any(|&(level, dims, bytes)| k.level == level && k.dims == dims as i64 && k.bytes == bytes as i64)
    };
    let has = |level: &str| known.iter().filter(right).any(|k| k.level == level);
    if known.iter().filter(right).any(|k| !fits(k)) {
        return Some(Flaw::Size);
    }
    if levels.iter().all(|(level, ..)| has(level)) {
        return None;
    }
    if known.iter().any(|k| k.model == model && k.text_hash != text_hash) {
        return Some(Flaw::OldText);
    }
    if known.iter().any(|k| k.model != model) {
        return Some(Flaw::OtherModel);
    }
    Some(if known.is_empty() { Flaw::Missing } else { Flaw::Kind })
}

/// One fact as the check of the vectors sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub n: i64,
    pub id: String,
    pub flaw: Option<Flaw>,
}

/// The next `how_many` facts after number `after`, each with what is wrong with
/// its vectors. No hidden fact is among them, and a replaced one only with `replaced`.
pub async fn check_vectors<D: Db>(
    db: &D,
    after: i64,
    how_many: i64,
    replaced: bool,
    model: &str,
    dims: usize,
) -> Result<Vec<Checked>, Fault> {
    let asked = [after, how_many, i64::from(replaced)].map(Val::Int);
    let rows = db.rows(VECTORS_CHECK, asked.to_vec()).await?;
    let mut out = Vec::new();
    for of_one in rows.chunk_by(|a, b| a.first() == b.first()) {
        let first = &of_one[0];
        let mut known = Vec::new();
        for row in of_one {
            if row.get(3) == Some(&Val::Null) {
                continue;
            }
            known.push(Known {
                level: text(row, 3)?,
                model: text(row, 4)?,
                dims: int(row, 5)?,
                bytes: int(row, 6)?,
                text_hash: text(row, 7)?,
            });
        }
        out.push(Checked {
            n: int(first, 0)?,
            id: text(first, 1)?,
            flaw: flaw_of(&known, &text(first, 2)?, model, dims),
        });
    }
    Ok(out)
}

/// The act under which a night's check of the vectors stands in the audit.
pub const VECTOR_CHECK: &str = "vector-check";

/// Write the line of one night's check, its numbers in `line.why`, and give back
/// when the one before it was written and its numbers.
pub async fn checked<D: Db>(db: &D, line: &Line<'_>) -> Result<Option<(i64, String)>, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = checked_in(db, line).await;
    finish(db, done).await
}

async fn checked_in<D: Db>(db: &D, line: &Line<'_>) -> Result<Option<(i64, String)>, Fault> {
    let before = match db.rows(AUDIT_LAST, vec![t(VECTOR_CHECK)]).await?.first() {
        Some(row) => Some((int(row, 0)?, text(row, 1)?)),
        None => None,
    };
    add_line(db, line, VECTOR_CHECK, "", "", "").await?;
    Ok(before)
}

/// Whether a scope has any of these facts, with or without a vector.
pub async fn has_any<D: Db>(db: &D, scope: &str, among: Among) -> Result<bool, Fault> {
    let one = db.rows(AMONG_HAS, vec![t(scope), t(among.name())]).await?;
    Ok(!one.is_empty())
}

fn vector_row(r: &[Val]) -> Result<VectorRow, Fault> {
    Ok(VectorRow {
        fact_n: int(r, 0)?,
        id: text(r, 1)?,
        piece: int(r, 2)?,
        dims: int(r, 3)?,
        vector: blob(r, 4)?,
    })
}

/// The vectors of the named records at one level and one model. A hidden record has
/// none here, and an id that is not there is no error.
pub async fn vectors_of<D: Db>(
    db: &D,
    ids: &[impl Serialize],
    level: &str,
    model: &str,
) -> Result<Vec<VectorRow>, Fault> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = serde_json::to_string(ids).map_err(|_| Fault::Shape("a list of ids"))?;
    let mut out = Vec::new();
    for row in db.rows(VECTORS_OF, vec![t(&list), t(level), t(model)]).await? {
        out.push(vector_row(&row)?);
    }
    Ok(out)
}

/// A worker takes work: the oldest facts that wait for vectors and that nobody
/// holds. Each is held for `secs`; a worker that never answers loses its hold
/// then, and the fact is taken again. Every taking counts as a try.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn take_work<D: Db>(db: &D, hold: &Hold<'_>) -> Result<Vec<Work>, Fault> {
    if hold.owner.is_empty() || hold.secs <= 0 || hold.how_many <= 0 || hold.max_tries <= 0 {
        return Err(Fault::Refused(EMPTY_FIELD));
    }
    db.exec(BEGIN, vec![]).await?;
    let done = take_work_in(db, hold).await;
    finish(db, done).await
}

// No caller in the service yet.
#[allow(dead_code)]
async fn take_work_in<D: Db>(db: &D, hold: &Hold<'_>) -> Result<Vec<Work>, Fault> {
    let end = hold.now.saturating_add(hold.secs);
    db.exec(
        QUEUE_LEASE,
        vec![
            t(hold.owner),
            Val::Int(end),
            Val::Int(hold.now),
            Val::Int(hold.how_many),
            Val::Int(hold.max_tries),
        ],
    )
    .await?;
    let mut out = Vec::new();
    for row in db.rows(QUEUE_HELD, vec![t(hold.owner), Val::Int(end)]).await? {
        out.push(Work {
            fact_n: int(&row, 0)?,
            id: text(&row, 1)?,
            text: text(&row, 2)?,
            text_hash: text(&row, 3)?,
            tries: int(&row, 4)?,
        });
    }
    Ok(out)
}

/// The work on one fact is done: all its vectors are stored and it leaves the
/// queue, in one step. `false`, and nothing kept, when the fact no longer has
/// the text the vectors were made from or is hidden; a fact saved again with
/// another text keeps its place in the queue.
pub async fn work_done<D: Db>(db: &D, vectors: &[NewVector<'_>]) -> Result<bool, Fault> {
    let Some(first) = vectors.first() else {
        return Err(Fault::Refused(EMPTY_FIELD));
    };
    if vectors
        .iter()
        .any(|v| v.fact_n != first.fact_n || v.text_hash != first.text_hash)
    {
        return Err(Fault::Refused(MIXED_WORK));
    }
    db.exec(BEGIN, vec![]).await?;
    let done = work_done_in(db, first, vectors).await;
    finish(db, done).await
}

async fn work_done_in<D: Db>(db: &D, first: &NewVector<'_>, vectors: &[NewVector<'_>]) -> Result<bool, Fault> {
    for v in vectors {
        if !vector_put_in(db, v).await? {
            return Ok(false);
        }
    }
    db.exec(QUEUE_DONE, vec![Val::Int(first.fact_n), t(first.text_hash)])
        .await?;
    Ok(true)
}

/// A worker could not make the vectors: its hold ends now, so the fact can be
/// taken again at once. `code` is one of the service's own codes, never text.
/// The word of a worker that does not hold the fact changes nothing.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn work_failed<D: Db>(db: &D, owner: &str, fact_n: i64, code: &'static str) -> Result<(), Fault> {
    db.exec(QUEUE_FAILED, vec![Val::Int(fact_n), t(owner), t(code)]).await
}

/// The facts tried `max_tries` times or more. No worker takes them again;
/// they are listed here for repair.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn stuck<D: Db>(db: &D, max_tries: i64, limit: i64) -> Result<Vec<Stuck>, Fault> {
    let mut out = Vec::new();
    for row in db.rows(QUEUE_STUCK, vec![Val::Int(max_tries), Val::Int(limit)]).await? {
        out.push(Stuck {
            fact_n: int(&row, 0)?,
            id: text(&row, 1)?,
            tries: int(&row, 2)?,
            last_error: text(&row, 3)?,
        });
    }
    Ok(out)
}

/// The audit's lines after `seq`, oldest first.
// No caller in the service yet.
#[allow(dead_code)]
pub async fn audit_after<D: Db>(db: &D, seq: i64, limit: i64) -> Result<Vec<AuditLine>, Fault> {
    let mut out = Vec::new();
    for row in db.rows(AUDIT_READ, vec![Val::Int(seq), Val::Int(limit)]).await? {
        out.push(AuditLine {
            seq: int(&row, 0)?,
            at: int(&row, 1)?,
            act: text(&row, 2)?,
            id: text(&row, 3)?,
            who: text(&row, 4)?,
            proof: text(&row, 5)?,
            door: text(&row, 6)?,
            ledger_id: text(&row, 7)?,
            code: text(&row, 8)?,
            why: text(&row, 9)?,
            prior: text(&row, 10)?,
        });
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    /// A real SQLite in memory behind [`Db`]. One statement can be made to
    /// fail, to show what a fault in the middle of an act leaves behind.
    pub(crate) struct Lite {
        pub(crate) conn: rusqlite::Connection,
        pub(crate) fail_on: Cell<Option<&'static str>>,
    }

    fn to_lite(v: &Val) -> rusqlite::types::Value {
        match v {
            Val::Null => rusqlite::types::Value::Null,
            Val::Int(i) => rusqlite::types::Value::Integer(*i),
            Val::Real(x) => rusqlite::types::Value::Real(*x),
            Val::Text(s) => rusqlite::types::Value::Text(s.clone()),
            Val::Blob(b) => rusqlite::types::Value::Blob(b.clone()),
        }
    }

    fn from_lite(v: rusqlite::types::Value) -> Val {
        match v {
            rusqlite::types::Value::Null => Val::Null,
            rusqlite::types::Value::Integer(i) => Val::Int(i),
            rusqlite::types::Value::Real(x) => Val::Real(x),
            rusqlite::types::Value::Text(s) => Val::Text(s),
            rusqlite::types::Value::Blob(b) => Val::Blob(b),
        }
    }

    fn down(e: rusqlite::Error) -> Fault {
        Fault::Down(e.to_string())
    }

    impl Lite {
        fn new() -> Lite {
            let conn = rusqlite::Connection::open_in_memory().expect("an in-memory SQLite");
            crate::alike::teach(&conn).expect("the store's own function");
            Lite {
                conn,
                fail_on: Cell::new(None),
            }
        }

        fn go(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
            if self.fail_on.get() == Some(sql) {
                return Err(Fault::Down("made to fail".to_string()));
            }
            let mut statement = self.conn.prepare(sql).map_err(down)?;
            let width = statement.column_count();
            let mut rows = statement
                .query(rusqlite::params_from_iter(params.iter().map(to_lite)))
                .map_err(down)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(down)? {
                let mut one = Vec::with_capacity(width);
                for i in 0..width {
                    one.push(from_lite(row.get::<usize, rusqlite::types::Value>(i).map_err(down)?));
                }
                out.push(one);
            }
            Ok(out)
        }

        pub(crate) fn count(&self, sql: &'static str) -> i64 {
            let rows = self.go(sql, vec![]).expect("a count");
            int(&rows[0], 0).expect("a number")
        }
    }

    impl Db for Lite {
        async fn exec(&self, sql: &'static str, params: Vec<Val>) -> Result<(), Fault> {
            self.go(sql, params).map(|_| ())
        }
        async fn rows(&self, sql: &'static str, params: Vec<Val>) -> Result<Vec<Vec<Val>>, Fault> {
            self.go(sql, params)
        }
    }

    /// Run a call to its end. The test store never waits.
    pub(crate) fn run<F: std::future::Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match f.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("the test store never waits"),
        }
    }

    pub(crate) fn store() -> Lite {
        let lite = Lite::new();
        run(init(&lite)).expect("the tables");
        lite
    }

    const KEY: &str = "garden|pump|state";

    fn rec<'a>(id: &'a str, text: &'a str, skey: &'a str) -> NewFact<'a> {
        NewFact {
            id,
            scope: "garden",
            kind: "current_state",
            text,
            subject: if skey.is_empty() { "" } else { "pump" },
            relation: if skey.is_empty() { "" } else { "state" },
            skey,
            concerns: "",
            source: "typed by the caller",
            as_of: 0,
            confidence: 1.0,
            extra: "{}",
            older: &[],
        }
    }

    fn by(who: &str, at: i64) -> Line<'_> {
        Line {
            at,
            who,
            proof: CLAIMED,
            kid: "",
            door: "token",
            ledger_id: "",
            why: "",
        }
    }

    fn yes(_: &[Touched]) -> Result<(), &'static str> {
        Ok(())
    }

    fn yes_one(_: &Touched) -> Result<(), &'static str> {
        Ok(())
    }

    pub(crate) fn lines(lite: &Lite) -> Vec<AuditLine> {
        run(audit_after(lite, 0, 100)).expect("the audit")
    }

    fn ids(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.id.as_str()).collect()
    }

    #[test]
    fn the_first_of_two_writes_makes_the_tables_and_a_second_try_finds_the_record() {
        let lite = Lite::new();
        let new = rec("m1", "the pump runs", KEY);
        let line = by("ada", 10);
        assert!(matches!(
            run(crate::writes::first(&lite, &new, &line, |_| Ok(()))),
            Ok(Saved::New { .. })
        ));
        assert_eq!(
            run(crate::writes::first(&lite, &new, &line, |_| Ok(()))),
            Ok(Saved::Same)
        );
    }

    #[test]
    fn an_episode_is_kept_once_and_a_deleted_one_is_not_written_again() {
        let lite = Lite::new();
        let line = by("ada", 10);
        let send = |at| {
            run(crate::writes::episode(
                &lite,
                "e1",
                "garden",
                "s1",
                at,
                "the pump was started",
                &line,
                |_| Ok(()),
            ))
        };
        assert!(matches!(send(5), Ok(Saved::New { .. })));
        assert_eq!(send(9), Ok(Saved::Same));
        let kept = run(fact(&lite, "e1")).expect("a read").expect("the episode");
        assert_eq!((kept.kind.as_str(), kept.skey.as_str()), ("episode", ""));
        assert_eq!(kept.as_of, 9);
        assert_eq!(kept.extra, r#"{"session_id":"s1"}"#);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 1);
        assert_eq!(
            run(crate::writes::mark(&lite, true, "e1", &line, |_| Ok(()))),
            Ok(Some(Done::Now))
        );
        assert_eq!(send(12), Err(Fault::Refused(HIDDEN_RECORD)));
    }

    #[test]
    fn a_delete_and_a_bring_back_reach_only_a_record_the_new_store_holds() {
        let lite = Lite::new();
        let line = by("ada", 10);
        let mark = |hide, id| run(crate::writes::mark(&lite, hide, id, &line, |_| Ok(())));
        assert_eq!(mark(true, "m1"), Ok(None));
        let new = rec("m1", "the pump runs", KEY);
        run(crate::writes::first(&lite, &new, &line, |_| Ok(()))).expect("a save");
        let found = || {
            let hits = run(search_text(&lite, "garden", "pump", 10, true)).expect("a search");
            hits.len()
        };
        assert_eq!(mark(true, "m1"), Ok(Some(Done::Now)));
        assert_eq!(found(), 0);
        assert_eq!(mark(true, "m1"), Ok(Some(Done::Already)));
        assert_eq!(mark(false, "m1"), Ok(Some(Done::Now)));
        assert_eq!(found(), 1);
        let audit = run(audit_after(&lite, 0, 100)).expect("the audit");
        let acts: Vec<(&str, &str)> = audit.iter().map(|a| (a.act.as_str(), a.code.as_str())).collect();
        assert_eq!(
            acts,
            vec![("save", ""), ("delete", ""), ("delete", "already"), ("restore", "")]
        );
    }

    #[test]
    fn every_statement_is_one_line_listed_once_and_the_engine_takes_it() {
        let lite = store();
        let list = statement_list();
        assert_eq!(list.len(), SCHEMA.len() + CALLS.len());
        for (i, statement) in list.iter().enumerate() {
            assert!(!statement.contains('\n'), "more than one line: {statement}");
            assert!(!list[..i].contains(statement), "listed twice: {statement}");
            if let Err(e) = lite.conn.prepare(statement) {
                panic!("the engine refuses a statement: {statement}: {e}");
            }
        }
    }

    #[test]
    fn a_store_with_another_schema_is_refused() {
        let lite = store();
        run(init(&lite)).expect("a second start changes nothing");
        assert_eq!(lite.count("SELECT COUNT(*) FROM meta"), 1);
        lite.conn
            .execute_batch("UPDATE meta SET value = 'a0' WHERE key = 'schema_v'")
            .expect("the made-up change");
        assert_eq!(run(init(&lite)), Err(Fault::Refused(SCHEMA_VERSION)));
    }

    #[test]
    fn a_save_is_found_by_its_words_and_has_its_line_and_its_place_in_the_queue() {
        let lite = store();
        let out = run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 100),
            yes,
        ));
        let n = match out {
            Ok(Saved::New { n, ref replaced }) if replaced.is_empty() => n,
            other => panic!("not a new record: {other:?}"),
        };
        let f = run(fact(&lite, "mem:garden:a")).expect("a read").expect("the record");
        assert_eq!(f.author, "ada");
        assert_eq!(f.first_author, "ada");
        assert_eq!(f.author_proof, CLAIMED);
        assert_eq!(f.saved_at, 100);
        assert_eq!(f.text_hash, text_hash("the pump in the cellar runs dry"));
        assert_eq!(f.source, "typed by the caller");
        let hits = run(search_text(&lite, "garden", "which PUMP?", 10, true)).expect("a search");
        assert_eq!(ids(&hits), vec!["mem:garden:a"]);
        assert!(
            run(search_text(&lite, "kitchen", "pump", 10, true))
                .expect("a search")
                .is_empty()
        );
        assert_eq!(run(queued(&lite, n)), Ok(Some(f.text_hash.clone())));
        let log = lines(&lite);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].act, "save");
        assert_eq!(log[0].id, "mem:garden:a");
        assert_eq!(log[0].who, "ada");
        assert_eq!(log[0].proof, CLAIMED);
        assert_eq!(log[0].door, "token");
        assert_eq!(log[0].at, 100);
    }

    #[test]
    fn a_keyed_save_keeps_what_it_replaces() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("the first");
        let out = run(save(
            &lite,
            &rec("mem:garden:b", "pump state red", KEY),
            &by("ben", 200),
            yes,
        ))
        .expect("the second");
        assert!(matches!(out, Saved::New { ref replaced, .. } if replaced == &vec!["mem:garden:a".to_string()]));
        let old = run(fact(&lite, "mem:garden:a"))
            .expect("a read")
            .expect("the older record is still there");
        assert_eq!(old.text, "pump state green");
        assert_eq!(old.retired_at, 200);
        assert_eq!(old.retired_by, "ben");
        assert_eq!(old.replaced_by, "mem:garden:b");
        assert!(!old.is_hidden());
        let new = run(fact(&lite, "mem:garden:b"))
            .expect("a read")
            .expect("the new record");
        assert_eq!(new.replaces, "mem:garden:a");
        assert_eq!(new.author, "ben");
        assert_eq!(new.first_author, "ada");
        assert!(!new.is_retired());
        let live = run(search_text(&lite, "garden", "pump state", 10, true)).expect("a search");
        assert_eq!(ids(&live), vec!["mem:garden:b"]);
        let all = run(search_text(&lite, "garden", "pump state", 10, false)).expect("a search");
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|h| h.id == "mem:garden:a" && h.is_retired()));
        let log = lines(&lite);
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].act, "change");
        assert_eq!(log[1].prior, "mem:garden:a");
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 2);
    }

    #[test]
    fn the_judge_sees_what_a_save_would_replace_and_its_no_writes_only_the_refusal() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("the first");
        let judge = |seen: &[Touched]| {
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].id, "mem:garden:a");
            assert_eq!(seen[0].author, "ada");
            assert_eq!(seen[0].proof, CLAIMED);
            assert_eq!(seen[0].part, Part::Replaced);
            Err("not_own_record")
        };
        let out = run(save(
            &lite,
            &rec("mem:garden:b", "pump state red", KEY),
            &by("ben", 200),
            judge,
        ));
        assert_eq!(out, Err(Fault::Refused("not_own_record")));
        assert_eq!(run(fact(&lite, "mem:garden:b")), Ok(None));
        let old = run(fact(&lite, "mem:garden:a")).expect("a read").expect("the record");
        assert!(!old.is_retired());
        let log = lines(&lite);
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].act, "refuse");
        assert_eq!(log[1].code, "not_own_record");
        assert_eq!(log[1].who, "ben");
        assert_eq!(log[1].id, "mem:garden:b");
    }

    #[test]
    fn text_saved_again_under_its_key_comes_back_as_the_live_record() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("green");
        run(save(
            &lite,
            &rec("mem:garden:b", "pump state red", KEY),
            &by("ben", 200),
            yes,
        ))
        .expect("red");
        let out = run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ben", 300),
            yes,
        ))
        .expect("green again");
        assert!(matches!(out, Saved::Back { ref replaced, .. } if replaced == &vec!["mem:garden:b".to_string()]));
        let green = run(fact(&lite, "mem:garden:a")).expect("a read").expect("green");
        assert!(!green.is_retired());
        assert_eq!(green.replaces, "mem:garden:b");
        assert_eq!(green.replaced_by, "");
        assert_eq!(green.author, "ben");
        assert_eq!(green.first_author, "ada");
        assert_eq!(green.saved_at, 300);
        let red = run(fact(&lite, "mem:garden:b")).expect("a read").expect("red");
        assert_eq!(red.retired_at, 300);
        assert_eq!(red.replaced_by, "mem:garden:a");
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 2);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 2);
        let log = lines(&lite);
        assert_eq!(log[2].act, "change");
        assert_eq!(log[2].prior, "mem:garden:b");
    }

    #[test]
    fn the_same_live_record_saved_again_takes_the_new_date_and_stays_one() {
        let lite = store();
        let red = rec("mem:garden:b", "pump state red", KEY);
        run(save(&lite, &red, &by("ada", 50), yes)).expect("the one before");
        let green = NewFact {
            as_of: 100,
            extra: r#"{"repo":"r1"}"#,
            ..rec("mem:garden:a", "pump state green", KEY)
        };
        run(save(&lite, &green, &by("ada", 100), yes)).expect("the first");
        let kept = || run(fact(&lite, "mem:garden:a")).expect("a read").expect("the record");
        let again = NewFact {
            as_of: 200,
            source: "typed again",
            confidence: 0.5,
            extra: r#"{"repo":null,"route":"update"}"#,
            ..green.clone()
        };
        // It changes the record, so the judge is asked, and its no is a no.
        let no = |seen: &[Touched]| match seen {
            [one] if one.id == "mem:garden:a" && one.part == Part::Back => Err("not_own_record"),
            _ => Ok(()),
        };
        assert_eq!(
            run(save(&lite, &again, &by("ben", 200), no)),
            Err(Fault::Refused("not_own_record"))
        );
        assert_eq!((kept().as_of, kept().saved_at), (100, 100));
        assert_eq!(run(save(&lite, &again, &by("ben", 200), yes)), Ok(Saved::Same));
        let f = kept();
        assert_eq!((f.as_of, f.saved_at, f.confidence), (200, 200, 0.5));
        // Nobody checked the first name, so the new one takes its place.
        assert_eq!([f.author, f.source], ["ben", "typed again"]);
        assert_eq!(f.first_author, "ada");
        assert_eq!(f.extra, r#"{"repo":"r1","route":"update"}"#);
        // What it replaced is still what it replaced.
        assert_eq!(f.replaces, "mem:garden:b");
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 2);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 2);
        let last = lines(&lite).pop().expect("a line");
        assert_eq!([last.act, last.code, last.prior], ["save", "same", ""]);
        let other = run(save(
            &lite,
            &rec("mem:garden:a", "another text", KEY),
            &by("ben", 300),
            yes,
        ));
        assert_eq!(other, Err(Fault::Refused(ID_TAKEN)));
        let unkeyed = run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", ""),
            &by("ben", 400),
            yes,
        ));
        // A save that names no key says nothing against the one it has.
        assert_eq!(unkeyed, Ok(Saved::Same));
        assert_eq!(kept().skey, KEY);
    }

    #[test]
    fn text_saved_again_is_no_more_proven_than_it_was() {
        let lite = store();
        let signed = |who, at, entry| Line {
            proof: "signed",
            kid: "k1",
            door: "signed",
            ledger_id: entry,
            ..by(who, at)
        };
        let of = |id: &str| {
            let f = run(fact(&lite, id)).expect("a read").expect("a record");
            [f.author, f.author_proof, f.author_kid, f.source, f.ledger_id]
        };
        // A checked writer stays the author, whoever says the text again.
        let mine = NewFact {
            source: "ada",
            ..rec("a", "the pump is on", KEY)
        };
        run(save(&lite, &mine, &signed("ada", 1, "L1"), yes)).expect("a save");
        let other = NewFact {
            source: "ben",
            as_of: 2,
            ..mine.clone()
        };
        run(save(&lite, &other, &by("ben", 2), yes)).expect("typed again");
        assert_eq!(of("a"), ["ada", "signed", "k1", "ada", "L1"]);
        let f = run(fact(&lite, "a")).expect("a read").expect("a record");
        assert_eq!(f.as_of, 2);
        run(save(&lite, &other, &signed("ben", 3, "L2"), yes)).expect("signed again");
        assert_eq!(of("a"), ["ada", "signed", "k1", "ben", "L2"]);

        // Text nobody signed is not proven by a later signature.
        let bare = NewFact {
            source: "ada",
            ..rec("b", "the fan is on", "")
        };
        run(save(&lite, &bare, &by("ada", 4), yes)).expect("a save");
        let other = NewFact {
            source: "ben",
            ..bare.clone()
        };
        run(save(&lite, &other, &signed("ben", 5, "L3"), yes)).expect("signed again");
        assert_eq!(of("b"), ["ben", CLAIMED, "", "ben", "L3"]);

        // The same when the text had been replaced and comes back.
        let off = rec("c", "the pump is off", KEY);
        run(save(&lite, &off, &signed("gc", 6, "L4"), yes)).expect("a save");
        let back = run(save(&lite, &mine, &by("ben", 7), yes)).expect("back");
        assert!(matches!(back, Saved::Back { .. }));
        assert_eq!(of("a"), ["ada", "signed", "k1", "ben", "L2"]);
    }

    #[test]
    fn a_delete_hides_and_never_removes() {
        let lite = store();
        let out = run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 100),
            yes,
        ));
        let n = match out {
            Ok(Saved::New { n, .. }) => n,
            other => panic!("not a new record: {other:?}"),
        };
        let line = Line {
            why: "wrong cellar",
            ..by("ben", 200)
        };
        assert_eq!(run(hide(&lite, "mem:garden:a", &line, yes_one)), Ok(Done::Now));
        let f = run(fact(&lite, "mem:garden:a"))
            .expect("a read")
            .expect("the row is still there");
        assert_eq!(f.text, "the pump in the cellar runs dry");
        assert_eq!(f.hidden_at, 200);
        assert_eq!(f.hidden_by, "ben");
        assert_eq!(f.hidden_why, "wrong cellar");
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 1);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 0);
        assert!(
            run(search_text(&lite, "garden", "pump", 10, false))
                .expect("a search")
                .is_empty()
        );
        assert_eq!(run(queued(&lite, n)), Ok(None));
        assert_eq!(run(hide(&lite, "mem:garden:a", &line, yes_one)), Ok(Done::Already));
        let again = run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 300),
            yes,
        ));
        assert_eq!(again, Err(Fault::Refused(HIDDEN_RECORD)));
        assert_eq!(
            run(hide(&lite, "mem:garden:none", &line, yes_one)),
            Err(Fault::Refused(NO_SUCH_RECORD))
        );
        let log = lines(&lite);
        let acts: Vec<(&str, &str)> = log.iter().map(|l| (l.act.as_str(), l.code.as_str())).collect();
        assert_eq!(
            acts,
            vec![
                ("save", ""),
                ("delete", ""),
                ("delete", "already"),
                ("refuse", HIDDEN_RECORD),
                ("refuse", NO_SUCH_RECORD)
            ]
        );
        assert_eq!(log[1].why, "wrong cellar");
        assert_eq!(log[1].who, "ben");
    }

    #[test]
    fn a_delete_the_judge_refuses_hides_nothing() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 100),
            yes,
        ))
        .expect("a save");
        let judge = |seen: &Touched| {
            assert_eq!(seen.author, "ada");
            assert_eq!(seen.part, Part::Target);
            Err("not_own_record")
        };
        assert_eq!(
            run(hide(&lite, "mem:garden:a", &by("ben", 200), judge)),
            Err(Fault::Refused("not_own_record"))
        );
        let f = run(fact(&lite, "mem:garden:a")).expect("a read").expect("the record");
        assert!(!f.is_hidden());
        assert_eq!(
            ids(&run(search_text(&lite, "garden", "pump", 10, true)).expect("a search")),
            vec!["mem:garden:a"]
        );
        assert_eq!(lines(&lite)[1].act, "refuse");
    }

    #[test]
    fn a_hidden_record_comes_back_unless_its_key_is_taken() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("green");
        assert_eq!(
            run(hide(&lite, "mem:garden:a", &by("ada", 200), yes_one)),
            Ok(Done::Now)
        );
        assert_eq!(
            run(restore(&lite, "mem:garden:a", &by("ada", 300), yes_one)),
            Ok(Done::Now)
        );
        assert_eq!(
            run(restore(&lite, "mem:garden:a", &by("ada", 310), yes_one)),
            Ok(Done::Already)
        );
        assert_eq!(
            ids(&run(search_text(&lite, "garden", "green", 10, true)).expect("a search")),
            vec!["mem:garden:a"]
        );
        let f = run(fact(&lite, "mem:garden:a")).expect("a read").expect("the record");
        assert!(!f.is_hidden());
        assert_eq!(run(queued(&lite, f.n)), Ok(Some(f.text_hash.clone())));

        assert_eq!(
            run(hide(&lite, "mem:garden:a", &by("ada", 400), yes_one)),
            Ok(Done::Now)
        );
        let out = run(save(
            &lite,
            &rec("mem:garden:b", "pump state red", KEY),
            &by("ada", 500),
            yes,
        ))
        .expect("red");
        assert!(matches!(out, Saved::New { ref replaced, .. } if replaced.is_empty()));
        assert_eq!(
            run(restore(&lite, "mem:garden:a", &by("ada", 600), yes_one)),
            Err(Fault::Refused(KEY_TAKEN))
        );
        assert!(
            run(fact(&lite, "mem:garden:a"))
                .expect("a read")
                .expect("the record")
                .is_hidden()
        );
    }

    #[test]
    fn a_fault_at_the_audit_line_undoes_the_act() {
        let lite = store();
        lite.fail_on.set(Some(AUDIT_ADD));
        let out = run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ));
        assert!(matches!(out, Err(Fault::Down(_))));
        lite.fail_on.set(None);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 0);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 0);
        assert_eq!(lite.count("SELECT COUNT(*) FROM vector_queue"), 0);
        assert_eq!(lite.count("SELECT COUNT(*) FROM audit"), 0);

        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 200),
            yes,
        ))
        .expect("no transaction was left open");
        lite.fail_on.set(Some(AUDIT_ADD));
        assert!(matches!(
            run(hide(&lite, "mem:garden:a", &by("ada", 300), yes_one)),
            Err(Fault::Down(_))
        ));
        let refused = run(save(
            &lite,
            &rec("mem:garden:b", "pump state red", KEY),
            &by("ben", 400),
            |_: &[Touched]| Err("no"),
        ));
        assert!(
            matches!(refused, Err(Fault::Down(_))),
            "a refusal that cannot be logged answers as the store's fault"
        );
        lite.fail_on.set(None);
        assert!(
            !run(fact(&lite, "mem:garden:a"))
                .expect("a read")
                .expect("the record")
                .is_hidden()
        );
        assert_eq!(run(fact(&lite, "mem:garden:b")), Ok(None));
        assert_eq!(lite.count("SELECT COUNT(*) FROM audit"), 1);
    }

    #[test]
    fn a_fault_in_the_middle_of_a_keyed_save_leaves_the_older_record_live() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("green");
        lite.fail_on.set(Some(FACT_RETIRE));
        assert!(matches!(
            run(save(
                &lite,
                &rec("mem:garden:b", "pump state red", KEY),
                &by("ada", 200),
                yes
            )),
            Err(Fault::Down(_))
        ));
        lite.fail_on.set(None);
        assert_eq!(run(fact(&lite, "mem:garden:b")), Ok(None));
        assert!(
            !run(fact(&lite, "mem:garden:a"))
                .expect("a read")
                .expect("green")
                .is_retired()
        );
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 1);
    }

    #[test]
    fn audit_lines_are_only_added() {
        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("ada", 100),
            yes,
        ))
        .expect("a save");
        assert!(lite.conn.execute_batch("DELETE FROM audit").is_err());
        assert!(lite.conn.execute_batch("UPDATE audit SET who = 'nobody'").is_err());
        let log = lines(&lite);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].who, "ada");
    }

    #[test]
    fn a_save_with_no_author_or_no_text_is_refused() {
        let lite = store();
        let nobody = run(save(
            &lite,
            &rec("mem:garden:a", "pump state green", KEY),
            &by("", 100),
            yes,
        ));
        assert_eq!(nobody, Err(Fault::Refused(EMPTY_FIELD)));
        let unproven = Line {
            proof: "",
            ..by("ada", 100)
        };
        assert_eq!(
            run(save(
                &lite,
                &rec("mem:garden:a", "pump state green", KEY),
                &unproven,
                yes
            )),
            Err(Fault::Refused(EMPTY_FIELD))
        );
        assert_eq!(
            run(save(&lite, &rec("mem:garden:a", "", KEY), &by("ada", 100), yes)),
            Err(Fault::Refused(EMPTY_FIELD))
        );
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts"), 0);
        assert_eq!(lite.count("SELECT COUNT(*) FROM audit WHERE act = 'refuse'"), 3);
    }

    #[test]
    fn the_question_reaches_the_engine_as_words_only() {
        assert_eq!(match_expr("Which PUMP runs?"), "\"which\" OR \"pump\" OR \"runs\"");
        assert_eq!(match_expr("pump pump  Pump"), "\"pump\"");
        assert_eq!(
            match_expr("text:\"x\" OR NEAR(a b) -c* ^d"),
            "\"text\" OR \"x\" OR \"or\" OR \"near\" OR \"a\" OR \"b\" OR \"c\" OR \"d\""
        );
        assert_eq!(match_expr(" \"';--)( "), "");
        let long: String = (0..100).map(|i| format!("w{i} ")).collect();
        assert_eq!(match_expr(&long).matches(" OR ").count(), 31);

        let lite = store();
        run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 100),
            yes,
        ))
        .expect("a save");
        for question in ["\"", "pump\" OR \"", "NOT pump", "text:pump", "pump*", "(", "", "   "] {
            let hits = run(search_text(&lite, "garden", question, 10, true));
            assert!(hits.is_ok(), "the engine refused the question {question:?}: {hits:?}");
        }
        assert!(
            run(search_text(&lite, "garden", "pump", 0, true))
                .expect("a search")
                .is_empty()
        );
    }

    #[test]
    fn a_ranked_search_puts_the_replaced_fact_last_and_finds_a_word_by_its_stem() {
        let lite = store();
        for (id, words, key, at) in [
            ("m1", "the pump in the cellar runs dry", KEY, 10),
            ("m2", "the pump in the cellar runs wet", KEY, 20),
        ] {
            let mut new = rec(id, words, key);
            new.as_of = at;
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        }
        let asked = "are the pumps running?";
        let search = |limit, when| run(search_ranked(&lite, "garden", asked, limit, false, when)).expect("a search");
        let hits = search(10, When::All);
        assert_eq!(ids(&hits), vec!["m2", "m1"]);
        assert_eq!((hits[0].retired_at, hits[1].retired_at), (0, 20));
        assert_eq!(hits[1].replaced_by, "m2");
        assert_eq!(ids(&search(10, When::Now)), vec!["m2"]);
        assert!(search(10, When::At(9)).is_empty());
        assert_eq!(ids(&search(10, When::At(19))), vec!["m1"]);
        assert_eq!(ids(&search(10, When::At(20))), vec!["m2"]);
        assert!(search(0, When::All).is_empty());
    }

    #[test]
    fn a_recall_gives_one_record_for_a_subject_and_relation_of_any_type() {
        let lite = store();
        for (id, kind, words, subject, relation, at) in [
            ("d1", "decision", "the pump runs at night", "pump", "hours", 10),
            ("d2", "decision", "the pump runs at noon", " Pump ", "hours", 20),
            ("d3", "gotcha", "too much heat in the pump bearing", "pump", "heat", 5),
            ("d4", "decision", "a leak of water under the pump", "", "", 1),
            ("d5", "decision", "oil for the pump stands beside the door", "", "", 2),
        ] {
            let new = NewFact {
                kind,
                subject,
                relation,
                as_of: at,
                ..rec(id, words, "")
            };
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        }
        let search = |when| {
            let mut hits = run(search_ranked(&lite, "garden", "pump runs", 10, false, when)).expect("a search");
            hits.sort_by(|a, b| a.id.cmp(&b.id));
            hits
        };
        assert_eq!(ids(&search(When::Now)), vec!["d2", "d3", "d4", "d5"]);
        assert_eq!(ids(&search(When::At(15))), vec!["d1", "d3", "d4", "d5"]);
        let all = search(When::All);
        assert_eq!(ids(&all), vec!["d1", "d2", "d3", "d4", "d5"]);
        assert_eq!((all[0].retired_at, all[0].replaced_by.as_str()), (0, "d2"));
        assert!(all[0].is_replaced());
        assert!(all[1..].iter().all(|h| !h.is_replaced()));
        // In the answer the one that is replaced comes after the one that is not.
        let hits = run(search_ranked(&lite, "garden", "pump runs", 10, false, When::All)).expect("a search");
        assert_eq!(hits.last().map(|h| h.id.as_str()), Some("d1"));
    }

    /// A recall whose search by meaning found `near`, with the default weights.
    fn joined(lite: &Lite, asked: &str, near: &[&str], episodes: bool, when: When) -> Vec<Hit> {
        joined_and_unknown(lite, asked, near, episodes, when).0
    }

    fn joined_and_unknown(lite: &Lite, asked: &str, near: &[&str], episodes: bool, when: When) -> (Vec<Hit>, usize) {
        let ids: Vec<String> = near.iter().map(|id| id.to_string()).collect();
        let near = Near {
            ids: &ids,
            alike: &[],
            pieces: &[],
            rank: RankingParams::default(),
            now: 0,
        };
        run(search_joined(lite, "garden", asked, 10, episodes, when, &near)).expect("a search")
    }

    #[test]
    fn a_joined_recall_gives_what_either_search_found() {
        let lite = store();
        for (id, words) in [
            ("m1", "the pump in the cellar runs dry"),
            ("m2", "water is let into the tank at noon"),
            ("m3", "a lamp hangs over the stairs"),
        ] {
            run(save(&lite, &rec(id, words, ""), &by("ada", 1), yes)).expect("a save");
        }
        let found = |near: &[&str]| {
            let hits = joined(&lite, "cellar pump", near, false, When::Now);
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>()
        };
        // Without the search by meaning, the words alone.
        assert_eq!(found(&[]), ["m1"]);
        // What only the search by meaning found is given as this store has it.
        let hits = joined(&lite, "cellar pump", &["m2"], false, When::Now);
        assert_eq!(ids(&hits), vec!["m2", "m1"]);
        assert_eq!(hits[0].text, "water is let into the tank at noon");
        assert!(hits[0].score > hits[1].score);
        // One that both found is given once. The words lift it past a neighbour
        // in the list of the search by meaning, and not to its top from afar.
        assert_eq!(found(&["m2", "m1"]), ["m1", "m2"]);
        let gone: Vec<String> = (1..7).map(|i| format!("gone{i}")).collect();
        let mut far = vec!["m2", "m3"];
        far.extend(gone.iter().map(String::as_str));
        far.push("m1");
        assert_eq!(found(&far), ["m2", "m1", "m3"]);
        // A question with no word of any record.
        let hits = joined(&lite, "zebra", &["m3"], false, When::Now);
        assert_eq!(ids(&hits), vec!["m3"]);
        // One of stop words alone, which are then searched as they came, and one
        // of no words.
        for asked in ["who are they", "?"] {
            let hits = joined(&lite, asked, &["m3"], false, When::Now);
            assert_eq!(ids(&hits), vec!["m3"]);
            assert!(joined(&lite, asked, &[], false, When::Now).is_empty());
        }
        // The ids that this store has no record of are counted; a record it may
        // not give is not one of them.
        let unknown = |near: &[&str]| joined_and_unknown(&lite, "cellar pump", near, false, When::Now).1;
        assert_eq!(unknown(&far), 6);
        run(hide(&lite, "m2", &by("ada", 2), yes_one)).expect("a delete");
        assert_eq!(unknown(&["m1", "m2", "m3"]), 0);
    }

    /// The two ways to a record leave out the same ones: every record below holds
    /// the word asked for, and every id is among those the other search found.
    #[test]
    fn a_record_found_by_meaning_is_given_only_where_the_words_would_give_it() {
        let lite = store();
        for (id, kind, scope, key, at) in [
            ("a", "decision", "garden", KEY, 10),
            ("b", "decision", "garden", KEY, 20),
            ("c", "candidate/decision", "garden", "", 10),
            ("d", "episode", "garden", "", 10),
            ("e", "project_state", "garden", "", 10),
            ("f", "decision", "kitchen", "", 10),
            ("g", "decision", "garden", "", 10),
        ] {
            let words = format!("the pump of record {id}");
            let new = NewFact {
                kind,
                scope,
                as_of: at,
                ..rec(id, &words, key)
            };
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        }
        run(hide(&lite, "g", &by("ada", 30), yes_one)).expect("a delete");
        let near = ["a", "b", "c", "d", "e", "f", "g", "never"];
        let sorted = |hits: Vec<Hit>| {
            let mut ids: Vec<String> = hits.into_iter().map(|h| h.id).collect();
            ids.sort();
            ids
        };
        for (when, episodes, given) in [
            (When::Now, false, vec!["b"]),
            (When::Now, true, vec!["b", "d"]),
            (When::All, false, vec!["a", "b", "e"]),
            (When::All, true, vec!["a", "b", "d", "e"]),
            (When::At(15), false, vec!["a", "e"]),
        ] {
            let by_words = joined(&lite, "pump", &[], episodes, when);
            assert_eq!(sorted(by_words), given, "{when:?} {episodes}");
            let by_meaning = joined(&lite, "zebra", &near, episodes, when);
            assert_eq!(sorted(by_meaning), given, "{when:?} {episodes}");
        }
        // The history marks the replaced one and puts it last, whatever its place
        // in the search by meaning.
        let hits = joined(&lite, "zebra", &["a", "b"], false, When::All);
        assert_eq!(ids(&hits), vec!["b", "a"]);
        assert_eq!(hits[1].replaced_by, "b");
    }

    #[test]
    fn of_facts_about_one_thing_a_joined_recall_gives_the_newest() {
        let lite = store();
        for (id, words, at) in [
            ("m1", "the pump in the cellar runs dry", 10),
            ("m2", "a lamp hangs over the stairs", 5),
            ("m3", "the pump in the cellar runs wet", 20),
        ] {
            let new = NewFact {
                as_of: at,
                ..rec(id, words, "")
            };
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        }
        let found = |when| {
            let hits = joined(&lite, "zebra", &["m1", "m2", "m3"], false, when);
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(found(When::Now), ["m3", "m2"]);
        // The older one comes after it where the question is for the past.
        assert_eq!(found(When::All), ["m3", "m2", "m1"]);
        assert_eq!(found(When::At(30)), ["m3", "m2", "m1"]);
    }

    /// The newer record has the subject and relation of the best match, and only
    /// the words found it, behind twenty that match better.
    #[test]
    fn a_newer_record_far_down_the_word_list_leaves_the_best_match_in_its_place() {
        let lite = store();
        let put = |id: &str, words: &str, subject: &str, at: i64| {
            let new = NewFact {
                kind: "decision",
                subject,
                relation: if subject.is_empty() { "" } else { "hours" },
                as_of: at,
                ..rec(id, words, "")
            };
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        };
        put("best", "it starts late at night", "motor", 10);
        let mut near = vec!["best".to_string()];
        for i in 1..16 {
            let id = format!("near{i}");
            put(&id, &format!("lamp{i} stair{i}"), "", 1);
            near.push(id);
        }
        for i in 0..20 {
            let words = format!("cellar pump part{i} size{i} shelf{i} box{i}");
            put(&format!("word{i}"), &words, "", 1);
        }
        let long = "last spring one pump was moved to another room and painted twice by hand";
        put("newer", long, "motor", 20);
        let found = |near: &[String], limit| -> Vec<String> {
            let near = Near {
                ids: near,
                alike: &[],
                pieces: &[],
                rank: RankingParams::default(),
                now: 0,
            };
            let asked = "cellar pump";
            let hits = run(search_joined(&lite, "garden", asked, limit, false, When::Now, &near));
            let (hits, _) = hits.expect("a search");
            hits.into_iter().map(|h| h.id).collect()
        };
        let by_words = found(&[], 30);
        assert_eq!(by_words.iter().position(|id| id == "newer"), Some(20));
        assert_eq!(found(&near, 4), ["best", "near1", "near2", "near3"]);
        // Among the first 16 it stands for the older one.
        near[4] = "newer".to_string();
        let hits = found(&near, 4);
        assert!(hits.iter().any(|id| id == "newer"), "{hits:?}");
        assert!(hits.iter().all(|id| id != "best"), "{hits:?}");
    }

    /// What a recall gives with the settings of a test call, asked on day 100 for
    /// the records near the question alone.
    fn tried(lite: &Lite, near: &[&str], limit: usize, rank: RankingParams) -> Vec<String> {
        let ids: Vec<String> = near.iter().map(|id| id.to_string()).collect();
        let near = Near {
            ids: &ids,
            alike: &[],
            pieces: &[],
            rank,
            now: 100 * 86_400,
        };
        let asked = run(search_joined(lite, "garden", "zebra", limit, false, When::Now, &near));
        let (hits, _) = asked.expect("a search");
        hits.into_iter().map(|h| h.id).collect()
    }

    #[test]
    fn a_test_call_lets_age_and_confidence_weigh() {
        let lite = store();
        for (id, kind, words, day, confidence) in [
            ("old", "decision", "the boiler starts at dawn", 0, 1.0),
            ("rule", "invariant", "no lamp hangs over a tank", 0, 1.0),
            ("unsure", "gotcha", "a meter counts twice in frost", 100, 0.5),
            ("new", "decision", "the gate shuts at nine", 100, 1.0),
        ] {
            let new = NewFact {
                kind,
                as_of: day * 86_400,
                confidence,
                ..rec(id, words, "")
            };
            run(save(&lite, &new, &by("ada", 1), yes)).expect("a save");
        }
        let near = ["old", "rule", "unsure", "new"];
        let plain = RankingParams::default();
        assert_eq!(tried(&lite, &near, 4, plain), near);
        let aged = RankingParams {
            half_life_days: 10.0,
            decay_floor: 0.5,
            ..plain
        };
        assert_eq!(tried(&lite, &near, 4, aged), ["rule", "unsure", "new", "old"]);
        let surer = RankingParams {
            confidence_weight: 1.0,
            ..plain
        };
        assert_eq!(tried(&lite, &near, 4, surer), ["old", "rule", "new", "unsure"]);
        // One of the two age settings alone changes nothing.
        let half = RankingParams {
            half_life_days: 10.0,
            ..plain
        };
        assert_eq!(tried(&lite, &near, 4, half), near);
    }

    #[test]
    fn a_test_call_sets_how_many_records_go_on_and_leaves_out_the_older_one() {
        let lite = store();
        for (id, words, at) in [
            ("a", "the pump in the cellar runs dry", 1),
            ("b", "a meter hangs in the hall", 5),
            ("c", "the gate shuts at nine", 5),
            ("d", "a boiler starts at dawn", 5),
            ("e", "the pump in the cellar runs wet", 9),
        ] {
            let mut new = rec(id, words, "");
            new.as_of = at;
            run(save(&lite, &new, &by("ada", at), yes)).expect("a save");
        }
        let near = ["a", "b", "c", "d", "e"];
        let plain = RankingParams::default();
        // Four times one: the newer pump is the fifth and is not looked at.
        assert_eq!(tried(&lite, &near, 1, plain), ["a"]);
        let wider = RankingParams { pool: Some(5), ..plain };
        assert_eq!(tried(&lite, &near, 1, wider), ["e"]);
        // Never fewer than were asked for.
        let narrow = RankingParams { pool: Some(1), ..plain };
        assert_eq!(tried(&lite, &near, 3, narrow), ["a", "b", "c"]);
        assert_eq!(tried(&lite, &near, 5, plain), ["e", "b", "c", "d"]);
        let mut all = plain;
        all.steps.older_out = 0.0;
        assert_eq!(tried(&lite, &near, 5, all), ["e", "b", "c", "d", "a"]);
        all.steps.drop_older = true;
        assert_eq!(tried(&lite, &near, 5, all), ["e", "b", "c", "d"]);
    }

    #[test]
    fn a_recall_leaves_out_what_is_far_from_the_question() {
        let lite = store();
        for (id, words) in [
            ("a", "the gate shuts at nine"),
            ("b", "a meter hangs in the hall"),
            ("c", "a boiler starts at dawn"),
            ("d", "the zebra sleeps in a stable"),
            ("e", "one zebra has a very long name and many friends on the farm"),
            (
                "f",
                "of all that live there no animal eats as much hay as that old zebra does",
            ),
        ] {
            run(save(&lite, &rec(id, words, ""), &by("ada", 1), yes)).expect("a save");
        }
        let ids = ["a", "b", "c", "f"].map(str::to_string);
        // The nearest one is in the list of the pieces as well, and one more is there.
        let pieces = ["a", "e"].map(str::to_string);
        let given = |alike: &[f64], when, rank| -> Vec<String> {
            let near = Near {
                ids: &ids,
                alike,
                pieces: &pieces,
                rank,
                now: 0,
            };
            let asked = search_joined(&lite, "garden", "zebra", 8, false, when, &near);
            let (hits, _) = run(asked).expect("a search");
            let mut ids: Vec<String> = hits.into_iter().map(|h| h.id).collect();
            ids.sort();
            ids
        };
        let mut plain = RankingParams::default();
        plain.steps.far_out = 0.08;
        let alike = [0.6, 0.53, 0.5, 0.4];
        // Two by how near they are, two by the words; the third by words is too far.
        assert_eq!(given(&alike, When::Now, plain), ["a", "b", "d", "e"]);
        let all = ["a", "b", "c", "d", "e", "f"];
        // Without a setting the step does not run.
        let off = RankingParams::default();
        assert_eq!(given(&alike, When::Now, off), all);
        // Not where the history is asked for, nor where nothing says how near they are.
        assert_eq!(given(&alike, When::All, plain), all);
        assert_eq!(given(&[], When::Now, plain), all);
    }

    #[test]
    fn past_the_ranked_depth_a_recall_goes_on_in_the_order_of_the_search() {
        let lite = store();
        for i in 0..30 {
            let id = format!("p{i}");
            let words = format!("pump number{i} model{i} place{i} owner{i}");
            run(save(&lite, &rec(&id, &words, ""), &by("ada", 1), yes)).expect("a save");
        }
        let hits = run(search_ranked(&lite, "garden", "pump", 25, false, When::Now));
        let mut ids: Vec<String> = hits.expect("a search").into_iter().map(|h| h.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 25);
    }

    #[test]
    fn a_checkpoint_is_recalled_only_with_the_history() {
        let lite = store();
        let new = NewFact {
            kind: "project_state",
            ..rec("p", "the pump work stands at step two", "")
        };
        run(save(&lite, &new, &by("ben", 1), yes)).expect("a save");
        let found = |when| {
            run(search_ranked(&lite, "garden", "pump", 5, false, when))
                .expect("a search")
                .len()
        };
        assert_eq!((found(When::Now), found(When::All)), (0, 1));
    }

    #[test]
    fn the_lanes_are_counted_without_the_deleted() {
        let lite = store();
        for (id, kind, at) in [
            ("a", "decision", 3),
            ("b", "invariant", 5),
            ("c", "decision", 9),
            ("d", "episode", 4),
        ] {
            let new = NewFact {
                kind,
                as_of: at,
                ..rec(id, id, "")
            };
            run(save(&lite, &new, &by("ben", 1), yes)).expect("a save");
        }
        run(hide(&lite, "c", &by("ben", 1), |_| Ok(()))).expect("a delete");
        let mut found = run(lanes(&lite, "garden")).expect("a count");
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let lane = |name: &str, count, oldest, newest| Lane {
            name: name.to_string(),
            count,
            oldest,
            newest,
        };
        let want = [lane("curated", 2, 3, 5), lane("episodic", 1, 4, 4)];
        assert_eq!(found, want);
        assert!(run(lanes(&lite, "kitchen")).expect("a count").is_empty());
    }

    #[test]
    fn a_vector_is_written_only_for_the_text_it_was_made_from() {
        let lite = store();
        let out = run(save(
            &lite,
            &rec("mem:garden:a", "the pump in the cellar runs dry", ""),
            &by("ada", 100),
            yes,
        ));
        let n = match out {
            Ok(Saved::New { n, .. }) => n,
            other => panic!("not a new record: {other:?}"),
        };
        let hash = text_hash("the pump in the cellar runs dry");
        let read = |level: &str, model: &str| run(vectors_of(&lite, &["mem:garden:a"], level, model)).expect("a read");
        let bytes = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let stale = NewVector {
            fact_n: n,
            piece: 0,
            level: "coarse",
            model: "made-up-model",
            dims: 2,
            text_hash: "another text's hash",
            vector: &bytes,
        };
        assert_eq!(run(vector_put(&lite, &stale)), Ok(false));
        assert!(read("coarse", "made-up-model").is_empty());

        let right = NewVector {
            text_hash: &hash,
            ..stale.clone()
        };
        assert_eq!(run(vector_put(&lite, &right)), Ok(true));
        assert_eq!(run(vector_put(&lite, &right)), Ok(true));
        let got = read("coarse", "made-up-model");
        assert_eq!(
            got,
            vec![VectorRow {
                fact_n: n,
                id: "mem:garden:a".to_string(),
                piece: 0,
                dims: 2,
                vector: bytes.to_vec()
            }]
        );
        assert!(read("fine", "made-up-model").is_empty());
        assert!(read("coarse", "another-model").is_empty());

        assert_eq!(
            run(hide(&lite, "mem:garden:a", &by("ada", 200), yes_one)),
            Ok(Done::Now)
        );
        assert!(read("coarse", "made-up-model").is_empty());
        let late = NewVector {
            piece: 1,
            ..right.clone()
        };
        assert_eq!(
            run(vector_put(&lite, &late)),
            Ok(false),
            "no vector is written for a hidden record"
        );
        assert_eq!(
            run(restore(&lite, "mem:garden:a", &by("ada", 300), yes_one)),
            Ok(Done::Now)
        );
        assert_eq!(
            run(queued(&lite, n)),
            Ok(None),
            "a record that has the vector of its text does not wait again"
        );
        assert_eq!(read("coarse", "made-up-model").len(), 1);
    }

    // --- The worker's queue and the fine pass's read ---

    const MODEL: &str = "made-up-model";
    const PUMP: &str = "the pump in the cellar runs dry";
    const VALVE: &str = "the valve on the roof sticks";
    const METER: &str = "the meter in the hall is new";

    fn saved(lite: &Lite, id: &str, words: &str, at: i64) -> i64 {
        match run(save(lite, &rec(id, words, ""), &by("ada", at), yes)) {
            Ok(Saved::New { n, .. }) => n,
            other => panic!("not a new record: {other:?}"),
        }
    }

    fn hold(owner: &str, now: i64, how_many: i64, max_tries: i64) -> Hold<'_> {
        Hold {
            owner,
            now,
            secs: 60,
            how_many,
            max_tries,
        }
    }

    fn taken(lite: &Lite, hold: &Hold<'_>) -> Vec<(String, i64)> {
        run(take_work(lite, hold))
            .expect("work")
            .into_iter()
            .map(|w| (w.id, w.tries))
            .collect()
    }

    fn one(id: &str, tries: i64) -> (String, i64) {
        (id.to_string(), tries)
    }

    fn vector<'a>(fact_n: i64, level: &'a str, piece: i64, hash: &'a str, bytes: &'a [u8]) -> NewVector<'a> {
        NewVector {
            fact_n,
            piece,
            level,
            model: MODEL,
            dims: 2,
            text_hash: hash,
            vector: bytes,
        }
    }

    #[test]
    fn a_worker_takes_the_oldest_work_and_nobody_else_takes_it_while_it_is_held() {
        let lite = store();
        saved(&lite, "mem:garden:a", PUMP, 100);
        saved(&lite, "mem:garden:b", VALVE, 110);
        saved(&lite, "mem:garden:c", METER, 120);

        let first = run(take_work(&lite, &hold("worker-1", 200, 2, 3))).expect("work");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].id, "mem:garden:a");
        assert_eq!(first[0].text, PUMP);
        assert_eq!(first[0].text_hash, text_hash(PUMP));
        assert_eq!(first[0].tries, 1);
        assert_eq!(first[1].id, "mem:garden:b");

        assert_eq!(taken(&lite, &hold("worker-2", 210, 5, 3)), vec![one("mem:garden:c", 1)]);
        assert!(taken(&lite, &hold("worker-3", 220, 5, 3)).is_empty());

        // The first hold ended at 260: its work is taken again and the try is counted.
        assert_eq!(
            taken(&lite, &hold("worker-2", 261, 5, 3)),
            vec![one("mem:garden:a", 2), one("mem:garden:b", 2)]
        );

        for bad in [
            hold("", 300, 1, 3),
            hold("worker-1", 300, 0, 3),
            hold("worker-1", 300, 1, 0),
        ] {
            assert_eq!(run(take_work(&lite, &bad)), Err(Fault::Refused(EMPTY_FIELD)));
        }
    }

    #[test]
    fn finished_work_stores_its_vectors_and_leaves_the_queue() {
        let lite = store();
        let n = saved(&lite, "mem:garden:a", PUMP, 100);
        let other = saved(&lite, "mem:garden:b", VALVE, 110);
        let hash = text_hash(PUMP);
        let bytes = [1u8, 2, 3, 4, 5, 6, 7, 8];

        assert_eq!(run(work_done(&lite, &[])), Err(Fault::Refused(EMPTY_FIELD)));
        let mixed = [
            vector(n, "coarse", 0, &hash, &bytes),
            vector(other, "fine", 0, &hash, &bytes),
        ];
        assert_eq!(run(work_done(&lite, &mixed)), Err(Fault::Refused(MIXED_WORK)));

        // Vectors made from a text the fact does not have: nothing is kept, the fact waits on.
        let stale = [vector(n, "coarse", 0, "another text's hash", &bytes)];
        assert_eq!(run(work_done(&lite, &stale)), Ok(false));
        assert_eq!(run(queued(&lite, n)), Ok(Some(hash.clone())));

        let made = [
            vector(n, "coarse", 0, &hash, &bytes),
            vector(n, "fine", 0, &hash, &bytes),
            vector(n, "fine", 1, &hash, &bytes),
        ];
        assert_eq!(run(work_done(&lite, &made)), Ok(true));
        assert_eq!(run(queued(&lite, n)), Ok(None));
        assert_eq!(
            run(vectors_of(&lite, &["mem:garden:a"], "fine", MODEL))
                .expect("a read")
                .len(),
            2
        );
        assert_eq!(taken(&lite, &hold("worker-1", 200, 5, 3)), vec![one("mem:garden:b", 1)]);
    }

    #[test]
    fn failed_work_is_given_back_and_after_too_many_tries_it_is_listed_and_not_taken() {
        let lite = store();
        let n = saved(&lite, "mem:garden:a", PUMP, 100);
        assert_eq!(taken(&lite, &hold("worker-1", 200, 5, 2)), vec![one("mem:garden:a", 1)]);
        assert_eq!(run(work_failed(&lite, "worker-1", n, "embed_down")), Ok(()));
        // Given back: the next worker takes it at once, and that is its second try.
        assert_eq!(taken(&lite, &hold("worker-2", 201, 5, 2)), vec![one("mem:garden:a", 2)]);
        // Only the holder's word counts.
        assert_eq!(run(work_failed(&lite, "worker-1", n, "not_the_holder")), Ok(()));
        assert_eq!(
            run(stuck(&lite, 2, 10)),
            Ok(vec![Stuck {
                fact_n: n,
                id: "mem:garden:a".to_string(),
                tries: 2,
                last_error: "embed_down".to_string(),
            }])
        );
        assert!(taken(&lite, &hold("worker-3", 500, 5, 2)).is_empty());
        assert_eq!(run(stuck(&lite, 3, 10)), Ok(vec![]));
        assert_eq!(run(queued(&lite, n)), Ok(Some(text_hash(PUMP))), "it still waits");
    }

    #[test]
    fn the_fine_pass_reads_the_vectors_of_its_candidates_only() {
        let lite = store();
        let facts = [("mem:garden:a", PUMP), ("mem:garden:b", VALVE), ("mem:garden:c", METER)];
        let mut ns = Vec::new();
        for (at, (id, words)) in (100..).zip(facts) {
            let n = saved(&lite, id, words, at);
            let hash = text_hash(words);
            let bytes = [7u8; 8];
            assert_eq!(run(vector_put(&lite, &vector(n, "fine", 0, &hash, &bytes))), Ok(true));
            ns.push(n);
        }
        let read = |ids: &[&str], level: &str| -> Vec<i64> {
            run(vectors_of(&lite, ids, level, MODEL))
                .expect("a read")
                .iter()
                .map(|v| v.fact_n)
                .collect()
        };
        assert_eq!(
            read(&["mem:garden:c", "mem:garden:a", "no such id"], "fine"),
            vec![ns[0], ns[2]]
        );
        assert!(read(&["mem:garden:c"], "coarse").is_empty());
        assert!(read(&[], "fine").is_empty());
        assert_eq!(
            run(hide(&lite, "mem:garden:a", &by("ada", 200), yes_one)),
            Ok(Done::Now)
        );
        assert_eq!(read(&["mem:garden:c", "mem:garden:a"], "fine"), vec![ns[2]]);
    }

    #[test]
    fn search_leaves_candidates_and_unasked_episodes_out() {
        let lite = store();
        for (id, kind, text) in [
            ("a", "decision", "the pump stays off"),
            ("b", "candidate/decision", "the pump stays on"),
            ("c", "episode", "we talked about the pump"),
        ] {
            let new = NewFact {
                kind,
                ..rec(id, text, "")
            };
            run(save(&lite, &new, &by("ben", 1), |_| Ok(()))).expect("a save");
        }
        let ids = |episodes| {
            let hits = run(search_ranked(&lite, "garden", "pump", 10, episodes, When::Now)).expect("a search");
            let mut ids: Vec<String> = hits.into_iter().map(|h| h.id).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(false), ["a"]);
        assert_eq!(ids(true), ["a", "c"]);
    }

    #[test]
    fn a_listing_has_no_deleted_record_and_a_page_stays_full() {
        let lite = store();
        for (id, kind, at) in [
            ("d1", "decision", 1),
            ("d2", "decision", 2),
            ("e1", "episode", 1),
            ("e2", "episode", 2),
            ("e3", "episode", 3),
        ] {
            let new = NewFact {
                kind,
                as_of: at,
                ..rec(id, id, "")
            };
            run(save(&lite, &new, &by("ben", 1), |_| Ok(()))).expect("a save");
        }
        run(hide(&lite, "e1", &by("ben", 1), |_| Ok(()))).expect("a delete");
        let ids = |found: Vec<Listed>| found.into_iter().map(|l| l.id).collect::<Vec<_>>();
        let page = run(episodes_since(&lite, "garden", 0, 2)).expect("a page");
        assert_eq!(ids(page), ["e2", "e3"]);
        let brief = run(newest_of(&lite, "garden", "decision", 5)).expect("a list");
        assert_eq!(ids(brief), ["d2", "d1"]);
    }

    fn candidate<'a>(id: &'a str, text: &'a str, kind: &'a str) -> NewFact<'a> {
        NewFact {
            kind,
            subject: "pump",
            relation: "state",
            extra: r#"{"resolution":"open"}"#,
            ..rec(id, text, "")
        }
    }

    fn under(run_id: &str) -> Promotion<'_> {
        Promotion {
            run_id,
            gate: "auto",
            ..Promotion::default()
        }
    }

    #[test]
    fn a_promotion_replaces_the_keyed_record_and_a_rollback_brings_it_back() {
        let lite = store();
        run(save(&lite, &rec("old", "the pump is off", KEY), &by("ben", 1), yes)).expect("a save");
        let new = candidate("new", "the pump is on", "candidate/current_state");
        run(save(&lite, &new, &by("distiller", 2), yes)).expect("a candidate");
        let live = || {
            let hits = run(search_text(&lite, "garden", "pump", 10, true)).expect("a search");
            hits.into_iter().map(|h| h.id).collect::<Vec<_>>()
        };
        assert_eq!(live(), ["old"]);
        let promoted = |run_id, at| run(promote(&lite, "new", &under(run_id), &by("checker", at), yes));
        let replaced = promoted("r1", 3).expect("promoted");
        assert_eq!(replaced, ["old"]);
        assert_eq!(live(), ["new"]);
        assert_eq!(promoted("r2", 4), Err(Fault::Refused(NOT_CANDIDATE)));
        let back = run(rollback(&lite, "new", &by("checker", 5), |_| Ok(()))).expect("undone");
        assert_eq!(back, ["old"]);
        assert_eq!(live(), ["old"]);
        let listed = run(candidates(&lite, "garden", "rolled_back", 10)).expect("a list");
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn what_is_not_promoted_stays_out_of_search() {
        let lite = store();
        let about = NewFact {
            kind: "invariant",
            subject: "pump",
            relation: "state",
            ..rec("rule", "never run it dry", "")
        };
        run(save(&lite, &about, &by("ben", 1), yes)).expect("a save");
        for (id, kind) in [
            ("s", "candidate/current_state"),
            ("h", "candidate/invariant"),
            ("r", "candidate/decision"),
        ] {
            let new = candidate(id, id, kind);
            run(save(&lite, &new, &by("distiller", 2), yes)).expect("a candidate");
        }
        let promoted = |id| run(promote(&lite, id, &under("r1"), &by("checker", 3), yes));
        assert_eq!(promoted("s"), Err(Fault::Refused(INVARIANT_PRIOR)));
        assert_eq!(promoted("h"), Err(Fault::Refused(HUMAN_ONLY)));
        let no = Closing {
            run_id: "r1",
            resolution: "rejected",
            reason: "made up",
            ..Closing::default()
        };
        run(resolve(&lite, "r", &no, &by("checker", 4))).expect("closed");
        assert_eq!(promoted("r"), Err(Fault::Refused(RESOLVED)));
        let open = run(candidates(&lite, "garden", "open", 10)).expect("a list");
        assert_eq!(open.len(), 2);
    }

    #[test]
    fn the_same_text_under_another_key_moves_to_it() {
        let lite = store();
        let first = rec("a", "it runs on the third node", KEY);
        run(save(&lite, &first, &by("ben", 1), yes)).expect("a save");
        let there = NewFact {
            subject: "fan",
            skey: "garden|fan|state",
            ..rec("b", "it stands still", "")
        };
        let there = NewFact {
            relation: "state",
            ..there
        };
        run(save(&lite, &there, &by("ben", 2), yes)).expect("a save");
        let moved = NewFact {
            id: "a",
            text: "it runs on the third node",
            ..there
        };
        let out = run(save(&lite, &moved, &by("ada", 3), yes)).expect("a move");
        assert!(matches!(out, Saved::Back { ref replaced, .. } if replaced == &["b"]));
        let f = run(fact(&lite, "a")).expect("a read").expect("the record");
        assert_eq!(f.skey, "garden|fan|state");
        // It is found under its new subject and not under the older one.
        let found = |words| run(search_text(&lite, "garden", words, 10, true)).expect("a search");
        assert_eq!(ids(&found("fan")), ["a"]);
        assert_eq!(found("pump").len(), 0);
        assert_eq!(lite.count("SELECT COUNT(*) FROM facts_fts"), 2);
    }

    #[test]
    fn a_save_replaces_the_older_records_it_names_and_no_candidate() {
        let lite = store();
        run(save(&lite, &rec("a", "one", ""), &by("ben", 1), yes)).expect("a save");
        let asked = candidate("c", "two", "candidate/gotcha");
        run(save(&lite, &asked, &by("ben", 1), yes)).expect("a candidate");
        let older = ["a", "c", "nowhere", "new"].map(String::from);
        let new = NewFact {
            older: &older,
            ..rec("new", "three", KEY)
        };
        let out = run(save(&lite, &new, &by("ben", 2), yes)).expect("a save");
        assert!(matches!(out, Saved::New { ref replaced, .. } if replaced == &["a"]));
        let c = run(fact(&lite, "c")).expect("a read").expect("a candidate");
        assert!(!c.is_retired());
    }

    #[test]
    fn a_candidate_saved_as_a_live_record_is_one_and_not_the_other_way() {
        let lite = store();
        let old = rec("old", "the pump is off", KEY);
        run(save(&lite, &old, &by("ben", 1), yes)).expect("a save");
        let asked = candidate("new", "the pump is on", "candidate/current_state");
        run(save(&lite, &asked, &by("distiller", 2), yes)).expect("a candidate");
        let out = run(save(
            &lite,
            &NewFact {
                extra: r#"{"rationale":"seen by eye","repo":null}"#,
                ..rec("new", "the pump is on", KEY)
            },
            &by("ben", 3),
            yes,
        ))
        .expect("a save");
        assert!(matches!(out, Saved::Back { ref replaced, .. } if replaced == &["old"]));
        let f = run(fact(&lite, "new")).expect("a read").expect("a record");
        assert_eq!((f.kind.as_str(), f.skey.as_str()), ("current_state", KEY));
        assert_eq!(f.extra, r#"{"rationale":"seen by eye"}"#);
        let all = run(candidates(&lite, "garden", "all", 10)).expect("a list");
        assert!(all.is_empty());
        assert_eq!(
            run(save(&lite, &asked, &by("distiller", 4), yes)),
            Err(Fault::Refused(ALREADY_LIVE))
        );
    }

    #[test]
    fn a_key_the_save_does_not_name_replaces_nobodys_record() {
        let lite = store();
        let mine = rec("a", "the pump is off", KEY);
        run(save(&lite, &mine, &by("ben", 1), yes)).expect("a save");
        let asked = candidate("b", "the pump is on", "candidate/current_state");
        run(save(&lite, &asked, &by("ada", 2), yes)).expect("a candidate");
        // Another author says the candidate's text again and names no key.
        let bare = rec("b", "the pump is on", "");
        let refused = Err(Fault::Refused(KEY_TAKEN));
        assert_eq!(run(save(&lite, &bare, &by("ada", 3), yes)), refused);
        let a = run(fact(&lite, "a")).expect("a read").expect("a record");
        assert!(!a.is_retired());
        let b = run(fact(&lite, "b")).expect("a read").expect("a record");
        assert_eq!(b.kind, "candidate/current_state");

        // The same for a live text of its own that was replaced since.
        let named = rec("b", "the pump is on", KEY);
        run(save(&lite, &named, &by("ada", 4), yes)).expect("a save");
        run(save(&lite, &mine, &by("ben", 5), yes)).expect("back");
        assert_eq!(run(save(&lite, &bare, &by("ada", 6), yes)), refused);
        let a = run(fact(&lite, "a")).expect("a read").expect("a record");
        assert!(!a.is_retired());

        // With nobody else on that key the text comes back under it.
        run(hide(&lite, "a", &by("ben", 7), yes_one)).expect("hidden");
        run(save(&lite, &bare, &by("ada", 8), yes)).expect("back");
        let b = run(fact(&lite, "b")).expect("a read").expect("a record");
        assert_eq!((b.is_retired(), b.skey.as_str()), (false, KEY));
    }

    #[test]
    fn a_candidate_found_again_keeps_the_state_it_is_in() {
        let lite = store();
        let asked = candidate("c", "the pump is on", "candidate/decision");
        run(save(&lite, &asked, &by("distiller", 1), yes)).expect("a candidate");
        let no = Closing {
            run_id: "r1",
            resolution: "rejected",
            reason: "made up",
            ..Closing::default()
        };
        run(resolve(&lite, "c", &no, &by("checker", 2))).expect("closed");
        let again = NewFact {
            extra: r#"{"resolution":"open","derived_from":"session:s2"}"#,
            as_of: 3,
            ..asked
        };
        run(save(&lite, &again, &by("distiller", 3), yes)).expect("found again");
        let count = run(resolutions(&lite, "garden")).expect("a count");
        assert_eq!(count, [("rejected".to_string(), 1)]);
        let listed = run(candidates(&lite, "garden", "rejected", 10)).expect("a list");
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].as_of, listed[0].confidence), (3, 1.0));
        let extra = members(&listed[0].extra).expect("an object");
        assert_eq!(extra["derived_from"], "session:s2");
        assert_eq!(extra["resolution_reason"], "made up");
    }

    #[test]
    fn a_promotion_adds_its_sessions_and_is_listed_as_promoted() {
        let lite = store();
        let asked = NewFact {
            extra: r#"{"resolution":"open","derived_from":"session:s1"}"#,
            ..candidate("c", "the pump is on", "candidate/decision")
        };
        run(save(&lite, &asked, &by("distiller", 1), yes)).expect("a candidate");
        let more = ["session:s1", "session:s2"].map(String::from);
        let with = Promotion {
            lineage: &more,
            ..under("r1")
        };
        run(promote(&lite, "c", &with, &by("checker", 2), yes)).expect("promoted");
        let of = |state| run(candidates(&lite, "garden", state, 10)).expect("a list");
        assert_eq!(of("open").len(), 0);
        assert_eq!(of("all").len(), 1);
        let one = &of("promoted")[0];
        assert_eq!(one.kind, "decision");
        let extra = members(&one.extra).expect("an object");
        assert_eq!(extra["derived_from"], "session:s1|session:s2");
    }

    // --- Search by meaning and the nightly check ---

    /// A vector of three numbers for a record's text, through the save's call.
    fn give(lite: &Lite, n: i64, words: &str, numbers: &[f32]) -> bool {
        run(give_vector(lite, n, &text_hash(words), MODEL, numbers)).expect("a write")
    }

    fn near_ids(lite: &Lite, among: Among, question: &[f32], how_many: usize) -> Option<Vec<String>> {
        let near = near_facts(lite, "garden", among, (MODEL, ""), question, how_many);
        run(near).expect("a read").map(|lists| lists.whole)
    }

    /// What the first pass once lost: it compared the first 256 numbers alone.
    #[test]
    fn facts_that_differ_only_in_their_later_numbers_keep_their_order() {
        let lite = store();
        let vector = |turned: f32| -> Vec<f32> {
            let part = |i: u16| (f32::from(i) * 0.37).sin();
            let at = |i: u16| match i {
                0..256 => part(i),
                _ => part(i) + turned * part(i + 7),
            };
            (0..768).map(at).collect()
        };
        for i in 0..200_i16 {
            let (id, words) = (format!("f{i:03}"), format!("made-up text {i}"));
            let fact_n = saved(&lite, &id, &words, 100 + i64::from(i));
            let numbers = vector(f32::from(i) * 0.02);
            assert!(give(&lite, fact_n, &words, &numbers));
        }
        // The nearest were saved first: a tie would put them last.
        let first = near_ids(&lite, Among::Live, &vector(0.0), 40);
        let want: Vec<String> = (0..40).map(|i| format!("f{i:03}")).collect();
        assert_eq!(first, Some(want));
    }

    #[test]
    fn a_fact_is_found_by_meaning_in_its_lane_only() {
        let lite = store();
        let mut at = 100;
        let mut put = |id: &str, kind: &str, extra: &str, numbers: &[f32]| {
            at += 1;
            let words = format!("the text of {id}");
            let mut one = rec(id, &words, "");
            one.kind = kind;
            one.extra = extra;
            let n = match run(save(&lite, &one, &by("ada", at), yes)) {
                Ok(Saved::New { n, .. }) => n,
                other => panic!("not a new record: {other:?}"),
            };
            assert!(give(&lite, n, &words, numbers));
        };
        put("close", "decision", "{}", &[1.0, 0.1, 0.0]);
        put("far", "decision", "{}", &[0.0, 1.0, 0.0]);
        put("checkpoint", "project_state", "{}", &[1.0, 0.0, 0.0]);
        put("turn", "episode", "{}", &[1.0, 0.0, 0.0]);
        put(
            "open",
            "candidate/decision",
            r#"{"resolution":"open"}"#,
            &[0.5, 0.5, 0.0],
        );
        put(
            "shut",
            "candidate/decision",
            r#"{"resolution":"rejected"}"#,
            &[1.0, 0.0, 0.0],
        );
        let ids = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let question = [1.0, 0.0, 0.0];
        assert_eq!(near_ids(&lite, Among::Live, &question, 10), ids(&["close", "far"]));
        assert_eq!(near_ids(&lite, Among::Live, &question, 1), ids(&["close"]));
        assert_eq!(
            near_ids(&lite, Among::All, &question, 10),
            ids(&["checkpoint", "close", "far"])
        );
        assert_eq!(near_ids(&lite, Among::Open, &question, 10), ids(&["open"]));
        assert_eq!(
            near_ids(&lite, Among::LiveTurns, &question, 10),
            ids(&["turn", "close", "far"])
        );
        assert_eq!(
            near_ids(&lite, Among::AllTurns, &question, 10),
            ids(&["turn", "checkpoint", "close", "far"])
        );

        assert_eq!(run(hide(&lite, "close", &by("ada", 900), yes_one)), Ok(Done::Now));
        assert_eq!(near_ids(&lite, Among::Live, &question, 10), ids(&["far"]));
        for (among, scope, there) in [
            (Among::Live, "garden", true),
            (Among::Open, "garden", true),
            (Among::Live, "kitchen", false),
        ] {
            assert_eq!(run(has_any(&lite, scope, among)), Ok(there), "{among:?} {scope}");
        }
    }

    #[test]
    fn a_lane_without_a_vector_of_the_model_says_so() {
        let lite = store();
        let n = saved(&lite, "a", PUMP, 100);
        assert_eq!(near_ids(&lite, Among::Live, &[1.0, 0.0], 10), None);
        let hash = text_hash(PUMP);
        let other = run(give_vector(&lite, n, &hash, "another-model", &[1.0, 0.0]));
        assert_eq!(other, Ok(true));
        assert_eq!(near_ids(&lite, Among::Live, &[1.0, 0.0], 10), None);
        // Of another length than the question's: it is not compared.
        assert!(give(&lite, n, PUMP, &[1.0, 0.0, 0.0]));
        assert_eq!(near_ids(&lite, Among::Live, &[1.0, 0.0], 10), None);
        assert!(give(&lite, n, PUMP, &[1.0, 0.0]));
        assert_eq!(
            near_ids(&lite, Among::Live, &[1.0, 0.0], 10),
            Some(vec!["a".to_string()])
        );
    }

    /// How the engine means to answer, step by step. A second walk over the vectors, or
    /// vectors carried through a sort, would cost a recall its time.
    #[test]
    fn the_search_walks_the_vectors_once_and_reads_the_fine_ones_by_their_fact() {
        let lite = store();
        let mut plan = lite
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {NEAREST}"))
            .expect("a plan");
        let asked = ["garden", "live", MODEL, "pieces", "48", "question", "40"];
        let steps: Vec<String> = plan
            .query_map(asked, |row| row.get(3))
            .expect("its steps")
            .map(|step| step.expect("a step"))
            .collect();
        let at = |start: &str| -> Vec<usize> {
            let of = |(i, step): (usize, &String)| step.starts_with(start).then_some(i);
            steps.iter().enumerate().filter_map(of).collect()
        };
        let walk = at("SCAN v");
        assert_eq!(walk.len(), 1, "{steps:?}");
        let fact = "SEARCH f USING INTEGER PRIMARY KEY";
        assert!(steps[walk[0] + 1].starts_with(fact), "{steps:?}");
        assert!(at("USE TEMP B-TREE FOR GROUP BY").is_empty(), "{steps:?}");
        let fine = at("SEARCH v USING PRIMARY KEY (fact_n=? AND derived_n=?)");
        assert!(!fine.is_empty(), "{steps:?}");
        assert_eq!(at("SEARCH v").len(), fine.len(), "{steps:?}");
    }

    fn flaws(lite: &Lite, after: i64, how_many: i64) -> Vec<(String, Option<Flaw>)> {
        run(check_vectors(lite, after, how_many, false, MODEL, 3))
            .expect("a page")
            .into_iter()
            .map(|one| (one.id, one.flaw))
            .collect()
    }

    #[test]
    fn each_of_the_five_faults_is_seen_and_a_new_vector_mends_it() {
        let lite = store();
        let ids = ["proper", "size", "old_text", "other_model", "kind", "none"];
        let words = |id: &str| format!("the text of {id}");
        let numbers = [0.1_f32, 0.2, 0.3];
        let mut n_of = HashMap::new();
        for (i, id) in ids.iter().enumerate() {
            n_of.insert(*id, saved(&lite, id, &words(id), 100 + i as i64));
        }
        assert!(give(&lite, n_of["proper"], &words("proper"), &numbers));
        assert!(give(&lite, n_of["size"], &words("size"), &numbers[..2]));
        assert!(give(&lite, n_of["old_text"], &words("old_text"), &numbers));
        lite.conn
            .execute("UPDATE facts SET text_hash = 'new' WHERE id = 'old_text'", [])
            .expect("another text");
        let hash = text_hash(&words("other_model"));
        let other = give_vector(&lite, n_of["other_model"], &hash, "another-model", &numbers);
        assert_eq!(run(other), Ok(true));
        assert!(give(&lite, n_of["kind"], &words("kind"), &numbers));
        lite.conn
            .execute(
                "DELETE FROM fact_vectors WHERE level = 'coarse' AND fact_n = ?1",
                [n_of["kind"]],
            )
            .expect("one level less");

        let want = [
            ("proper", None),
            ("size", Some(Flaw::Size)),
            ("old_text", Some(Flaw::OldText)),
            ("other_model", Some(Flaw::OtherModel)),
            ("kind", Some(Flaw::Kind)),
            ("none", Some(Flaw::Missing)),
        ];
        let want: Vec<_> = want.iter().map(|(id, f)| (id.to_string(), *f)).collect();
        assert_eq!(flaws(&lite, 0, 100), want);
        for (id, flaw) in &want {
            assert!(flaw.is_none_or(|f| f.name() == id), "{id}");
        }
        // The same in pages of two.
        let first = flaws(&lite, 0, 2);
        assert_eq!(first, want[..2]);
        assert_eq!(flaws(&lite, n_of["size"], 2), want[2..4]);
        assert!(flaws(&lite, n_of["none"], 2).is_empty());

        for id in ids {
            let one = run(fact(&lite, id)).expect("a read").expect("a record");
            let done = give_vector(&lite, one.n, &one.text_hash, MODEL, &numbers);
            assert_eq!(run(done), Ok(true), "{id}");
        }
        assert!(flaws(&lite, 0, 100).iter().all(|(_, flaw)| flaw.is_none()));
        let old = "SELECT count(*) FROM fact_vectors WHERE model = 'another-model'";
        assert_eq!(lite.count(old), 2, "the other model's rows stay");
    }

    #[test]
    fn the_check_sees_a_turn_and_no_hidden_or_replaced_fact() {
        let lite = store();
        let mut turn = rec("turn", "a made-up turn", "");
        turn.kind = "episode";
        assert!(run(save(&lite, &turn, &by("ada", 100), yes)).is_ok());
        saved(&lite, "hidden", PUMP, 101);
        assert_eq!(run(hide(&lite, "hidden", &by("ada", 102), yes_one)), Ok(Done::Now));
        let replaced = saved(&lite, "replaced", VALVE, 103);
        lite.conn
            .execute("UPDATE facts SET retired_at = 104 WHERE n = ?1", [replaced])
            .expect("a replaced fact");
        saved(&lite, "seen", METER, 105);
        let missing = |id: &str| (id.to_string(), Some(Flaw::Missing));
        assert_eq!(flaws(&lite, 0, 100), vec![missing("turn"), missing("seen")]);
        // The first fill asks for the replaced one too, and still for no other.
        let all = run(check_vectors(&lite, 0, 100, true, MODEL, 3)).expect("a page");
        let ids: Vec<&str> = all.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(ids, ["turn", "replaced", "seen"]);
    }

    #[test]
    fn a_vector_of_an_older_text_is_not_written_over_the_new_one() {
        let lite = store();
        let n = saved(&lite, "a", PUMP, 100);
        assert!(give(&lite, n, PUMP, &[0.1, 0.2, 0.3]));
        assert!(!give(&lite, n, VALVE, &[0.3, 0.2, 0.1]));
        assert_eq!(flaws(&lite, 0, 10), vec![("a".to_string(), None)]);
    }

    #[test]
    fn a_night_gives_back_the_night_before() {
        let lite = store();
        let mut night = by("checker", 1_000);
        night.why = "found=3 fixed=2 left=1";
        assert_eq!(run(checked(&lite, &night)), Ok(None));
        assert!(run(save(&lite, &rec("a", PUMP, ""), &by("ada", 1_500), yes)).is_ok());
        let mut next = by("checker", 2_000);
        next.why = "found=1 fixed=1 left=0";
        assert_eq!(
            run(checked(&lite, &next)),
            Ok(Some((1_000, "found=3 fixed=2 left=1".to_string())))
        );
        lite.fail_on.set(Some(AUDIT_ADD));
        assert!(run(checked(&lite, &next)).is_err());
        lite.fail_on.set(None);
        let lines = "SELECT count(*) FROM audit WHERE act = 'vector-check' AND who = 'checker'";
        assert_eq!(lite.count(lines), 2);
    }
}
