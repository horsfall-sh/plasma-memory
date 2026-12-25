// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The statements the store runs for a client, and no others.
//!
//! Spin's database client rewrites a statement before it sends it (spacing, a
//! trailing `;`, the case of a literal's prefix), so the text is compared token
//! by token. The store then runs **the listed statement**, never the text it
//! was sent: a loose match can pick a listed statement, it cannot add to one.

use crate::statements::statement_list;
use std::collections::HashMap;
use std::sync::LazyLock;

static LIST: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    statement_list()
        .into_iter()
        .filter_map(|listed| form(listed).map(|f| (f, listed)))
        .collect()
});

/// The listed statement that `sent` is a spelling of.
pub fn allowed(sent: &str) -> Option<&'static str> {
    LIST.get(&form(sent)?).copied()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// A statement as its tokens: space and comments dropped, letters outside
/// quotes in lower case, a trailing `;` dropped. `None` for text that cannot be
/// read whole: a NUL, or a quote or comment that does not end.
fn form(sql: &str) -> Option<String> {
    if sql.contains('\0') {
        return None;
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_ascii_whitespace() => {}
            '-' if chars.peek() == Some(&'-') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut star = false;
                loop {
                    let n = chars.next()?;
                    if star && n == '/' {
                        break;
                    }
                    star = n == '*';
                }
            }
            '\'' | '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                let mut quoted = String::from(c);
                loop {
                    let n = chars.next()?;
                    quoted.push(n);
                    if n != close {
                        continue;
                    }
                    // A doubled quote is the quote itself.
                    if close != ']' && chars.peek() == Some(&close) {
                        quoted.push(close);
                        chars.next();
                        continue;
                    }
                    break;
                }
                tokens.push(quoted);
            }
            c if is_word(c) => {
                let mut word = String::from(c.to_ascii_lowercase());
                while let Some(&n) = chars.peek() {
                    if !is_word(n) {
                        break;
                    }
                    word.push(n.to_ascii_lowercase());
                    chars.next();
                }
                tokens.push(word);
            }
            c => tokens.push(c.to_string()),
        }
    }
    while tokens.last().is_some_and(|t| t == ";") {
        tokens.pop();
    }
    if tokens.is_empty() {
        return None;
    }
    Some(tokens.join("\u{1}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statements::{BEGIN, META_GET, SCHEMA};
    use crate::{Key, make};

    #[test]
    fn each_listed_statement_is_allowed() {
        for statement in statement_list() {
            assert_eq!(allowed(statement), Some(statement));
        }
    }

    /// Two listed statements with one form would let one stand for the other.
    #[test]
    fn no_two_listed_statements_read_alike() {
        let mut texts = statement_list();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(LIST.len(), texts.len());
    }

    #[test]
    fn another_spelling_gives_the_listed_text() {
        for sent in [
            "BEGIN IMMEDIATE",
            "BEGIN IMMEDIATE;",
            "begin  immediate ;\n",
            "BEGIN /* a note */ IMMEDIATE",
            "-- a note\nBEGIN IMMEDIATE",
        ] {
            assert_eq!(allowed(sent), Some(BEGIN), "{sent:?}");
        }
        assert_eq!(allowed("select value from meta where key=?1;"), Some(META_GET));
    }

    #[test]
    fn anything_else_is_refused() {
        for sent in [
            "",
            ";",
            "BEGIN",
            "BEGINIMMEDIATE",
            "BEGIN IMMEDIATE\0",
            "BEGIN IMMEDIATE /*",
            "BEGIN IMMEDIATE '",
            "BEGIN 'IMMEDIATE'",
            "BEGIN \"IMMEDIATE\"",
            "BEGIN IMMEDIATE; DELETE FROM audit",
            "BEGIN IMMEDIATE -- x\n; COMMIT",
            "DELETE FROM audit",
            "SELECT * FROM facts",
        ] {
            assert_eq!(allowed(sent), None, "{sent:?}");
        }
    }

    /// Inside quotes, case and space are the value.
    #[test]
    fn quoted_text_is_read_as_written() {
        assert_eq!(form("SELECT 'A  b'"), form("select 'A  b';"));
        assert_ne!(form("SELECT 'A'"), form("SELECT 'a'"));
        assert_ne!(form("SELECT 'a b'"), form("SELECT 'a  b'"));
        assert_ne!(form("SELECT 'it''s'"), form("SELECT 'it' 's'"));
        assert_ne!(form("SELECT '--x'"), form("SELECT ''"));
    }

    /// No listed statement sets or reads a setting of the engine, names
    /// another file or loads code.
    #[test]
    fn no_listed_statement_is_a_pragma_or_reaches_outside_the_file() {
        for statement in statement_list() {
            let upper = statement.to_ascii_uppercase();
            let words = upper.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            for word in words {
                assert!(
                    !["PRAGMA", "ATTACH", "DETACH", "VACUUM", "LOAD_EXTENSION"].contains(&word)
                        && !word.starts_with("SQLCIPHER"),
                    "{word} in {statement}"
                );
            }
        }
    }

    #[test]
    fn the_keyed_file_takes_every_listed_statement() {
        let dir = std::env::temp_dir().join(format!("memstore-{}-listed", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory for the test");
        // Made up: not a key of anything.
        let key = Key::parse(&"0123456789abcdef".repeat(10)).expect("a made-up key");
        let conn = make(&dir.join("memory.db"), &key).expect("a new file");
        for statement in SCHEMA {
            conn.execute_batch(statement).expect("a table statement");
        }
        for statement in statement_list() {
            if let Err(e) = conn.prepare(statement) {
                panic!("the engine refuses a statement: {statement}: {e}");
            }
        }
        drop(conn);
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}
