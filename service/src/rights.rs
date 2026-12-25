// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Rights as rows: the one check before any store call.
//!
//! A right is a row: `effect|who|where|what|only|reason`. In `where`, `*` is
//! exactly one segment, and `**` is one or more remaining segments and only
//! comes last. No row means no. A deny row beats every allow row.
//!
//! Three things keep the check small enough to trust:
//!
//! - **`who` is one caller's name.** There is no word for "every caller" and no
//!   word for "self": a right nobody wrote down for a caller does not exist.
//! - **The path is built here**, from values the service holds (the scope of
//!   the call, the caller whose token was shown or the stored author, the id
//!   the service made). A caller never supplies a path, and a part that is not
//!   one plain segment is refused, never repaired.
//! - **A different act is a different root.** Bringing a record back,
//!   purging one, and promoting, resolving or rolling back a candidate have
//!   their own roots, so a row for `memory` can never reach them, whatever
//!   verbs it lists.
//!
//! This module reads no store and no clock. It is pure, so every refusal has
//! a test that runs without the service.

use std::fmt;

/// A caller's name: `[a-z][a-z0-9-]{0,31}`.
pub fn valid_agent(s: &str) -> bool {
    s.len() <= 32
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The author segment of a record whose author nothing proved: every record
/// written before callers had tokens of their own, whatever name it carries. It starts
/// with `_`, so it is not a path segment and not an agent name: no row can
/// name it as `who` or spell it in `where`: only a `*` or `**` standing in
/// the author's place reaches it.
pub const UNPROVEN: &str = "_unproven";

/// The path, or one of its parts, is not in the one accepted spelling. 400.
pub const CODE_BAD_PATH: &str = "bad_path";
/// No row gives this agent this act on this path. 403.
pub const CODE_NO_ROW: &str = "no_row";
/// A deny row names this agent, act and path. 403.
pub const CODE_ROW_DENIES: &str = "row_denies";
/// The only row that reaches the record limits the fields, and the change
/// names a field outside them (or names none). 403.
pub const CODE_FIELDS: &str = "fields_not_allowed";
/// A row would allow the act, but it needs a reason and none was given. 400.
pub const CODE_REASON: &str = "reason_missing";

/// Why a call was refused: the HTTP status and a stable code. No text of the
/// caller's is ever part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
}

fn refuse(status: u16, code: &'static str) -> Refusal {
    Refusal { status, code }
}

/// What a call does to a path. GET is recall and every other read, POST adds,
/// PUT sets fields of an existing record, DELETE removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    Post,
    Put,
    Delete,
}

impl Verb {
    fn parse(s: &str) -> Option<Verb> {
        match s {
            "GET" => Some(Verb::Get),
            "POST" => Some(Verb::Post),
            "PUT" => Some(Verb::Put),
            "DELETE" => Some(Verb::Delete),
            _ => None,
        }
    }

    // No caller in the service yet.
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Verb::Get => "GET",
            Verb::Post => "POST",
            Verb::Put => "PUT",
            Verb::Delete => "DELETE",
        }
    }
}

/// The third segment of a path: which kind of thing the act is on. A row
/// names exactly one root, never a wildcard, so no row spans two of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    /// `/memory/<scope>/<author>/<id>`: a fact, a turn note, a candidate.
    Facts,
    /// `/memory-restore/<scope>/<author>/<id>`: POST brings a deleted
    /// record back.
    Restore,
    /// `/memory-purge/<scope>/<author>/<id>`: DELETE removes a record
    /// for good.
    Purge,
    /// `/memory-curate/<scope>`: POST promotes a candidate, resolves
    /// one, or rolls a promotion back.
    Curate,
}

impl Root {
    const ALL: [Root; 4] = [Root::Facts, Root::Restore, Root::Purge, Root::Curate];

    pub fn as_str(self) -> &'static str {
        match self {
            Root::Facts => "memory",
            Root::Restore => "memory-restore",
            Root::Purge => "memory-purge",
            Root::Curate => "memory-curate",
        }
    }

    fn parse(s: &str) -> Option<Root> {
        Root::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// One path segment, `[a-z0-9][a-z0-9_-]{0,31}`. So no `/`,
/// `*`, `.`, `%`, upper case, white space, control byte or non-ASCII byte.
fn is_segment(s: &str) -> bool {
    s.len() <= 32
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Whose record a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author<'a> {
    /// The caller whose token was shown, or the author such a call stored.
    Proven(&'a str),
    /// Nothing proved who wrote the record. Its stamp is shown and gives no
    /// right.
    Unproven,
}

/// A path the service built. There is no way to make one from a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    root: Root,
    rest: Vec<String>,
}

impl Path {
    /// A stored record, or the place a new one goes.
    pub fn fact(scope: &str, author: Author<'_>, id: &str) -> Result<Path, Refusal> {
        Path::record(Root::Facts, scope, author, id)
    }

    /// The act of bringing a deleted record back.
    pub fn restore(scope: &str, author: Author<'_>, id: &str) -> Result<Path, Refusal> {
        Path::record(Root::Restore, scope, author, id)
    }

    /// The act of removing a record for good.
    pub fn purge(scope: &str, author: Author<'_>, id: &str) -> Result<Path, Refusal> {
        Path::record(Root::Purge, scope, author, id)
    }

    /// The act of promoting a candidate of one scope, resolving one, or
    /// rolling a promotion back.
    pub fn curate(scope: &str) -> Result<Path, Refusal> {
        Path::plain(Root::Curate, &[scope])
    }

    /// The facts of one scope as a whole, as a read asks for them: one
    /// segment under the facts root. A row for one author's records
    /// (`/memory/*/<name>/**`) never reaches it.
    pub fn scope(scope: &str) -> Result<Path, Refusal> {
        Path::plain(Root::Facts, &[scope])
    }

    fn record(root: Root, scope: &str, author: Author<'_>, id: &str) -> Result<Path, Refusal> {
        let author = match author {
            Author::Proven(name) if valid_agent(name) => name,
            Author::Proven(_) => return Err(refuse(400, CODE_BAD_PATH)),
            Author::Unproven => UNPROVEN,
        };
        let mut path = Path::plain(root, &[scope, id])?;
        path.rest.insert(1, author.to_string());
        Ok(path)
    }

    fn plain(root: Root, parts: &[&str]) -> Result<Path, Refusal> {
        if parts.iter().all(|p| is_segment(p)) {
            Ok(Path {
                root,
                rest: parts.iter().map(|p| p.to_string()).collect(),
            })
        } else {
            Err(refuse(400, CODE_BAD_PATH))
        }
    }
}

/// The path as the audit line carries it.
impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.root.as_str())?;
        self.rest.iter().try_for_each(|s| write!(f, "/{s}"))
    }
}

/// One segment of a row's `where`, after the root.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Lit(String),
    /// `*`: exactly one segment.
    One,
    /// `**`: one or more remaining segments. Only last.
    Rest,
}

fn parse_pattern(place: &str) -> Result<(Root, Vec<Seg>), String> {
    let rest = place.strip_prefix("/").ok_or("where must start with /")?;
    let mut parts = rest.split('/');
    let root = parts
        .next()
        .and_then(Root::parse)
        .ok_or("where must name one of the memory roots, spelled out")?;
    let mut segs = Vec::new();
    for part in parts {
        if segs.last() == Some(&Seg::Rest) {
            return Err("** is allowed only as the last segment".into());
        }
        segs.push(match part {
            "*" => Seg::One,
            "**" => Seg::Rest,
            lit if is_segment(lit) => Seg::Lit(lit.to_string()),
            _ => return Err("where holds a part that is not a segment, * or **".into()),
        });
    }
    match segs.len() {
        0 => Err("where must go below its root".into()),
        1..=3 => Ok((root, segs)),
        _ => Err("where is deeper than any memory path".into()),
    }
}

fn matches(pattern: &[Seg], segs: &[String]) -> bool {
    match (pattern.split_first(), segs.split_first()) {
        (None, None) => true,
        (Some((Seg::Rest, _)), Some(_)) => true,
        (Some((Seg::One, tail)), Some((_, more))) => matches(tail, more),
        (Some((Seg::Lit(lit), tail)), Some((seg, more))) => lit == seg && matches(tail, more),
        _ => false,
    }
}

/// A list field of a row: values separated by commas, none empty, none twice.
fn list(field: &str) -> Result<Vec<&str>, String> {
    let items: Vec<&str> = field.split(',').collect();
    for (i, item) in items.iter().enumerate() {
        if item.is_empty() || items[..i].contains(item) {
            return Err("a list has an empty or repeated value".into());
        }
    }
    Ok(items)
}

/// A field name in `only`: `[a-z][a-z0-9_]{0,31}`.
fn is_field(s: &str) -> bool {
    s.len() <= 32
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    deny: bool,
    who: String,
    root: Root,
    pattern: Vec<Seg>,
    verbs: Vec<Verb>,
    /// Not empty: the row allows a PUT that changes these fields and no other.
    only: Vec<String>,
    /// The act needs a reason, which the audit line keeps.
    reason: bool,
}

fn parse_row(line: &str) -> Result<Row, String> {
    let fields: Vec<&str> = line.split('|').collect();
    let [effect, who, place, what, only, reason] = fields.as_slice() else {
        return Err("a row is effect|who|where|what|only|reason".into());
    };
    let deny = match *effect {
        "allow" => false,
        "deny" => true,
        _ => return Err("effect must be allow or deny".into()),
    };
    if !valid_agent(who) {
        return Err("who must be one agent name: there is no word for every agent".into());
    }
    let (root, pattern) = parse_pattern(place)?;
    let verbs = list(what)?
        .into_iter()
        .map(|v| Verb::parse(v).ok_or("what must be GET, POST, PUT or DELETE"))
        .collect::<Result<Vec<Verb>, _>>()?;
    let only: Vec<String> = match *only {
        "" => Vec::new(),
        names => list(names)?.into_iter().map(str::to_string).collect(),
    };
    if !only.iter().all(|f| is_field(f)) {
        return Err("only must be field names".into());
    }
    if !only.is_empty() && (deny || verbs != [Verb::Put]) {
        return Err("only belongs on an allow row for PUT alone".into());
    }
    let reason = match *reason {
        "yes" if !deny => true,
        "no" => false,
        _ => return Err("reason must be yes or no, and no on a deny row".into()),
    };
    Ok(Row {
        deny,
        who: who.to_string(),
        root,
        pattern,
        verbs,
        only,
        reason,
    })
}

/// The rights table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rows(Vec<Row>);

impl Rows {
    /// Read a rows file: one row a line, `#` starts a comment line. One bad
    /// line refuses the whole file, so a typo never leaves half a table in
    /// force, and the error names the line, never its text.
    pub fn parse(text: &str) -> Result<Rows, String> {
        let mut rows: Vec<Row> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let row = parse_row(line).map_err(|e| format!("rights row, line {}: {e}", n + 1))?;
            if rows.contains(&row) {
                return Err(format!("rights row, line {}: written twice", n + 1));
            }
            rows.push(row);
        }
        if rows.is_empty() {
            return Err("the rights file holds no row".into());
        }
        Ok(Rows(rows))
    }

    /// Whether `who` may do `verb` on `path`.
    ///
    /// - `who` is the caller whose token was shown, never a name from the call.
    /// - `changes` names the fields a PUT sets. It is read only by a row that
    ///   carries `only`.
    /// - `reason` is the caller's reason, empty when none was given.
    ///
    /// A deny row that matches refuses, whatever else matches. Otherwise the
    /// first allow row whose conditions hold allows. With none, the refusal
    /// says what was missing: a reason if a reason would have been enough,
    /// else the fields, else that no row exists.
    pub fn check(&self, who: &str, verb: Verb, path: &Path, changes: &[&str], reason: &str) -> Result<(), Refusal> {
        let hits: Vec<&Row> = self
            .0
            .iter()
            .filter(|r| r.who == who && r.root == path.root && r.verbs.contains(&verb))
            .filter(|r| matches(&r.pattern, &path.rest))
            .collect();
        if hits.iter().any(|r| r.deny) {
            return Err(refuse(403, CODE_ROW_DENIES));
        }
        let mut refusal = refuse(403, CODE_NO_ROW);
        for row in hits {
            let fields_ok =
                row.only.is_empty() || (!changes.is_empty() && changes.iter().all(|c| row.only.iter().any(|o| o == c)));
            if !fields_ok {
                if refusal.code == CODE_NO_ROW {
                    refusal = refuse(403, CODE_FIELDS);
                }
            } else if row.reason && reason.trim().is_empty() {
                refusal = refuse(400, CODE_REASON);
            } else {
                return Ok(());
            }
        }
        Err(refusal)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const WHY: &str = "holds a leaked key";
    const AGENTS: [&str; 3] = ["ada", "ben", "librarian"];

    /// Everyone reads all, writes and deletes its own and brings that back; one
    /// caller looks after the whole.
    pub(crate) fn table() -> String {
        let mut t = String::new();
        for who in AGENTS {
            t += &format!(
                "allow|{who}|/memory/**|GET||no
"
            );
            t += &format!(
                "allow|{who}|/memory/*/{who}/**|POST,PUT,DELETE||no
"
            );
            t += &format!(
                "allow|{who}|/memory-restore/*/{who}/**|POST||no
"
            );
        }
        t + "allow|librarian|/memory/**|PUT|retired|yes
allow|librarian|/memory/**|DELETE||yes
allow|librarian|/memory-restore/**|POST||yes
allow|librarian|/memory-purge/**|DELETE||yes
allow|librarian|/memory-curate/**|POST||no
"
    }

    fn rows() -> Rows {
        Rows::parse(&table()).expect("the table parses")
    }

    fn fact(author: &str) -> Path {
        Path::fact("garden", Author::Proven(author), "00ab12cd34ef5678").expect("a fact path")
    }

    fn old_fact() -> Path {
        Path::fact("garden", Author::Unproven, "00ab12cd34ef5678").expect("an old fact's path")
    }

    fn code(r: Result<(), Refusal>) -> &'static str {
        r.expect_err("refused").code
    }

    fn row_error(line: &str) -> String {
        Rows::parse(line).expect_err("a bad row refuses the file")
    }

    #[test]
    fn every_listed_agent_reads_and_writes_only_its_own() {
        let rows = rows();
        for agent in AGENTS {
            assert_eq!(rows.check(agent, Verb::Get, &fact("ada"), &[], ""), Ok(()));
            for verb in [Verb::Post, Verb::Put, Verb::Delete] {
                assert_eq!(rows.check(agent, verb, &fact(agent), &["replaces"], ""), Ok(()));
            }
            let restore = Path::restore("garden", Author::Proven(agent), "00ab").unwrap();
            assert_eq!(rows.check(agent, Verb::Post, &restore, &[], ""), Ok(()));
        }
    }

    // ── who is one name ──

    #[test]
    fn an_agent_no_row_names_gets_nothing() {
        let rows = rows();
        for who in ["mallory", "mac", "", "*", "unverified", "unattributed", "shared"] {
            for verb in [Verb::Get, Verb::Post, Verb::Put, Verb::Delete] {
                assert_eq!(code(rows.check(who, verb, &fact("ada"), &[], WHY)), CODE_NO_ROW);
            }
        }
    }

    #[test]
    fn a_row_cannot_name_every_agent() {
        for who in ["*", "**", "any", "", "Librarian", "_unproven", "a.b", "a b"] {
            let line = format!("allow|{who}|/memory/**|GET||no");
            let named_any = who == "any";
            match Rows::parse(&line) {
                // `any` is a legal name, so it is one agent called "any" and nobody else.
                Ok(rows) if named_any => {
                    assert_eq!(code(rows.check("ada", Verb::Get, &fact("ada"), &[], "")), CODE_NO_ROW)
                }
                Ok(_) => panic!("who={who:?} was accepted"),
                Err(e) => assert!(e.contains("line 1"), "{e}"),
            }
        }
    }

    // ── another caller's record ──

    #[test]
    fn another_agents_record_is_not_changed_or_deleted() {
        let rows = rows();
        for verb in [Verb::Post, Verb::Put, Verb::Delete] {
            assert_eq!(code(rows.check("ada", verb, &fact("ben"), &["text"], WHY)), CODE_NO_ROW);
        }
    }

    // ── a record nobody proved gives no right ──

    #[test]
    fn an_old_record_belongs_to_no_agent() {
        let rows = rows();
        assert_eq!(old_fact().to_string(), "/memory/garden/_unproven/00ab12cd34ef5678");
        for agent in AGENTS {
            assert_eq!(rows.check(agent, Verb::Get, &old_fact(), &[], ""), Ok(()));
            if agent == "librarian" {
                continue;
            }
            for verb in [Verb::Post, Verb::Put, Verb::Delete] {
                assert_eq!(
                    code(rows.check(agent, verb, &old_fact(), &["retired"], WHY)),
                    CODE_NO_ROW
                );
            }
        }
        assert_eq!(
            rows.check("librarian", Verb::Put, &old_fact(), &["retired"], WHY),
            Ok(())
        );
        assert_eq!(rows.check("librarian", Verb::Delete, &old_fact(), &[], WHY), Ok(()));
        assert_eq!(
            code(rows.check("librarian", Verb::Post, &old_fact(), &[], WHY)),
            CODE_NO_ROW
        );
    }

    #[test]
    fn the_reserved_segment_is_no_name_and_no_row() {
        assert!(!valid_agent(UNPROVEN));
        assert!(!is_segment(UNPROVEN));
        assert_eq!(
            Path::fact("garden", Author::Proven(UNPROVEN), "00ab"),
            Err(refuse(400, CODE_BAD_PATH))
        );
        row_error("allow|ada|/memory/*/_unproven/**|DELETE||no");
    }

    // ── the librarian's rows ──

    #[test]
    fn the_librarian_retires_but_cannot_rewrite_another_author() {
        let rows = rows();
        let theirs = fact("ada");
        assert_eq!(rows.check("librarian", Verb::Put, &theirs, &["retired"], WHY), Ok(()));
        let cases: [&[&str]; 5] = [&["text"], &["replaces"], &["retired", "text"], &["written_by"], &[]];
        for changes in cases {
            assert_eq!(
                code(rows.check("librarian", Verb::Put, &theirs, changes, WHY)),
                CODE_FIELDS,
                "{changes:?}"
            );
        }
        assert_eq!(
            code(rows.check("librarian", Verb::Post, &theirs, &[], WHY)),
            CODE_NO_ROW
        );
    }

    #[test]
    fn the_librarian_needs_a_reason_on_another_authors_record() {
        let rows = rows();
        let theirs = fact("ada");
        for reason in ["", " ", "\t\n"] {
            assert_eq!(
                code(rows.check("librarian", Verb::Put, &theirs, &["retired"], reason)),
                CODE_REASON
            );
            assert_eq!(
                code(rows.check("librarian", Verb::Delete, &theirs, &[], reason)),
                CODE_REASON
            );
        }
        assert_eq!(rows.check("librarian", Verb::Delete, &theirs, &[], WHY), Ok(()));
        // Its own record is its own row: any field, no reason.
        assert_eq!(
            rows.check("librarian", Verb::Put, &fact("librarian"), &["replaces"], ""),
            Ok(())
        );
        assert_eq!(
            rows.check("librarian", Verb::Delete, &fact("librarian"), &[], ""),
            Ok(())
        );
    }

    // ── purge and bring-back are their own acts ──

    #[test]
    fn a_delete_right_does_not_reach_purge() {
        let rows = rows();
        let own = Path::purge("garden", Author::Proven("ada"), "00ab").unwrap();
        for verb in [Verb::Get, Verb::Post, Verb::Put, Verb::Delete] {
            assert_eq!(code(rows.check("ada", verb, &own, &[], WHY)), CODE_NO_ROW);
        }
        assert_eq!(code(rows.check("librarian", Verb::Delete, &own, &[], "")), CODE_REASON);
        assert_eq!(rows.check("librarian", Verb::Delete, &own, &[], WHY), Ok(()));
        assert_eq!(own.to_string(), "/memory-purge/garden/ada/00ab");
    }

    #[test]
    fn a_retire_right_does_not_bring_back() {
        let rows = rows();
        let theirs = Path::restore("garden", Author::Proven("ada"), "00ab").unwrap();
        assert_eq!(
            code(rows.check("librarian", Verb::Put, &theirs, &["retired"], WHY)),
            CODE_NO_ROW
        );
        assert_eq!(
            code(rows.check("librarian", Verb::Delete, &theirs, &[], WHY)),
            CODE_NO_ROW
        );
        assert_eq!(code(rows.check("librarian", Verb::Post, &theirs, &[], "")), CODE_REASON);
        assert_eq!(rows.check("librarian", Verb::Post, &theirs, &[], WHY), Ok(()));
        assert_eq!(rows.check("ada", Verb::Post, &theirs, &[], ""), Ok(()));
        assert_eq!(code(rows.check("ben", Verb::Post, &theirs, &[], WHY)), CODE_NO_ROW);
        let old = Path::restore("garden", Author::Unproven, "00ab").unwrap();
        assert_eq!(code(rows.check("ada", Verb::Post, &old, &[], WHY)), CODE_NO_ROW);
    }

    #[test]
    fn only_the_librarian_curates() {
        let rows = rows();
        let curate = Path::curate("garden").unwrap();
        assert_eq!(rows.check("librarian", Verb::Post, &curate, &[], ""), Ok(()));
        for agent in AGENTS {
            for verb in [Verb::Get, Verb::Post, Verb::Put, Verb::Delete] {
                if agent == "librarian" && verb == Verb::Post {
                    continue;
                }
                assert_eq!(code(rows.check(agent, verb, &curate, &[], WHY)), CODE_NO_ROW, "{agent}");
            }
        }
        assert_eq!(code(rows.check("mallory", Verb::Post, &curate, &[], WHY)), CODE_NO_ROW);
    }

    // ── the grammar ──

    #[test]
    fn a_deny_row_beats_every_allow_row() {
        let table = "allow|ada|/memory/**|GET,DELETE||no\ndeny|ada|/memory/kitchen/**|DELETE||no";
        let rows = Rows::parse(table).unwrap();
        let kitchen = Path::fact("kitchen", Author::Proven("ada"), "00ab").unwrap();
        assert_eq!(
            code(rows.check("ada", Verb::Delete, &kitchen, &[], WHY)),
            CODE_ROW_DENIES
        );
        assert_eq!(rows.check("ada", Verb::Get, &kitchen, &[], ""), Ok(()));
        assert_eq!(rows.check("ada", Verb::Delete, &fact("ada"), &[], ""), Ok(()));
        // The order of the rows changes nothing.
        let turned: Vec<&str> = table.lines().rev().collect();
        let rows = Rows::parse(&turned.join("\n")).unwrap();
        assert_eq!(
            code(rows.check("ada", Verb::Delete, &kitchen, &[], WHY)),
            CODE_ROW_DENIES
        );
    }

    #[test]
    fn a_star_is_exactly_one_segment_and_two_stars_at_least_one() {
        let segs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let (_, one) = parse_pattern("/memory/*/ada/**").unwrap();
        assert!(matches(&one, &segs(&["garden", "ada", "00ab"])));
        assert!(!matches(&one, &segs(&["garden", "ada"])), "** needs a segment");
        assert!(!matches(&one, &segs(&["ada", "00ab"])), "* is not zero segments");
        assert!(
            !matches(&one, &segs(&["garden", "x", "ada", "00ab"])),
            "* is not two segments"
        );
        assert!(
            !matches(&one, &segs(&["garden", "ada-2", "00ab"])),
            "a segment is matched whole"
        );
        let (_, exact) = parse_pattern("/memory-curate/garden").unwrap();
        assert!(matches(&exact, &segs(&["garden"])));
        assert!(!matches(&exact, &segs(&["garden", "x"])));
        assert!(!matches(&exact, &segs(&[])));
    }

    #[test]
    fn a_row_never_spans_two_roots() {
        let rows = Rows::parse("allow|ada|/memory/**|GET,POST,PUT,DELETE||no").unwrap();
        for path in [
            Path::purge("garden", Author::Proven("ada"), "00ab").unwrap(),
            Path::restore("garden", Author::Proven("ada"), "00ab").unwrap(),
            Path::curate("garden").unwrap(),
        ] {
            assert_eq!(
                code(rows.check("ada", Verb::Post, &path, &[], WHY)),
                CODE_NO_ROW,
                "{path}"
            );
            assert_eq!(
                code(rows.check("ada", Verb::Delete, &path, &[], WHY)),
                CODE_NO_ROW,
                "{path}"
            );
        }
        for place in ["/*/**", "/**", "/x/**", "/**", "/mem*/**", "/bus/**"] {
            row_error(&format!("allow|ada|{place}|GET||no"));
        }
    }

    #[test]
    fn a_bad_row_refuses_the_whole_file() {
        let good = "allow|ada|/memory/**|GET||no";
        for bad in [
            "allow|ada|/memory/**|GET||",
            "allow|ada|/memory/**|GET|no",
            "allow|ada|/memory/**|GET||no|x",
            "permit|ada|/memory/**|GET||no",
            " allow|ada|/memory/**|GET||no",
            "allow|ada|memory/**|GET||no",
            "allow|ada|/memory|GET||no",
            "allow|ada|/memory/|GET||no",
            "allow|ada|/memory/**/x|GET||no",
            "allow|ada|/memory//x|GET||no",
            "allow|ada|/memory/../x|GET||no",
            "allow|ada|/memory/a*/**|GET||no",
            "allow|ada|/memory/Garden/**|GET||no",
            "allow|ada|/memory/a/b/c/d/**|GET||no",
            "allow|ada|/memory/**|READ||no",
            "allow|ada|/memory/**|get||no",
            "allow|ada|/memory/**|||no",
            "allow|ada|/memory/**|GET,GET||no",
            "allow|ada|/memory/**|GET,||no",
            "allow|ada|/memory/**|GET|retired|no",
            "allow|ada|/memory/**|PUT,DELETE|retired|no",
            "allow|ada|/memory/**|PUT|Retired|no",
            "allow|ada|/memory/**|PUT|retired,retired|no",
            "allow|ada|/memory/**|GET||maybe",
            "deny|ada|/memory/**|PUT|retired|no",
            "deny|ada|/memory/**|DELETE||yes",
        ] {
            let e = row_error(&format!("{good}\n{bad}"));
            assert!(e.contains("line 2"), "{bad}: {e}");
            assert!(!e.contains("ada"), "the error repeats the row: {e}");
        }
        assert!(row_error(&format!("{good}\n{good}")).contains("written twice"));
        assert!(row_error("").contains("no row"));
        assert!(row_error("# only a comment\n").contains("no row"));
    }

    // ── paths are built, never taken ──

    #[test]
    fn a_part_that_is_not_one_plain_segment_is_refused() {
        let bad = refuse(400, CODE_BAD_PATH);
        let long = "a".repeat(33);
        for part in [
            "",
            "a/b",
            "/",
            "*",
            "**",
            "..",
            "a..b",
            ".",
            "a.b",
            "a%2fb",
            "%",
            "a b",
            " a",
            "a\n",
            "a\0",
            "\u{7f}",
            "Garden",
            "garden\u{e9}",
            "-a",
            "_a",
            "a:b",
            "a;b",
            "a\\b",
            "a?b",
            "a#b",
            long.as_str(),
        ] {
            assert_eq!(
                Path::fact(part, Author::Proven("ada"), "00ab"),
                Err(bad.clone()),
                "scope {part:?}"
            );
            assert_eq!(
                Path::fact("garden", Author::Proven("ada"), part),
                Err(bad.clone()),
                "id {part:?}"
            );
            assert_eq!(
                Path::fact("garden", Author::Proven(part), "00ab"),
                Err(bad.clone()),
                "author {part:?}"
            );
            assert_eq!(
                Path::restore(part, Author::Unproven, "00ab"),
                Err(bad.clone()),
                "restore {part:?}"
            );
            assert_eq!(
                Path::purge("garden", Author::Unproven, part),
                Err(bad.clone()),
                "purge {part:?}"
            );
        }
    }

    #[test]
    fn a_path_is_written_one_way() {
        assert_eq!(fact("ada").to_string(), "/memory/garden/ada/00ab12cd34ef5678");
        assert_eq!(Path::curate("kitchen").unwrap().to_string(), "/memory-curate/kitchen");
        let episode = Path::fact("garden", Author::Proven("ada"), "ep-00ab12cd34ef5678").unwrap();
        assert_eq!(episode.to_string(), "/memory/garden/ada/ep-00ab12cd34ef5678");
        for verb in [Verb::Get, Verb::Post, Verb::Put, Verb::Delete] {
            assert_eq!(Verb::parse(verb.as_str()), Some(verb));
        }
    }

    #[test]
    fn the_example_file_gives_one_caller_what_the_readme_says() {
        let rows = Rows::parse(include_str!("../../config/rights.rows.example")).unwrap();
        for verb in [Verb::Get, Verb::Post, Verb::Put, Verb::Delete] {
            assert_eq!(rows.check("me", verb, &fact("me"), &["text"], ""), Ok(()));
            assert_eq!(code(rows.check("ada", verb, &fact("me"), &[], WHY)), CODE_NO_ROW);
        }
        let purge = Path::purge("garden", Author::Proven("me"), "00ab").unwrap();
        assert_eq!(code(rows.check("me", Verb::Delete, &purge, &[], "")), CODE_REASON);
        assert_eq!(rows.check("me", Verb::Delete, &purge, &[], WHY), Ok(()));
    }
}
