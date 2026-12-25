// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The three files that say who may call and what there is: `scopes`, `callers`
//! and `rights.rows` in the folder `config`.
//!
//! They are read anew for every call, so a change counts from the next call on.
//! One bad line refuses the whole file, and with it every call: half a table is
//! never in force. An error names the file and the line, never what stands there.

use crate::ontology::Scope;
use crate::rights::{Rows, valid_agent};
use sha2::{Digest, Sha256};

/// Where the runtime puts the files for the service.
const FOLDER: &str = "config";

/// The name under which the nightly check writes its line. No caller can have it.
pub const CHECKER: &str = "checker";

pub struct Config {
    pub scopes: Scopes,
    pub callers: Callers,
    pub rights: Rows,
}

impl Config {
    pub fn read() -> Result<Config, String> {
        let file = |name: &str| {
            std::fs::read_to_string(format!("{FOLDER}/{name}")).map_err(|e| format!("{FOLDER}/{name}: {}", e.kind()))
        };
        Ok(Config {
            scopes: Scopes::parse(&file("scopes")?)?,
            callers: Callers::parse(&file("callers")?)?,
            rights: Rows::parse(&file("rights.rows")?)?,
        })
    }
}

/// The lines of a file that say something, with their numbers.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let numbered = text.lines().enumerate().map(|(n, line)| (n + 1, line.trim()));
    numbered.filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
}

/// The scopes there are: one name a line. The word `closed` behind a name shuts
/// that scope: nothing reads it and nothing writes to it, whatever the rights say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scopes(Vec<(Scope, bool)>);

impl Scopes {
    pub fn parse(text: &str) -> Result<Scopes, String> {
        let mut found: Vec<(Scope, bool)> = Vec::new();
        for (n, line) in lines(text) {
            let bad = |why: &str| format!("scopes, line {n}: {why}");
            let (name, open) = match line.split_whitespace().collect::<Vec<_>>()[..] {
                [name] => (name, true),
                [name, "closed"] => (name, false),
                _ => return Err(bad("a line is a name, or a name and the word closed")),
            };
            let scope = Scope::new(name).map_err(|e| bad(&e))?;
            if found.iter().any(|(s, _)| *s == scope) {
                return Err(bad("written twice"));
            }
            found.push((scope, open));
        }
        if found.is_empty() {
            return Err("the scopes file holds no scope".into());
        }
        Ok(Scopes(found))
    }

    /// The scope of this name, if it is there and open.
    pub fn open(&self, name: &str) -> Result<&Scope, String> {
        match self.0.iter().find(|(s, _)| s.as_str() == name) {
            Some((scope, true)) => Ok(scope),
            Some((_, false)) => Err("this scope is closed".into()),
            None => Err(format!("no such scope; there is {}", self.names().join(", "))),
        }
    }

    /// The names of the open ones, in the order of the file.
    pub fn names(&self) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(_, open)| *open)
            .map(|(s, _)| s.as_str())
            .collect()
    }
}

/// Who may call: one line `name|sha256 of the token` each. The token itself is in
/// the caller's hands only.
pub struct Callers(Vec<(String, [u8; 32])>);

impl Callers {
    pub fn parse(text: &str) -> Result<Callers, String> {
        let mut found: Vec<(String, [u8; 32])> = Vec::new();
        for (n, line) in lines(text) {
            let bad = |why: &str| format!("callers, line {n}: {why}");
            let (name, hash) = line
                .split_once('|')
                .ok_or_else(|| bad("a line is name|sha256 of the token"))?;
            if !valid_agent(name) || name == CHECKER {
                return Err(bad("this is not a name a caller can have"));
            }
            let hash = from_hex(hash).ok_or_else(|| bad("the hash is not 64 hex digits in lower case"))?;
            if found.iter().any(|(had, h)| had == name || *h == hash) {
                return Err(bad("a name or a token stands here twice"));
            }
            found.push((name.to_string(), hash));
        }
        if found.is_empty() {
            return Err("the callers file holds no caller".into());
        }
        Ok(Callers(found))
    }

    /// Whose token this is. Every line is compared in full, so the time says
    /// nothing about how near a wrong token came.
    pub fn of(&self, token: &str) -> Option<&str> {
        let shown: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut who = None;
        for (name, hash) in &self.0 {
            if same(&shown, hash) {
                who = Some(name.as_str());
            }
        }
        who
    }
}

/// Whether two hashes are the same, in a time that does not say where they
/// differ.
pub(crate) fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let differs = a.iter().zip(b).fold(0u8, |d, (a, b)| d | (a ^ b));
    std::hint::black_box(differs) == 0
}

pub(crate) fn from_hex(s: &str) -> Option<[u8; 32]> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0; 32];
    if s.len() != 64 {
        return None;
    }
    for (to, two) in out.iter_mut().zip(s.as_bytes().chunks(2)) {
        *to = digit(two[0])? << 4 | digit(two[1])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(token: &str) -> String {
        Sha256::digest(token.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn a_scope_is_open_closed_or_not_there() {
        let scopes = Scopes::parse("# ours\n\ngarden\n  kitchen \nold-house closed\n").unwrap();
        assert_eq!(scopes.names(), ["garden", "kitchen"]);
        assert_eq!(scopes.open("garden").unwrap().as_str(), "garden");
        assert!(scopes.open("old-house").unwrap_err().contains("closed"));
        let none = scopes.open("attic").unwrap_err();
        assert!(
            none.contains("garden, kitchen") && !none.contains("old-house"),
            "{none}"
        );
    }

    #[test]
    fn a_bad_scopes_file_opens_nothing() {
        for bad in [
            "",
            "# only a comment",
            "garden\ngarden",
            "garden\ngarden closed",
            "Garden",
            "garden shut",
            "a b closed",
        ] {
            assert!(Scopes::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Scopes::parse("garden\nGarden").unwrap_err().contains("line 2"));
    }

    #[test]
    fn a_token_belongs_to_one_caller_or_to_nobody() {
        let (ada, ben) = (hash("ada's token"), hash("ben's token"));
        let callers = Callers::parse(&format!("# who\nada|{ada}\nben|{ben}\n")).unwrap();
        assert_eq!(callers.of("ada's token"), Some("ada"));
        assert_eq!(callers.of("ben's token"), Some("ben"));
        for wrong in ["", "ada", "ada's token ", "Ada's token", ada.as_str()] {
            assert_eq!(callers.of(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_bad_callers_file_lets_nobody_in_and_is_not_repeated() {
        let (one, two) = (hash("1"), hash("2"));
        for bad in [
            format!("ada {two}"),
            format!("ada|{}", two.to_uppercase()),
            format!("ada|{}", &two[1..]),
            format!("ada|{two}0"),
            format!("Ada|{two}"),
            format!("|{two}"),
            format!("{CHECKER}|{two}"),
            format!("me|{two}"),
            format!("ada|{one}"),
        ] {
            let Err(e) = Callers::parse(&format!("me|{one}\n{bad}")) else {
                panic!("{bad:?} was taken");
            };
            assert!(e.contains("line 2") && !e.contains(&two) && !e.contains("ada"), "{e}");
        }
        assert!(Callers::parse("# nobody\n").is_err());
    }

    #[test]
    fn the_example_scopes_are_good() {
        let scopes = Scopes::parse(include_str!("../../config/scopes.example")).unwrap();
        assert_eq!(scopes.names(), ["notes"]);
    }
}
