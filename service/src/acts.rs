// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The tools that write. Each reads its arguments, has the rights table asked
//! about what it would touch, and changes the store in one transaction.
//!
//! The text of a record is kept first and its vectors come after it, so a model
//! that is slow or gone costs a save nothing but the search by meaning.

use crate::ontology::{
    DeleteArgs, DistillCandidateArgs, EntityType, EpisodeArgs, PromoteArgs, RememberArgs, ResolveArgs, RollbackArgs,
};
use crate::settings::Outside;
use crate::sqlstore::{self, CANDIDATE, Closing, Db, Done, Fault, NewFact, Part, Promotion, Saved};
use crate::{Call, Refusal, artifacts, guard, pieces, purge, read_args, record, reply, writes};
use serde_json::{Value, json};
use std::time::Instant;

/// Said after a save whose vectors are not all there.
const VECTOR_LATER: &str = " (its vector is not there yet; until then it is found by its words)";

/// How much of a deleted record's text the answer to the delete repeats.
const WAS_CHARS: usize = 80;

type Answer = Result<Value, Refusal>;

/// Run the writing tool `name`. The caller was admitted to it and `args` hold
/// nothing that looks like a secret.
pub async fn run<D: Db, O: Outside>(call: &Call<'_, D, O>, name: &str, args: Value) -> Answer {
    match name {
        "memory_remember" => remember(call, read_args(args)?).await,
        "memory_distill_candidate" => distill(call, read_args(args)?).await,
        "memory_ingest_episode" => ingest(call, read_args(args)?).await,
        "memory_delete" => delete(call, read_args(args)?).await,
        "memory_restore" => restore(call, read_args(args)?).await,
        "memory_purge" => remove(call, read_args(args)?).await,
        "memory_promote" => promote(call, read_args(args)?).await,
        "memory_resolve_candidate" => resolve(call, read_args(args)?).await,
        "memory_rollback_promotion" => rollback(call, read_args(args)?).await,
        "artifact_index_put" => index(call, read_args(args)?).await,
        _ => Err(format!("unknown tool: {name}").into()),
    }
}

/// A fault of the store, as the caller is told it. The store has written the
/// line of its own refusals already.
fn failed(act: guard::Act, done: &str, fault: Fault) -> Refusal {
    match fault {
        Fault::Refused(code) => Refusal {
            code: Some(code),
            message: guard::say(act, code),
        },
        fault => reply::fault(done, &fault).into(),
    }
}

/// The caller's reason as the audit keeps it, or the refusal of one that looks
/// like it holds a secret.
async fn reason<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    act: guard::Act,
    id: &str,
    raw: &str,
) -> Result<String, Refusal> {
    match guard::kept_reason(raw) {
        Ok(kept) => Ok(kept),
        Err(code) => Err(call.refuse(act, id, code).await),
    }
}

/// Give the record `id` the vectors it lacks. `false`: not all of them are
/// there. One time limit holds for all of them, and it cuts only the model.
async fn vectors<D: Db, O: Outside>(call: &Call<'_, D, O>, id: &str, text: &str) -> bool {
    let made = make_vectors(call, id, text).await;
    made.inspect_err(|e| eprintln!("save: a vector comes later: {e}"))
        .is_ok()
}

async fn make_vectors<D: Db, O: Outside>(call: &Call<'_, D, O>, id: &str, text: &str) -> Result<(), String> {
    let store = |f: Fault| f.code().to_string();
    let wait = call.outside.save_wait().await;
    let begun = Instant::now();
    let (model, dims) = call.outside.model().await?;
    let held = pieces::held(call.db, id, text, &model, dims).await.map_err(store)?;
    let whole = held.whole.is_none().then_some((0, text));
    let missing = held.missing.iter().map(|(piece, part)| (*piece, part.as_str()));
    let of_pieces = pieces::model(&model);
    for (piece, part) in whole.into_iter().chain(missing) {
        let left = wait.checked_sub(begun.elapsed()).filter(|left| !left.is_zero());
        let left = left.ok_or("the time for vectors is over")?;
        let numbers = call.outside.of_record(left, part).await?;
        let name = if piece == 0 { &model } else { &of_pieces };
        let given = [(piece, name.as_str(), &numbers[..])];
        writes::vectors(call.db, id, text, &given).await.map_err(store)?;
    }
    Ok(())
}

/// The answer of a save of the record `key`, with its vectors made first.
async fn saved<D: Db, O: Outside>(call: &Call<'_, D, O>, mut said: String, key: &str, text: &str) -> Value {
    if vectors(call, key, text).await {
        return reply::tool_record(&said, key);
    }
    said.push_str(VECTOR_LATER);
    let mut answer = reply::tool_record(&said, key);
    answer["structuredContent"]["vector"] = json!("later");
    answer
}

/// A record as a save names it, before the store has it.
struct Draft<'a> {
    etype: EntityType,
    text: &'a str,
    subject: String,
    relation: String,
    source: &'a str,
    confidence: f32,
    extra: Value,
}

impl Draft<'_> {
    /// Whether a save of it replaces the live record with its subject and
    /// relation.
    fn keyed(&self) -> bool {
        matches!(self.etype, EntityType::CurrentState | EntityType::ProjectState)
            && !self.subject.is_empty()
            && !self.relation.is_empty()
    }
}

/// Save `draft`, as a live record or as a candidate. The answer is its key and
/// the keys of what it replaced.
async fn put<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    draft: &Draft<'_>,
    candidate: bool,
) -> Result<(String, Vec<String>), Refusal> {
    let etype = draft.etype.as_str();
    let id = record::id_for(call.scope, etype, draft.text);
    let mut extra = draft.extra.clone();
    let (kind, skey) = if candidate {
        extra["resolution"] = json!("open");
        (format!("{CANDIDATE}{etype}"), String::new())
    } else {
        let skey = sqlstore::skey_of(call.scope, etype, &draft.subject, &draft.relation);
        (etype.to_string(), skey)
    };
    extra["decay_exempt"] = json!(draft.etype.decay_exempt());
    let extra = extra.to_string();
    let new = NewFact {
        id: &id,
        scope: call.scope,
        kind: &kind,
        text: draft.text,
        subject: &draft.subject,
        relation: &draft.relation,
        skey: &skey,
        concerns: "",
        source: draft.source,
        as_of: call.now,
        confidence: f64::from(draft.confidence),
        extra: &extra,
        older: &[],
    };
    let judge = |touched: &[sqlstore::Touched]| guard::save(call.asker(), touched);
    let done = writes::first(call.db, &new, &call.line(""), judge).await;
    let replaced = match done.map_err(|f| failed(guard::Act::Save, "nothing was saved", f))? {
        Saved::New { replaced, .. } | Saved::Back { replaced, .. } => replaced,
        Saved::Same => Vec::new(),
    };
    Ok((id, replaced))
}

/// A list as the store carries it.
fn joined(list: Option<&Vec<String>>) -> Option<String> {
    list.map(|list| list.join("|"))
}

/// A field that is kept only when it says something.
fn said_something(field: Option<&String>) -> Option<&String> {
    field.filter(|s| !s.trim().is_empty())
}

async fn remember<D: Db, O: Outside>(call: &Call<'_, D, O>, a: RememberArgs) -> Answer {
    a.validate()?;
    let extra = json!({
        "source_ref": a.source_ref,
        "commit_sha": a.commit_sha,
        "repo": a.repo,
        "paths": joined(a.paths.as_ref()),
        "entities": joined(a.entities.as_ref()),
        "derived_from": joined(a.derived_from.as_ref()),
        "supersedes": a.supersedes,
        "route": a.route,
        "rationale": said_something(a.rationale.as_ref()),
        "root_cause": said_something(a.root_cause.as_ref()),
        "transformation": a.transformation.as_deref().unwrap_or("verbatim"),
    });
    let draft = Draft {
        etype: a.entity_type,
        text: &a.text,
        subject: a.subject.as_deref().map(record::normalize).unwrap_or_default(),
        relation: a.relation.as_deref().map(record::normalize).unwrap_or_default(),
        source: a.source.as_deref().unwrap_or(""),
        confidence: a.confidence.unwrap_or(1.0),
        extra,
    };
    let keyed = draft.keyed();
    if let Err(code) = guard::target(a.route.as_deref(), a.supersedes.as_deref(), keyed) {
        return Err(call.refuse(guard::Act::Save, "", code).await);
    }
    let (scope, etype) = (call.scope, draft.etype.as_str());
    let (subject, relation) = (&draft.subject, &draft.relation);
    if keyed {
        // An invariant is replaced by a person's decision only: what would have
        // taken its place waits as a candidate, and the invariant stays.
        let own = record::id_for(scope, etype, draft.text);
        let held = sqlstore::invariant_about(call.db, scope, subject, relation, &own).await;
        if let Some(invariant) = held.map_err(|f| failed(guard::Act::Save, "nothing was saved", f))? {
            let (key, _) = put(call, &draft, true).await?;
            let said = format!(
                "review required: the invariant {invariant} speaks of this subject and relation, so the new record \
                 was stored as a candidate, hidden from recall, and the invariant stays. scope={scope} key={key}"
            );
            return Ok(saved(call, said, &key, draft.text).await);
        }
    }
    let (key, replaced) = put(call, &draft, false).await?;
    let exempt = draft.etype.decay_exempt();
    let mut said = format!("stored — scope={scope} type={etype} key={key} decay_exempt={exempt}");
    if keyed {
        said.push_str(&format!(" keyed=({subject}|{relation}) superseded={}", replaced.len()));
    }
    Ok(saved(call, said, &key, draft.text).await)
}

async fn distill<D: Db, O: Outside>(call: &Call<'_, D, O>, a: DistillCandidateArgs) -> Answer {
    a.validate()?;
    let extra = json!({
        // The words that back the claim, for the one who decides.
        "source_ref": format!("evidence: {}", a.evidence),
        "entities": joined(a.entities.as_ref()),
        "derived_from": a.derived_from.join("|"),
        "supersedes": a.supersedes,
        "route": a.route,
        "rationale": said_something(a.rationale.as_ref()),
        "root_cause": said_something(a.root_cause.as_ref()),
        "transformation": a.transformation.as_deref().unwrap_or("distilled"),
    });
    let draft = Draft {
        etype: a.entity_type,
        text: &a.text,
        subject: a.subject.as_deref().map(record::normalize).unwrap_or_default(),
        relation: a.relation.as_deref().map(record::normalize).unwrap_or_default(),
        source: "distiller",
        confidence: a.confidence,
        extra,
    };
    let (key, _) = put(call, &draft, true).await?;
    let said = format!(
        "candidate queued — scope={} type={} route={} key={key} derived_from={} (hidden from recall and the brief until \
         memory_promote makes it live)",
        call.scope,
        draft.etype.as_str(),
        a.route,
        a.derived_from.join("|")
    );
    Ok(saved(call, said, &key, draft.text).await)
}

async fn ingest<D: Db, O: Outside>(call: &Call<'_, D, O>, a: EpisodeArgs) -> Answer {
    a.validate()?;
    if a.text.trim().is_empty() {
        return Err(String::from("episode text empty").into());
    }
    let (scope, session) = (call.scope, a.session_id.as_str());
    let id = record::episode_id_for(scope, session, &a.text);
    let judge = |touched: &[sqlstore::Touched]| guard::save(call.asker(), touched);
    let done = writes::episode(
        call.db,
        &id,
        scope,
        session,
        a.created_at,
        &a.text,
        &call.line(""),
        judge,
    )
    .await;
    match done {
        Ok(_) => {}
        // A session is sent again and again as it grows. A turn that was deleted
        // is passed over, so that the rest of its session still arrives.
        Err(Fault::Refused(sqlstore::HIDDEN_RECORD)) => {
            return Ok(reply::tool_text(&format!(
                "episode passed over, it was deleted — scope={scope} session={session} key={id}"
            )));
        }
        Err(f) => return Err(failed(guard::Act::Save, "nothing was saved", f)),
    }
    let said = format!("episode stored — scope={scope} session={session} key={id}");
    Ok(saved(call, said, &id, &a.text).await)
}

/// The answer for a key that holds no record. The rights are asked all the same,
/// as for a record of the caller's own.
async fn none_at<D: Db, O: Outside>(
    call: &Call<'_, D, O>,
    act: guard::Act,
    key: &str,
    judged: guard::Judged,
) -> Answer {
    match judged {
        Ok(()) => Ok(reply::tool_text(&format!(
            "no memory found for key={key} in scope={}: nothing was changed",
            call.scope
        ))),
        Err(code) => Err(call.refuse(act, key, code).await),
    }
}

async fn delete<D: Db, O: Outside>(call: &Call<'_, D, O>, a: DeleteArgs) -> Answer {
    let (act, key, scope, who) = (guard::Act::Delete, a.key.as_str(), call.scope, call.who);
    let why = reason(call, act, key, a.reason.as_deref().unwrap_or("")).await?;
    let failed = |f| failed(act, "nothing was deleted", f);
    let before = sqlstore::fact(call.db, key).await.map_err(failed)?;
    let judge = |t: &sqlstore::Touched| guard::delete(call.asker(), key, Some(t), &why);
    match writes::mark(call.db, true, key, &call.line(&why), judge)
        .await
        .map_err(failed)?
    {
        None => none_at(call, act, key, guard::delete(call.asker(), key, None, &why)).await,
        Some(Done::Already) => Ok(reply::tool_text(&format!(
            "already deleted — scope={scope} key={key} (kept, hidden from every read)"
        ))),
        Some(Done::Now) => {
            let was: String = before
                .map(|f| f.text.chars().take(WAS_CHARS).collect())
                .unwrap_or_default();
            let said = format!("deleted — scope={scope} key={key} by={who} (kept, hidden from every read; was: {was})");
            Ok(reply::tool_record(&said, key))
        }
    }
}

async fn restore<D: Db, O: Outside>(call: &Call<'_, D, O>, a: DeleteArgs) -> Answer {
    let (act, key, scope, now) = (guard::Act::Restore, a.key.as_str(), call.scope, call.now);
    let why = reason(call, act, key, a.reason.as_deref().unwrap_or("")).await?;
    let judge = |t: &sqlstore::Touched| guard::restore(call.asker(), key, Some(t), &why, now);
    let done = writes::mark(call.db, false, key, &call.line(&why), judge).await;
    match done.map_err(|f| failed(act, "nothing was brought back", f))? {
        None => none_at(call, act, key, guard::restore(call.asker(), key, None, &why, now)).await,
        Some(Done::Already) => Ok(reply::tool_text(&format!(
            "no deleted memory found for key={key} in scope={scope}: it is not deleted"
        ))),
        Some(Done::Now) => {
            let said = format!("brought back — scope={scope} key={key} by={}", call.who);
            Ok(reply::tool_record(&said, key))
        }
    }
}

async fn remove<D: Db, O: Outside>(call: &Call<'_, D, O>, a: DeleteArgs) -> Answer {
    let (act, key, scope) = (guard::Act::Purge, a.key.as_str(), call.scope);
    let why = reason(call, act, key, a.reason.as_deref().unwrap_or("")).await?;
    if why.is_empty() {
        return Err(String::from("a purge needs a reason: nothing was purged").into());
    }
    let failed = |f| failed(act, "nothing was purged", f);
    // The store does not ask about a record it no longer holds, so the rights
    // are asked here first.
    if sqlstore::fact(call.db, key).await.map_err(failed)?.is_none()
        && let Err(code) = guard::purge(call.asker(), key, None, &why)
    {
        return Err(call.refuse(act, key, code).await);
    }
    let judge = |t: &sqlstore::Touched| guard::purge(call.asker(), key, Some(t), &why);
    let gone = purge::purge(call.db, key, &call.line(&why), judge)
        .await
        .map_err(failed)?;
    let what = match gone.done {
        Done::Now => "purged",
        Done::Already => "purged before",
    };
    let file = if gone.cleared {
        "the store's file was written anew"
    } else {
        "the store's file was NOT written anew: send the same call again"
    };
    let said = format!("{what} — scope={scope} key={key} by={}: {file}", call.who);
    Ok(reply::tool_record(&said, key))
}

async fn promote<D: Db, O: Outside>(call: &Call<'_, D, O>, a: PromoteArgs) -> Answer {
    let (act, key, scope) = (guard::Act::Promote, a.key.as_str(), call.scope);
    if let Err(code) = guard::curate(call.asker()) {
        return Err(call.refuse(guard::Act::Curate, key, code).await);
    }
    a.validate()?;
    let why = reason(call, act, key, a.reason.as_deref().unwrap_or("")).await?;
    let failed = |f| failed(act, "nothing was promoted", f);
    let candidate = sqlstore::fact(call.db, key).await.map_err(failed)?;
    let candidate = candidate.map(|f| sqlstore::touched(&f, Part::Target));
    let by = Promotion {
        run_id: &a.run_id,
        gate: &a.gate,
        lineage: a.merge_derived_from.as_deref().unwrap_or(&[]),
        older: &[],
    };
    let judge = |older: &[sqlstore::Touched]| match &candidate {
        Some(candidate) => guard::retire(call.asker(), candidate, older, &why),
        None => Ok(()),
    };
    let done = writes::promote(call.db, key, &by, &call.line(&why), judge).await;
    let Some(replaced) = done.map_err(failed)? else {
        return none_at(call, act, key, Ok(())).await;
    };
    let said = format!(
        "promoted — scope={scope} key={key} run={} superseded={}",
        a.run_id,
        replaced.join("|")
    );
    Ok(reply::tool_record(&said, key))
}

async fn resolve<D: Db, O: Outside>(call: &Call<'_, D, O>, a: ResolveArgs) -> Answer {
    let (act, key, scope) = (guard::Act::Curate, a.key.as_str(), call.scope);
    if let Err(code) = guard::curate(call.asker()) {
        return Err(call.refuse(act, key, code).await);
    }
    a.validate()?;
    let why = reason(call, act, key, &a.reason).await?;
    let how = Closing {
        run_id: &a.run_id,
        resolution: &a.resolution,
        reason: &why,
        duplicate_of: a.duplicate_of.as_deref().unwrap_or(""),
    };
    let done = writes::resolve(call.db, key, &how, &call.line(&why)).await;
    if !done.map_err(|f| failed(act, "nothing was resolved", f))? {
        return none_at(call, act, key, Ok(())).await;
    }
    let said = format!("resolved — scope={scope} key={key} resolution={}", a.resolution);
    Ok(reply::tool_record(&said, key))
}

async fn rollback<D: Db, O: Outside>(call: &Call<'_, D, O>, a: RollbackArgs) -> Answer {
    let (act, scope) = (guard::Act::Curate, call.scope);
    if let Err(code) = guard::curate(call.asker()) {
        return Err(call.refuse(act, "", code).await);
    }
    a.validate()?;
    let why = reason(call, act, "", &a.reason).await?;
    let failed = |f| failed(act, "the rollback stopped", f);
    let run = a.run_id.as_deref().unwrap_or("");
    let targets = match &a.key {
        Some(key) => vec![key.clone()],
        None => sqlstore::promoted_by_run(call.db, scope, run).await.map_err(failed)?,
    };
    let (mut done, mut back, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    for id in &targets {
        match writes::rollback(call.db, id, &call.line(&why), |_| Ok(())).await {
            Ok(Some(restored)) => {
                done.push(id.as_str());
                back.extend(restored);
            }
            Ok(None) => skipped.push(format!("{id} ({})", sqlstore::NO_SUCH_RECORD)),
            Err(Fault::Refused(code)) => skipped.push(format!("{id} ({code})")),
            Err(f) => return Err(failed(f)),
        }
    }
    let skipped = match skipped.is_empty() {
        true => String::from("none"),
        false => skipped.join(", "),
    };
    let said = format!(
        "rolled back {} promotion(s) in scope={scope}: {} | restored {} superseded record(s): {} | skipped: {skipped}",
        done.len(),
        done.join(", "),
        back.len(),
        back.join(", ")
    );
    if done.is_empty() {
        return Ok(reply::tool_text(&said));
    }
    let key = a.key.clone().unwrap_or_else(|| format!("run:{run}"));
    Ok(reply::tool_record(&said, &key))
}

/// The index of a note. Its author is the caller: nobody indexes for another.
async fn index<D: Db, O: Outside>(call: &Call<'_, D, O>, a: artifacts::ArtifactPutArgs) -> Answer {
    a.validate()?;
    let done = artifacts::put(call.db, call.who, &a, call.now).await;
    let put = done.map_err(|f| failed(guard::Act::Save, "nothing was indexed", f))?;
    let said = format!(
        "indexed — scope={} agent={} path={} ({})",
        call.scope,
        call.who,
        a.path,
        put.as_str()
    );
    Ok(match put {
        artifacts::Put::Unchanged => reply::tool_text(&said),
        _ => reply::tool_record(&said, &a.path),
    })
}
