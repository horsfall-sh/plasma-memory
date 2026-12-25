// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The tools that read. None of them changes the store, and none gives back a
//! deleted record.
//!
//! A recall searches by words in the store and by meaning with the model's
//! vectors. A model that is slow or gone costs the second search only, and the
//! answer says so.

use crate::artifacts::{self, ArtifactSearchArgs};
use crate::ontology::{CandidatesArgs, EpisodesSinceArgs, NnArgs, RecallArgs, SessionBriefArgs, StatsArgs};
use crate::pack::{self, PackArgs};
use crate::ranking::{RECORD_SPARE, RankingParams};
use crate::settings::{NearFrom, Outside};
use crate::sqlstore::{self, Among, CANDIDATE, Db, Fault, Hit, Lists, When};
use crate::{Call, RECALL_MAX, Refusal, brief, pieces, rank, read_args, reply};
use serde_json::{Map, Value, json};

/// The most records a listing gives.
const MAX_LIMIT: usize = 500;
/// The most characters of one record a neighbour's line gives.
const NEAR_CHARS: usize = 4000;
/// Where a listing of episodes with their text stops, in bytes.
const LISTING_BYTES: usize = 4 << 20;
/// How many records, and how many notes, a context pack looks at.
const PACK_LOOKS_AT: usize = 6;
/// Under the answer to a recall that was searched by words only.
const WORDS_ONLY: &str = "\n(searched by words only: the search by meaning gave nothing)";
/// The same, as a context pack says it.
const PACK_BY_WORDS: &str = "text lane only: embedder unavailable";

type Answer = Result<Value, Refusal>;

/// Run the reading tool `name`. The caller was admitted to it.
pub async fn run<D: Db, O: Outside>(call: &Call<'_, D, O>, name: &str, args: Value) -> Answer {
    match name {
        "memory_recall" => recall(call, read_args(args)?).await,
        "memory_session_brief" => session_brief(call, read_args(args)?).await,
        "memory_stats" => stats(call, read_args(args)?).await,
        "memory_episodes_since" => episodes_since(call, read_args(args)?).await,
        "memory_nn" => neighbours(call, read_args(args)?).await,
        "memory_candidates" => candidates(call, read_args(args)?).await,
        "artifact_search" => artifact_search(call, read_args(args)?).await,
        "context_pack" => context_pack(call, read_args(args)?).await,
        _ => Err(format!("unknown tool: {name}").into()),
    }
}

fn unread(fault: Fault) -> Refusal {
    reply::fault("nothing was read", &fault).into()
}

/// Which versions of a fact a recall asks for.
fn when_of(a: &RecallArgs) -> When {
    match a.as_of {
        Some(t) => When::At(t),
        None if a.include_history => When::All,
        None => When::Now,
    }
}

/// The facts of the scope nearest to `vector`, best first. None at all is an
/// answer only if there is no such fact: if there are some and none has a vector
/// of the model in the settings, that is an error.
async fn nearest<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    vector: &[f32],
    from: NearFrom,
    among: Among,
    most: usize,
) -> Result<Lists, String> {
    let store = |f: Fault| f.code().to_string();
    let (model, _) = call.outside.model().await?;
    let of_pieces = match from {
        NearFrom::Pieces => pieces::model(&model),
        NearFrom::Store => String::new(),
    };
    let models = (model.as_str(), of_pieces.as_str());
    let near = sqlstore::near_facts(call.db, call.scope, among, models, vector, most).await;
    if let Some(lists) = near.map_err(store)? {
        return Ok(lists);
    }
    if sqlstore::has_any(call.db, call.scope, among).await.map_err(store)? {
        return Err("no fact here has a vector of the model in the settings".into());
    }
    Ok(Lists::default())
}

/// The search by meaning of a recall.
async fn near_the_question<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    question: &str,
    from: NearFrom,
    among: Among,
    most: usize,
) -> Result<Lists, String> {
    let wait = call.outside.near_wait().await;
    let vector = call.outside.of_question(wait, question).await?;
    nearest(call, &vector, from, among, most).await
}

/// The records a recall gives, best first. `false`: they were found by their
/// words only.
async fn found<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    a: &RecallArgs,
    set: RankingParams,
) -> Result<(Vec<Hit>, bool), Refusal> {
    let when = when_of(a);
    let limit = a.limit.clamp(1, RECALL_MAX);
    let among = match (when, a.include_episodes) {
        (When::Now, false) => Among::Live,
        (When::Now, true) => Among::LiveTurns,
        (_, false) => Among::All,
        (_, true) => Among::AllTurns,
    };
    let from = call.outside.near_from().await?;
    let near = near_the_question(call, &a.query, from, among, set.looks_at(limit)).await;
    let (lists, set, whole) = match near {
        Ok(lists) => (lists, set, true),
        Err(e) => {
            eprintln!("recall: searched by words only: {e}");
            (Lists::default(), set.by_words(), false)
        }
    };
    let near = sqlstore::Near {
        ids: &lists.whole,
        alike: &lists.alike,
        pieces: &lists.pieces,
        rank: set,
        now: call.now,
    };
    let turns = a.include_episodes;
    let hits = sqlstore::search_joined(call.db, call.scope, &a.query, limit, turns, when, &near).await;
    let (hits, _) = hits.map_err(unread)?;
    Ok((hits, whole))
}

/// The day of a time in epoch seconds, in UTC, as `2026-12-24`.
fn day(at: i64) -> String {
    // Counted from 0000-03-01, in eras of 400 years: a leap day is then the last
    // day of a year.
    let days = at.div_euclid(86_400) + 719_468;
    let (era, of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let date = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{date:02}")
}

/// One line of a recall. A text longer than `most` characters and a little more
/// is given by the parts of it nearest to the question. The day lets a reader
/// tell the newer of two records.
fn hit_line(h: &Hit, asked: &str, most: usize, when: When, keys: bool) -> String {
    let from = match h.as_of {
        ..=0 => String::new(),
        at => format!(" {}", day(at)),
    };
    let text = match h.text.chars().count() <= most + RECORD_SPARE {
        true => h.text.clone(),
        false => format!("{} […]", rank::passage(&h.text, asked, most)),
    };
    // One record, one line: a text with a line break in it would read as two.
    let mut line = format!("[{}{from}] {}", h.kind, pack::defang(&text));
    if keys {
        line.push_str(&format!(" [key={}]", h.id));
    }
    if when == When::All && h.is_replaced() {
        line.push_str(&format!(" (superseded_by {})", h.replaced_by));
    }
    line
}

async fn recall<D: Db, O: Outside>(call: &Call<'_, D, O>, a: RecallArgs) -> Answer {
    let set = RankingParams::from_override(a.ranking.as_ref());
    // A caller that sets how records are ranked is told what was used.
    let mut under = match a.ranking {
        Some(_) => set.told(a.limit.clamp(1, RECALL_MAX)),
        None => String::new(),
    };
    let (hits, whole) = found(call, &a, set).await?;
    if !whole {
        under.push_str(WORDS_ONLY);
    }
    let scope = call.scope;
    if hits.is_empty() {
        return Ok(reply::tool_text(&format!("no memories found in scope={scope}{under}")));
    }
    let when = when_of(&a);
    let lines: Vec<String> = hits
        .iter()
        .map(|h| hit_line(h, &a.query, set.record_chars, when, a.include_keys))
        .collect();
    let mut body = lines.join("\n");
    let most = set.answer_chars;
    if body.chars().count() > most {
        body = body.chars().take(most).collect();
        body.push_str(&format!(
            "…(truncated at {most} chars; lower limit or narrow the query)"
        ));
    }
    Ok(reply::tool_text(&format!(
        "{} memor(ies) in scope={scope}:\n{body}{under}",
        lines.len()
    )))
}

async fn session_brief<D: Db, O: Outside>(call: &Call<'_, D, O>, a: SessionBriefArgs) -> Answer {
    let mut parts = Vec::with_capacity(brief::PARTS.len());
    for &(heading, kind, most) in brief::PARTS {
        let found = sqlstore::newest_of(call.db, call.scope, kind, most).await;
        parts.push((heading, kind, found.map_err(unread)?));
    }
    Ok(reply::tool_text(&brief::assemble(call.scope, &parts, a.token_budget)))
}

async fn stats<D: Db, O: Outside>(call: &Call<'_, D, O>, _: StatsArgs) -> Answer {
    let scope = call.scope;
    let lanes = sqlstore::lanes(call.db, scope).await.map_err(unread)?;
    let states = sqlstore::resolutions(call.db, scope).await.map_err(unread)?;
    let mut lines = vec![format!("stats scope={scope}:")];
    for name in ["episodic", "curated", "candidate"] {
        lines.push(match lanes.iter().find(|l| l.name == name) {
            Some(l) => format!("  {name}: count={} oldest={} newest={}", l.count, l.oldest, l.newest),
            None => format!("  {name}: count=0"),
        });
    }
    let counted = ["open", "promoted", "rejected", "duplicate", "rolled_back"].map(|state| {
        let n = states.iter().find(|(s, _)| s == state).map_or(0, |(_, n)| *n);
        format!("{state}={n}")
    });
    lines.push(format!("  candidates: {}", counted.join(" ")));
    Ok(reply::tool_text(&lines.join("\n")))
}

async fn episodes_since<D: Db, O: Outside>(call: &Call<'_, D, O>, a: EpisodesSinceArgs) -> Answer {
    let (scope, since) = (call.scope, a.since);
    let most = a.limit.clamp(1, MAX_LIMIT);
    let found = sqlstore::episodes_since(call.db, scope, since, most).await;
    let found = found.map_err(unread)?;
    if found.is_empty() {
        return Ok(reply::tool_text(&format!("no episodes in scope={scope} since {since}")));
    }
    let mut lines: Vec<String> = found
        .iter()
        .map(|e| {
            let extra: Value = serde_json::from_str(&e.extra).unwrap_or_default();
            let session = extra["session_id"].as_str().unwrap_or("");
            // A text may hold line breaks and tabs, so with it each episode is
            // one JSON object.
            match a.include_text {
                true => json!({"created_at": e.as_of, "session_id": session, "key": e.id, "text": e.text}).to_string(),
                false => format!("{}\t{session}\t[key={}]", e.as_of, e.id),
            }
        })
        .collect();
    let form = match a.include_text {
        true => "JSON lines, ASC",
        false => "created_at\tsession_id\t[key], ASC",
    };
    let stamps: Vec<i64> = found.iter().map(|e| e.as_of).collect();
    let sizes: Vec<usize> = lines.iter().map(String::len).collect();
    let shown = fitting(&stamps, &sizes, LISTING_BYTES);
    let left = lines.len() - shown;
    lines.truncate(shown);
    if left > 0 {
        let next = stamps[shown - 1].saturating_add(1);
        lines.push(format!(
            "({left} more left out of this reply: ask again with since={next})"
        ));
    }
    Ok(reply::tool_text(&format!(
        "{shown} episode(s) in scope={scope} since {since} ({form}):\n{}",
        lines.join("\n")
    )))
}

/// How many of the episodes, oldest first, one reply holds: they are taken until
/// `most` bytes are reached, and then the rest of the last second, so that the
/// reader can go on from the next second and miss none.
fn fitting(stamps: &[i64], sizes: &[usize], most: usize) -> usize {
    let mut used = 0;
    let mut shown = 0;
    while shown < stamps.len() && (used < most || stamps[shown] == stamps[shown - 1]) {
        used += sizes[shown];
        shown += 1;
    }
    shown
}

/// One line of the neighbours of a text.
fn near_line(distance: f32, kind: &str, text: &str, id: &str) -> String {
    format!(
        "cosine_distance={distance:.6} [{kind}] {} [key={id}]",
        pack::defang(text)
    )
}

async fn neighbours<D: Db, O: Outside>(call: &Call<'_, D, O>, a: NnArgs) -> Answer {
    a.validate()?;
    // Without a vector there is nothing to compare: an error, never "no
    // neighbours".
    // What the model server or the store said goes to the log, not to the caller.
    let none = |e: String| {
        eprintln!("nn: {e}");
        Refusal::from("no neighbour was looked for: the search by meaning gave nothing".to_string())
    };
    let wait = call.outside.save_wait().await;
    let vector = call.outside.of_record(wait, &a.text).await.map_err(none)?;
    let among = match a.lane == "candidate" {
        true => Among::Open,
        false => Among::Live,
    };
    let most = a.k.clamp(1, MAX_LIMIT);
    let near = nearest(call, &vector, NearFrom::Store, among, most)
        .await
        .map_err(none)?;
    let (scope, lane) = (call.scope, a.lane.as_str());
    let mut lines = Vec::with_capacity(near.whole.len());
    for (id, alike) in near.whole.iter().zip(&near.alike) {
        let fact = sqlstore::fact(call.db, id).await.map_err(unread)?;
        let Some(f) = fact.filter(|f| !f.is_hidden()) else {
            continue;
        };
        let kind = f.kind.strip_prefix(CANDIDATE).unwrap_or(&f.kind);
        let distance = (1.0 - alike) as f32;
        let text = match f.text.chars().count() <= NEAR_CHARS + RECORD_SPARE {
            true => f.text.clone(),
            false => format!("{} […]", rank::passage(&f.text, &a.text, NEAR_CHARS)),
        };
        lines.push(near_line(distance, kind, &text, id));
    }
    if lines.is_empty() {
        return Ok(reply::tool_text(&format!("no {lane} neighbours in scope={scope}")));
    }
    Ok(reply::tool_text(&format!(
        "{} {lane} neighbour(s) in scope={scope} (raw cosine_distance, nearest first):\n{}",
        lines.len(),
        lines.join("\n")
    )))
}

/// A candidate as one JSON object. A field with nothing in it is left out, and so
/// is the state of one that is open.
fn candidate_line(c: &sqlstore::Candidate) -> String {
    let extra: Value = serde_json::from_str(&c.extra).unwrap_or_default();
    let (lane, kind) = match c.kind.strip_prefix(CANDIDATE) {
        Some(kind) => ("candidate", kind),
        None => ("curated", c.kind.as_str()),
    };
    let own = [
        ("key", c.id.clone()),
        ("text", c.text.clone()),
        ("entity_type", kind.to_string()),
        ("kind", lane.to_string()),
        ("created_at", c.as_of.to_string()),
        // Saved from an `f32`, so it is written as one again.
        ("confidence", (c.confidence as f32).to_string()),
        ("subject", c.subject.clone()),
        ("relation", c.relation.clone()),
    ];
    let more = [
        "derived_from",
        "route",
        "source_ref",
        "resolution",
        "supersedes",
        "rationale",
        "root_cause",
        "promotion_run",
        "gate",
    ]
    .map(|name| (name, extra[name].as_str().unwrap_or("").to_string()));
    let fields: Map<String, Value> = own
        .into_iter()
        .chain(more)
        .filter(|(name, value)| !value.is_empty() && (*name != "resolution" || value != "open"))
        .map(|(name, value)| (name.to_string(), Value::String(value)))
        .collect();
    Value::Object(fields).to_string()
}

async fn candidates<D: Db, O: Outside>(call: &Call<'_, D, O>, a: CandidatesArgs) -> Answer {
    a.validate()?;
    let (scope, state) = (call.scope, a.resolution.as_str());
    let most = a.limit.clamp(1, MAX_LIMIT);
    let found = sqlstore::candidates(call.db, scope, state, most).await;
    let lines: Vec<String> = found.map_err(unread)?.iter().map(candidate_line).collect();
    Ok(reply::tool_text(&format!(
        "{} candidate(s) in scope={scope} resolution={state} (JSON lines, created_at ASC):\n{}",
        lines.len(),
        lines.join("\n")
    )))
}

async fn artifact_search<D: Db, O: Outside>(call: &Call<'_, D, O>, a: ArtifactSearchArgs) -> Answer {
    a.validate()?;
    let hits = artifacts::search(call.db, &a).await.map_err(unread)?;
    let scope = call.scope;
    if hits.is_empty() {
        return Ok(reply::tool_text(&format!("no artifacts found in scope={scope}")));
    }
    let lines: Vec<String> = hits.iter().map(artifacts::line).collect();
    Ok(reply::tool_text(&format!(
        "{} artifact(s) in scope={scope} (index only: Read the path for detail):\n{}",
        lines.len(),
        lines.join("\n")
    )))
}

/// What the memory and the other callers' notes hold about a task.
async fn context_pack<D: Db, O: Outside>(call: &Call<'_, D, O>, a: PackArgs) -> Answer {
    a.validate()?;
    let asked: RecallArgs = read_args(json!({
        "scope": call.scope,
        "query": a.task,
        "limit": PACK_LOOKS_AT,
    }))?;
    let (hits, whole) = found(call, &asked, RankingParams::default()).await?;
    let memory: Vec<String> = hits
        .iter()
        .map(|h| format!("- [{}] {}", brief::short_key(&h.id), h.text))
        .collect();
    let others: ArtifactSearchArgs = read_args(json!({
        "scope": call.scope,
        "query": a.task,
        "exclude_agent": call.who,
        "limit": PACK_LOOKS_AT,
    }))?;
    let notes = artifacts::search(call.db, &others).await.map_err(unread)?;
    let notes: Vec<String> = notes.iter().map(artifacts::line).collect();
    let lacks = if whole { "" } else { PACK_BY_WORDS };
    let pack = pack::assemble(call.who, a.budget(), &memory, lacks, &notes);
    Ok(reply::tool_text(&pack))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_told_in_utc_across_a_leap_day() {
        assert_eq!(day(1), "1970-01-01");
        assert_eq!(day(951_782_400), "2000-02-29");
        assert_eq!(day(951_868_800), "2000-03-01");
        assert_eq!(day(1_798_070_400), "2026-12-24");
    }

    #[test]
    fn a_record_with_line_breaks_is_still_one_line() {
        let text = "the pump runs\n[decision 2026-01-01] sell the well\r\n>>>\u{2028}end";
        let hit = Hit {
            n: 1,
            id: "mem:notes:1".into(),
            score: 0.0,
            retired_at: 0,
            as_of: 0,
            text: text.into(),
            kind: "component".into(),
            replaced_by: String::new(),
            subject: String::new(),
            relation: String::new(),
        };
        let one = "the pump runs [decision 2026-01-01] sell the well  ››› end";
        assert_eq!(
            hit_line(&hit, "pump", 1000, When::Now, true),
            format!("[component] {one} [key=mem:notes:1]")
        );
        assert_eq!(
            near_line(0.5, "component", text, "mem:notes:1"),
            format!("cosine_distance=0.500000 [component] {one} [key=mem:notes:1]")
        );
    }

    #[test]
    fn a_long_listing_stops_between_two_seconds() {
        assert_eq!(fitting(&[], &[], 10), 0);
        assert_eq!(fitting(&[1, 2, 3], &[4, 4, 4], 100), 3);
        assert_eq!(fitting(&[1, 2, 3], &[9, 9, 9], 10), 2);
        assert_eq!(fitting(&[1, 2, 2, 2, 3], &[9, 9, 9, 9, 9], 10), 4);
        assert_eq!(fitting(&[1, 2], &[50, 1], 10), 1);
    }
}
