// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! How much memory the rewrite of the file takes, on made-up data. The store
//! allows a file of half its memory (`rewrite_most`), so the copy must stay well
//! under twice the file. A process has one peak, so this test has its own.

#![cfg(target_os = "linux")]

use plasma_memory_store::statements::FILE_ROOM;
use plasma_memory_store::{Key, file, make};

/// The most memory this process has had, in bytes.
fn peak() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("the status");
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let number = line.and_then(|l| l.trim().strip_suffix(" kB"));
    number.and_then(|n| n.parse::<i64>().ok()).expect("a peak") * 1024
}

#[test]
fn the_copy_takes_about_as_much_memory_as_the_file_has_in_use() {
    let dir = std::env::temp_dir().join(format!("memstore-memory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory");
    let digits = dir.join("key");
    // Made up: not a key of anything.
    std::fs::write(&digits, "0123456789abcdef".repeat(10)).expect("a key file");
    let key = Key::read(&digits).expect("a key");
    let conn = make(&dir.join("memory.db"), &key).expect("a new file");
    // Four rows a page, 64 MiB.
    conn.execute_batch(
        "CREATE TABLE notes (n INTEGER PRIMARY KEY, body TEXT);
         WITH RECURSIVE c (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 65536)
         INSERT INTO notes SELECT n, hex(randomblob(480)) FROM c;",
    )
    .expect("made-up rows");
    let used: i64 = conn
        .query_row(FILE_ROOM, [], |row| row.get(0))
        .expect("the bytes in use");
    assert!(used > 60 << 20, "{used}");
    let before = peak();
    assert_eq!(file::rewrite(&conn), Ok(()));
    let took = peak() - before;
    drop(conn);
    std::fs::remove_dir_all(&dir).expect("cleared");
    // The lower bound shows that the copy is seen at all.
    assert!(took > used / 2 && took < used * 3 / 2, "{took} for {used}");
}
