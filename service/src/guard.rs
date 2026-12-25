// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! What each call asks of the rights rows ([`crate::rights`]), and the words of
//! a refusal.
//!
//! - **Every tool is in one list** ([`ASKS`]). A read asks `GET` on the scope, a
//!   save asks `POST` on the caller's own path of the scope, and the tools that
//!   name a record or a candidate ask for themselves. A tool that the list does
//!   not hold is refused, so one that is added later cannot run unasked.
//! - **A caller with no row is refused** before the tool runs and before
//!   anything is looked up.
//! - **The author of a record is asked, not only its key.** The store calls the
//!   judge inside its own transaction with the records an act would touch, so the
//!   author that is judged is the author of the record that is changed.
//! - **A key that holds no record is judged as the caller's own.** So a caller
//!   without rights gets one answer, whether the key exists or not.
//! - **Bringing back and purging are rights of their own.** A right to delete a
//!   record gives neither.
//! - **Text is read for secrets** before it is stored ([`clean`]), and so is a
//!   reason ([`kept_reason`]).
//!
//! This module reads no store and no clock, so every refusal has a test that
//! runs without the service.

use serde_json::Value;

use crate::rights::{self, Author, Path, Root, Rows, Verb, valid_agent};
use crate::sqlstore::{self, Part, Touched};
use crate::{purge, secretscan, tripwire};

/// How the author of a record is known when a caller showed its own token.
pub const PROOF: &str = "token";

/// A save asked to update or delete, with no key of its own and no
/// `supersedes`: it names no record to replace.
pub const CODE_NO_TARGET: &str = "replace_target_missing";
/// The record was deleted longer ago than [`RESTORE_WINDOW_SECS`].
pub const CODE_TOO_LATE: &str = "restore_window_passed";
/// The caller's reason looks like it holds a secret. It was kept nowhere.
pub const CODE_REASON_SECRET: &str = "reason_looks_secret";
/// The tool is not in [`ASKS`], so it did not run.
pub const CODE_TOOL: &str = "tool_not_listed";
/// The call holds text that looks like a secret. Nothing was stored.
pub const CODE_SECRET: &str = "looks_secret";

/// The longest reason the audit line keeps, in characters.
pub const REASON_MAX: usize = 200;

/// How long after its delete a record can be brought back: thirty days.
pub const RESTORE_WINDOW_SECS: i64 = 30 * 24 * 3600;

/// The field a promotion changes on an older record, as the rights rows name it.
const RETIRED: &[&str] = &["retired"];

/// The id segment of a save's path: the record has no id before it is written.
/// No record id is this word (an id is hex, or `ep-` and hex).
const NEW: &str = "new";

/// The kind of call a refusal answers. Each has its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Admit,
    Save,
    Delete,
    Restore,
    Purge,
    Curate,
    Promote,
}

/// What a tool asks of the rights rows before it runs at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// It reads one scope: `GET` on the scope.
    Read,
    /// It writes a new record under the caller's name: `POST` on the caller's
    /// own path of the scope.
    Save,
    /// It names a record or a candidate, and the caller of this module asks for
    /// it by name ([`delete`], [`restore`], [`purge`], [`curate`]).
    Own,
}

/// Every tool of the service and what it asks.
const ASKS: [(&str, Ask); 18] = [
    ("memory_remember", Ask::Save),
    ("memory_session_brief", Ask::Read),
    ("memory_recall", Ask::Read),
    ("memory_ingest_episode", Ask::Save),
    ("memory_delete", Ask::Own),
    ("memory_restore", Ask::Own),
    ("memory_purge", Ask::Own),
    ("memory_stats", Ask::Read),
    ("memory_episodes_since", Ask::Read),
    ("memory_nn", Ask::Read),
    ("memory_distill_candidate", Ask::Save),
    ("memory_candidates", Ask::Read),
    ("memory_promote", Ask::Own),
    ("memory_resolve_candidate", Ask::Own),
    ("memory_rollback_promotion", Ask::Own),
    ("artifact_index_put", Ask::Save),
    ("artifact_search", Ask::Read),
    ("context_pack", Ask::Read),
];

/// The tools that ask for themselves and store text their caller types. That
/// text is read for secrets as a save's is.
const TYPED: [&str; 3] = [
    "memory_promote",
    "memory_resolve_candidate",
    "memory_rollback_promotion",
];

fn ask_of(tool: &str) -> Option<(&'static str, Ask)> {
    ASKS.iter().copied().find(|(name, _)| *name == tool)
}

/// Whether a call of `tool` changes what is stored.
pub fn writes(tool: &str) -> bool {
    matches!(ask_of(tool), Some((_, Ask::Save | Ask::Own)))
}

/// Whose record this is, for the rights rows. A name counts only with the mark
/// of a token.
fn author_of<'a>(author: &'a str, proof: &str) -> Author<'a> {
    if proof == PROOF && valid_agent(author) {
        Author::Proven(author)
    } else {
        Author::Unproven
    }
}

/// The id segment of the record a key names: the hex part of
/// `mem:<scope>:<hex>`, or `ep-<hex>` for `mem:<scope>:ep:<hex>`. Lower-case hex
/// only, and only this scope's keys: anything else is refused, never repaired.
fn record_id(scope: &str, key: &str) -> Result<String, &'static str> {
    let rest = key
        .strip_prefix("mem:")
        .and_then(|k| k.strip_prefix(scope))
        .and_then(|k| k.strip_prefix(':'))
        .ok_or(rights::CODE_BAD_PATH)?;
    let (lead, hex) = match rest.strip_prefix("ep:") {
        Some(hex) => ("ep-", hex),
        None => ("", rest),
    };
    if hex.is_empty() || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(rights::CODE_BAD_PATH);
    }
    Ok(format!("{lead}{hex}"))
}

/// Whose key the audit line of a refused call may carry: one of this scope, in
/// the one accepted spelling. Anything else the caller typed stays out.
pub fn shown_key<'a>(scope: &str, key: &'a str) -> &'a str {
    if record_id(scope, key).is_ok() { key } else { "" }
}

/// Who asks, and in which scope.
#[derive(Debug, Clone, Copy)]
pub struct Asker<'a> {
    pub rows: &'a Rows,
    pub who: &'a str,
    pub scope: &'a str,
}

impl Asker<'_> {
    fn check(&self, verb: Verb, path: Result<Path, rights::Refusal>, changes: &[&str], why: &str) -> Judged {
        // A caller that is not a name has no row, so it learns nothing, not even
        // whether its key is well formed.
        if !valid_agent(self.who) {
            return Err(rights::CODE_NO_ROW);
        }
        let path = path.map_err(|r| r.code)?;
        self.rows.check(self.who, verb, &path, changes, why).map_err(|r| r.code)
    }

    /// Whether the caller may do this to the record at `key`. `seen` is `None`
    /// for a key that holds no record: it is judged as the caller's own.
    fn record(&self, what: What<'_>, key: &str, seen: Option<&Touched>, why: &str) -> Judged {
        if !valid_agent(self.who) {
            return Err(rights::CODE_NO_ROW);
        }
        let id = record_id(self.scope, key)?;
        let author = match seen {
            Some(t) => author_of(&t.author, &t.proof),
            None => Author::Proven(self.who),
        };
        let (root, verb, changes) = what;
        let path = match root {
            Root::Facts => Path::fact(self.scope, author, &id),
            Root::Restore => Path::restore(self.scope, author, &id),
            Root::Purge => Path::purge(self.scope, author, &id),
            // No other root holds one record of one author.
            Root::Curate => return Err(rights::CODE_BAD_PATH),
        };
        self.check(verb, path, changes, why)
    }
}

/// Yes, or the code of the refusal.
pub type Judged = Result<(), &'static str>;

/// The root an act lives under, the verb and the fields it changes.
type What<'a> = (Root, Verb, &'a [&'a str]);

/// Every call, before its tool runs.
pub fn admit(a: Asker<'_>, tool: &str) -> Judged {
    match ask_of(tool) {
        _ if !valid_agent(a.who) => Err(rights::CODE_NO_ROW),
        None => Err(CODE_TOOL),
        Some((_, Ask::Own)) => Ok(()),
        Some((_, Ask::Read)) => a.check(Verb::Get, Path::scope(a.scope), &[], ""),
        Some((_, Ask::Save)) => {
            let place = Path::fact(a.scope, Author::Proven(a.who), NEW);
            a.check(Verb::Post, place, &[], "")
        }
    }
}

/// A delete of the record at `key`.
pub fn delete(a: Asker<'_>, key: &str, seen: Option<&Touched>, why: &str) -> Judged {
    a.record((Root::Facts, Verb::Delete, &[]), key, seen, why)
}

/// Bringing the deleted record at `key` back, thirty days long.
pub fn restore(a: Asker<'_>, key: &str, seen: Option<&Touched>, why: &str, now: i64) -> Judged {
    a.record((Root::Restore, Verb::Post, &[]), key, seen, why)?;
    match seen {
        Some(t) if t.hidden_at != 0 && t.hidden_at < now - RESTORE_WINDOW_SECS => Err(CODE_TOO_LATE),
        _ => Ok(()),
    }
}

/// Removing the record at `key` for good.
pub fn purge(a: Asker<'_>, key: &str, seen: Option<&Touched>, why: &str) -> Judged {
    a.record((Root::Purge, Verb::Delete, &[]), key, seen, why)
}

/// The records a save would lower or write over: each is asked as a change, of
/// the mark `replaces` when it is lowered and of no named field when the save
/// lands on it.
pub fn save(a: Asker<'_>, touched: &[Touched]) -> Judged {
    for t in touched {
        let changes: &[&str] = match t.part {
            Part::Replaced => &["replaces"],
            Part::Back | Part::Target => &[],
        };
        a.record((Root::Facts, Verb::Put, changes), &t.id, Some(t), "")?;
    }
    Ok(())
}

/// A route of `update` or `delete` says that the save replaces something. A
/// save with a subject and a relation says what by its key; any other must name
/// it in `supersedes`.
pub fn target(route: Option<&str>, supersedes: Option<&str>, keyed: bool) -> Judged {
    let replaces = matches!(route, Some("update" | "delete"));
    if replaces && !keyed && supersedes.is_none_or(|s| s.trim().is_empty()) {
        return Err(CODE_NO_TARGET);
    }
    Ok(())
}

/// Promoting a candidate of the scope, closing one or undoing a promotion: one
/// right for all three.
pub fn curate(a: Asker<'_>) -> Judged {
    a.check(Verb::Post, Path::curate(a.scope), &[], "")
}

/// The older records a promotion retires. Those of the candidate's own author
/// go with it; every other one is asked as a change of the retired field. A
/// candidate whose author nothing proved has no records of its own.
pub fn retire(a: Asker<'_>, candidate: &Touched, older: &[Touched], why: &str) -> Judged {
    let own = author_of(&candidate.author, &candidate.proof);
    for t in older {
        if own == Author::Unproven || author_of(&t.author, &t.proof) != own {
            a.record((Root::Facts, Verb::Put, RETIRED), &t.id, Some(t), why)?;
        }
    }
    Ok(())
}

/// The caller's reason as the audit line keeps it: trimmed, line breaks and
/// other control characters turned into spaces, cut at [`REASON_MAX`]
/// characters. One that looks like it holds a secret is refused whole.
pub fn kept_reason(raw: &str) -> Result<String, &'static str> {
    let reason = raw.trim();
    if tripwire::kind(reason).is_some() || secretscan::refused(reason).is_some() {
        return Err(CODE_REASON_SECRET);
    }
    Ok(reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_MAX)
        .collect())
}

/// What the text of a call looks like it holds: the name for the audit line, and
/// the words for the caller. Neither holds any of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub name: &'static str,
    words: &'static str,
}

impl Found {
    pub fn told(&self) -> String {
        format!(
            "the call holds text that looks like a secret ({}): nothing was stored. \
             Take it out and send the call again",
            self.words
        )
    }
}

/// The arguments of a call that stores what its caller types: every save, and
/// the three in [`TYPED`]. A read stores nothing and is not read. The reason of
/// a delete, a bring-back or a purge is read where it is kept.
pub fn clean(tool: &str, args: &Value) -> Result<(), Found> {
    let stores = matches!(ask_of(tool), Some((_, Ask::Save))) || TYPED.contains(&tool);
    if !stores {
        return Ok(());
    }
    if let Some(kind) = tripwire::kind_in(args) {
        let (name, words) = (kind.slug(), kind.words());
        return Err(Found { name, words });
    }
    match secretscan::refused_in(args) {
        Some(name) => Err(Found {
            name,
            words: "a name such as password or token with a value after it",
        }),
        None => Ok(()),
    }
}

/// What the caller is told. Fixed words for each kind of call and code: nothing
/// of the record and nothing the caller typed.
pub fn say(act: Act, code: &str) -> String {
    format!("{}: {}", why(act, code), nothing(act))
}

fn nothing(act: Act) -> &'static str {
    match act {
        Act::Admit => "the tool did not run",
        Act::Save => "nothing was saved",
        Act::Delete => "nothing was deleted",
        Act::Restore => "nothing was brought back",
        Act::Purge => "nothing was purged",
        Act::Curate => "nothing was changed",
        Act::Promote => "nothing was promoted",
    }
}

fn why(act: Act, code: &str) -> &'static str {
    match (act, code) {
        (Act::Admit | Act::Curate, rights::CODE_BAD_PATH) => "the call names no scope the rights rows know",
        (Act::Save | Act::Promote, rights::CODE_BAD_PATH) => {
            "the call would replace a record whose key is not a record key of this scope"
        }
        (_, rights::CODE_BAD_PATH) => "the key is not a record or turn key of this scope",
        (Act::Admit, rights::CODE_NO_ROW) => "no rights row lets this caller use this tool in this scope",
        (Act::Save, rights::CODE_NO_ROW) => {
            "no rights row lets this caller replace or write over that record, which another caller wrote"
        }
        (Act::Delete, rights::CODE_NO_ROW) => "no rights row lets this caller delete this record",
        (Act::Restore, rights::CODE_NO_ROW) => "no rights row lets this caller bring this record back",
        (Act::Purge, rights::CODE_NO_ROW) => "no rights row lets this caller purge this record",
        (Act::Curate, rights::CODE_NO_ROW) => "no rights row lets this caller promote, close or roll back a candidate",
        (Act::Promote, rights::CODE_NO_ROW) => {
            "the promotion would retire another caller's record, and no rights row allows that"
        }
        (_, rights::CODE_ROW_DENIES) => "a rights row forbids this call",
        (_, rights::CODE_FIELDS) => {
            "the rights row for that record lets this caller change other fields of it, not this one"
        }
        (Act::Save, rights::CODE_REASON) => "replacing that record needs a reason, and a save takes none",
        (_, rights::CODE_REASON) => "the call needs a reason; send it again with one",
        (_, CODE_REASON_SECRET) => {
            "the reason looks like it holds a secret and was not kept; say why without the secret itself"
        }
        (_, CODE_NO_TARGET) => {
            "the route update or delete names no record to replace; set supersedes to the older \
             record's key, or save with a subject and a relation"
        }
        (_, CODE_TOO_LATE) => "the record was deleted more than thirty days ago",
        (_, CODE_TOOL) => "this tool is not in the list of what each tool asks of the rights rows",
        (_, code) => store_says(code),
    }
}

/// The refusals of the store itself.
fn store_says(code: &str) -> &'static str {
    match code {
        sqlstore::NO_SUCH_RECORD => "no memory found under this key",
        sqlstore::HIDDEN_RECORD => "this very record was deleted; memory_restore brings it back",
        sqlstore::ID_TAKEN => "another record holds this key",
        sqlstore::ALREADY_LIVE => "this record is live already, so it is no candidate",
        sqlstore::KEY_TAKEN => {
            "a live record now holds this record's subject and relation, and has to be deleted or \
             replaced first"
        }
        sqlstore::NOT_CANDIDATE => "the key names no candidate",
        sqlstore::RESOLVED => "the candidate is closed already",
        sqlstore::HUMAN_ONLY => "only a person makes a record of this type live",
        sqlstore::INVARIANT_PRIOR => "an invariant holds this subject and relation",
        sqlstore::NOT_PROMOTED => "the record was not made live by a promotion",
        sqlstore::REPLACED_SINCE => "a later record has replaced this one since its promotion",
        purge::NOT_HIDDEN => "the record is live; a purge takes only a record that was deleted before",
        purge::NO_ROOM => "the store's file is too large to be written anew after a purge",
        _ => "the store refused the call",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rights::tests::table;
    use serde_json::json;

    const A: &str = "mem:garden:00000000000000a1";
    const NOW: i64 = 1_800_000_000;
    const ACTS: [Act; 7] = [
        Act::Admit,
        Act::Save,
        Act::Delete,
        Act::Restore,
        Act::Purge,
        Act::Curate,
        Act::Promote,
    ];

    pub(crate) fn rows() -> Rows {
        Rows::parse(&table()).expect("the rows of the tests")
    }

    fn ask<'a>(rows: &'a Rows, who: &'a str) -> Asker<'a> {
        Asker {
            rows,
            who,
            scope: "garden",
        }
    }

    fn by(author: &str, proof: &str, part: Part) -> Touched {
        Touched {
            id: A.into(),
            author: author.into(),
            first_author: author.into(),
            proof: proof.into(),
            hidden_at: 0,
            part,
        }
    }

    fn of(author: &str) -> Touched {
        by(author, PROOF, Part::Target)
    }

    #[test]
    fn a_caller_with_no_row_is_refused_every_tool_before_it_runs() {
        let rows = rows();
        for who in ["mallory", "", "Ada", "_unproven", "*"] {
            for (tool, asks) in ASKS {
                if asks != Ask::Own || !valid_agent(who) {
                    let said = admit(ask(&rows, who), tool);
                    assert_eq!(said, Err(rights::CODE_NO_ROW), "{who} {tool}");
                }
            }
            assert_eq!(curate(ask(&rows, who)), Err(rights::CODE_NO_ROW));
            assert_eq!(delete(ask(&rows, who), A, None, ""), Err(rights::CODE_NO_ROW));
        }
    }

    #[test]
    fn a_tool_that_is_not_listed_is_refused_and_not_repeated() {
        let rows = rows();
        assert_eq!(admit(ask(&rows, "ada"), "memory_everything"), Err(CODE_TOOL));
        assert!(!writes("memory_everything") && !writes("memory_recall"));
        assert!(writes("memory_remember") && writes("memory_purge"));
    }

    #[test]
    fn a_reader_reads_and_a_scope_that_is_no_name_is_refused() {
        let rows = rows();
        assert_eq!(admit(ask(&rows, "ada"), "memory_recall"), Ok(()));
        assert_eq!(admit(ask(&rows, "ada"), "memory_remember"), Ok(()));
        let odd = Asker {
            rows: &rows,
            who: "ada",
            scope: "garden/ada",
        };
        assert_eq!(admit(odd, "memory_recall"), Err(rights::CODE_BAD_PATH));
        assert_eq!(admit(odd, "memory_remember"), Err(rights::CODE_BAD_PATH));
    }

    #[test]
    fn a_caller_deletes_and_brings_back_its_own_records_only() {
        let rows = rows();
        let ada = ask(&rows, "ada");
        assert_eq!(delete(ada, A, Some(&of("ada")), ""), Ok(()));
        assert_eq!(restore(ada, A, Some(&of("ada")), "", NOW), Ok(()));
        // The name alone is no proof.
        let named_only = by("ada", sqlstore::CLAIMED, Part::Target);
        for other in [of("ben"), named_only] {
            assert_eq!(delete(ada, A, Some(&other), "why"), Err(rights::CODE_NO_ROW));
            assert_eq!(restore(ada, A, Some(&other), "why", NOW), Err(rights::CODE_NO_ROW));
        }
    }

    #[test]
    fn a_key_with_no_record_answers_like_a_record_of_the_callers_own() {
        let rows = rows();
        for who in ["ada", "mallory"] {
            let a = ask(&rows, who);
            assert_eq!(delete(a, A, None, ""), delete(a, A, Some(&of(who)), ""), "{who}");
            assert_eq!(purge(a, A, None, ""), purge(a, A, Some(&of(who)), ""), "{who}");
        }
    }

    #[test]
    fn a_right_to_delete_is_no_right_to_purge() {
        let rows = rows();
        assert_eq!(
            purge(ask(&rows, "ada"), A, Some(&of("ada")), "why"),
            Err(rights::CODE_NO_ROW)
        );
        let librarian = ask(&rows, "librarian");
        assert_eq!(purge(librarian, A, Some(&of("ada")), ""), Err(rights::CODE_REASON));
        assert_eq!(purge(librarian, A, Some(&of("ada")), "why"), Ok(()));
    }

    #[test]
    fn a_record_comes_back_for_thirty_days() {
        let rows = rows();
        let mut t = of("ada");
        for (ago, said) in [
            (0, Ok(())),
            (RESTORE_WINDOW_SECS, Ok(())),
            (RESTORE_WINDOW_SECS + 1, Err(CODE_TOO_LATE)),
        ] {
            t.hidden_at = NOW - ago;
            assert_eq!(restore(ask(&rows, "ada"), A, Some(&t), "", NOW), said, "{ago}");
        }
        // Someone else learns that it is not theirs, not how old the delete is.
        assert_eq!(
            restore(ask(&rows, "ben"), A, Some(&t), "", NOW),
            Err(rights::CODE_NO_ROW)
        );
    }

    #[test]
    fn a_save_replaces_the_callers_own_records_only() {
        let rows = rows();
        let own = by("ada", PROOF, Part::Replaced);
        let back = by("ada", PROOF, Part::Back);
        assert_eq!(save(ask(&rows, "ada"), &[]), Ok(()));
        assert_eq!(save(ask(&rows, "ada"), &[own.clone(), back.clone()]), Ok(()));
        for part in [Part::Replaced, Part::Back] {
            let other = by("ben", PROOF, part);
            assert_eq!(save(ask(&rows, "ada"), &[own.clone(), other]), Err(rights::CODE_NO_ROW));
        }
        // The row for other callers' records covers the retired field only.
        for t in [own, back] {
            assert_eq!(save(ask(&rows, "librarian"), &[t]), Err(rights::CODE_FIELDS));
        }
    }

    #[test]
    fn an_update_names_what_it_replaces() {
        for route in ["update", "delete"] {
            assert_eq!(target(Some(route), None, false), Err(CODE_NO_TARGET));
            assert_eq!(target(Some(route), Some("  "), false), Err(CODE_NO_TARGET));
            assert_eq!(target(Some(route), Some(A), false), Ok(()));
            assert_eq!(target(Some(route), None, true), Ok(()));
        }
        assert_eq!(target(Some("add"), None, false), Ok(()));
        assert_eq!(target(None, None, false), Ok(()));
    }

    #[test]
    fn a_promotion_retires_other_callers_records_only_with_a_right_and_a_reason() {
        let rows = rows();
        let librarian = ask(&rows, "librarian");
        assert_eq!(curate(librarian), Ok(()));
        assert_eq!(curate(ask(&rows, "ada")), Err(rights::CODE_NO_ROW));
        let (cand, own, other) = (of("ada"), of("ada"), of("ben"));
        assert_eq!(retire(librarian, &cand, std::slice::from_ref(&own), ""), Ok(()));
        let both = [own.clone(), other];
        assert_eq!(retire(librarian, &cand, &both, ""), Err(rights::CODE_REASON));
        assert_eq!(retire(librarian, &cand, &both, "why"), Ok(()));
        // Nothing proved who wrote this candidate, so nothing is its own.
        let nobody = by("ada", sqlstore::CLAIMED, Part::Target);
        assert_eq!(retire(librarian, &nobody, &[own], ""), Err(rights::CODE_REASON));
    }

    #[test]
    fn only_a_plain_key_of_the_scope_names_a_record() {
        for (key, id) in [(A, "00000000000000a1"), ("mem:garden:ep:0fa1", "ep-0fa1")] {
            assert_eq!(record_id("garden", key).as_deref(), Ok(id));
            assert_eq!(shown_key("garden", key), key);
        }
        for key in [
            "",
            "mem:garden:",
            "mem:garden:ep:",
            "mem:garden:new",
            "mem:garden:00A1",
            "mem:garden:../00a1",
            "mem:kitchen:00a1",
            "mem:garden:00a1 ",
            "art:garden:00a1",
        ] {
            assert_eq!(record_id("garden", key), Err(rights::CODE_BAD_PATH), "{key}");
            assert_eq!(shown_key("garden", key), "");
        }
    }

    #[test]
    fn a_reason_is_kept_on_one_line_and_short() {
        assert_eq!(kept_reason("  wrong\nplace ").as_deref(), Ok("wrong place"));
        assert_eq!(kept_reason(&"é".repeat(300)).map(|r| r.chars().count()), Ok(REASON_MAX));
        for secret in [
            concat!("it held ghp", "_MADEUPMADEUPMADEUPMADEUPMADEUPMADEUP"),
            "password=hunter22-made-up",
        ] {
            assert_eq!(kept_reason(secret), Err(CODE_REASON_SECRET), "{secret}");
        }
    }

    #[test]
    fn a_call_that_stores_text_is_read_for_secrets_and_a_read_is_not() {
        let args = json!({ "scope": "garden", "text": "password=hunter22-made-up" });
        for (tool, asks) in ASKS {
            let stores = asks == Ask::Save || TYPED.contains(&tool);
            assert_eq!(clean(tool, &args).is_err(), stores, "{tool}");
        }
        let block = json!({ "text": concat!("-----BEGIN ", "PRIVATE KEY-----") });
        let found = clean("memory_remember", &block).expect_err("a key block");
        assert_eq!(found.name, "key_block");
        let told = clean("memory_remember", &args).expect_err("a password").told();
        assert!(!told.contains("hunter22"), "{told}");
        assert_eq!(clean("memory_remember", &json!({ "text": "a plain note" })), Ok(()));
    }

    #[test]
    fn every_refusal_says_why_and_that_nothing_was_done() {
        for act in ACTS {
            for code in [
                rights::CODE_BAD_PATH,
                rights::CODE_NO_ROW,
                rights::CODE_ROW_DENIES,
                rights::CODE_FIELDS,
                rights::CODE_REASON,
                CODE_REASON_SECRET,
                CODE_NO_TARGET,
                CODE_TOO_LATE,
                CODE_TOOL,
                sqlstore::HIDDEN_RECORD,
                sqlstore::KEY_TAKEN,
                purge::NOT_HIDDEN,
                purge::NO_ROOM,
            ] {
                let told = say(act, code);
                assert!(told.ends_with(nothing(act)), "{told}");
                assert!(!told.starts_with("the store refused"), "{act:?} {code}");
                assert!(!told.contains("  "), "{told}");
            }
        }
    }
}
