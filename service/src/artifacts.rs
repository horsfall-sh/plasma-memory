// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The artifact index: for each note or page a caller keeps in its own files,
//! where it is, what it is about and which version was indexed. Never the text:
//! the file is the source, and the index only points at it.
//!
//! The owner of a row is the caller who sent it. No argument names another one,
//! so nobody can index a page as someone else's. Whether a text looks like a
//! secret is asked at the door, for every tool alike ([`crate::secretscan`]).

use crate::ontology::Scope;
use crate::rights::valid_agent;
use crate::sqlstore::{Db, Fault, Val, finish, int, match_expr, t, text};
use crate::statements::{ART_FIND, ART_FTS_ADD, ART_FTS_DROP, ART_GET, ART_NEWEST, ART_PUT, BEGIN};
use serde::Deserialize;

pub const SUMMARY_MAX: usize = 300;
pub const TITLE_MAX: usize = 120;
pub const PATH_MAX: usize = 200;
pub const TAGS_MAX: usize = 8;
pub const QUERY_MAX: usize = 500;
pub const KINDS: [&str; 10] = [
    "note",
    "gotcha",
    "runbook",
    "decision",
    "journal",
    "ledger",
    "spec",
    "adr",
    "finding",
    "skill-signal",
];
pub const STATUSES: [&str; 2] = ["current", "superseded"];

/// A tag: `[a-z0-9][a-z0-9._:-]{0,39}`.
pub fn valid_tag(tag: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    tag.len() <= 40 && tag.bytes().next().is_some_and(plain) && tag.bytes().all(|b| plain(b) || b"._:-".contains(&b))
}

fn tags_ok(tags: &[String]) -> Result<(), String> {
    if tags.len() > TAGS_MAX || !tags.iter().all(|tag| valid_tag(tag)) {
        return Err(format!("tags: at most {TAGS_MAX}, each [a-z0-9][a-z0-9._:-]{{0,39}}"));
    }
    Ok(())
}

fn kind_ok(kind: &str) -> Result<(), String> {
    if KINDS.contains(&kind) {
        return Ok(());
    }
    Err(format!("kind must be one of {}", KINDS.join(", ")))
}

fn is_hex(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A path as it stands in a repository: `[A-Za-z0-9._/-]`, with no `/` in
/// front, no empty part and no part `.` or `..`.
pub fn valid_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > PATH_MAX {
        return Err(format!("path must have 1 to {PATH_MAX} characters"));
    }
    if path.split('/').any(|part| ["", ".", ".."].contains(&part)) {
        return Err("path must be relative, with no empty part and no '.' or '..'".into());
    }
    if !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b)) {
        return Err("path may hold only A-Z, a-z, 0-9, '.', '_', '/' and '-'".into());
    }
    Ok(())
}

/// A summary is one short paragraph and not a pasted page.
fn looks_like_body(summary: &str) -> bool {
    summary.contains("```") || summary.starts_with("---") || summary.matches('\n').count() > 2
}

/// `YYYY-MM-DD`, or that and `@` with the version it was checked against.
fn valid_verified(verified: &str) -> bool {
    let (date, version) = match verified.split_once('@') {
        Some((date, version)) => (date, Some(version)),
        None => (verified, None),
    };
    let dash = |i: usize| i == 4 || i == 7;
    let day = |(i, b): (usize, u8)| if dash(i) { b == b'-' } else { b.is_ascii_digit() };
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    date.len() == 10
        && date.bytes().enumerate().all(day)
        && version.is_none_or(|v| (1..=40).contains(&v.len()) && v.bytes().all(plain))
}

fn default_kind() -> String {
    "note".into()
}

fn default_status() -> String {
    "current".into()
}

fn default_limit() -> usize {
    10
}

/// Arguments for `artifact_index_put`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPutArgs {
    pub scope: Scope,
    pub path: String,
    pub title: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_status")]
    pub status: String,
    /// The path of the page this one replaces.
    #[serde(default)]
    pub supersedes: Option<String>,
    /// The hash of the file as it was indexed, in hex.
    pub hash: String,
    #[serde(default)]
    pub commit: Option<String>,
    /// When the page was last checked to be true.
    #[serde(default)]
    pub verified: Option<String>,
    pub summary: String,
}

impl ArtifactPutArgs {
    pub fn validate(&self) -> Result<(), String> {
        valid_path(&self.path)?;
        let title = self.title.chars().count();
        if title == 0 || title > TITLE_MAX || self.title.contains('\n') {
            return Err(format!("title must be one line of 1 to {TITLE_MAX} characters"));
        }
        kind_ok(&self.kind)?;
        if !STATUSES.contains(&self.status.as_str()) {
            return Err(format!("status must be one of {}", STATUSES.join(", ")));
        }
        tags_ok(&self.tags)?;
        if let Some(older) = &self.supersedes {
            valid_path(older).map_err(|e| format!("supersedes: {e}"))?;
        }
        if !is_hex(&self.hash, 7, 64) {
            return Err("hash must be 7 to 64 hex digits: the hash of the file, not its text".into());
        }
        if self.commit.as_deref().is_some_and(|c| !is_hex(c, 7, 40)) {
            return Err("commit must be 7 to 40 hex digits".into());
        }
        if self.verified.as_deref().is_some_and(|v| !valid_verified(v)) {
            return Err("verified must be YYYY-MM-DD or YYYY-MM-DD@<version>".into());
        }
        let summary = self.summary.chars().count();
        if summary == 0 || summary > SUMMARY_MAX {
            return Err(format!(
                "summary must have 1 to {SUMMARY_MAX} characters: what the page is about, never the page"
            ));
        }
        if looks_like_body(&self.summary) {
            return Err("summary looks like the page itself: say what it is about".into());
        }
        Ok(())
    }

    /// What makes a row another one, in the order of [`ART_GET`]. The commit
    /// alone does not: whoever indexes a folder sends a new one on each run.
    fn content(&self) -> [String; 8] {
        [
            self.hash.to_ascii_lowercase(),
            self.status.clone(),
            self.title.clone(),
            self.summary.clone(),
            packed(&self.tags),
            self.kind.clone(),
            self.supersedes.clone().unwrap_or_default(),
            self.verified.clone().unwrap_or_default(),
        ]
    }
}

/// The tags as one text, each with a bar on both sides, so that a search for
/// `|pump|` does not find `pumps`. No tag holds a bar.
fn packed(tags: &[String]) -> String {
    if tags.is_empty() {
        return String::new();
    }
    format!("|{}|", tags.join("|"))
}

/// Arguments for `artifact_search`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSearchArgs {
    pub scope: Scope,
    /// Empty: the newest rows.
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub exclude_agent: Option<String>,
    /// One of them is enough.
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub include_superseded: bool,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

impl ArtifactSearchArgs {
    pub fn validate(&self) -> Result<(), String> {
        let mut agents = self.agent.iter().chain(&self.exclude_agent);
        if !agents.all(|a| valid_agent(a)) {
            return Err("agent and exclude_agent must be [a-z][a-z0-9-]{0,31}".into());
        }
        tags_ok(&self.tags)?;
        if let Some(kind) = &self.kind {
            kind_ok(kind)?;
        }
        if self.query.chars().count() > QUERY_MAX {
            return Err(format!("query must have at most {QUERY_MAX} characters"));
        }
        if !(1..=50).contains(&self.limit) {
            return Err("limit must be 1 to 50".into());
        }
        Ok(())
    }
}

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    New,
    Updated,
    /// The row says the same already and keeps its time.
    Unchanged,
}

impl Put {
    pub fn as_str(self) -> &'static str {
        match self {
            Put::New => "new",
            Put::Updated => "updated",
            Put::Unchanged => "unchanged",
        }
    }
}

/// Write the row of `who` for this path. The tables are there
/// ([`crate::sqlstore::init`]).
pub async fn put<D: Db>(db: &D, who: &str, args: &ArtifactPutArgs, now: i64) -> Result<Put, Fault> {
    db.exec(BEGIN, vec![]).await?;
    let done = put_in(db, who, args, now).await;
    finish(db, done).await
}

async fn put_in<D: Db>(db: &D, who: &str, args: &ArtifactPutArgs, now: i64) -> Result<Put, Fault> {
    let key = || vec![t(args.scope.as_str()), t(who), t(&args.path)];
    let content = args.content();
    let before = db.rows(ART_GET, key()).await?;
    if let Some(row) = before.first() {
        let mut same = true;
        for (i, new) in content.iter().enumerate() {
            same &= text(row, i + 1)? == *new;
        }
        if same {
            return Ok(Put::Unchanged);
        }
        db.exec(ART_FTS_DROP, vec![Val::Int(int(row, 0)?)]).await?;
    }
    let [hash, status, title, summary, tags, kind, supersedes, verified] = &content;
    let mut row = key();
    row.extend([title, kind, tags, status, supersedes, hash].map(|s| t(s)));
    row.push(t(&args.commit.as_deref().unwrap_or("").to_ascii_lowercase()));
    row.extend([t(verified), t(summary), Val::Int(now)]);
    db.exec(ART_PUT, row).await?;
    let after = db.rows(ART_GET, key()).await?;
    let n = int(after.first().ok_or(Fault::Shape("artifact"))?, 0)?;
    db.exec(ART_FTS_ADD, vec![Val::Int(n), t(title), t(summary)]).await?;
    Ok(if before.is_empty() { Put::New } else { Put::Updated })
}

/// One row as a search gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub agent: String,
    pub path: String,
    pub title: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub status: String,
    pub verified: String,
    pub summary: String,
}

/// The rows that fit, best first; without a word to look for, newest first.
pub async fn search<D: Db>(db: &D, args: &ArtifactSearchArgs) -> Result<Vec<Artifact>, Fault> {
    let words = match_expr(&args.query);
    if words.is_empty() && !args.query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let tags = serde_json::json!(args.tags).to_string();
    let mut asked = vec![
        t(args.scope.as_str()),
        t(args.agent.as_deref().unwrap_or("")),
        t(args.exclude_agent.as_deref().unwrap_or("")),
        t(&tags),
        t(args.kind.as_deref().unwrap_or("")),
        Val::Int(i64::from(args.include_superseded)),
        Val::Int(args.limit as i64),
    ];
    let rows = if words.is_empty() {
        db.rows(ART_NEWEST, asked).await?
    } else {
        asked.push(t(&words));
        db.rows(ART_FIND, asked).await?
    };
    rows.iter().map(|row| from_row(row)).collect()
}

fn from_row(row: &[Val]) -> Result<Artifact, Fault> {
    let tags = text(row, 4)?;
    Ok(Artifact {
        agent: text(row, 0)?,
        path: text(row, 1)?,
        title: text(row, 2)?,
        kind: text(row, 3)?,
        tags: tags.split('|').filter(|s| !s.is_empty()).map(String::from).collect(),
        status: text(row, 5)?,
        verified: text(row, 6)?,
        summary: text(row, 7)?,
    })
}

/// One line for one row. Nothing stored can add a line or end a fence.
pub fn line(a: &Artifact) -> String {
    let tags = if a.tags.is_empty() {
        String::new()
    } else {
        format!(", tags {}", a.tags.join(","))
    };
    let verified = if a.verified.is_empty() {
        String::new()
    } else {
        format!(" verified {}", a.verified)
    };
    crate::pack::defang(&format!(
        "- {} · {} [{} {}{tags}]{verified} by {} :: {}",
        a.path, a.title, a.kind, a.status, a.agent, a.summary
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlstore::tests::{Lite, run, store};
    use serde_json::json;

    fn page(path: &str) -> ArtifactPutArgs {
        ArtifactPutArgs {
            scope: Scope::new("garden").expect("a scope"),
            path: path.into(),
            title: "The pump trips when the well is low".into(),
            kind: "gotcha".into(),
            tags: vec!["pump".into(), "well".into()],
            status: "current".into(),
            supersedes: None,
            hash: "A1B2C3D4E5F6".into(),
            commit: Some("2199890".into()),
            verified: Some("2026-11-07@2199890".into()),
            summary: "Read the float first, not the fuse.".into(),
        }
    }

    fn asked(query: &str) -> ArtifactSearchArgs {
        serde_json::from_value(json!({"scope": "garden", "query": query})).expect("a search")
    }

    fn put_as(lite: &Lite, who: &str, args: &ArtifactPutArgs, now: i64) -> Put {
        args.validate().expect("a page that is in order");
        run(put(lite, who, args, now)).expect("the store")
    }

    fn found(lite: &Lite, args: &ArtifactSearchArgs) -> Vec<String> {
        args.validate().expect("a search that is in order");
        let rows = run(search(lite, args)).expect("the store");
        rows.iter().map(|a| format!("{}:{}", a.agent, a.path)).collect()
    }

    fn why(edit: impl FnOnce(&mut ArtifactPutArgs)) -> String {
        let mut args = page("docs/a.md");
        edit(&mut args);
        args.validate().expect_err("must be refused")
    }

    #[test]
    fn a_page_in_order_is_taken() {
        assert_eq!(page("docs/pump.md").validate(), Ok(()));
        // A summary may name a commit, and a version need not be a hash.
        let mut args = page("docs/pump.md");
        args.summary = "mended in 2199890, see the spec".into();
        args.verified = Some("2026-11-07@r-b3d8.1".into());
        assert_eq!(args.validate(), Ok(()));
    }

    #[test]
    fn a_path_that_leaves_its_folder_is_refused() {
        for path in [
            "",
            "/etc/x.md",
            "docs/../x.md",
            "./x.md",
            "docs//x.md",
            "docs/",
            "docs/x y.md",
        ] {
            assert!(valid_path(path).is_err(), "{path:?}");
        }
        assert!(valid_path(&"x".repeat(PATH_MAX + 1)).is_err());
        assert!(why(|a| a.supersedes = Some("../x.md".into())).starts_with("supersedes: "));
    }

    #[test]
    fn a_pasted_page_is_no_summary() {
        for text in ["", "a\nb\nc\nd", "```sh\nls\n```", "---\ntitle: x"] {
            assert!(why(|a| a.summary = text.into()).starts_with("summary "), "{text:?}");
        }
        assert!(why(|a| a.summary = "x".repeat(SUMMARY_MAX + 1)).starts_with("summary "));
    }

    #[test]
    fn each_field_has_its_form() {
        assert!(why(|a| a.hash = "not-hex".into()).starts_with("hash "));
        assert!(why(|a| a.commit = Some("12".into())).starts_with("commit "));
        assert!(why(|a| a.kind = "essay".into()).starts_with("kind "));
        assert!(why(|a| a.status = "draft".into()).starts_with("status "));
        assert!(why(|a| a.title = "two\nlines".into()).starts_with("title "));
        assert!(why(|a| a.tags = vec!["UPPER".into()]).starts_with("tags"));
        assert!(why(|a| a.tags = vec!["a|b".into()]).starts_with("tags"));
        assert!(why(|a| a.tags = vec!["a".into(); TAGS_MAX + 1]).starts_with("tags"));
        for date in ["07/11/2026", "2026-11-7", "2026-11-07@", "2026-11-07@bad id"] {
            assert!(
                why(|a| a.verified = Some(date.into())).starts_with("verified "),
                "{date}"
            );
        }
    }

    #[test]
    fn a_short_call_gets_the_defaults_and_an_unknown_field_is_refused() {
        let call = json!({"scope": "garden", "path": "docs/a.md", "title": "t", "hash": "abcdef1", "summary": "s"});
        let args: ArtifactPutArgs = serde_json::from_value(call.clone()).expect("the defaults");
        assert_eq!((args.kind.as_str(), args.status.as_str()), ("note", "current"));
        assert_eq!(args.validate(), Ok(()));
        // The owner is the caller: a call cannot name one.
        for field in ["agent", "body"] {
            let mut more = call.clone();
            more[field] = json!("ada");
            assert!(serde_json::from_value::<ArtifactPutArgs>(more).is_err(), "{field}");
        }
    }

    #[test]
    fn a_row_is_new_then_unchanged_then_updated() {
        let lite = store();
        let first = page("docs/pump.md");
        assert_eq!(put_as(&lite, "ada", &first, 10), Put::New);
        let mut later = first.clone();
        later.commit = Some("7654321".into());
        assert_eq!(put_as(&lite, "ada", &later, 20), Put::Unchanged);
        assert_eq!(lite.count("SELECT updated FROM artifacts"), 10);
        later.summary = "Look at the valve.".into();
        assert_eq!(put_as(&lite, "ada", &later, 30), Put::Updated);
        assert_eq!(lite.count("SELECT updated FROM artifacts"), 30);
        assert_eq!(lite.count("SELECT count(*) FROM artifacts"), 1);
        // The words of before are gone from the search.
        assert_eq!(found(&lite, &asked("valve")), ["ada:docs/pump.md"]);
        assert!(found(&lite, &asked("fuse")).is_empty());
    }

    #[test]
    fn a_change_of_any_field_but_the_commit_is_written() {
        let edits: [fn(&mut ArtifactPutArgs); 8] = [
            |a| a.hash = "abcdef2".into(),
            |a| a.status = "superseded".into(),
            |a| a.title = "t2".into(),
            |a| a.summary = "s2".into(),
            |a| a.tags = vec!["pump".into()],
            |a| a.kind = "note".into(),
            |a| a.supersedes = Some("docs/old.md".into()),
            |a| a.verified = None,
        ];
        for (i, edit) in edits.iter().enumerate() {
            let lite = store();
            put_as(&lite, "ada", &page("docs/pump.md"), 10);
            let mut args = page("docs/pump.md");
            edit(&mut args);
            assert_eq!(put_as(&lite, "ada", &args, 20), Put::Updated, "edit {i}");
        }
    }

    #[test]
    fn two_callers_with_one_path_have_a_row_each() {
        let lite = store();
        assert_eq!(put_as(&lite, "ada", &page("docs/pump.md"), 10), Put::New);
        assert_eq!(put_as(&lite, "ben", &page("docs/pump.md"), 20), Put::New);
        assert_eq!(found(&lite, &asked("")), ["ben:docs/pump.md", "ada:docs/pump.md"]);
    }

    #[test]
    fn a_put_that_fails_half_way_leaves_nothing() {
        let lite = store();
        lite.fail_on.set(Some(ART_FTS_ADD));
        assert!(run(put(&lite, "ada", &page("docs/pump.md"), 10)).is_err());
        lite.fail_on.set(None);
        assert_eq!(lite.count("SELECT count(*) FROM artifacts"), 0);
        assert_eq!(put_as(&lite, "ada", &page("docs/pump.md"), 20), Put::New);
    }

    #[test]
    fn a_search_keeps_to_what_was_asked() {
        let lite = store();
        put_as(&lite, "ada", &page("docs/pump.md"), 10);
        let mut hose = page("docs/hose.md");
        hose.title = "Hoses".into();
        hose.summary = "Which hose fits which tap.".into();
        hose.kind = "note".into();
        hose.tags = vec!["pumps".into()];
        put_as(&lite, "ben", &hose, 20);
        let mut old = page("docs/old.md");
        old.status = "superseded".into();
        old.tags = vec![];
        put_as(&lite, "ben", &old, 30);
        let mut shed = page("docs/shed.md");
        shed.scope = Scope::new("kitchen").expect("a scope");
        put_as(&lite, "ada", &shed, 40);

        let with = |edit: fn(&mut ArtifactSearchArgs)| {
            let mut args = asked("");
            edit(&mut args);
            found(&lite, &args)
        };
        let (pump, hose, old) = ("ada:docs/pump.md", "ben:docs/hose.md", "ben:docs/old.md");
        assert_eq!(with(|_| {}), [hose, pump]);
        assert_eq!(with(|a| a.include_superseded = true), [old, hose, pump]);
        assert_eq!(with(|a| a.agent = Some("ada".into())), [pump]);
        assert_eq!(with(|a| a.exclude_agent = Some("ada".into())), [hose]);
        assert_eq!(with(|a| a.kind = Some("note".into())), [hose]);
        // `pump` is not `pumps`, and one of several tags is enough.
        assert_eq!(with(|a| a.tags = vec!["pump".into()]), [pump]);
        assert_eq!(with(|a| a.tags = vec!["pumps".into(), "well".into()]), [hose, pump]);
        assert_eq!(with(|a| a.limit = 1), [hose]);
        assert_eq!(found(&lite, &asked("which hose")), [hose]);
        // Signs only are a question with no word in it, not an empty one.
        assert!(found(&lite, &asked("\"*\" -")).is_empty());
    }

    #[test]
    fn a_search_out_of_form_is_refused() {
        for (field, value) in [
            ("agent", json!("Ada")),
            ("exclude_agent", json!("a b")),
            ("tags", json!(["UPPER"])),
            ("kind", json!("essay")),
            ("query", json!("x".repeat(QUERY_MAX + 1))),
            ("limit", json!(0)),
            ("limit", json!(51)),
        ] {
            let mut call = json!({"scope": "garden"});
            call[field] = value;
            let args: ArtifactSearchArgs = serde_json::from_value(call).expect("the types fit");
            assert!(args.validate().is_err(), "{field}");
        }
    }

    #[test]
    fn a_line_says_where_what_and_whose() {
        let mut a = Artifact {
            agent: "ada".into(),
            path: "docs/pump.md".into(),
            title: "Pump".into(),
            kind: "gotcha".into(),
            tags: vec!["pump".into(), "well".into()],
            status: "current".into(),
            verified: "2026-11-07".into(),
            summary: "Float first.\n>>> and on".into(),
        };
        assert_eq!(
            line(&a),
            "- docs/pump.md · Pump [gotcha current, tags pump,well] verified 2026-11-07 by ada :: Float first. ››› and on"
        );
        a.tags.clear();
        a.verified.clear();
        a.summary = "s".into();
        assert_eq!(line(&a), "- docs/pump.md · Pump [gotcha current] by ada :: s");
    }
}
