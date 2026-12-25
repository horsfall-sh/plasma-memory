// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Plasma Memory: a shared memory for software agents, served as MCP over
//! HTTP. This file is the door and the gate; the tools are in [`acts`] (what
//! changes the store) and [`reads`].
//!
//! Every call goes the same way: whose token it is, whether the tool and the
//! scope are there, what the rights rows say, whether what it would store looks
//! like a secret, and only then the tool.

// The tools/list json! literal in `tools` outgrows the default limit of 128.
#![recursion_limit = "512"]

mod acts;
#[cfg(test)] // the store's own function, for the SQLite of the tests
#[path = "../../store/src/alike.rs"]
mod alike;
mod artifacts;
mod brief;
mod checkdoor;
mod config;
mod embedder;
mod guard;
mod nearest;
mod ontology;
mod pack;
mod pieces;
mod purge;
mod rank;
mod ranking;
mod reads;
mod record;
mod reply;
mod rights;
mod secretscan;
mod settings;
mod spindb;
mod sqlstore;
mod statements;
mod tools;
mod tripwire;
mod writes;

use config::Config;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use reply::{Reply, json_resp, resp, rpc_error, said, settings_error};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use settings::Outside;
use spin_sdk::http::{IntoResponse, Method, Request, StatusCode};
use spin_sdk::http_service;
use sqlstore::{Db, Line};

const PROTOCOL_VERSION: &str = "2024-11-05";
/// The most a request may hold.
const MAX_BODY_BYTES: usize = 1 << 20;
/// The most records one recall gives.
pub(crate) const RECALL_MAX: usize = 50;
/// The most characters the records of one recall are, together.
pub(crate) const RECALL_BODY_CHARS: usize = 6000;

pub(crate) const CODE_CALL_TIMEOUT: &str = "call_timeout";
pub(crate) const CODE_EFFECT_UNKNOWN: &str = "effect_unknown";

/// Why a call was not answered: the words, and a code a program may read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub code: Option<&'static str>,
    pub message: String,
}

impl From<String> for Refusal {
    fn from(message: String) -> Refusal {
        Refusal { code: None, message }
    }
}

/// One call that the gate let through.
pub(crate) struct Call<'a, D: Db, O: Outside> {
    pub db: &'a D,
    pub outside: &'a O,
    pub rows: &'a rights::Rows,
    /// Whose token it was.
    pub who: &'a str,
    /// An open scope.
    pub scope: &'a str,
    pub now: i64,
}

impl<D: Db, O: Outside> Call<'_, D, O> {
    pub fn asker(&self) -> guard::Asker<'_> {
        guard::Asker {
            rows: self.rows,
            who: self.who,
            scope: self.scope,
        }
    }

    /// The audit line of an act of this caller.
    pub fn line<'l>(&'l self, why: &'l str) -> Line<'l> {
        Line {
            at: self.now,
            who: self.who,
            proof: guard::PROOF,
            kid: "",
            door: "token",
            ledger_id: "",
            why,
        }
    }

    /// Write the line of a refusal and say it. `id` is the record it was
    /// about, `""` for none.
    pub async fn refuse(&self, act: guard::Act, id: &str, code: &'static str) -> Refusal {
        // `id` may be what the caller typed: only a key of this scope is written.
        let id = guard::shown_key(self.scope, id);
        match sqlstore::refused(self.db, &self.line(""), id, code).await {
            Ok(()) => Refusal {
                code: Some(code),
                message: guard::say(act, code),
            },
            Err(f) => reply::fault("refused, and no line of it could be written", &f).into(),
        }
    }
}

/// The arguments of a tool, or why they are not taken.
pub(crate) fn read_args<T: DeserializeOwned>(args: Value) -> Result<T, Refusal> {
    serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}").into())
}

pub(crate) fn now_secs() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

#[http_service]
async fn handle(req: Request) -> impl IntoResponse {
    let path = req.uri().path().to_string();
    let is_post = *req.method() == Method::POST;
    // The door of the nightly check does not exist unless a setting opens it.
    if path == checkdoor::PATH && is_post {
        let header = req.headers().get_all(checkdoor::HEADER);
        let shown: Vec<Option<String>> = header.iter().map(|h| h.to_str().ok().map(str::to_string)).collect();
        let answer = checkdoor::answer(req, &shown).await;
        return answer.unwrap_or_else(|| said(StatusCode::NOT_FOUND, "not found"));
    }
    if path != "/mcp" {
        return said(StatusCode::NOT_FOUND, "not found");
    }
    if !is_post {
        return said(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let config = match Config::read() {
        Ok(c) => c,
        Err(e) => return settings_error(&e),
    };
    // One `Authorization` header and no more: of two, neither is picked.
    let mut shown = req.headers().get_all("authorization").iter();
    let token = match (shown.next(), shown.next()) {
        (Some(one), None) => one.to_str().ok().and_then(|v| v.strip_prefix("Bearer ")),
        _ => None,
    };
    let Some(who) = token.and_then(|t| config.callers.of(t)).map(str::to_string) else {
        return said(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    // Read no further than the limit: a longer body is never held whole.
    let body = match Limited::new(req.into_body(), MAX_BODY_BYTES).collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) if e.is::<LengthLimitError>() => {
            return said(StatusCode::PAYLOAD_TOO_LARGE, "body too large");
        }
        Err(_) => return said(StatusCode::BAD_REQUEST, "body read error"),
    };
    serve(body.as_ref(), &config, &who).await
}

async fn serve(body: &[u8], config: &Config, who: &str) -> Reply {
    let rpc: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return json_resp(&rpc_error(&Value::Null, -32700, "parse error")),
    };
    let id = rpc.get("id").cloned().unwrap_or(Value::Null);
    let method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
    let params = rpc.get("params").cloned().unwrap_or_else(|| json!({}));
    // A notification carries no id and wants no result.
    if method.starts_with("notifications/") {
        return resp(StatusCode::ACCEPTED, "application/json", "{}".into());
    }
    let result: Result<Value, Refusal> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "plasma-memory", "version": env!("CARGO_PKG_VERSION") }
        })),
        "tools/list" => Ok(tools::list(&config.scopes.names())),
        "tools/call" => call_in_time(&params, config, who).await,
        _ => Err(format!("method not found: {method}").into()),
    };
    match result {
        Ok(r) => json_resp(&json!({ "jsonrpc": "2.0", "id": id, "result": r })),
        Err(e) => {
            let mut answer = rpc_error(&id, -32603, &e.message);
            if let Some(code) = e.code {
                answer["error"]["data"] = json!({ "code": code });
            }
            json_resp(&answer)
        }
    }
}

/// A call has a time limit; a write has twice that of a read.
async fn call_in_time(params: &Value, config: &Config, who: &str) -> Result<Value, Refusal> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let writes = guard::writes(name);
    let wait = settings::CALL_WAIT.now().await * if writes { 2 } else { 1 };
    match settings::within(tools_call(params, config, who), spin_sdk::time::sleep(wait)).await {
        Some(done) => done,
        None => Err(out_of_time(writes, wait.as_millis())),
    }
}

/// The answer to a call that was dropped at the end of its time.
fn out_of_time(writes: bool, ms: u128) -> Refusal {
    let message = if writes {
        format!(
            "no answer within {ms} ms: the write may have been made or not. The same save can be sent again as it is; \
             before any other write is sent again, look at the record"
        )
    } else {
        format!("no answer within {ms} ms: nothing was read; ask again")
    };
    eprintln!("call: {message}");
    Refusal {
        code: Some(if writes { CODE_EFFECT_UNKNOWN } else { CODE_CALL_TIMEOUT }),
        message,
    }
}

async fn tools_call(params: &Value, config: &Config, who: &str) -> Result<Value, Refusal> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    // Its own copy: `args` goes on to the gate whole.
    let asked = args.get("scope").and_then(Value::as_str).unwrap_or("").to_owned();
    let db = spindb::SpinDb::open()
        .await
        .map_err(|f| reply::fault("nothing was done", &f))?;
    sqlstore::init(&db)
        .await
        .map_err(|f| reply::fault("nothing was done", &f))?;
    gate(&db, &settings::Live, config, who, name, &asked, args, now_secs()).await
}

/// Everything that is asked of a call before its tool runs, and then the tool.
// Each argument is one thing a call is judged or run by; a test sets them all.
#[allow(clippy::too_many_arguments)]
async fn gate<D: Db, O: Outside>(
    db: &D,
    outside: &O,
    config: &Config,
    who: &str,
    name: &str,
    asked: &str,
    args: Value,
    now: i64,
) -> Result<Value, Refusal> {
    let mut call = Call {
        db,
        outside,
        rows: &config.rights,
        who,
        scope: "",
        now,
    };
    // The scope is judged here and nowhere after: it is there and open, or
    // nothing runs.
    call.scope = match config.scopes.open(asked) {
        Ok(s) => s.as_str(),
        Err(e) => return Err(e.into()),
    };
    if let Err(code) = guard::admit(call.asker(), name) {
        return Err(call.refuse(guard::Act::Admit, "", code).await);
    }
    if let Err(found) = guard::clean(name, &args) {
        sqlstore::refused(db, &call.line(""), "", guard::CODE_SECRET)
            .await
            .map_err(|f| reply::fault("refused, and no line of it could be written", &f))?;
        return Err(Refusal {
            code: Some(guard::CODE_SECRET),
            message: found.told(),
        });
    }
    if guard::writes(name) {
        acts::run(&call, name, args).await
    } else {
        reads::run(&call, name, args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_that_ran_out_of_time_says_that_it_may_have_been_made() {
        let w = out_of_time(true, 20_000);
        assert_eq!(w.code, Some(CODE_EFFECT_UNKNOWN));
        assert!(w.message.contains("may have been made or not"));
        let r = out_of_time(false, 10_000);
        assert_eq!(r.code, Some(CODE_CALL_TIMEOUT));
        assert!(r.message.contains("nothing was read"));
    }

    #[test]
    fn the_line_of_a_refusal_holds_no_key_but_one_of_the_scope() {
        use crate::sqlstore::tests::{lines, run, store};
        let (lite, rows) = (store(), guard::tests::rows());
        let call = Call {
            db: &lite,
            outside: &settings::Live,
            rows: &rows,
            who: "ada",
            scope: "garden",
            now: 7,
        };
        for key in ["mem:garden:00a1", "what a caller typed"] {
            run(call.refuse(guard::Act::Delete, key, rights::CODE_NO_ROW));
        }
        let ids: Vec<String> = lines(&lite).into_iter().map(|l| l.id).collect();
        assert_eq!(ids, ["mem:garden:00a1", ""]);
    }
}
