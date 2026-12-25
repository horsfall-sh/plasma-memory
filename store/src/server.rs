// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall
// Some lines adapted from plasma-core 99946d81,
// store/plasma-core-store-server/src/lib.rs, changed 2026-12.

//! Requests to answers: the caller's token, the open transactions, and the
//! listed statements. One caller (the memory service) and one file.
//!
//! The shape of the streams follows plasma-core 99946d81,
//! store/plasma-core-store-server (AGPL-3.0-only): a connection is kept between
//! two requests only while it holds a transaction, under a random name (the
//! baton) that changes with every answer.

use crate::http::Response;
use crate::statements::{FILE_ROOM, FTS_MERGE};
use crate::wire::{
    Batch, BatchResult, Col, Cond, CursorEntry, CursorHead, CursorReq, Error, PipelineReq, PipelineResp, Stmt,
    StmtResult, StreamReq, StreamResp, StreamResult, Value,
};
use crate::{Fault, Key, allowed, backup, file};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, ErrorCode, params_from_iter};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// The shortest token accepted.
pub const TOKEN_MIN: usize = 32;

/// The bounds on one request and on what is held.
pub mod limits {
    use std::time::Duration;

    /// A request body.
    pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
    /// Request headers, together.
    pub const MAX_HEADER_BYTES: usize = 8 * 1024;
    /// One statement. The longest listed one is under 2 KiB.
    pub const MAX_SQL_BYTES: usize = 16 * 1024;
    /// Requests in a pipeline, and steps in one batch of it.
    pub const MAX_BATCH_STEPS: usize = 32;
    /// Rows in one answer.
    pub const MAX_ROWS: usize = 50_000;
    /// Transactions held between requests.
    pub const MAX_STREAMS: usize = 16;
    /// Connections served at once.
    pub const MAX_CONNECTIONS: usize = 64;
    /// How long a request may take to arrive, the wait for it included, and how
    /// long one write may stand still.
    pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
    /// How long a transaction waits for its next request.
    pub const STREAM_IDLE: Duration = Duration::from_secs(30);
    /// How often idle transactions and the stop flag are looked at.
    pub const TICK: Duration = Duration::from_millis(100);
    /// How long a stopping server waits for requests in flight.
    pub const DRAIN: Duration = Duration::from_secs(5);
}

struct Parked {
    conn: Connection,
    since: Instant,
}

/// The second door: a copy of the file, for the backup job alone.
struct Copies {
    /// SHA-256 of the backup job's own token.
    token: [u8; 32],
    /// The file itself, opened once (see [`backup::take`]).
    raw: File,
    held: Mutex<Option<(File, backup::Made)>>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PartReq {
    at: u64,
}

pub struct Server {
    path: PathBuf,
    key: Key,
    /// SHA-256 of the token; the token itself is not kept.
    token: [u8; 32],
    open: Mutex<HashMap<String, Parked>>,
    stopping: AtomicBool,
    /// Held as long as the server, so that the log is not folded into the file
    /// and removed each time the last request ends.
    first: Mutex<Connection>,
    copies: Option<Copies>,
}

impl Server {
    /// Check the whole file and get ready. `token` is the text of the token
    /// file: at least 32 printable characters and at most one newline.
    pub fn open(path: &Path, key: Key, token: &str) -> Result<Server, Fault> {
        let token = token_digest(token)?;
        let first = file::open(path, &key)?;
        Ok(Server {
            path: path.to_path_buf(),
            key,
            token,
            open: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
            first: Mutex::new(first),
            copies: None,
        })
    }

    /// Give out copies of the file too, to the holder of this other token. The
    /// two tokens open nothing of each other's.
    pub fn with_backup(mut self, token: &str) -> Result<Server, Fault> {
        let token = token_digest(token)?;
        if token == self.token {
            return Err(Fault::TokenShape);
        }
        backup::clear(&self.path)?;
        self.copies = Some(Copies {
            token,
            raw: File::open(&self.path).map_err(|_| Fault::Unreadable)?,
            held: Mutex::new(None),
        });
        Ok(self)
    }

    /// Whether this `Authorization` header carries the token. Hashes are
    /// compared, so the time taken says nothing about the token's characters.
    pub fn admits(&self, authorization: Option<&str>) -> bool {
        authorization
            .and_then(|header| header.strip_prefix("Bearer "))
            .is_some_and(|sent| digest(sent) == self.token)
    }

    /// The same for the backup job's token. Without one, nobody is let in.
    pub fn admits_backup(&self, authorization: Option<&str>) -> bool {
        let sent = authorization.and_then(|header| header.strip_prefix("Bearer "));
        match (&self.copies, sent) {
            (Some(copies), Some(sent)) => digest(sent) == copies.token,
            _ => false,
        }
    }

    /// Answer a request of the backup job whose token has been checked: `make` a
    /// copy, give it `part` by part, `drop` it. The bytes are the encrypted
    /// file's own.
    pub fn handle_backup(&self, path: &str, body: &[u8]) -> Response {
        if self.stopping.load(Ordering::Relaxed) {
            return Response::text(503, "stopping");
        }
        let Some(copies) = &self.copies else {
            return Response::text(404, "not found");
        };
        // One caller; a second one at the same time is told so.
        let mut held = match copies.held.try_lock() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(held)) => held.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Response::text(409, "a copy is being made or given");
            }
        };
        match path {
            "/backup/make" => {
                *held = None;
                match backup::take(&self.path, &self.key, &copies.raw) {
                    Ok((file, made)) => {
                        let answer = Response::json(200, &made);
                        *held = Some((file, made));
                        answer
                    }
                    Err(fault) => Response::text(500, fault.code()),
                }
            }
            "/backup/part" => {
                let Ok(req) = serde_json::from_slice::<PartReq>(body) else {
                    return Response::text(400, "malformed request");
                };
                let Some((file, made)) = held.as_ref() else {
                    return Response::text(409, "no copy is held");
                };
                if req.at >= made.bytes {
                    return Response::text(400, "past the end of the copy");
                }
                match backup::part(file, made.bytes, req.at) {
                    Ok(body) => Response {
                        status: 200,
                        content_type: "application/octet-stream",
                        body,
                    },
                    Err(fault) => Response::text(500, fault.code()),
                }
            }
            "/backup/drop" => {
                *held = None;
                match backup::clear(&self.path) {
                    Ok(()) => Response::text(200, "dropped"),
                    Err(fault) => Response::text(500, fault.code()),
                }
            }
            _ => Response::text(404, "not found"),
        }
    }

    /// Answer a request whose token has been checked.
    pub fn handle(&self, path: &str, body: &[u8]) -> Response {
        if self.stopping.load(Ordering::Relaxed) {
            return Response::text(503, "stopping");
        }
        match path {
            "/v3/pipeline" => self.pipeline(body),
            "/v3/cursor" => self.cursor(body),
            _ => Response::text(404, "not found"),
        }
    }

    /// Drop, and so roll back, each transaction idle for longer than `idle`.
    /// Returns how many.
    pub fn sweep(&self, idle: Duration) -> usize {
        let mut open = self.table();
        let before = open.len();
        open.retain(|_, parked| parked.since.elapsed() <= idle);
        before - open.len()
    }

    /// Refuse new requests and roll back what is held.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.table().clear();
    }

    /// Fold the log into the file, on the way out.
    pub fn checkpoint(&self) -> Result<(), Fault> {
        let first = self.first.lock().unwrap_or_else(PoisonError::into_inner);
        file::checkpoint(&first)
    }

    fn table(&self) -> MutexGuard<'_, HashMap<String, Parked>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The connection a baton names, taken out of the table, or a new one.
    fn resume(&self, baton: Option<&str>) -> Result<Connection, Error> {
        match baton {
            Some(baton) => self
                .table()
                .remove(baton)
                .map(|parked| parked.conn)
                .ok_or_else(|| refused("unknown or expired stream")),
            None => file::connect(&self.path, &self.key).map_err(|f| Error::new("SQLITE_CANTOPEN", f.code())),
        }
    }

    /// Keep the connection only if it holds a transaction. A connection that
    /// is dropped here rolls back whatever it held.
    fn park(&self, conn: Connection) -> Result<Option<String>, Error> {
        if conn.is_autocommit() {
            return Ok(None);
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|_| refused("no randomness for a stream"))?;
        let baton = URL_SAFE_NO_PAD.encode(raw);
        let mut open = self.table();
        if open.len() >= limits::MAX_STREAMS || self.stopping.load(Ordering::Relaxed) {
            return Err(refused("too many open streams"));
        }
        let since = Instant::now();
        open.insert(baton.clone(), Parked { conn, since });
        Ok(Some(baton))
    }

    fn cursor(&self, body: &[u8]) -> Response {
        let Ok(req) = serde_json::from_slice::<CursorReq>(body) else {
            return Response::text(400, "malformed request");
        };
        // The client sends exactly one statement, with no condition.
        let [step] = req.batch.steps.as_slice() else {
            return failed("a cursor batch must hold exactly one statement");
        };
        if step.condition.is_some() || req.batch.replication_index.is_some() {
            return failed("a condition or replication is not served");
        }
        let conn = match self.resume(req.baton.as_deref()) {
            Ok(conn) => conn,
            Err(e) => return failed(&e.message),
        };
        let entries = match run(&conn, &step.stmt) {
            Ok((cols, rows)) => {
                let mut out = vec![CursorEntry::StepBegin { step: 0, cols }];
                out.extend(rows.into_iter().map(|row| CursorEntry::Row { row }));
                out.push(CursorEntry::StepEnd {
                    affected_row_count: 0,
                    last_inserted_rowid: None,
                });
                out
            }
            // A statement's error is an entry in a 200 answer.
            Err(error) => vec![
                CursorEntry::StepBegin {
                    step: 0,
                    cols: Vec::new(),
                },
                CursorEntry::StepError { step: 0, error },
            ],
        };
        match self.park(conn) {
            Ok(baton) => cursor_answer(baton, &entries),
            Err(e) => failed(&e.message),
        }
    }

    fn pipeline(&self, body: &[u8]) -> Response {
        let Ok(req) = serde_json::from_slice::<PipelineReq>(body) else {
            return Response::text(400, "malformed request");
        };
        if req.requests.is_empty() || req.requests.len() > limits::MAX_BATCH_STEPS {
            return one_error(refused("no requests, or too many"));
        }
        let conn = match self.resume(req.baton.as_deref()) {
            Ok(conn) => conn,
            Err(e) => return one_error(e),
        };
        let mut results = Vec::with_capacity(req.requests.len());
        let mut closed = false;
        for request in &req.requests {
            if closed {
                let error = refused("the stream was closed by an earlier request");
                results.push(StreamResult::Error { error });
                continue;
            }
            results.push(match request {
                StreamReq::Batch { batch } => match run_batch(&conn, batch) {
                    Ok(result) => StreamResult::Ok {
                        response: StreamResp::Batch { result },
                    },
                    Err(error) => StreamResult::Error { error },
                },
                StreamReq::GetAutocommit {} => StreamResult::Ok {
                    response: StreamResp::GetAutocommit {
                        is_autocommit: conn.is_autocommit(),
                    },
                },
                StreamReq::Close {} => {
                    closed = true;
                    StreamResult::Ok {
                        response: StreamResp::Close {},
                    }
                }
            });
        }
        let parked = if closed {
            drop(conn);
            Ok(None)
        } else {
            self.park(conn)
        };
        match parked {
            Ok(baton) => Response::json(
                200,
                &PipelineResp {
                    baton,
                    base_url: None,
                    results,
                },
            ),
            Err(e) => one_error(e),
        }
    }
}

fn digest(text: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&Sha256::digest(text.as_bytes()));
    out
}

/// The digest of the text of a token file: at least 32 printable characters and
/// at most one newline.
fn token_digest(text: &str) -> Result<[u8; 32], Fault> {
    let token = text.strip_suffix('\n').unwrap_or(text);
    if token.len() < TOKEN_MIN || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::TokenShape);
    }
    Ok(digest(token))
}

fn refused(why: &str) -> Error {
    Error::new("MEMSTORE_REFUSED", why)
}

/// The engine's error as the client reads it. It goes back to the one caller,
/// who sent the values, and is never logged here.
fn engine(e: rusqlite::Error) -> Error {
    let code = match &e {
        rusqlite::Error::SqliteFailure(inner, _) => match inner.code {
            ErrorCode::ConstraintViolation => "SQLITE_CONSTRAINT",
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => "SQLITE_BUSY",
            ErrorCode::ReadOnly => "SQLITE_READONLY",
            ErrorCode::DiskFull => "SQLITE_FULL",
            ErrorCode::NotADatabase => "SQLITE_NOTADB",
            _ => "SQLITE_ERROR",
        },
        _ => "SQLITE_ERROR",
    };
    Error::new(code, e.to_string())
}

fn to_sql(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::Null,
        Value::Integer(i) => Sql::Integer(*i),
        Value::Float(f) => Sql::Real(*f),
        Value::Text(s) => Sql::Text(s.clone()),
        Value::Blob(b) => Sql::Blob(b.clone()),
    }
}

fn from_sql(value: ValueRef<'_>) -> Result<Value, Error> {
    Ok(match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Integer(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(t) => Value::Text(
            std::str::from_utf8(t)
                .map_err(|_| refused("a stored value is not text"))?
                .to_string(),
        ),
        ValueRef::Blob(b) => Value::Blob(b.to_vec()),
    })
}

type Ran = (Vec<Col>, Vec<Vec<Value>>);

/// Run the listed statement that the sent one spells. Rows are read to the end
/// whether or not they are wanted: a statement not stepped through has not run.
/// No count of changed rows is worked out: Spin's client reports none.
fn run(conn: &Connection, stmt: &Stmt) -> Result<Ran, Error> {
    if stmt.sql_id.is_some() || !stmt.named_args.is_empty() || stmt.replication_index.is_some() {
        return Err(refused("only a statement with positional values is served"));
    }
    if stmt.sql.len() > limits::MAX_SQL_BYTES {
        return Err(refused("the statement is too long"));
    }
    let Some(sql) = allowed(&stmt.sql) else {
        return Err(refused("the statement is not in the list"));
    };
    let mut prepared = conn.prepare(sql).map_err(engine)?;
    let cols: Vec<Col> = prepared
        .column_names()
        .map(|name| Col {
            name: Some(name.to_string()),
            decltype: None,
        })
        .collect();
    let width = cols.len();
    let wanted = stmt.want_rows != Some(false);
    let mut rows = prepared
        .query(params_from_iter(stmt.args.iter().map(to_sql)))
        .map_err(engine)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(engine)? {
        if !wanted {
            continue;
        }
        if out.len() >= limits::MAX_ROWS {
            return Err(refused("the answer is too large"));
        }
        let mut cells = Vec::with_capacity(width);
        for i in 0..width {
            cells.push(from_sql(row.get_ref(i).map_err(engine)?)?);
        }
        out.push(cells);
    }
    drop(rows);
    drop(prepared);
    // The end of a purge. No statement of the client's can ask for this one.
    if sql == FTS_MERGE {
        file::rewrite(conn).map_err(|f| refused(f.code()))?;
    }
    // Only this process knows how much memory it has.
    if sql == FILE_ROOM {
        for row in &mut out {
            row[1] = Value::Integer(file::rewrite_most());
        }
    }
    Ok((cols, out))
}

fn run_batch(conn: &Connection, batch: &Batch) -> Result<BatchResult, Error> {
    if batch.replication_index.is_some() || batch.steps.len() > limits::MAX_BATCH_STEPS {
        return Err(refused("replication, or too many steps"));
    }
    let mut step_results: Vec<Option<StmtResult>> = Vec::new();
    let mut step_errors = Vec::new();
    for step in &batch.steps {
        let wanted = match &step.condition {
            None => true,
            Some(Cond::Ok { step: n }) => step_results.get(*n as usize).is_some_and(|result| result.is_some()),
        };
        let (result, error) = if !wanted {
            (None, None)
        } else {
            match run(conn, &step.stmt) {
                Ok((cols, rows)) => (
                    Some(StmtResult {
                        cols,
                        rows,
                        affected_row_count: 0,
                        last_insert_rowid: None,
                        rows_read: 0,
                        rows_written: 0,
                        query_duration_ms: 0.0,
                    }),
                    None,
                ),
                Err(e) => (None, Some(e)),
            }
        };
        step_results.push(result);
        step_errors.push(error);
    }
    Ok(BatchResult {
        step_results,
        step_errors,
    })
}

/// A cursor answer: the baton's line, then one line for each entry.
fn cursor_answer(baton: Option<String>, entries: &[CursorEntry]) -> Response {
    let head = CursorHead { baton, base_url: None };
    let lines = std::iter::once(serde_json::to_string(&head))
        .chain(entries.iter().map(serde_json::to_string))
        .collect::<Result<Vec<_>, _>>();
    match lines {
        Ok(lines) => Response {
            status: 200,
            content_type: "text/plain",
            body: (lines.join("\n") + "\n").into_bytes(),
        },
        Err(_) => Response::text(500, "could not write the answer"),
    }
}

fn failed(why: &str) -> Response {
    let error = why.to_string();
    cursor_answer(None, &[CursorEntry::Error { error }])
}

fn one_error(error: Error) -> Response {
    Response::json(
        200,
        &PipelineResp {
            baton: None,
            base_url: None,
            results: vec![StreamResult::Error { error }],
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statements::{AUDIT_ADD, BEGIN, COMMIT, META_ADD, META_GET, SCHEMA};
    use serde_json::{Value as Json, json};

    /// Made up: not a key or a token of anything.
    fn key() -> Key {
        Key::parse(&"0123456789abcdef".repeat(10)).expect("a made-up key")
    }

    fn token() -> String {
        "made-up-".repeat(5)
    }

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn a_server(name: &str) -> (Dir, Server) {
        let path = std::env::temp_dir().join(format!("memserve-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a directory for the test");
        let dir = Dir(path);
        let path = dir.0.join("memory.db");
        drop(crate::make(&path, &key()).expect("a new file"));
        let server = Server::open(&path, key(), &token()).expect("a server");
        for statement in SCHEMA {
            let (_, lines) = send(&server, None, statement, &[]);
            assert_eq!(lines.last().expect("an entry")["type"], "step_end");
        }
        (dir, server)
    }

    /// One statement as the client sends it: the next baton and the entries.
    fn send(server: &Server, baton: Option<&str>, sql: &str, args: &[&str]) -> (Option<String>, Vec<Json>) {
        let args: Vec<Json> = args.iter().map(|a| json!({"type": "text", "value": a})).collect();
        let body = json!({"baton": baton, "batch": {"steps": [{"condition": null, "stmt": {
            "sql": sql, "args": args, "named_args": [], "want_rows": true,
            "replication_index": null}}], "replication_index": null}});
        let answer = server.handle("/v3/cursor", body.to_string().as_bytes());
        assert_eq!(answer.status, 200);
        let text = String::from_utf8(answer.body).expect("text");
        let mut lines = text
            .lines()
            .map(|line| serde_json::from_str::<Json>(line).expect("a line of JSON"));
        let head = lines.next().expect("the head");
        let baton = head["baton"].as_str().map(str::to_string);
        (baton, lines.collect())
    }

    fn value_of(server: &Server, name: &str) -> Option<String> {
        let (_, lines) = send(server, None, META_GET, &[name]);
        lines
            .iter()
            .find(|line| line["type"] == "row")
            .and_then(|line| line["row"][0]["value"].as_str())
            .map(str::to_string)
    }

    #[test]
    fn a_listed_statement_runs_in_the_client_s_spelling() {
        let (_dir, server) = a_server("spelling");
        let sent = "insert into meta (key, value) values (?1, ?2);";
        assert_eq!(allowed(sent), Some(META_ADD));
        let (baton, _) = send(&server, None, sent, &["a", "one"]);
        assert_eq!(baton, None, "nothing is held outside a transaction");
        assert_eq!(value_of(&server, "a").as_deref(), Some("one"));
    }

    #[test]
    fn a_statement_that_is_not_listed_does_nothing() {
        let (_dir, server) = a_server("unlisted");
        send(&server, None, META_ADD, &["a", "one"]);
        for sql in ["DELETE FROM meta", "PRAGMA journal_mode = DELETE"] {
            let (_, lines) = send(&server, None, sql, &[]);
            let last = lines.last().expect("an entry");
            assert_eq!(last["type"], "step_error", "{sql}");
            assert_eq!(last["error"]["code"], "MEMSTORE_REFUSED", "{sql}");
        }
        assert_eq!(value_of(&server, "a").as_deref(), Some("one"));
    }

    #[test]
    fn a_transaction_is_carried_by_a_baton_that_changes() {
        let (_dir, server) = a_server("baton");
        let (first, _) = send(&server, None, BEGIN, &[]);
        let first = first.expect("a transaction is held");
        let (second, _) = send(&server, Some(&first), META_ADD, &["a", "one"]);
        let second = second.expect("still held");
        assert_ne!(first, second);
        assert_eq!(value_of(&server, "a"), None, "not yet committed");
        // The spent baton is gone, and using it does not touch the transaction.
        let (_, lines) = send(&server, Some(&first), COMMIT, &[]);
        assert_eq!(lines.last().expect("an entry")["type"], "error");
        let (after, _) = send(&server, Some(&second), COMMIT, &[]);
        assert_eq!(after, None);
        assert_eq!(value_of(&server, "a").as_deref(), Some("one"));
    }

    #[test]
    fn an_idle_transaction_is_rolled_back() {
        let (_dir, server) = a_server("idle");
        let (baton, _) = send(&server, None, BEGIN, &[]);
        let baton = baton.expect("held");
        let (baton, _) = send(&server, Some(&baton), META_ADD, &["a", "one"]);
        let baton = baton.expect("held");
        assert_eq!(server.sweep(Duration::from_secs(3600)), 0);
        assert_eq!(server.sweep(Duration::ZERO), 1);
        let (_, lines) = send(&server, Some(&baton), COMMIT, &[]);
        assert_eq!(lines.last().expect("an entry")["type"], "error");
        assert_eq!(value_of(&server, "a"), None);
        // The write lock went with it.
        let (again, _) = send(&server, None, BEGIN, &[]);
        assert!(again.is_some());
    }

    #[test]
    fn a_failed_statement_names_its_kind() {
        let (_dir, server) = a_server("constraint");
        send(&server, None, META_ADD, &["a", "one"]);
        let (_, lines) = send(&server, None, META_ADD, &["a", "two"]);
        let last = lines.last().expect("an entry");
        assert_eq!(last["error"]["code"], "SQLITE_CONSTRAINT");
        // Too few values for the statement is an error, not a NULL.
        let (_, lines) = send(&server, None, AUDIT_ADD, &["x"]);
        assert_eq!(lines.last().expect("an entry")["type"], "step_error");
    }

    #[test]
    fn the_merge_of_a_purge_writes_the_file_anew() {
        let (dir, server) = a_server("rewrite");
        send(&server, None, META_ADD, &["a", "one"]);
        let log = dir.0.join("memory.db-wal");
        let size = || std::fs::metadata(&log).expect("the log").len();
        assert!(size() > 0, "the log must be in use");
        let (_, lines) = send(&server, None, FTS_MERGE, &[]);
        assert_eq!(lines.last().expect("an entry")["type"], "step_end");
        assert_eq!(size(), 0);
        // Not inside a transaction, which stays as it was.
        let (baton, _) = send(&server, None, BEGIN, &[]);
        let (baton, _) = send(&server, baton.as_deref(), META_ADD, &["b", "two"]);
        let (baton, lines) = send(&server, baton.as_deref(), FTS_MERGE, &[]);
        let last = lines.last().expect("an entry");
        assert_eq!(last["error"]["message"], "not_rewritten");
        send(&server, baton.as_deref(), COMMIT, &[]);
        assert_eq!(value_of(&server, "a").as_deref(), Some("one"));
        assert_eq!(value_of(&server, "b").as_deref(), Some("two"));
    }

    #[test]
    fn it_says_what_is_in_use_and_how_much_it_can_write_anew() {
        let (_dir, server) = a_server("room");
        let (_, lines) = send(&server, None, FILE_ROOM, &[]);
        let row = lines.iter().find(|l| l["type"] == "row").expect("a row");
        let number = |i: usize| {
            let cell = &row["row"][i];
            assert_eq!(cell["type"], "integer");
            cell["value"].as_str().and_then(|v| v.parse::<i64>().ok())
        };
        assert!(number(0).is_some_and(|used| used > 0 && used % 4096 == 0));
        assert_eq!(number(1), Some(file::rewrite_most()));
    }

    #[test]
    fn a_pipeline_runs_its_batch_and_answers_each_request() {
        let (_dir, server) = a_server("pipeline");
        let body = json!({"baton": null, "requests": [
            {"type": "batch", "batch": {"steps": [
                {"condition": null, "stmt": {"sql": BEGIN}},
                {"condition": {"type": "ok", "step": 0}, "stmt": {"sql": "DROP TABLE meta"}},
                {"condition": {"type": "ok", "step": 1}, "stmt": {"sql": COMMIT}},
            ]}},
            {"type": "get_autocommit"},
            {"type": "close"},
        ]});
        let answer = server.handle("/v3/pipeline", body.to_string().as_bytes());
        let got: Json = serde_json::from_slice(&answer.body).expect("JSON");
        let batch = &got["results"][0]["response"]["result"];
        assert_eq!(batch["step_errors"][1]["code"], "MEMSTORE_REFUSED");
        assert!(batch["step_results"][2].is_null() && batch["step_errors"][2].is_null());
        assert_eq!(got["results"][1]["response"]["is_autocommit"], false);
        assert!(got["baton"].is_null());
        // Close dropped the transaction: the write lock is free.
        let (held, _) = send(&server, None, BEGIN, &[]);
        assert!(held.is_some());
    }

    #[test]
    fn the_token_and_nothing_near_it() {
        let (_dir, server) = a_server("token");
        let good = format!("Bearer {}", token());
        assert!(server.admits(Some(&good)));
        for header in [
            None,
            Some(""),
            Some("Bearer "),
            Some(&good[..good.len() - 1]),
            Some(&token()),
            Some(&format!("{good}x")),
            Some(&format!("bearer {}", token())),
        ] {
            assert!(!server.admits(header), "{header:?}");
        }
    }

    #[test]
    fn a_short_or_strange_token_file_is_refused() {
        let path = std::env::temp_dir().join("memserve-no-such-directory/memory.db");
        let bad = [
            String::new(),
            "x".repeat(TOKEN_MIN - 1),
            format!("{} b", "x".repeat(TOKEN_MIN)),
            format!("{}\n\n", "x".repeat(TOKEN_MIN)),
        ];
        for text in bad {
            assert_eq!(
                Server::open(&path, key(), &text).err(),
                Some(Fault::TokenShape),
                "{} long",
                text.len()
            );
        }
    }

    #[test]
    fn a_stopped_server_answers_nothing() {
        let (_dir, server) = a_server("stop");
        send(&server, None, BEGIN, &[]);
        server.stop();
        assert_eq!(server.handle("/v3/cursor", b"{}").status, 503);
        assert_eq!(server.sweep(Duration::ZERO), 0);
    }

    #[test]
    fn the_backup_token_opens_the_copy_and_nothing_else() {
        let (dir, server) = a_server("backup");
        let theirs = "made-up-backup-".repeat(3);
        let sent = format!("Bearer {theirs}");
        // Without a backup token there is no such door.
        assert!(!server.admits_backup(Some(&sent)));
        assert_eq!(server.handle_backup("/backup/make", b"").status, 404);
        let server = server.with_backup(&theirs).expect("a second door");
        assert!(server.admits_backup(Some(&sent)));
        assert!(!server.admits(Some(&sent)));
        let service = format!("Bearer {}", token());
        for header in [
            None,
            Some(""),
            Some("Bearer "),
            Some(theirs.as_str()),
            Some(service.as_str()),
        ] {
            assert!(!server.admits_backup(header), "{header:?}");
        }
        // Neither door answers the other's calls.
        assert_eq!(server.handle("/backup/make", b"").status, 404);
        assert_eq!(server.handle_backup("/v3/pipeline", b"{}").status, 404);

        let part = |at: u64| {
            let body = json!({ "at": at }).to_string();
            server.handle_backup("/backup/part", body.as_bytes())
        };
        assert_eq!(part(0).status, 409);
        let answer = server.handle_backup("/backup/make", b"");
        assert_eq!(answer.status, 200);
        let made: backup::Made = serde_json::from_slice(&answer.body).expect("what was made");
        let first = part(0);
        assert_eq!(first.status, 200);
        assert_eq!(first.body.len() as u64, made.bytes.min(backup::PART as u64));
        assert_eq!(part(made.bytes).status, 400);
        assert_eq!(server.handle_backup("/backup/part", b"{}").status, 400);
        assert_eq!(server.handle_backup("/backup/drop", b"").status, 200);
        assert_eq!(part(0).status, 409);
        assert!(!dir.0.join("memory.db.copy").exists());
        server.stop();
        assert_eq!(server.handle_backup("/backup/make", b"").status, 503);
    }

    #[test]
    fn a_backup_token_that_is_short_or_the_service_s_own_is_refused() {
        for (name, text) in [("same-token", token()), ("short-token", "short".to_string())] {
            let (_dir, server) = a_server(name);
            assert_eq!(server.with_backup(&text).err(), Some(Fault::TokenShape), "{name}");
        }
    }
}
