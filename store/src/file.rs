// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Opening the file. The order of the steps matters, and each one fails closed.

use crate::statements::FILE_ROOM;
use crate::{Fault, Key, alike};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

/// How long a second writer waits for the first.
const BUSY: Duration = Duration::from_secs(5);

/// The memory this process may use, as the kernel holds it to that.
const MEMORY_LIMIT: &str = "/sys/fs/cgroup/memory.max";
/// The limit of the store's pod, for where none can be read.
const MEMORY: u64 = 512 << 20;
/// However much memory there is: the file and as long a log, together 4 GiB,
/// must fit on the claim of 5 GiB.
const REWRITE_LARGEST: u64 = 2 << 30;

/// Whether a file with anything in it is at `path`.
fn there(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0)
}

/// Make the file, once, before the store is served for the first time. A file
/// that is there already is left as it is.
pub fn make(path: &Path, key: &Key) -> Result<Connection, Fault> {
    if there(path) {
        return Err(Fault::Exists);
    }
    checked(path, key, OpenFlags::SQLITE_OPEN_CREATE)
}

/// Open the file at `path`: the whole check, once, when the process starts and
/// before anyone else holds the file. It never makes one: a lost or empty disk
/// must stop the store, not leave it answering that there are no records.
pub fn open(path: &Path, key: &Key) -> Result<Connection, Fault> {
    if !there(path) {
        return Err(Fault::Missing);
    }
    checked(path, key, OpenFlags::empty())
}

/// The steps of [`make`] and [`open`].
///
/// 1. The engine says it is SQLCipher. Plain SQLite takes `PRAGMA key` without
///    a word and writes readable pages.
/// 2. The key, before anything reads the file.
/// 3. The cipher is attached to this connection, on OpenSSL.
/// 4. A first read: a wrong key, an unencrypted file and damage at the start
///    of the file show here.
/// 5. The log is written into the main file. A crash can leave a page there
///    half written that the log still holds whole.
/// 6. Every page passes its check.
/// 7. Temporary data in memory, a write-ahead log, full sync. Each is read back.
///    Then the function the search by meaning calls ([`alike`]).
fn checked(path: &Path, key: &Key, create: OpenFlags) -> Result<Connection, Fault> {
    let conn = keyed(path, key, create)?;
    checkpoint(&conn)?;
    whole(&conn)?;
    settle(&conn)?;
    Ok(conn)
}

/// One more connection to a file `open` has checked (steps 1 to 4 and 7). It
/// never makes a file.
pub fn connect(path: &Path, key: &Key) -> Result<Connection, Fault> {
    let conn = keyed(path, key, OpenFlags::empty())?;
    settle(&conn)?;
    Ok(conn)
}

/// Write the log into the main file and empty it.
pub fn checkpoint(conn: &Connection) -> Result<(), Fault> {
    // The first column is 1 when another connection held the file.
    match first_number(conn, "PRAGMA wal_checkpoint(TRUNCATE)") {
        Some(0) => Ok(()),
        _ => Err(Fault::InUse),
    }
}

/// Write the whole file anew from what is in it now, so that nothing freed
/// before, by whatever version of the store, is left in any page of it.
///
/// The copy is built in memory (`temp_store`) and goes, sealed like every page,
/// into the log as one transaction. Until that is whole the file is as it was,
/// and a stop leaves it so; from then on the log has every page, and the next
/// start ends the work ([`checked`], step 5). Then the log is written over the
/// file, which is cut to its new length, and emptied. Another connection's
/// write waits for all of this as for any other write, and fails after
/// [`BUSY`]. `InUse` means that a reader kept the log from being emptied: what
/// was freed can still be there, and this must be called again.
pub fn rewrite(conn: &Connection) -> Result<(), Fault> {
    rewrite_up_to(conn, rewrite_most())
}

/// The most bytes in use that are written anew: half the memory this process
/// may use, because the copy is built there (`tests/memory.rs` measures it).
pub fn rewrite_most() -> i64 {
    most_with(std::fs::read_to_string(MEMORY_LIMIT).ok().as_deref())
}

fn most_with(limit: Option<&str>) -> i64 {
    let bytes = limit.and_then(|l| l.trim().parse().ok()).unwrap_or(MEMORY);
    i64::try_from((bytes / 2).min(REWRITE_LARGEST)).unwrap_or(0)
}

fn rewrite_up_to(conn: &Connection, most: i64) -> Result<(), Fault> {
    // Free pages are not copied, so they do not count.
    match first_number(conn, FILE_ROOM) {
        Some(used) if used <= most => {}
        Some(_) => return Err(Fault::TooLarge),
        None => return Err(Fault::Unreadable),
    }
    conn.execute_batch("VACUUM").map_err(|_| Fault::NotRewritten)?;
    checkpoint(conn)
}

fn keyed(path: &Path, key: &Key, create: OpenFlags) -> Result<Connection, Fault> {
    // No URI flag: the path is a path.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | create;
    let conn = Connection::open_with_flags(path, flags).map_err(|_| Fault::Unreadable)?;
    if first_text(&conn, "PRAGMA cipher_version").is_none() {
        return Err(Fault::NoCipher);
    }
    conn.busy_timeout(BUSY).map_err(|_| Fault::Setting)?;
    conn.execute_batch(&key.statement()).map_err(|_| Fault::Unreadable)?;
    if first_text(&conn, "PRAGMA cipher_provider").as_deref() != Some("openssl") {
        return Err(Fault::NoCipher);
    }
    first_number(&conn, "SELECT count(*) FROM sqlite_master").ok_or(Fault::Unreadable)?;
    Ok(conn)
}

fn settle(conn: &Connection) -> Result<(), Fault> {
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA synchronous = FULL;")
        .map_err(|_| Fault::Setting)?;
    if first_number(conn, "PRAGMA temp_store") != Some(2)
        || first_number(conn, "PRAGMA synchronous") != Some(2)
        || first_text(conn, "PRAGMA journal_mode = WAL").as_deref() != Some("wal")
        // What a removed row held is written over, not left in the free pages.
        || first_number(conn, "PRAGMA secure_delete = ON") != Some(1)
    {
        return Err(Fault::Setting);
    }
    alike::teach(conn).map_err(|_| Fault::Setting)
}

/// Every page of the main file passes its check. The engine answers with one row
/// for each page that does not.
pub fn whole(conn: &Connection) -> Result<(), Fault> {
    let mut stmt = conn
        .prepare("PRAGMA cipher_integrity_check")
        .map_err(|_| Fault::Damaged)?;
    let mut rows = stmt.query([]).map_err(|_| Fault::Damaged)?;
    match rows.next() {
        Ok(None) => Ok(()),
        _ => Err(Fault::Damaged),
    }
}

pub(crate) fn first_text(conn: &Connection, sql: &str) -> Option<String> {
    conn.query_row(sql, [], |row| row.get::<_, String>(0))
        .ok()
        .filter(|value| !value.is_empty())
}

pub(crate) fn first_number(conn: &Connection, sql: &str) -> Option<i64> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statements::*;
    use rusqlite::params;
    use std::path::PathBuf;

    /// Made-up text, looked for in the bytes on the disk.
    const MARKER: &str = "made-up-marker zebra 4417";
    const PAGE: usize = 4096;

    /// Made up: not a key of anything.
    fn digits() -> String {
        "0123456789abcdef".repeat(10)
    }

    fn a_key() -> Key {
        Key::parse(&digits()).expect("a made-up key")
    }

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("memstore-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("a directory for the test");
            Self(path)
        }

        fn db(&self) -> PathBuf {
            self.0.join("memory.db")
        }

        /// Whether any file in the directory holds these bytes.
        fn holds(&self, needle: &str) -> bool {
            std::fs::read_dir(&self.0).expect("the directory").any(|entry| {
                let bytes = std::fs::read(entry.expect("an entry").path()).expect("a file");
                bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
            })
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Enough rows for several pages, in a table and in the full-text index.
    fn fill(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE notes (n INTEGER PRIMARY KEY, body TEXT NOT NULL) STRICT; \
             CREATE VIRTUAL TABLE words USING fts5(body);",
        )
        .expect("the tables");
        for n in 0..200 {
            let body = format!("{MARKER} row {n}");
            conn.execute("INSERT INTO notes (body) VALUES (?1)", [&body])
                .expect("a row");
            conn.execute("INSERT INTO words (body) VALUES (?1)", [&body])
                .expect("its words");
        }
    }

    #[test]
    fn nothing_readable_reaches_the_disk() {
        let dir = Dir::new("sealed");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        fill(&conn);
        let log = dir.0.join("memory.db-wal");
        assert!(
            std::fs::metadata(&log).expect("the log").len() > 0,
            "the log must be in use"
        );
        assert!(!dir.holds(MARKER) && !dir.holds("zebra"), "with the log open");
        assert_eq!(first_number(&conn, "PRAGMA wal_checkpoint(TRUNCATE)"), Some(0));
        drop(conn);
        assert!(!dir.holds(MARKER) && !dir.holds("zebra"), "after the close");
        assert!(!dir.holds("SQLite format 3"));

        // The control: the same writes without a key are found, so the check can see.
        let plain = Dir::new("plain-control");
        let conn = Connection::open(plain.db()).expect("a plain file");
        fill(&conn);
        drop(conn);
        assert!(plain.holds(MARKER) && plain.holds("zebra"));
    }

    #[test]
    fn the_same_key_opens_it_again() {
        let dir = Dir::new("again");
        fill(&make(&dir.db(), &a_key()).expect("a new file"));
        let conn = open(&dir.db(), &a_key()).expect("the same file");
        let found = first_number(&conn, "SELECT count(*) FROM words WHERE words MATCH 'zebra'");
        assert_eq!(found, Some(200));
    }

    /// Every page as the engine reads it, decrypted, the free ones too.
    fn pages(conn: &mut Connection) -> Vec<u8> {
        conn.serialize("main").expect("the pages").to_vec()
    }

    fn has(bytes: &[u8], needle: &str) -> bool {
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    fn save(conn: &Connection, n: i64, text: &str) {
        let id = format!("mem:garden:{n:016x}");
        let fact = params![
            id, "garden", "finding", text, "", "", "", "", "", "", 0, 5, "", "", "claimed", "", "", 1.0, "", "{}"
        ];
        conn.execute(FACT_ADD, fact).expect("a record");
        conn.execute(FTS_ADD, params![n, text, "", ""]).expect("its words");
    }

    fn erase(conn: &Connection, n: i64) {
        conn.execute(FTS_DROP, [n]).expect("its words go");
        assert_eq!(conn.execute(FACT_ERASE, [n]), Ok(1));
    }

    #[test]
    fn a_rewrite_leaves_nothing_of_a_hidden_record_in_any_page() {
        let dir = Dir::new("rewrite");
        let mut conn = make(&dir.db(), &a_key()).expect("a new file");
        for statement in SCHEMA {
            conn.execute_batch(statement).expect("a table statement");
        }
        // The setting under which what is freed is not written over.
        assert_eq!(first_number(&conn, "PRAGMA secure_delete = OFF"), Some(0));
        for n in 1..=200 {
            let text = format!("{MARKER} row {n} {}", "and more of it ".repeat(40));
            save(&conn, n, &text);
        }
        save(&conn, 201, "the made-up lamp is on");
        for n in 1..=200 {
            let why = "a longer reason ".repeat(20);
            let hidden = conn.execute(FACT_HIDE, params![n, 6, "someone", why]);
            assert_eq!(hidden, Ok(1));
        }
        for n in 1..=150 {
            erase(&conn, n);
        }
        // From here as this store runs, to the end of the purge.
        settle(&conn).expect("the settings");
        for n in 151..=200 {
            erase(&conn, n);
        }
        conn.execute(FTS_MERGE, []).expect("one index");
        // The control: without the rewrite the text is still there.
        checkpoint(&conn).expect("the log is in the file");
        assert!(has(&pages(&mut conn), MARKER));

        let before = std::fs::metadata(dir.db()).expect("the file").len();
        assert_eq!(rewrite(&conn), Ok(()));
        let now = pages(&mut conn);
        assert!(!has(&now, MARKER) && !has(&now, "zebra"));
        assert!(has(&now, "the made-up lamp is on"));
        // Those are all the bytes there are: the file has no more, the log none.
        let size = |path: PathBuf| std::fs::metadata(path).expect("a file").len();
        assert_eq!(size(dir.db()), now.len() as u64);
        let count = first_number(&conn, "PRAGMA page_count").expect("a count");
        assert_eq!(now.len(), count as usize * PAGE, "the size of a page");
        assert!(size(dir.db()) < before);
        assert_eq!(size(dir.0.join("memory.db-wal")), 0);
        assert!(!dir.holds("made-up lamp"), "sealed on the disk");
        assert_eq!(whole(&conn), Ok(()));
        let found = "SELECT count(*) FROM facts_fts WHERE facts_fts MATCH 'lamp'";
        assert_eq!(first_number(&conn, found), Some(1));
        drop(conn);
        assert!(open(&dir.db(), &a_key()).is_ok());
    }

    #[test]
    fn a_stop_in_the_middle_of_a_rewrite_loses_nothing() {
        let dir = Dir::new("rewrite-stopped");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        fill(&conn);
        conn.execute_batch("DELETE FROM notes WHERE n > 100")
            .expect("free pages");
        checkpoint(&conn).expect("an empty log");
        let before = std::fs::read(dir.db()).expect("the file");
        conn.execute_batch("VACUUM").expect("into the log");
        let log = std::fs::read(dir.0.join("memory.db-wal")).expect("the log");
        checkpoint(&conn).expect("into the file");
        let after = std::fs::read(dir.db()).expect("the file");
        assert!(after != before && log.len() > 4 * PAGE);
        // Half of the new pages over the old ones.
        let half = after.len() / PAGE / 2 * PAGE;
        let mixed = [&after[..half], &before[half..]].concat();
        // The file, and how much of the log had been written.
        let stops = [
            ("no log", &before, 0),
            ("half the log", &before, log.len() / 2),
            ("all but the end", &before, log.len() - 1),
            ("the log", &before, log.len()),
            ("half the file", &mixed, log.len()),
        ];
        for (at, file, end) in stops {
            let stopped = Dir::new("rewrite-stopped-at");
            std::fs::write(stopped.db(), file).expect("the file");
            std::fs::write(stopped.0.join("memory.db-wal"), &log[..end]).expect("the log");
            let conn = open(&stopped.db(), &a_key()).expect(at);
            for (sql, n) in [
                ("SELECT count(*) FROM notes", 100),
                ("SELECT count(*) FROM words WHERE words MATCH 'zebra'", 200),
            ] {
                assert_eq!(first_number(&conn, sql), Some(n), "{at}");
            }
            let checked = first_text(&conn, "PRAGMA integrity_check");
            assert_eq!(checked.as_deref(), Some("ok"), "{at}");
        }
    }

    #[test]
    fn a_rewrite_that_cannot_be_done_says_so() {
        let dir = Dir::new("rewrite-refused");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        fill(&conn);
        checkpoint(&conn).expect("an empty log");
        let before = std::fs::read(dir.db()).expect("the file");
        let used = first_number(&conn, FILE_ROOM).expect("the bytes in use");
        assert!(used > 0 && used <= before.len() as i64);
        assert_eq!(rewrite_up_to(&conn, used - 1), Err(Fault::TooLarge));
        assert_eq!(std::fs::read(dir.db()).expect("the file"), before);
        let other = connect(&dir.db(), &a_key()).expect("another connection");
        for one in [&conn, &other] {
            one.busy_timeout(Duration::from_millis(50)).expect("set");
        }
        // Another's save goes first, and it is kept.
        other
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO notes (body) VALUES ('one more')")
            .expect("a save");
        assert_eq!(rewrite(&conn), Err(Fault::NotRewritten));
        assert_eq!(std::fs::read(dir.db()).expect("the file"), before);
        other.execute_batch("COMMIT").expect("the save");
        // A reader keeps the log from being emptied.
        other.execute_batch("BEGIN").expect("a transaction");
        let count = "SELECT count(*) FROM notes";
        assert_eq!(first_number(&other, count), Some(201));
        assert_eq!(rewrite(&conn), Err(Fault::InUse));
        assert_eq!(first_number(&other, count), Some(201));
        other.execute_batch("COMMIT").expect("the reader ends");
        assert_eq!(rewrite(&conn), Ok(()));
        assert_eq!(first_number(&other, count), Some(201));
    }

    #[test]
    fn what_can_be_written_anew_follows_the_memory_there_is() {
        const MIB: i64 = 1 << 20;
        for (limit, most) in [
            (Some("536870912\n"), 256 * MIB),
            (Some("2147483648\n"), 1024 * MIB),
            (Some("68719476736\n"), 2048 * MIB),
            // No limit, none that can be read, and nonsense: as the pod has it.
            (Some("max\n"), 256 * MIB),
            (None, 256 * MIB),
            (Some("-1"), 256 * MIB),
        ] {
            assert_eq!(most_with(limit), most, "{limit:?}");
        }
    }

    #[test]
    fn free_pages_do_not_count_as_in_use() {
        let dir = Dir::new("in-use");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        fill(&conn);
        conn.execute_batch("DELETE FROM notes WHERE n > 100")
            .expect("free pages");
        let free = first_number(&conn, "PRAGMA freelist_count").expect("a number");
        assert!(free > 0);
        let all = first_number(&conn, "PRAGMA page_count").expect("a number");
        let used = first_number(&conn, FILE_ROOM).expect("a number");
        assert_eq!(used, (all - free) * PAGE as i64);
        assert_eq!(rewrite_up_to(&conn, used), Ok(()));
    }

    #[test]
    fn a_missing_or_empty_file_is_refused_and_not_made() {
        let dir = Dir::new("missing");
        assert_eq!(open(&dir.db(), &a_key()).err(), Some(Fault::Missing));
        assert!(!dir.db().exists());
        std::fs::write(dir.db(), b"").expect("an empty file");
        assert_eq!(open(&dir.db(), &a_key()).err(), Some(Fault::Missing));
        assert_eq!(std::fs::metadata(dir.db()).expect("the file").len(), 0);
        // One that was made and never written to is a file with a page in it.
        drop(make(&dir.db(), &a_key()).expect("a new file"));
        assert!(open(&dir.db(), &a_key()).is_ok());
    }

    #[test]
    fn a_file_that_is_there_is_not_made_again() {
        let dir = Dir::new("made-twice");
        fill(&make(&dir.db(), &a_key()).expect("a new file"));
        let before = std::fs::read(dir.db()).expect("the file");
        assert_eq!(make(&dir.db(), &a_key()).err(), Some(Fault::Exists));
        assert_eq!(std::fs::read(dir.db()).expect("the file"), before);
    }

    #[test]
    fn a_wrong_key_opens_nothing() {
        let dir = Dir::new("wrong-key");
        fill(&make(&dir.db(), &a_key()).expect("a new file"));
        // One digit of the cipher key, then one digit of the HMAC key.
        for at in [0, 64] {
            let mut other = digits().into_bytes();
            other[at] = b'f';
            let other = String::from_utf8(other).expect("digits");
            let got = open(&dir.db(), &Key::parse(&other).expect("a made-up key"));
            assert_eq!(got.err(), Some(Fault::Unreadable), "digit {at}");
        }
        assert!(open(&dir.db(), &a_key()).is_ok());
    }

    #[test]
    fn a_changed_page_is_refused() {
        let dir = Dir::new("changed");
        fill(&make(&dir.db(), &a_key()).expect("a new file"));
        let mut bytes = std::fs::read(dir.db()).expect("the file");
        assert!(bytes.len() >= 3 * PAGE, "{} bytes", bytes.len());
        let at = bytes.len() - 100;
        bytes[at] ^= 1;
        std::fs::write(dir.db(), bytes).expect("written back");
        assert_eq!(open(&dir.db(), &a_key()).err(), Some(Fault::Damaged));
    }

    #[test]
    fn a_half_written_page_that_the_log_holds_is_repaired() {
        let dir = Dir::new("half-written");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        conn.execute_batch("CREATE TABLE one (body TEXT NOT NULL) STRICT; INSERT INTO one VALUES ('before');")
            .expect("a table of one page");
        assert_eq!(first_number(&conn, "PRAGMA wal_checkpoint(TRUNCATE)"), Some(0));
        conn.execute_batch("UPDATE one SET body = 'after'").expect("the update");
        let page =
            first_number(&conn, "SELECT rootpage FROM sqlite_master WHERE name = 'one'").expect("its page") as usize;
        // The file and the log as a crash while the log was written back would leave them.
        let crashed = Dir::new("half-written-after");
        std::fs::copy(dir.db(), crashed.db()).expect("the file");
        std::fs::copy(dir.0.join("memory.db-wal"), crashed.0.join("memory.db-wal")).expect("the log");
        let mut bytes = std::fs::read(crashed.db()).expect("the copy");
        bytes[(page - 1) * PAGE + 10] ^= 1;
        std::fs::write(crashed.db(), bytes).expect("written back");
        let conn = open(&crashed.db(), &a_key()).expect("the log holds the page");
        assert_eq!(first_text(&conn, "SELECT body FROM one").as_deref(), Some("after"));
    }

    #[test]
    fn a_file_that_is_not_encrypted_is_refused_and_left_alone() {
        let dir = Dir::new("not-encrypted");
        fill(&Connection::open(dir.db()).expect("a plain file"));
        let before = std::fs::read(dir.db()).expect("the file");
        assert_eq!(open(&dir.db(), &a_key()).err(), Some(Fault::Unreadable));
        assert_eq!(std::fs::read(dir.db()).expect("the file"), before);
    }

    #[test]
    fn the_settings_are_in_force() {
        let dir = Dir::new("settings");
        let conn = make(&dir.db(), &a_key()).expect("a new file");
        assert_eq!(first_number(&conn, "PRAGMA temp_store"), Some(2));
        assert_eq!(first_number(&conn, "PRAGMA synchronous"), Some(2));
        assert_eq!(first_number(&conn, "PRAGMA secure_delete"), Some(1));
        assert_eq!(first_text(&conn, "PRAGMA journal_mode").as_deref(), Some("wal"));
        assert_eq!(first_text(&conn, "PRAGMA cipher_provider").as_deref(), Some("openssl"));
        assert_eq!(whole(&conn), Ok(()));
    }
}
