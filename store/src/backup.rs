// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! A copy of the file, made by the store itself, and the check that a kept copy
//! still holds every record.
//!
//! The copy is the file's own pages, byte for byte, so it is encrypted as the
//! file is and nobody who takes it needs the key. Saves go on while it is made:
//! a reader that began on an empty log keeps every checkpoint out of the main
//! file, so the file stands still while new saves collect in the log.
//!
//! With the copy goes a count and a SHA-256 for each table, taken from the live
//! file. Before the copy is given out it is opened with the key, every page is
//! checked, and the same counts and hashes are taken from it. The same check
//! runs later on a kept copy (`plasma-memory-store check`).

use crate::{Fault, Key, file};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The largest piece of a copy in one answer.
pub const PART: usize = 4 * 1024 * 1024;
/// The largest file that is copied. The copy lies beside the file until it is
/// taken, and must not fill the disk the live file is on.
pub const MOST: u64 = 1536 * 1024 * 1024;
/// How long to wait for a moment with no save under way.
const QUIET: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(10);

/// One table: its rows and a hash over all they hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub name: String,
    pub rows: u64,
    pub sha256: String,
}

/// What a copy is: its size, its hash, and the tables of the live file at the
/// moment it was made. No record, no id, no key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Made {
    pub bytes: u64,
    pub sha256: String,
    pub tables: Vec<Table>,
}

/// The table whose rows are the records.
const RECORDS: &str = "facts";

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(end);
    PathBuf::from(name)
}

/// Where the copy lies until it is taken.
fn staged(path: &Path) -> PathBuf {
    beside(path, ".copy")
}

/// Remove the copy, and what an earlier process left of one.
pub fn clear(path: &Path) -> Result<(), Fault> {
    for end in ["", "-wal", "-shm", "-journal"] {
        match std::fs::remove_file(beside(&staged(path), end)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Fault::CopyFile),
        }
    }
    Ok(())
}

/// Make the copy beside the file at `path` and check it. `raw` is a handle on
/// that same file, opened once and kept: closing one would drop the engine's
/// own locks on the file.
pub fn take(path: &Path, key: &Key, raw: &File) -> Result<(File, Made), Fault> {
    clear(path)?;
    let made = copied(path, key, raw);
    if made.is_err() {
        // The fault that is reported is the first one.
        let _ = clear(path);
    }
    made
}

fn copied(path: &Path, key: &Key, raw: &File) -> Result<(File, Made), Fault> {
    let reader = file::connect(path, key)?;
    hold_still(path, key, &reader)?;
    let bytes = raw.metadata().map_err(|_| Fault::CopyFile)?.len();
    if bytes > MOST {
        return Err(Fault::TooLarge);
    }
    let copy = staged(path);
    write_copy(raw, bytes, &copy)?;
    let tables = tally(&reader)?;
    drop(reader);
    let opened = file::open(&copy, key)?;
    if tally(&opened)? != tables {
        return Err(Fault::CopyDiffers);
    }
    drop(opened);
    let file = File::open(&copy).map_err(|_| Fault::CopyFile)?;
    let sha256 = sum(&file)?;
    let made = Made { bytes, sha256, tables };
    Ok((file, made))
}

/// Begin a read on `reader` while the log is empty and no save is under way.
/// Until that read ends, no checkpoint writes to the main file.
fn hold_still(path: &Path, key: &Key, reader: &Connection) -> Result<(), Fault> {
    let writer = file::connect(path, key)?;
    let log = beside(path, "-wal");
    let since = Instant::now();
    while since.elapsed() < QUIET {
        if file::checkpoint(&writer).is_ok() && writer.execute_batch("BEGIN IMMEDIATE").is_ok() {
            // No save can start now, so an empty log stays empty while the read
            // begins.
            let empty = std::fs::metadata(&log).is_ok_and(|m| m.len() == 0);
            let began = empty
                && reader.execute_batch("BEGIN").is_ok()
                && file::first_number(reader, "SELECT count(*) FROM sqlite_master").is_some();
            writer.execute_batch("ROLLBACK").map_err(|_| Fault::InUse)?;
            if began {
                return Ok(());
            }
            if empty {
                return Err(Fault::InUse);
            }
        }
        std::thread::sleep(PAUSE);
    }
    Err(Fault::InUse)
}

fn write_copy(raw: &File, bytes: u64, copy: &Path) -> Result<(), Fault> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(copy)
        .map_err(|_| Fault::CopyFile)?;
    let mut at = 0;
    while at < bytes {
        let piece = part(raw, bytes, at)?;
        out.write_all(&piece).map_err(|_| Fault::CopyFile)?;
        at += piece.len() as u64;
    }
    out.sync_all().map_err(|_| Fault::CopyFile)
}

/// The piece of a file of `bytes` bytes that begins at `at`, up to [`PART`] long.
pub fn part(file: &File, bytes: u64, at: u64) -> Result<Vec<u8>, Fault> {
    let left = bytes.saturating_sub(at).min(PART as u64);
    let mut out = vec![0u8; left as usize];
    file.read_exact_at(&mut out, at).map_err(|_| Fault::CopyFile)?;
    Ok(out)
}

fn hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn sum(mut file: &File) -> Result<String, Fault> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hex(hash)),
            Ok(n) => hash.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(Fault::CopyFile),
        }
    }
}

/// Every table that has pages of its own, the full-text index's among them, and
/// the list of tables, indexes and triggers itself. The rows come in the order
/// the file keeps them, which is the same in a copy.
pub fn tally(conn: &Connection) -> Result<Vec<Table>, Fault> {
    let own_pages = "SELECT name FROM sqlite_master WHERE type = 'table' AND rootpage > 0 ORDER BY name";
    let mut names: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare(own_pages).map_err(|_| Fault::Damaged)?;
        let mut rows = stmt.query([]).map_err(|_| Fault::Damaged)?;
        while let Some(row) = rows.next().map_err(|_| Fault::Damaged)? {
            names.push(row.get(0).map_err(|_| Fault::Damaged)?);
        }
    }
    let list = "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name";
    let mut tables = vec![counted(conn, "sqlite_master", list)?];
    for name in names {
        let quoted = name.replace('"', "\"\"");
        let all = format!("SELECT * FROM \"{quoted}\" NOT INDEXED");
        tables.push(counted(conn, &name, &all)?);
    }
    Ok(tables)
}

/// Each value goes into the hash with its type and its length, so no two
/// different tables give the same bytes.
fn counted(conn: &Connection, name: &str, sql: &str) -> Result<Table, Fault> {
    let mut stmt = conn.prepare(sql).map_err(|_| Fault::Damaged)?;
    let width = stmt.column_count();
    let mut rows = stmt.query([]).map_err(|_| Fault::Damaged)?;
    let mut hash = Sha256::new();
    let mut count = 0;
    while let Some(row) = rows.next().map_err(|_| Fault::Damaged)? {
        count += 1;
        hash.update((width as u64).to_be_bytes());
        for i in 0..width {
            match row.get_ref(i).map_err(|_| Fault::Damaged)? {
                ValueRef::Null => put(&mut hash, 0, &[]),
                ValueRef::Integer(n) => put(&mut hash, 1, &n.to_be_bytes()),
                ValueRef::Real(n) => put(&mut hash, 2, &n.to_bits().to_be_bytes()),
                ValueRef::Text(text) => put(&mut hash, 3, text),
                ValueRef::Blob(blob) => put(&mut hash, 4, blob),
            }
        }
    }
    Ok(Table {
        name: name.to_string(),
        rows: count,
        sha256: hex(hash),
    })
}

fn put(hash: &mut Sha256, kind: u8, bytes: &[u8]) {
    hash.update([kind]);
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

/// What the check of a kept copy found.
#[derive(Debug, Default)]
pub struct Found {
    /// One line for each table: its name and counts, never a record.
    pub lines: Vec<String>,
    /// Why the copy is not good. Empty when it is.
    pub why: Vec<&'static str>,
    pub records: u64,
}

/// Open a kept copy with the key and compare it with what was written down when
/// it was made. Every fault is named, not only the first.
pub fn check(copy: &Path, key: &Key, made: &Made) -> Found {
    let mut found = Found::default();
    // This handle is closed before the engine opens the file.
    match File::open(copy) {
        Err(_) => found.why.push(Fault::Missing.code()),
        Ok(file) => {
            if file.metadata().ok().map(|m| m.len()) != Some(made.bytes) {
                found.why.push("bytes");
            }
            if sum(&file).ok().as_ref() != Some(&made.sha256) {
                found.why.push("sha256");
            }
        }
    }
    match opened(copy, key, &mut found) {
        Ok(tables) => compare(&tables, &made.tables, &mut found),
        Err(fault) => {
            if !found.why.contains(&fault.code()) {
                found.why.push(fault.code());
            }
        }
    }
    found
}

fn opened(copy: &Path, key: &Key, found: &mut Found) -> Result<Vec<Table>, Fault> {
    let conn = file::open(copy, key)?;
    if file::first_text(&conn, "PRAGMA integrity_check(1)").as_deref() != Some("ok") {
        found.why.push("structure");
    }
    tally(&conn)
}

fn compare(have: &[Table], want: &[Table], found: &mut Found) {
    let mut differ = false;
    for w in want {
        let line = match have.iter().find(|h| h.name == w.name) {
            Some(h) if h == w => format!("{} rows, the same", h.rows),
            Some(h) if h.rows == w.rows => format!("{} rows, another content", h.rows),
            Some(h) => format!("{} rows where the store had {}", h.rows, w.rows),
            None => "not in the copy".to_string(),
        };
        differ |= !have.contains(w);
        found.lines.push(format!("table {}: {line}", w.name));
    }
    for h in have {
        if !want.iter().any(|w| w.name == h.name) {
            differ = true;
            found.lines.push(format!("table {}: not in the store", h.name));
        }
    }
    if differ {
        found.why.push("tables");
    }
    found.records = have.iter().find(|h| h.name == RECORDS).map_or(0, |h| h.rows);
    // An empty copy proves nothing, whatever it is compared with.
    if found.records == 0 {
        found.why.push("no_records");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statements::SCHEMA;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Made-up text, looked for in the bytes on the disk.
    const MARKER: &str = "made-up-marker walrus 5528";
    const NONE: [&str; 0] = [];

    /// Made up: not a key of anything.
    fn a_key() -> Key {
        Key::parse(&"0123456789abcdef".repeat(10)).expect("a made-up key")
    }

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("membackup-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("a directory for the test");
            Self(path)
        }

        fn db(&self) -> PathBuf {
            self.0.join("memory.db")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn add(conn: &Connection, n: usize) {
        let text = format!("{MARKER} record {n}");
        conn.execute(
            "INSERT INTO facts (id, scope, kind, text, text_hash, saved_at, author, \
             first_author, author_proof) \
             VALUES (?1, 'trial', 'curated', ?2, 'h', 1, 'a', 'a', 'none')",
            [&format!("mem:trial:{n:016x}"), &text],
        )
        .expect("a record");
        conn.execute(
            "INSERT INTO facts_fts (rowid, text, subject, concerns) \
             VALUES (last_insert_rowid(), ?1, '', '')",
            [&text],
        )
        .expect("its words");
    }

    /// A store of 300 made-up records, and the connection that keeps its log.
    fn a_store(dir: &Dir) -> Connection {
        let conn = crate::make(&dir.db(), &a_key()).expect("a new file");
        for statement in SCHEMA {
            conn.execute_batch(statement).expect("a table");
        }
        for n in 0..300 {
            add(&conn, n);
        }
        conn
    }

    /// A copy as it is kept: a file of its own and what was written down.
    fn a_kept_copy(dir: &Dir) -> (PathBuf, Made) {
        let _conn = a_store(dir);
        let raw = File::open(dir.db()).expect("the file");
        let (_, made) = take(&dir.db(), &a_key(), &raw).expect("a copy");
        let kept = dir.0.join("kept.db");
        std::fs::copy(staged(&dir.db()), &kept).expect("the kept copy");
        (kept, made)
    }

    /// Write down the size and hash a changed file has now, so that only the
    /// records can tell.
    fn sealed_again(kept: &Path, made: &mut Made) {
        let file = File::open(kept).expect("the copy");
        made.bytes = file.metadata().expect("its size").len();
        made.sha256 = sum(&file).expect("its hash");
    }

    #[test]
    fn a_copy_is_whole_sealed_and_good() {
        let dir = Dir::new("good");
        let (kept, made) = a_kept_copy(&dir);
        let bytes = std::fs::read(&kept).expect("the copy");
        assert_eq!(bytes.len() as u64, made.bytes);
        assert!(!bytes.windows(6).any(|w| w == b"walrus"));
        assert!(!bytes.starts_with(b"SQLite format 3"));
        let found = check(&kept, &a_key(), &made);
        assert_eq!(found.why, NONE, "{:?}", found.lines);
        assert_eq!(found.records, 300);
        for name in ["facts", "facts_fts_content", "audit", "meta"] {
            assert!(made.tables.iter().any(|t| t.name == name), "{name} is counted");
        }
        // What is written down holds counts and hashes, and no text of a record.
        let written = serde_json::to_string(&made).expect("JSON");
        assert!(!written.contains("walrus") && !written.contains("mem:trial"));
    }

    #[test]
    fn saves_go_on_while_copies_are_made() {
        let dir = Dir::new("busy");
        let _first = a_store(&dir);
        let stop = Arc::new(AtomicBool::new(false));
        let saving = {
            let (path, stop) = (dir.db(), stop.clone());
            std::thread::spawn(move || {
                let conn = file::connect(&path, &a_key()).expect("a second connection");
                // A small limit, so that the log is folded into the file often.
                conn.execute_batch("PRAGMA wal_autocheckpoint = 4").expect("the limit");
                let mut n = 300;
                while !stop.load(Ordering::Relaxed) {
                    conn.execute_batch("BEGIN IMMEDIATE").expect("a save");
                    add(&conn, n);
                    conn.execute_batch("COMMIT").expect("its end");
                    n += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                n
            })
        };
        let raw = File::open(dir.db()).expect("the file");
        let mut last = 0;
        for _ in 0..8 {
            let (_, made) = take(&dir.db(), &a_key(), &raw).expect("a copy");
            let found = check(&staged(&dir.db()), &a_key(), &made);
            assert_eq!(found.why, NONE, "{:?}", found.lines);
            assert!(found.records >= last);
            last = found.records;
        }
        stop.store(true, Ordering::Relaxed);
        let saved = saving.join().expect("the saving thread");
        let conn = file::connect(&dir.db(), &a_key()).expect("the store");
        assert_eq!(
            file::first_number(&conn, "SELECT count(*) FROM facts"),
            Some(saved as i64),
            "no save was lost"
        );
    }

    #[test]
    fn a_missing_or_changed_record_fails() {
        let cases: [(&str, &str, &[&str]); 4] = [
            ("missing", "DELETE FROM facts WHERE n = 150", &["tables"]),
            (
                "changed",
                "UPDATE facts SET confidence = 0.5 WHERE n = 150",
                &["tables"],
            ),
            ("added-table", "CREATE TABLE more (x)", &["tables"]),
            ("empty", "DELETE FROM facts", &["tables", "no_records"]),
        ];
        for (name, change, why) in cases {
            let dir = Dir::new(name);
            let (kept, mut made) = a_kept_copy(&dir);
            let conn = file::open(&kept, &a_key()).expect("the copy");
            conn.execute_batch(change).expect("the change");
            drop(conn);
            let found = check(&kept, &a_key(), &made);
            assert!(found.why.contains(&"sha256"), "{name}: {:?}", found.why);
            // With the file's own hash written down anew the records still tell.
            sealed_again(&kept, &mut made);
            assert_eq!(check(&kept, &a_key(), &made).why, why, "{name}");
        }
    }

    #[test]
    fn a_damaged_or_foreign_copy_fails() {
        let dir = Dir::new("damaged");
        let (kept, made) = a_kept_copy(&dir);
        let good = std::fs::read(&kept).expect("the copy");
        let try_it = |bytes: &[u8], key: &Key| {
            for end in ["-wal", "-shm"] {
                let _ = std::fs::remove_file(beside(&kept, end));
            }
            std::fs::write(&kept, bytes).expect("written");
            check(&kept, key, &made).why
        };
        let mut bad = good.clone();
        let middle = bad.len() / 2;
        bad[middle] ^= 1;
        assert_eq!(try_it(&bad, &a_key()), ["sha256", "damaged"]);
        let short = try_it(&good[..good.len() - 4096], &a_key());
        assert!(short.starts_with(&["bytes", "sha256"]), "{short:?}");
        let other = Key::parse(&"f123456789abcdef".repeat(10)).expect("a made-up key");
        assert_eq!(try_it(&good, &other), ["unreadable"]);
        assert_eq!(try_it(&good, &a_key()), NONE);
        std::fs::remove_file(&kept).expect("removed");
        assert_eq!(check(&kept, &a_key(), &made).why, ["missing"]);
    }

    #[test]
    fn pieces_make_the_copy_and_nothing_is_left() {
        let dir = Dir::new("pieces");
        let _conn = a_store(&dir);
        // What a process that stopped half way would leave.
        std::fs::write(staged(&dir.db()), b"half a copy").expect("a leftover");
        let raw = File::open(dir.db()).expect("the file");
        let (file, made) = take(&dir.db(), &a_key(), &raw).expect("a copy");
        let mut got = Vec::new();
        while (got.len() as u64) < made.bytes {
            got.extend(part(&file, made.bytes, got.len() as u64).expect("a piece"));
        }
        assert_eq!(got, std::fs::read(staged(&dir.db())).expect("the copy"));
        assert_eq!(part(&file, made.bytes, made.bytes), Ok(Vec::new()));
        clear(&dir.db()).expect("removed");
        for entry in std::fs::read_dir(&dir.0).expect("the directory") {
            let name = entry.expect("an entry").file_name();
            assert!(!name.to_string_lossy().contains("copy"), "{name:?}");
        }
    }
}
