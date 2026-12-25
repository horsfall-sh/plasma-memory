// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Every statement the memory service sends to its store.
//!
//! Constants only, with no dependency and no path into the service: the service
//! and the store crate (`store/`) compile this same file, so the list the store
//! allows is the list the service sends.

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

pub const T_META: &str = "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT";

pub const T_FACTS: &str = concat!(
    "CREATE TABLE IF NOT EXISTS facts (",
    "n INTEGER PRIMARY KEY AUTOINCREMENT, ",
    "id TEXT NOT NULL UNIQUE, ",
    "scope TEXT NOT NULL, ",
    "kind TEXT NOT NULL, ",
    "text TEXT NOT NULL, ",
    "text_hash TEXT NOT NULL, ",
    "subject TEXT NOT NULL DEFAULT '', ",
    "relation TEXT NOT NULL DEFAULT '', ",
    "skey TEXT NOT NULL DEFAULT '', ",
    "concerns TEXT NOT NULL DEFAULT '', ",
    "source TEXT NOT NULL DEFAULT '', ",
    "as_of INTEGER NOT NULL DEFAULT 0, ",
    "saved_at INTEGER NOT NULL, ",
    "author TEXT NOT NULL, ",
    "first_author TEXT NOT NULL, ",
    "author_proof TEXT NOT NULL, ",
    "author_kid TEXT NOT NULL DEFAULT '', ",
    "ledger_id TEXT NOT NULL DEFAULT '', ",
    "confidence REAL NOT NULL DEFAULT 1.0, ",
    "replaces TEXT NOT NULL DEFAULT '', ",
    "replaced_by TEXT NOT NULL DEFAULT '', ",
    "retired_at INTEGER NOT NULL DEFAULT 0, ",
    "retired_by TEXT NOT NULL DEFAULT '', ",
    "retired_why TEXT NOT NULL DEFAULT '', ",
    "hidden_at INTEGER NOT NULL DEFAULT 0, ",
    "hidden_by TEXT NOT NULL DEFAULT '', ",
    "hidden_why TEXT NOT NULL DEFAULT '', ",
    "extra TEXT NOT NULL DEFAULT '{}'",
    ") STRICT"
);

pub const I_FACTS_SKEY: &str =
    "CREATE INDEX IF NOT EXISTS facts_skey ON facts (scope, skey) WHERE retired_at = 0 AND hidden_at = 0";
pub const I_FACTS_KIND: &str = "CREATE INDEX IF NOT EXISTS facts_kind ON facts (scope, kind, saved_at)";
pub const I_FACTS_SUBJECT: &str = "CREATE INDEX IF NOT EXISTS facts_subject ON facts (scope, subject)";
pub const I_FACTS_AS_OF: &str = "CREATE INDEX IF NOT EXISTS facts_as_of ON facts (scope, as_of)";
pub const I_FACTS_REPLACES: &str = "CREATE INDEX IF NOT EXISTS facts_replaces ON facts (replaces)";

/// Full text over a fact's text, subject and concerns. The row number is the
/// fact's `n`. It holds its own copy of the three texts, inside the same
/// encrypted file.
pub const T_FACTS_FTS: &str = concat!(
    "CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts USING fts5(",
    "text, subject, concerns, tokenize = 'porter unicode61 remove_diacritics 2')"
);

pub const T_VECTORS: &str = concat!(
    "CREATE TABLE IF NOT EXISTS fact_vectors (",
    "fact_n INTEGER NOT NULL, ",
    "derived_n INTEGER NOT NULL DEFAULT 0, ",
    "piece INTEGER NOT NULL DEFAULT 0, ",
    "level TEXT NOT NULL, ",
    "model TEXT NOT NULL, ",
    "dims INTEGER NOT NULL, ",
    "text_hash TEXT NOT NULL, ",
    "vector BLOB NOT NULL, ",
    "PRIMARY KEY (fact_n, derived_n, piece, level, model)",
    ") STRICT, WITHOUT ROWID"
);

pub const T_QUEUE: &str = concat!(
    "CREATE TABLE IF NOT EXISTS vector_queue (",
    "fact_n INTEGER NOT NULL, ",
    "derived_n INTEGER NOT NULL DEFAULT 0, ",
    "text_hash TEXT NOT NULL, ",
    "queued_at INTEGER NOT NULL, ",
    "lease_owner TEXT NOT NULL DEFAULT '', ",
    "lease_end INTEGER NOT NULL DEFAULT 0, ",
    "tries INTEGER NOT NULL DEFAULT 0, ",
    "last_error TEXT NOT NULL DEFAULT '', ",
    "PRIMARY KEY (fact_n, derived_n)",
    ") STRICT, WITHOUT ROWID"
);

/// Who did what to which id, when, through which door and how the name is
/// known. No record text: `why` is the reason the caller gave for a delete or
/// a bring-back, and `prior` is a list of ids.
pub const T_AUDIT: &str = concat!(
    "CREATE TABLE IF NOT EXISTS audit (",
    "seq INTEGER PRIMARY KEY AUTOINCREMENT, ",
    "at INTEGER NOT NULL, ",
    "act TEXT NOT NULL, ",
    "id TEXT NOT NULL, ",
    "who TEXT NOT NULL, ",
    "proof TEXT NOT NULL, ",
    "door TEXT NOT NULL, ",
    "ledger_id TEXT NOT NULL DEFAULT '', ",
    "code TEXT NOT NULL DEFAULT '', ",
    "why TEXT NOT NULL DEFAULT '', ",
    "prior TEXT NOT NULL DEFAULT ''",
    ") STRICT"
);

pub const G_AUDIT_DELETE: &str = concat!(
    "CREATE TRIGGER IF NOT EXISTS audit_no_delete BEFORE DELETE ON audit ",
    "BEGIN SELECT RAISE(ABORT, 'audit: lines are only added'); END"
);
pub const G_AUDIT_UPDATE: &str = concat!(
    "CREATE TRIGGER IF NOT EXISTS audit_no_update BEFORE UPDATE ON audit ",
    "BEGIN SELECT RAISE(ABORT, 'audit: lines are only added'); END"
);
/// The artifact index: where a caller's notes and pages are and what they are
/// about, never what they say. One row for each path of each caller.
pub const T_ARTIFACTS: &str = concat!(
    "CREATE TABLE IF NOT EXISTS artifacts (",
    "n INTEGER PRIMARY KEY AUTOINCREMENT, ",
    "scope TEXT NOT NULL, ",
    "agent TEXT NOT NULL, ",
    "path TEXT NOT NULL, ",
    "title TEXT NOT NULL, ",
    "kind TEXT NOT NULL, ",
    "tags TEXT NOT NULL, ",
    "status TEXT NOT NULL, ",
    "supersedes TEXT NOT NULL, ",
    "hash TEXT NOT NULL, ",
    "commit_id TEXT NOT NULL, ",
    "verified TEXT NOT NULL, ",
    "summary TEXT NOT NULL, ",
    "updated INTEGER NOT NULL, ",
    "UNIQUE (scope, agent, path)",
    ") STRICT"
);
/// Full text over the title and the summary. The row number is the row's `n`.
pub const T_ARTIFACTS_FTS: &str = concat!(
    "CREATE VIRTUAL TABLE IF NOT EXISTS artifacts_fts USING fts5(",
    "title, summary, tokenize = 'porter unicode61 remove_diacritics 2')"
);

/// Every statement that makes the tables, in the order they run.
pub const SCHEMA: &[&str] = &[
    T_META,
    T_FACTS,
    I_FACTS_SKEY,
    I_FACTS_KIND,
    I_FACTS_SUBJECT,
    I_FACTS_AS_OF,
    I_FACTS_REPLACES,
    T_FACTS_FTS,
    T_VECTORS,
    T_QUEUE,
    T_AUDIT,
    G_AUDIT_DELETE,
    G_AUDIT_UPDATE,
    T_ARTIFACTS,
    T_ARTIFACTS_FTS,
];

// ---------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------

pub const BEGIN: &str = "BEGIN IMMEDIATE";
pub const COMMIT: &str = "COMMIT";
pub const ROLLBACK: &str = "ROLLBACK";

pub const META_GET: &str = "SELECT value FROM meta WHERE key = ?1";
pub const META_ADD: &str = "INSERT INTO meta (key, value) VALUES (?1, ?2)";

pub const FACT_BY_ID: &str = concat!(
    "SELECT n, id, scope, kind, text, text_hash, subject, relation, skey, concerns, source, ",
    "as_of, saved_at, author, first_author, author_proof, author_kid, ledger_id, confidence, ",
    "replaces, replaced_by, retired_at, retired_by, retired_why, hidden_at, hidden_by, ",
    "hidden_why, extra FROM facts WHERE id = ?1"
);

pub const LIVE_KEYED: &str = concat!(
    "SELECT n, id, author, first_author, author_proof FROM facts ",
    "WHERE scope = ?1 AND skey = ?2 AND retired_at = 0 AND hidden_at = 0 AND id <> ?3 ORDER BY n"
);

pub const FACT_ADD: &str = concat!(
    "INSERT INTO facts (id, scope, kind, text, text_hash, subject, relation, skey, concerns, ",
    "source, as_of, saved_at, author, first_author, author_proof, author_kid, ledger_id, ",
    "confidence, replaces, extra) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ",
    "?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)"
);

pub const FACT_N: &str = "SELECT n FROM facts WHERE id = ?1";

pub const FACT_RETIRE: &str = concat!(
    "UPDATE facts SET retired_at = ?2, retired_by = ?3, retired_why = ?4, replaced_by = ?5 ",
    "WHERE n = ?1 AND retired_at = 0"
);

pub const FACT_BACK: &str = concat!(
    "UPDATE facts SET retired_at = 0, retired_by = '', retired_why = '', replaced_by = '', ",
    "saved_at = ?2, replaces = ?3, author = ?4, author_proof = ?5, author_kid = ?6, ",
    "ledger_id = ?7, source = ?8, as_of = ?9, confidence = ?10, extra = ?11 WHERE n = ?1"
);

pub const FACT_HIDE: &str =
    "UPDATE facts SET hidden_at = ?2, hidden_by = ?3, hidden_why = ?4 WHERE n = ?1 AND hidden_at = 0";
pub const FACT_SHOW: &str = "UPDATE facts SET hidden_at = 0, hidden_by = '', hidden_why = '' WHERE n = ?1";

/// The purge of one record: only a hidden one goes. Its full text, its
/// vectors and its place in the queue go with [`FTS_DROP`], [`VECTORS_ERASE`]
/// and [`QUEUE_DROP`].
pub const FACT_ERASE: &str = "DELETE FROM facts WHERE n = ?1 AND hidden_at <> 0";
pub const VECTORS_ERASE: &str = "DELETE FROM fact_vectors WHERE fact_n = ?1";
/// A dropped row's words stay in the index's older pieces until those are
/// merged. This merges them all. The purge alone sends it, and the store then
/// writes its whole file anew (`rewrite` in store/src/file.rs).
pub const FTS_MERGE: &str = "INSERT INTO facts_fts (facts_fts) VALUES ('optimize')";
/// The bytes in use in the store's file, and the most it can write anew. The
/// store puts its own number in place of the 0 (`run` in store/src/server.rs);
/// one that cannot write its file anew does not know this statement.
pub const FILE_ROOM: &str = concat!(
    "SELECT ((SELECT page_count FROM pragma_page_count) - ",
    "(SELECT freelist_count FROM pragma_freelist_count)) * 4096 AS used, 0 AS most"
);

pub const FTS_ADD: &str = "INSERT INTO facts_fts (rowid, text, subject, concerns) VALUES (?1, ?2, ?3, ?4)";
pub const FTS_DROP: &str = "DELETE FROM facts_fts WHERE rowid = ?1";

/// Put the fact in the queue for its vector, unless a vector of this very text
/// is already there. A row already waiting starts again from zero tries.
pub const QUEUE_ADD: &str = concat!(
    "INSERT INTO vector_queue (fact_n, derived_n, text_hash, queued_at) SELECT ?1, 0, ?2, ?3 ",
    "WHERE NOT EXISTS (SELECT 1 FROM fact_vectors v WHERE v.fact_n = ?1 AND v.derived_n = 0 ",
    "AND v.text_hash = ?2) ON CONFLICT (fact_n, derived_n) DO UPDATE SET ",
    "text_hash = excluded.text_hash, queued_at = excluded.queued_at, lease_owner = '', ",
    "lease_end = 0, tries = 0, last_error = ''"
);
pub const QUEUE_DROP: &str = "DELETE FROM vector_queue WHERE fact_n = ?1";
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const QUEUE_HAS: &str = "SELECT text_hash FROM vector_queue WHERE fact_n = ?1 AND derived_n = 0";

pub const AUDIT_ADD: &str = concat!(
    "INSERT INTO audit (at, act, id, who, proof, door, ledger_id, code, why, prior) ",
    "VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
);
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const AUDIT_READ: &str = concat!(
    "SELECT seq, at, act, id, who, proof, door, ledger_id, code, why, prior FROM audit ",
    "WHERE seq > ?1 ORDER BY seq LIMIT ?2"
);

/// The newest line of one act: when, and its numbers.
pub const AUDIT_LAST: &str = "SELECT at, why FROM audit WHERE act = ?1 ORDER BY seq DESC LIMIT 1";
/// Whether an act of this kind on this id is in the audit for this order.
pub const AUDIT_HAS: &str = "SELECT 1 FROM audit WHERE act = ?1 AND id = ?2 AND ledger_id = ?3 LIMIT 1";
/// Best match first: `bm25` is smaller for a better match.
pub const SEARCH_TEXT: &str = concat!(
    "SELECT f.n, f.id, bm25(facts_fts) AS score, f.retired_at, f.as_of, f.text, f.kind, ",
    "f.replaced_by, f.subject, f.relation FROM facts_fts ",
    "JOIN facts f ON f.n = facts_fts.rowid ",
    "WHERE facts_fts MATCH ?1 AND f.scope = ?2 AND f.hidden_at = 0 ",
    "AND f.kind NOT LIKE 'candidate/%' AND (?5 = 1 OR f.kind <> 'episode') ",
    "AND (?3 = 0 OR (f.retired_at = 0 AND f.kind <> 'project_state')) ",
    "ORDER BY score, f.n DESC LIMIT ?4"
);

/// How many records of each lane one scope holds, the deleted ones left out,
/// with the oldest and the newest date.
pub const LANES: &str = concat!(
    "SELECT CASE WHEN kind = 'episode' THEN 'episodic' ",
    "WHEN kind LIKE 'candidate/%' THEN 'candidate' ELSE 'curated' END AS lane, ",
    "count(*), min(as_of), max(as_of) FROM facts ",
    "WHERE scope = ?1 AND hidden_at = 0 GROUP BY lane"
);

/// The live records of one kind in one scope, newest first: a section of the
/// session brief.
pub const KIND_NEWEST: &str = concat!(
    "SELECT id, text, as_of FROM facts WHERE scope = ?1 AND kind = ?2 ",
    "AND retired_at = 0 AND hidden_at = 0 ORDER BY as_of DESC, n DESC LIMIT ?3"
);

/// The turn episodes of one scope from a time on, oldest first. A deleted one
/// is left out here, so it takes no place in the page.
pub const EPISODES_SINCE: &str = concat!(
    "SELECT id, text, as_of, extra FROM facts WHERE scope = ?1 AND kind = 'episode' ",
    "AND as_of >= ?2 AND hidden_at = 0 ORDER BY as_of, n LIMIT ?3"
);

/// A candidate's act: its kind, its key, the rest of it and its date change;
/// its text, and so its place in the full-text index, does not.
pub const FACT_STATE: &str = concat!(
    "UPDATE facts SET kind = ?2, skey = ?3, extra = ?4, as_of = ?5, replaces = ?6 ",
    "WHERE n = ?1 AND hidden_at = 0"
);

/// A record saved again: its type, what it is about and its key may change.
pub const FACT_ABOUT: &str = "UPDATE facts SET kind = ?2, subject = ?3, relation = ?4, skey = ?5 WHERE n = ?1";

/// The live invariants about one subject and relation. They hold no key, so
/// [`LIVE_KEYED`] does not show them.
pub const INVARIANT_ABOUT: &str = concat!(
    "SELECT id FROM facts WHERE scope = ?1 AND subject = ?2 AND relation = ?3 ",
    "AND kind = 'invariant' AND retired_at = 0 AND hidden_at = 0 AND id <> ?4 LIMIT 1"
);

/// The live records one run promoted, for a rollback of the whole run.
pub const PROMOTED_BY_RUN: &str = concat!(
    "SELECT id FROM facts WHERE scope = ?1 AND hidden_at = 0 ",
    "AND json_extract(extra, '$.resolution') = 'promoted' ",
    "AND json_extract(extra, '$.promotion_run') = ?2 ORDER BY n LIMIT 1000"
);

/// The records one act replaced, the deleted ones left out: they stay deleted.
pub const REPLACED_BY: &str = concat!(
    "SELECT n, id FROM facts WHERE replaced_by = ?1 AND retired_why = ?2 ",
    "AND hidden_at = 0 ORDER BY n"
);
pub const FACT_UNRETIRE: &str = concat!(
    "UPDATE facts SET retired_at = 0, retired_by = '', retired_why = '', replaced_by = '' ",
    "WHERE n = ?1 AND hidden_at = 0"
);

/// The candidates of one scope in one state, or in every state for `all`,
/// oldest first. A promoted one is a live record of its type by now; it says in
/// its `extra` that it was a candidate.
pub const CANDIDATES: &str = concat!(
    "SELECT id, text, as_of, extra, kind, subject, relation, confidence FROM facts ",
    "WHERE scope = ?1 AND hidden_at = 0 AND CASE ",
    "WHEN json_extract(extra, '$.resolution') = 'promoted' THEN ?2 IN ('promoted', 'all') ",
    "WHEN kind LIKE 'candidate/%' THEN ?2 IN (json_extract(extra, '$.resolution'), 'all') ",
    "ELSE 0 END ORDER BY as_of, n LIMIT ?3"
);

/// How many candidates of one scope are in each state.
pub const RESOLUTIONS: &str = concat!(
    "SELECT json_extract(extra, '$.resolution') AS state, count(*) FROM facts ",
    "WHERE scope = ?1 AND hidden_at = 0 AND state IS NOT NULL GROUP BY state"
);

/// Write a vector only while the fact still has the text it was made from and
/// is not hidden.
pub const VECTOR_PUT: &str = concat!(
    "INSERT INTO fact_vectors (fact_n, derived_n, piece, level, model, dims, text_hash, vector) ",
    "SELECT f.n, 0, ?2, ?3, ?4, ?5, f.text_hash, ?6 FROM facts f ",
    "WHERE f.n = ?1 AND f.text_hash = ?7 AND f.hidden_at = 0 ",
    "ON CONFLICT (fact_n, derived_n, piece, level, model) DO UPDATE SET ",
    "dims = excluded.dims, text_hash = excluded.text_hash, vector = excluded.vector"
);
pub const VECTOR_HAS: &str = concat!(
    "SELECT 1 FROM fact_vectors WHERE fact_n = ?1 AND derived_n = 0 AND piece = ?2 ",
    "AND level = ?3 AND model = ?4 AND text_hash = ?5"
);
/// The facts of scope ?1 that ?2 names: `open`, the open candidates; `all`, every
/// fact; `live`, what a plain recall gives. Turns are in none of them, but in
/// `live-turns` and `all-turns`, which are the same two with the turns.
macro_rules! among {
    () => {
        "f.scope = ?1 AND f.hidden_at = 0 AND (f.kind <> 'episode' OR ?2 LIKE '%-turns') \
         AND CASE ?2 WHEN 'open' THEN f.kind LIKE 'candidate/%' \
         AND json_extract(f.extra, '$.resolution') = 'open' \
         ELSE f.kind NOT LIKE 'candidate/%' \
         AND (?2 LIKE 'all%' OR (f.retired_at = 0 AND f.kind <> 'project_state')) END "
    };
}

/// The search by meaning: the ?7 facts among them that are nearest to the question ?6
/// by their vector of model ?3, and unless ?4 is empty the ?7 nearest by the best of
/// their pieces, which stand under model ?4; best first in each list, and of two
/// equally near the later. A fact without a piece counts there with its whole vector.
/// The coarse vectors of all of them pick ?5 for each list (one walk, over the vectors and
/// not over the facts, most of which are turns: CROSS JOIN holds the engine to that order), and the fine ones of those give the order and the likeness in the answer.
/// `alike` is the store's own (`store/src/alike.rs`).
pub const NEAREST: &str = concat!(
    "WITH s AS MATERIALIZED (SELECT v.fact_n AS n, f.id AS id, f.text_hash AS hash, ",
    "max(CASE WHEN v.model = ?3 THEN alike(v.vector, ?6) END) AS whole, ",
    "max(CASE WHEN v.model = ?4 THEN alike(v.vector, ?6) END) AS piece ",
    "FROM fact_vectors v CROSS JOIN facts f ON f.n = v.fact_n ",
    "WHERE v.level = 'coarse' AND v.model IN (?3, ?4) AND v.derived_n = 0 ",
    "AND v.text_hash = f.text_hash AND ",
    among!(),
    "GROUP BY v.fact_n), ",
    "best AS MATERIALIZED (SELECT * FROM (SELECT 'whole' AS list, n, id, hash, ?3 AS model ",
    "FROM s WHERE whole IS NOT NULL ORDER BY whole DESC, n DESC LIMIT ?5) ",
    "UNION ALL SELECT * FROM (SELECT 'piece' AS list, n, id, hash, ",
    "CASE WHEN piece IS NULL THEN ?3 ELSE ?4 END AS model ",
    "FROM s WHERE ?4 <> '' AND coalesce(piece, whole) IS NOT NULL ",
    "ORDER BY coalesce(piece, whole) DESC, n DESC LIMIT ?5)), ",
    "fine AS MATERIALIZED (SELECT list, n, id, (SELECT max(alike(v.vector, ?6)) ",
    "FROM fact_vectors v WHERE v.fact_n = best.n AND v.derived_n = 0 AND v.level = 'fine' ",
    "AND v.model = best.model AND v.text_hash = best.hash) AS likeness FROM best) ",
    "SELECT * FROM (SELECT list, id, likeness FROM fine WHERE list = 'whole' ",
    "AND likeness IS NOT NULL ORDER BY likeness DESC, n DESC LIMIT ?7) ",
    "UNION ALL ",
    "SELECT * FROM (SELECT list, id, likeness FROM fine WHERE list = 'piece' ",
    "AND likeness IS NOT NULL ORDER BY likeness DESC, n DESC LIMIT ?7)"
);
/// Whether there is any of them at all.
pub const AMONG_HAS: &str = concat!("SELECT 1 FROM facts f WHERE ", among!(), "LIMIT 1");
/// The vectors of the named records only (a list of ids as JSON text). Never a hidden
/// record's, never one made from another text.
pub const VECTORS_OF: &str = concat!(
    "SELECT v.fact_n, f.id, v.piece, v.dims, v.vector FROM facts f ",
    "JOIN fact_vectors v ON v.fact_n = f.n ",
    "WHERE f.id IN (SELECT value FROM json_each(?1)) AND v.level = ?2 AND v.model = ?3 ",
    "AND v.derived_n = 0 AND v.text_hash = f.text_hash AND f.hidden_at = 0 ",
    "ORDER BY v.fact_n, v.piece"
);

/// Up to ?2 facts from number ?1 on, each with what is known of its vectors, one
/// row per vector and one with nulls where it has none. No hidden fact,
/// and a replaced one only if ?3 is 1; never a text and never a vector's
/// numbers.
pub const VECTORS_CHECK: &str = concat!(
    "SELECT f.n, f.id, f.text_hash, v.level, v.model, v.dims, length(v.vector), v.text_hash ",
    "FROM (SELECT n, id, text_hash FROM facts WHERE n > ?1 ",
    "AND hidden_at = 0 AND (retired_at = 0 OR ?3 = 1) ORDER BY n LIMIT ?2) f ",
    "LEFT JOIN fact_vectors v ON v.fact_n = f.n AND v.derived_n = 0 AND v.piece = 0 ",
    "ORDER BY f.n"
);

/// Take work from the queue: up to ?4 rows that nobody holds at ?3 and that
/// were tried fewer than ?5 times, oldest first. Each gets its holder and the
/// end of the hold, and the try is counted.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const QUEUE_LEASE: &str = concat!(
    "UPDATE vector_queue SET lease_owner = ?1, lease_end = ?2, tries = tries + 1 ",
    "WHERE (fact_n, derived_n) IN (SELECT fact_n, derived_n FROM vector_queue ",
    "WHERE derived_n = 0 AND lease_end <= ?3 AND tries < ?5 ORDER BY queued_at, fact_n LIMIT ?4)"
);
/// What a holder holds until ?2, with the text to make the vectors from.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const QUEUE_HELD: &str = concat!(
    "SELECT q.fact_n, f.id, f.text, q.text_hash, q.tries FROM vector_queue q ",
    "JOIN facts f ON f.n = q.fact_n WHERE q.lease_owner = ?1 AND q.lease_end = ?2 ",
    "AND q.derived_n = 0 AND f.hidden_at = 0 AND f.text_hash = q.text_hash ",
    "ORDER BY q.queued_at, q.fact_n"
);
/// The row leaves the queue: only the row for this very text, and only while
/// a vector of that text is there.
pub const QUEUE_DONE: &str = concat!(
    "DELETE FROM vector_queue WHERE fact_n = ?1 AND derived_n = 0 AND text_hash = ?2 ",
    "AND EXISTS (SELECT 1 FROM fact_vectors v WHERE v.fact_n = ?1 AND v.derived_n = 0 ",
    "AND v.text_hash = ?2)"
);
/// The hold ends now and the reason's code is kept. Only the holder's word counts.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const QUEUE_FAILED: &str = concat!(
    "UPDATE vector_queue SET lease_owner = '', lease_end = 0, last_error = ?3 ",
    "WHERE fact_n = ?1 AND derived_n = 0 AND lease_owner = ?2"
);
/// Rows tried ?1 times or more: nobody takes them again.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const QUEUE_STUCK: &str = concat!(
    "SELECT q.fact_n, f.id, q.tries, q.last_error FROM vector_queue q ",
    "JOIN facts f ON f.n = q.fact_n WHERE q.tries >= ?1 ORDER BY q.queued_at, q.fact_n LIMIT ?2"
);

pub const ART_GET: &str = concat!(
    "SELECT n, hash, status, title, summary, tags, kind, supersedes, verified FROM artifacts ",
    "WHERE scope = ?1 AND agent = ?2 AND path = ?3"
);
pub const ART_PUT: &str = concat!(
    "INSERT INTO artifacts (scope, agent, path, title, kind, tags, status, supersedes, hash, ",
    "commit_id, verified, summary, updated) ",
    "VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) ",
    "ON CONFLICT (scope, agent, path) DO UPDATE SET title = excluded.title, kind = excluded.kind, ",
    "tags = excluded.tags, status = excluded.status, supersedes = excluded.supersedes, ",
    "hash = excluded.hash, commit_id = excluded.commit_id, verified = excluded.verified, ",
    "summary = excluded.summary, updated = excluded.updated"
);
pub const ART_FTS_ADD: &str = "INSERT INTO artifacts_fts (rowid, title, summary) VALUES (?1, ?2, ?3)";
pub const ART_FTS_DROP: &str = "DELETE FROM artifacts_fts WHERE rowid = ?1";

/// What both reads of the index ask of a row: ?1 scope, ?2 owner, ?3 the owner
/// left out, ?4 a list of tags of which one is enough, ?5 kind, ?6 whether
/// replaced ones count. An empty text or list asks nothing.
macro_rules! art_wanted {
    () => {
        "a.scope = ?1 AND (?2 = '' OR a.agent = ?2) AND (?3 = '' OR a.agent <> ?3) \
         AND (?4 = '[]' OR EXISTS (SELECT 1 FROM json_each(?4) j \
         WHERE instr(a.tags, '|' || j.value || '|') > 0)) \
         AND (?5 = '' OR a.kind = ?5) AND (?6 = 1 OR a.status = 'current') "
    };
}
pub const ART_FIND: &str = concat!(
    "SELECT a.agent, a.path, a.title, a.kind, a.tags, a.status, a.verified, a.summary, ",
    "bm25(artifacts_fts) AS score FROM artifacts_fts JOIN artifacts a ON a.n = artifacts_fts.rowid ",
    "WHERE artifacts_fts MATCH ?8 AND ",
    art_wanted!(),
    "ORDER BY score, a.n DESC LIMIT ?7"
);
pub const ART_NEWEST: &str = concat!(
    "SELECT a.agent, a.path, a.title, a.kind, a.tags, a.status, a.verified, a.summary ",
    "FROM artifacts a WHERE ",
    art_wanted!(),
    "ORDER BY a.updated DESC, a.n DESC LIMIT ?7"
);

/// Every statement the service sends after the tables exist.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub const CALLS: &[&str] = &[
    BEGIN,
    COMMIT,
    ROLLBACK,
    META_GET,
    META_ADD,
    FACT_BY_ID,
    LIVE_KEYED,
    FACT_ADD,
    FACT_N,
    FACT_RETIRE,
    FACT_BACK,
    FACT_HIDE,
    FACT_SHOW,
    FACT_ERASE,
    VECTORS_ERASE,
    FTS_MERGE,
    FILE_ROOM,
    FTS_ADD,
    FTS_DROP,
    QUEUE_ADD,
    QUEUE_DROP,
    QUEUE_HAS,
    AUDIT_ADD,
    AUDIT_READ,
    AUDIT_HAS,
    AUDIT_LAST,
    SEARCH_TEXT,
    LANES,
    KIND_NEWEST,
    EPISODES_SINCE,
    FACT_STATE,
    FACT_ABOUT,
    INVARIANT_ABOUT,
    PROMOTED_BY_RUN,
    REPLACED_BY,
    FACT_UNRETIRE,
    CANDIDATES,
    RESOLUTIONS,
    VECTOR_PUT,
    VECTOR_HAS,
    NEAREST,
    AMONG_HAS,
    VECTORS_OF,
    VECTORS_CHECK,
    QUEUE_LEASE,
    QUEUE_HELD,
    QUEUE_DONE,
    QUEUE_FAILED,
    QUEUE_STUCK,
    ART_GET,
    ART_PUT,
    ART_FTS_ADD,
    ART_FTS_DROP,
    ART_FIND,
    ART_NEWEST,
];

/// Every statement this file can send, one per entry: the list the store
/// process allows. It compares token by token, because Spin's client rewrites
/// spacing before it sends, and runs the entry as written here.
// No caller in the service yet, or the store process alone reads it.
#[allow(dead_code)]
pub fn statement_list() -> Vec<&'static str> {
    SCHEMA.iter().chain(CALLS.iter()).copied().collect()
}
