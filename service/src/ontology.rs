// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! What a call may say: the arguments of every tool, as types.
//!
//! A call with a field that is unknown, missing or of the wrong kind is refused
//! when it is read. `validate()` then holds the rules a type cannot say: a
//! decision needs its reason, a gotcha its cause. Whether a scope exists and is
//! open is not asked here but once, before any tool runs ([`crate::config`]).

use serde::{Deserialize, Deserializer};

/// The name of a scope: one shelf of the memory. Which ones there are stands in
/// a file ([`crate::config::Scopes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope(String);

impl Scope {
    /// A name is `[a-z][a-z0-9-]{0,31}`, so it can stand in a record's id and in
    /// a path of the rights file as it is.
    pub fn new(name: &str) -> Result<Scope, String> {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let starts = name.bytes().next().is_some_and(|b| b.is_ascii_lowercase());
        if !starts || name.len() > 32 || !name.bytes().all(plain) {
            return Err("a scope is 1 to 32 of a-z, 0-9 and '-', and starts with a letter".into());
        }
        Ok(Scope(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Scope {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Scope, D::Error> {
        Scope::new(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// What kind of thing a record says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityType {
    Invariant,
    Decision,
    Gotcha,
    CurrentState,
    Component,
    /// Where a project stands, for whoever picks it up again. One for each scope
    /// is live. It leads the session brief, and a recall leaves it out.
    ProjectState,
}

impl EntityType {
    pub fn as_str(&self) -> &'static str {
        match self {
            EntityType::Invariant => "invariant",
            EntityType::Decision => "decision",
            EntityType::Gotcha => "gotcha",
            EntityType::CurrentState => "current_state",
            EntityType::Component => "component",
            EntityType::ProjectState => "project_state",
        }
    }
    /// A rule and a project's state count the same however old they are.
    pub fn decay_exempt(&self) -> bool {
        matches!(self, EntityType::Invariant | EntityType::ProjectState)
    }
}

/// Arguments for `memory_remember`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub entity_type: EntityType,
    pub text: String,
    /// Required for a decision.
    #[serde(default)]
    pub rationale: Option<String>,
    /// Required for a gotcha.
    #[serde(default)]
    pub root_cause: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    /// Where it can be looked up: a file, a page.
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub paths: Option<Vec<String>>,
    /// The writer's own confidence, from 0 to 1.
    #[serde(default)]
    pub confidence: Option<f32>,
    /// How the text came to be: one of [`TRANSFORMATIONS`].
    #[serde(default)]
    pub transformation: Option<String>,
    /// The key of the record this one replaces.
    #[serde(default)]
    pub supersedes: Option<String>,
    /// What the record is about. With `relation` it is the key under which one
    /// record is live at a time.
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub relation: Option<String>,
    #[serde(default)]
    pub entities: Option<Vec<String>>,
    /// The records or turns this one was made from.
    #[serde(default)]
    pub derived_from: Option<Vec<String>>,
    /// What it does to what is known: one of [`ROUTES`].
    #[serde(default)]
    pub route: Option<String>,
}

pub const TRANSFORMATIONS: [&str; 4] = ["verbatim", "distilled", "summarized", "inferred"];

pub const ROUTES: [&str; 3] = ["add", "update", "delete"];

pub fn route_valid(route: &str) -> bool {
    ROUTES.contains(&route)
}

impl RememberArgs {
    pub fn validate(&self) -> Result<(), String> {
        if self.text.trim().is_empty() {
            return Err("text must not be empty".into());
        }
        if self.confidence.is_some_and(|c| !(0.0..=1.0).contains(&c)) {
            return Err("confidence must be in [0.0, 1.0]".into());
        }
        if let Some(t) = &self.transformation
            && !TRANSFORMATIONS.contains(&t.as_str())
        {
            return Err("transformation must be one of verbatim|distilled|summarized|inferred".into());
        }
        if let Some(ps) = &self.paths
            && ps.iter().any(|s| s.trim().is_empty())
        {
            return Err("paths entries must be non-empty".into());
        }
        if let Some(es) = &self.entities
            && es.iter().any(|s| s.trim().is_empty())
        {
            return Err("entities entries must be non-empty".into());
        }
        if let Some(df) = &self.derived_from
            && df.iter().any(|s| s.trim().is_empty())
        {
            return Err("derived_from entries must be non-empty".into());
        }
        if let Some(df) = &self.derived_from {
            whole_entries("derived_from", df)?;
        }
        if let Some(r) = &self.route
            && !route_valid(r)
        {
            return Err("route must be one of add|update|delete".into());
        }
        match self.entity_type {
            EntityType::Decision if self.rationale.as_deref().unwrap_or("").trim().is_empty() => {
                Err("a Decision must carry a rationale".into())
            }
            EntityType::Gotcha if self.root_cause.as_deref().unwrap_or("").trim().is_empty() => {
                Err("a Gotcha must be root-caused (root_cause required)".into())
            }
            _ => Ok(()),
        }
    }
}

/// Arguments for `memory_session_brief`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionBriefArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    /// About how many tokens the brief may have, held between 300 and 1500.
    #[serde(default = "default_budget")]
    pub token_budget: usize,
}

fn default_true() -> bool {
    true
}

fn default_budget() -> usize {
    700
}

/// Arguments for `memory_recall`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecallArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub query: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// The turns of past sessions as well.
    #[serde(default)]
    pub include_episodes: bool,
    /// End each line with the key of its record, which a caller needs to replace
    /// or delete it.
    #[serde(default = "default_true")]
    pub include_keys: bool,
    /// The replaced versions as well, each marked as such.
    #[serde(default)]
    pub include_history: bool,
    /// What was known at this moment (epoch seconds).
    #[serde(default)]
    pub as_of: Option<i64>,
    /// For measuring only: a plain call leaves it out.
    #[serde(default)]
    pub ranking: Option<RankingOverride>,
}

/// Settings of the search for one call. A field left out keeps its default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankingOverride {
    pub text_weight: Option<f64>,
    pub knn_weight: Option<f64>,
    /// Only where the pieces of the facts are searched (`near_from` = `pieces`).
    pub piece_weight: Option<f64>,
    pub rrf_k: Option<f64>,
    pub half_life_days: Option<f64>,
    pub decay_floor: Option<f64>,
    pub confidence_weight: Option<f64>,
    pub stopwords: Option<bool>,
    pub depth: Option<usize>,
    pub same_thing: Option<f64>,
    pub drop_older: Option<bool>,
    pub older_out: Option<f64>,
    pub far_out: Option<f64>,
    pub first_words: Option<usize>,
    pub pool: Option<usize>,
    pub record_chars: Option<usize>,
    pub answer_chars: Option<usize>,
}

fn default_limit() -> usize {
    6
}

/// Arguments for `memory_ingest_episode`: one piece of a past session.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodeArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub session_id: String,
    pub created_at: i64,
    pub text: String,
}

/// The longest session id an episode may name, in bytes.
pub const MAX_SESSION_ID: usize = 200;

impl EpisodeArgs {
    /// A session id is one word: at most [`MAX_SESSION_ID`] bytes of visible
    /// ASCII (`!` to `~`), without `=`, `,` or `|`. The reply repeats it in a
    /// line of `name=value` words, so an id that could hold a word, a separator
    /// or a look-alike letter of its own would let the caller write one.
    pub fn validate(&self) -> Result<(), String> {
        let id = &self.session_id;
        let plain = |b: u8| (0x21..=0x7e).contains(&b) && !matches!(b, b'=' | b',' | b'|');
        if id.len() > MAX_SESSION_ID || !id.bytes().all(plain) {
            return Err(format!(
                "session_id must be at most {MAX_SESSION_ID} bytes of visible ASCII without '=', ',' or '|'"
            ));
        }
        Ok(())
    }
}

/// Arguments for `memory_delete`, `memory_restore` and `memory_purge`: one record.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub key: String,
    /// Why. Where the rights ask for one, the audit keeps it.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Arguments for `memory_stats`: how many records of each kind a scope holds.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatsArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
}

/// Arguments for `memory_episodes_since`: turns in the order of their time.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodesSinceArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    /// The first moment asked for, in epoch seconds.
    pub since: i64,
    #[serde(default = "default_since_limit")]
    pub limit: usize,
    /// The text of each turn as well, one JSON line a turn.
    #[serde(default)]
    pub include_text: bool,
}

fn default_since_limit() -> usize {
    40
}

/// Arguments for `memory_nn`: the records nearest to a text, with their distance.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NnArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub text: String,
    #[serde(default = "default_nn_k")]
    pub k: usize,
    /// `curated` (default) or `candidate`, the open candidates only.
    #[serde(default = "default_nn_lane")]
    pub lane: String,
}

fn default_nn_lane() -> String {
    "curated".into()
}

fn default_nn_k() -> usize {
    5
}

impl NnArgs {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.lane.as_str(), "curated" | "candidate") {
            return Err("lane must be curated|candidate".into());
        }
        if self.text.trim().is_empty() {
            return Err("text must not be empty".into());
        }
        Ok(())
    }
}

/// Arguments for `memory_distill_candidate`: a record a program proposes. It waits
/// among the candidates, and no plain recall shows it, until someone promotes it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistillCandidateArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    pub entity_type: EntityType,
    pub text: String,
    /// The program's own confidence, from 0 to 1.
    pub confidence: f32,
    /// The turns it was made from: at least one, so it can be traced and removed
    /// with them.
    pub derived_from: Vec<String>,
    /// What it would do to what is known: one of [`ROUTES`].
    pub route: String,
    /// The very words it rests on, for whoever reviews it.
    pub evidence: String,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub root_cause: Option<String>,
    /// For `update` and `delete`: the key of the record it would replace or remove.
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub relation: Option<String>,
    #[serde(default)]
    pub transformation: Option<String>,
    #[serde(default)]
    pub entities: Option<Vec<String>>,
}

impl DistillCandidateArgs {
    pub fn validate(&self) -> Result<(), String> {
        if self.text.trim().is_empty() {
            return Err("text must not be empty".into());
        }
        if !(0.0..=1.0).contains(&self.confidence) {
            return Err("confidence must be in [0.0, 1.0]".into());
        }
        if !route_valid(&self.route) {
            return Err("route must be one of add|update|delete".into());
        }
        if self.derived_from.is_empty() {
            return Err("derived_from must carry at least one episode/session hash".into());
        }
        if self.derived_from.iter().any(|s| s.trim().is_empty()) {
            return Err("derived_from entries must be non-empty".into());
        }
        whole_entries("derived_from", &self.derived_from)?;
        if self.evidence.trim().is_empty() {
            return Err("evidence span must not be empty (evidence-or-drop)".into());
        }
        if let Some(t) = &self.transformation
            && !TRANSFORMATIONS.contains(&t.as_str())
        {
            return Err("transformation must be one of verbatim|distilled|summarized|inferred".into());
        }
        if let Some(es) = &self.entities
            && es.iter().any(|s| s.trim().is_empty())
        {
            return Err("entities entries must be non-empty".into());
        }
        if matches!(self.route.as_str(), "update" | "delete")
            && self.supersedes.as_deref().unwrap_or("").trim().is_empty()
        {
            return Err("an update/delete candidate must set supersedes=<target curated key>".into());
        }
        match self.entity_type {
            EntityType::Decision if self.rationale.as_deref().unwrap_or("").trim().is_empty() => {
                Err("a distilled Decision must carry a rationale".into())
            }
            EntityType::Gotcha if self.root_cause.as_deref().unwrap_or("").trim().is_empty() => {
                Err("a distilled Gotcha must be root-caused (root_cause required)".into())
            }
            _ => Ok(()),
        }
    }
}

/// How a candidate can end. One with none of these is `open`.
pub const TERMINAL_RESOLUTIONS: &[&str] = &["promoted", "rejected", "duplicate", "rolled_back"];

/// The name of a run: `[A-Za-z0-9._:-]{1,64}`.
pub fn valid_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
}

/// A list of lineage is stored as one text with `|` between the entries, so no
/// entry may hold one.
fn whole_entries(name: &str, entries: &[String]) -> Result<(), String> {
    match entries.iter().any(|s| s.contains('|')) {
        true => Err(format!("{name} entries must not contain '|'")),
        false => Ok(()),
    }
}

fn key_in_scope(scope: &Scope, key: &str) -> Result<(), String> {
    let prefix = format!("mem:{}:", scope.as_str());
    if !key.starts_with(&prefix) || key[prefix.len()..].starts_with("ep:") {
        return Err(format!("key '{key}' is not a {} memory record", scope.as_str()));
    }
    let hex = &key[prefix.len()..];
    if hex.is_empty() || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!("key '{key}' is malformed"));
    }
    Ok(())
}

/// Arguments for `memory_candidates`: the list of candidates.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesArgs {
    // The gate judges the scope from the arguments; here so a call without one is refused.
    #[allow(dead_code)]
    pub scope: Scope,
    /// `open` (default), one of [`TERMINAL_RESOLUTIONS`], or `all`.
    #[serde(default = "default_resolution_filter")]
    pub resolution: String,
    #[serde(default = "default_candidates_limit")]
    pub limit: usize,
}
fn default_resolution_filter() -> String {
    "open".into()
}
fn default_candidates_limit() -> usize {
    100
}
impl CandidatesArgs {
    pub fn validate(&self) -> Result<(), String> {
        let r = self.resolution.as_str();
        if r != "open" && r != "all" && !TERMINAL_RESOLUTIONS.contains(&r) {
            return Err(format!(
                "resolution '{r}' must be open|all|{}",
                TERMINAL_RESOLUTIONS.join("|")
            ));
        }
        Ok(())
    }
}

/// Arguments for `memory_promote`: a candidate becomes a record. `gate` says which
/// checks it passed, for the audit.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromoteArgs {
    pub scope: Scope,
    pub key: String,
    pub run_id: String,
    pub gate: String,
    /// More turns it rests on, from candidates that say the same.
    #[serde(default)]
    pub merge_derived_from: Option<Vec<String>>,
    /// Why it replaces an older record of another author.
    #[serde(default)]
    pub reason: Option<String>,
}
impl PromoteArgs {
    pub fn validate(&self) -> Result<(), String> {
        key_in_scope(&self.scope, &self.key)?;
        if let Some(df) = &self.merge_derived_from {
            whole_entries("merge_derived_from", df)?;
        }
        if !valid_token(&self.run_id) {
            return Err("run_id must match [A-Za-z0-9._:-]{1,64}".into());
        }
        if self.gate.trim().is_empty() || self.gate.len() > 512 {
            return Err("gate must be a non-empty audit string (≤512 chars)".into());
        }
        Ok(())
    }
}

/// Arguments for `memory_resolve_candidate`: a candidate ends without becoming a
/// record. It is kept.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveArgs {
    pub scope: Scope,
    pub key: String,
    pub run_id: String,
    /// `rejected` | `duplicate`.
    pub resolution: String,
    pub reason: String,
    #[serde(default)]
    pub duplicate_of: Option<String>,
}
impl ResolveArgs {
    pub fn validate(&self) -> Result<(), String> {
        key_in_scope(&self.scope, &self.key)?;
        if !valid_token(&self.run_id) {
            return Err("run_id must match [A-Za-z0-9._:-]{1,64}".into());
        }
        if !matches!(self.resolution.as_str(), "rejected" | "duplicate") {
            return Err("resolution must be rejected|duplicate (promotion uses memory_promote)".into());
        }
        if self.reason.trim().is_empty() {
            return Err("reason required".into());
        }
        if let Some(d) = &self.duplicate_of {
            key_in_scope(&self.scope, d)?;
        }
        Ok(())
    }
}

/// Arguments for `memory_rollback_promotion`: undo one promotion (`key`) or all of
/// one run (`run_id`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackArgs {
    pub scope: Scope,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    pub reason: String,
}
impl RollbackArgs {
    pub fn validate(&self) -> Result<(), String> {
        match (&self.key, &self.run_id) {
            (Some(k), None) => key_in_scope(&self.scope, k)?,
            (None, Some(r)) if valid_token(r) => {}
            (None, Some(_)) => return Err("run_id must match [A-Za-z0-9._:-]{1,64}".into()),
            _ => return Err("exactly one of key / run_id is required".into()),
        }
        if self.reason.trim().is_empty() {
            return Err("reason required".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curating_call_names_its_scope_key_and_run() {
        let ok: PromoteArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:0123456789abcdef","run_id":"2026-11-01T03:30","gate":"G3:0.9"}))
        .unwrap();
        assert!(ok.validate().is_ok());
        let cross: PromoteArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:workshop:0123456789abcdef","run_id":"r1","gate":"g"}))
        .unwrap();
        assert!(cross.validate().is_err(), "cross-scope key must be refused");
        let ep: PromoteArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:ep:0123456789abcdef","run_id":"r1","gate":"g"}))
        .unwrap();
        assert!(ep.validate().is_err(), "episodes are never promotable");
        let inj: PromoteArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:0123}|*","run_id":"r1","gate":"g"}))
        .unwrap();
        assert!(inj.validate().is_err(), "malformed key refused");
        let badrun: PromoteArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:0123456789abcdef","run_id":"r 1}","gate":"g"}))
        .unwrap();
        assert!(badrun.validate().is_err(), "a run id holds no space and no brace");
        let both: RollbackArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:0123456789abcdef","run_id":"r1","reason":"x"}))
        .unwrap();
        assert!(both.validate().is_err(), "exactly one of key/run_id");
        let res: ResolveArgs = serde_json::from_value(serde_json::json!({
            "scope":"garden","key":"mem:garden:0123456789abcdef","run_id":"r1","resolution":"promoted","reason":"x"}))
        .unwrap();
        assert!(res.validate().is_err(), "promotion only via memory_promote");
    }

    #[test]
    fn old_payload_still_deserializes_and_validates() {
        let j = serde_json::json!({
            "scope": "garden",
            "entity_type": "invariant",
            "text": "the pump runs from the rain tank"
        });
        let a: RememberArgs = serde_json::from_value(j).expect("old payload deserializes");
        assert!(a.confidence.is_none() && a.transformation.is_none() && a.paths.is_none());
        a.validate().expect("old payload validates");
    }

    #[test]
    fn new_payload_deserializes_and_validates() {
        let j = serde_json::json!({
            "scope": "garden",
            "entity_type": "decision",
            "text": "water the beds from the rain tank",
            "rationale": "the tap water is hard",
            "source": "manual",
            "source_ref": "notes/water.md",
            "commit_sha": "0123abc",
            "repo": "garden-notes",
            "paths": ["notes/water.md", "notes/now.md"],
            "confidence": 0.9,
            "transformation": "distilled",
            "supersedes": "mem:garden:deadbeef",
            "subject": "water",
            "relation": "chosen",
            "entities": ["bed:3", "tank:rain"]
        });
        let a: RememberArgs = serde_json::from_value(j).expect("new payload deserializes");
        assert_eq!(a.confidence, Some(0.9));
        assert_eq!(a.paths.as_ref().unwrap().len(), 2);
        a.validate().expect("new payload validates");
    }

    #[test]
    fn confidence_out_of_range_rejected() {
        let mk = |c: f32| RememberArgs {
            scope: Scope::new("garden").unwrap(),
            entity_type: EntityType::Invariant,
            text: "x".into(),
            rationale: None,
            root_cause: None,
            source: None,
            source_ref: None,
            commit_sha: None,
            repo: None,
            paths: None,
            confidence: Some(c),
            transformation: None,
            supersedes: None,
            subject: None,
            relation: None,
            entities: None,
            derived_from: None,
            route: None,
        };
        assert!(mk(1.5).validate().is_err());
        assert!(mk(-0.1).validate().is_err());
        assert!(mk(0.0).validate().is_ok());
        assert!(mk(1.0).validate().is_ok());
    }

    #[test]
    fn bad_transformation_rejected() {
        let j = serde_json::json!({
            "scope":"garden","entity_type":"invariant","text":"x","transformation":"bogus"
        });
        let a: RememberArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err());
    }

    #[test]
    fn empty_path_entry_rejected() {
        let j = serde_json::json!({
            "scope":"garden","entity_type":"invariant","text":"x","paths":["ok",""]
        });
        let a: RememberArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err());
    }

    #[test]
    fn unknown_field_still_rejected() {
        let j = serde_json::json!({
            "scope":"garden","entity_type":"invariant","text":"x","bogus_field":1
        });
        assert!(serde_json::from_value::<RememberArgs>(j).is_err());
    }

    #[test]
    fn session_brief_defaults_budget() {
        let j = serde_json::json!({ "scope": "garden" });
        let a: SessionBriefArgs = serde_json::from_value(j).unwrap();
        assert_eq!(a.token_budget, 700);
    }

    #[test]
    fn route_validation() {
        assert!(route_valid("add") && route_valid("update") && route_valid("delete"));
        assert!(!route_valid("noop") && !route_valid("promote") && !route_valid(""));
    }

    #[test]
    fn remember_accepts_derived_from_and_route() {
        let j = serde_json::json!({
            "scope":"garden","entity_type":"decision","text":"adopt X",
            "rationale":"because Y","route":"add",
            "derived_from":["mem:garden:ep:aaaa","mem:garden:ep:bbbb"]
        });
        let a: RememberArgs = serde_json::from_value(j).expect("deserializes");
        a.validate().expect("validates");
        let joined = a.derived_from.as_ref().unwrap().join("|");
        assert_eq!(joined, "mem:garden:ep:aaaa|mem:garden:ep:bbbb");
        assert_eq!(joined.split('|').collect::<Vec<_>>(), a.derived_from.unwrap());
    }

    #[test]
    fn remember_bad_route_rejected() {
        let j = serde_json::json!({
            "scope":"garden","entity_type":"invariant","text":"x","route":"bogus"
        });
        let a: RememberArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err());
    }

    #[test]
    fn episodes_since_defaults_limit() {
        let j = serde_json::json!({ "scope":"garden", "since": 1000 });
        let a: EpisodesSinceArgs = serde_json::from_value(j).unwrap();
        assert_eq!(a.limit, 40);
    }

    fn base_candidate() -> serde_json::Value {
        serde_json::json!({
            "scope":"garden","entity_type":"decision","text":"water the beds from the rain tank",
            "confidence":0.8,"route":"add","evidence":"we stopped using the tap",
            "rationale":"the tap water is hard","derived_from":["mem:garden:ep:aaaa"]
        })
    }

    #[test]
    fn distill_candidate_valid_roundtrips() {
        let a: DistillCandidateArgs = serde_json::from_value(base_candidate()).unwrap();
        a.validate().expect("valid candidate");
        assert_eq!(a.derived_from.join("|"), "mem:garden:ep:aaaa");
    }

    #[test]
    fn distill_candidate_evidence_or_drop() {
        let mut j = base_candidate();
        j["evidence"] = serde_json::json!("   ");
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err(), "empty evidence span must be refused");
    }

    #[test]
    fn distill_candidate_requires_lineage() {
        let mut j = base_candidate();
        j["derived_from"] = serde_json::json!([]);
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err(), "empty derived_from must be refused");
    }

    #[test]
    fn a_lineage_entry_holds_no_list_separator() {
        let mut j = base_candidate();
        j["derived_from"] = serde_json::json!(["a|b"]);
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err());
    }

    #[test]
    fn a_key_is_lower_case_hex_and_not_empty() {
        let scope: Scope = serde_json::from_value(serde_json::json!("garden")).unwrap();
        assert!(key_in_scope(&scope, "mem:garden:00a1").is_ok());
        for key in [
            "mem:garden:",
            "mem:garden:00A1",
            "mem:garden:ep:00a1",
            "mem:kitchen:00a1",
        ] {
            assert!(key_in_scope(&scope, key).is_err(), "{key}");
        }
    }

    #[test]
    fn distill_candidate_decision_needs_rationale() {
        let mut j = base_candidate();
        j.as_object_mut().unwrap().remove("rationale");
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err(), "a distilled Decision must carry a rationale");
    }

    #[test]
    fn distill_candidate_update_needs_target() {
        let mut j = base_candidate();
        j["route"] = serde_json::json!("update");
        let a: DistillCandidateArgs = serde_json::from_value(j.clone()).unwrap();
        assert!(a.validate().is_err(), "update needs a target key");
        j["supersedes"] = serde_json::json!("mem:garden:deadbeef");
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        a.validate().expect("update with target validates");
    }

    #[test]
    fn distill_candidate_bad_route_rejected() {
        let mut j = base_candidate();
        j["route"] = serde_json::json!("noop");
        let a: DistillCandidateArgs = serde_json::from_value(j).unwrap();
        assert!(a.validate().is_err(), "noop is never a stored route");
    }

    #[test]
    fn project_state_tag_value_and_decay_exempt() {
        assert_eq!(EntityType::ProjectState.as_str(), "project_state");
        assert!(EntityType::ProjectState.decay_exempt());
        assert!(EntityType::Invariant.decay_exempt());
        assert!(!EntityType::Decision.decay_exempt());
        assert!(!EntityType::Gotcha.decay_exempt());
        assert!(!EntityType::CurrentState.decay_exempt());
        assert!(!EntityType::Component.decay_exempt());
    }

    #[test]
    fn project_state_remember_payload_roundtrips() {
        let j = serde_json::json!({
            "scope": "garden",
            "entity_type": "project_state",
            "text": "# Project garden — checkpoint\n## Goal\nplant the third bed",
            "subject": "project:garden",
            "relation": "checkpoint",
            "source": "park-project",
            "transformation": "summarized",
            "confidence": 0.9,
            "derived_from": ["mem:garden:aaaa"],
            "paths": ["notes/now.md"],
            "commit_sha": "deadbeef"
        });
        let a: RememberArgs = serde_json::from_value(j).expect("project_state payload deserializes");
        a.validate().expect("project_state payload validates");
        assert_eq!(a.entity_type.as_str(), "project_state");
        assert!(a.entity_type.decay_exempt());
    }

    #[test]
    fn a_scope_is_one_plain_name() {
        let read = |s: &str| serde_json::from_value::<StatsArgs>(serde_json::json!({ "scope": s }));
        for good in ["garden", "a", "team-2", &"a".repeat(32)] {
            assert_eq!(read(good).unwrap().scope.as_str(), good);
        }
        for bad in [
            "",
            "Garden",
            "2nd",
            "-a",
            "a b",
            "a:b",
            "a/b",
            "a*",
            "a_b",
            "g\u{e4}rten",
            &"a".repeat(33),
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
    }
}
