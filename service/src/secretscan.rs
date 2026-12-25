// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! Every pattern a text is read against. A match does not say that there is a
//! secret (`token: none` matches too), so a save is refused on a part of them
//! only ([`refused`]).
//!
//! Three lists in one:
//!
//! - the shapes a secret has by itself ([`tripwire`]);
//! - the harvester's redaction rules (`hooks/harvest.sh`,
//!   `harvest_coverage.py`): login headers, provider tokens, and `name=value` with a prefix, a longer name, quotes or JSON;
//! - three that those rules miss: a value after a command-line flag, a list,
//!   and a quoted value with a space in front.
//!
//! Only the name of a pattern leaves here, never the text. Text that was
//! redacted already (`token: [REDACTED]`) and an empty value do not match. What
//! is still missed is in `docs/how-it-works.md`.

use crate::tripwire;
use serde_json::Value;
use std::collections::BTreeSet;

/// The words a secret goes by, in lower case.
const NAMES: [&[u8]; 7] = [
    b"password",
    b"passwd",
    b"secret",
    b"token",
    b"api_key",
    b"api-key",
    b"apikey",
];

/// What may follow the word and still be its name: `SECRET_ACCESS_KEY`.
const LONGER: [&[u8]; 4] = [b"access", b"key", b"value", b"base"];

/// What a redaction leaves in the place of a secret.
const REDACTED: [&[u8]; 2] = [b"[redacted]", b"[redacted private key]"];

/// How far one step reads on. Without an end, a long text of nothing but names
/// would be read once for each of them.
const REACH: usize = 4096;

/// The patterns `text` matches, by name.
pub fn matches(text: &str) -> BTreeSet<&'static str> {
    let low = text.to_ascii_lowercase();
    let l = low.as_bytes();
    let mut out: BTreeSet<&'static str> = tripwire::kinds(text).iter().map(|k| k.slug()).collect();
    for (at, _) in low.match_indices("authorization:") {
        let value = blank(l, at + "authorization:".len());
        for scheme in ["bearer", "basic"] {
            if l[value..].starts_with(scheme.as_bytes()) {
                let from = value + scheme.len();
                if blank(l, from) > from && run(l, blank(l, from), header) > 0 {
                    out.insert("login_header");
                }
            }
        }
    }
    for (at, _) in low.match_indices("bearer") {
        let from = at + "bearer".len();
        let value = blank(l, from);
        if starts_word(l, at) && value > from && run(l, value, header) >= 16 {
            out.insert("login_header");
        }
    }
    // As written: these prefixes are lower case.
    for (prefix, name) in [("sk-", "api_key"), ("glpat-", "gitlab_token")] {
        let b = text.as_bytes();
        let mut read_to = 0;
        for (at, _) in text.match_indices(prefix) {
            if at >= read_to && starts_word(b, at) {
                let n = run(b, at + prefix.len(), dashed);
                read_to = at + prefix.len() + n;
                if n >= 16 {
                    out.insert(name);
                }
            }
        }
    }
    for name in NAMES {
        let mut from = 0;
        while let Some(at) = find(l, name, from) {
            from = at + name.len();
            out.extend(named(l, at, from));
        }
    }
    out
}

/// The pattern a save is refused for, if there is one. A plain word, a place to
/// put a value and a short number are no reason: `token: none` and
/// `token: 4096` are what notes say every day.
pub fn refused(text: &str) -> Option<&'static str> {
    matches(text)
        .into_iter()
        .find(|name| !["named_word", "named_number"].contains(name))
}

/// The same for every text in `value`, at any depth, and for every name inside
/// an object. A name and its text are also read as one, so `{"token": "x9"}`
/// counts like `token: x9`.
pub fn refused_in(value: &Value) -> Option<&'static str> {
    match value {
        Value::String(text) => refused(text),
        Value::Array(items) => items.iter().find_map(refused_in),
        Value::Object(map) => map.iter().find_map(|(name, inner)| {
            let pair = inner.as_str().and_then(|text| refused(&format!("{name}: {text}")));
            refused(name).or(pair).or_else(|| refused_in(inner))
        }),
        _ => None,
    }
}

/// What the name at `at`, whose word ends at `end`, is given: the name of the
/// pattern, or `None` where no value follows.
fn named(l: &[u8], at: usize, end: usize) -> Option<&'static str> {
    let end = longer(l, end);
    let (many, end) = match l.get(end) {
        Some(b's') => (true, end + 1),
        _ => (false, end),
    };
    if let Some(found) = given(l, at, end, many) {
        return Some(found);
    }
    // `--db-password x`, and `"--password", "x"` in a list of arguments.
    let before = l[..at].iter().rev().take(REACH);
    let word = before.take_while(|c| dashed(**c)).count();
    let flag = !many && l[at - word..].starts_with(b"-");
    let value = end + run(l, end, |c| b"\\\"', \t".contains(&c));
    let ends = |c: &u8| b"-|&;<>)\r\n".contains(c);
    let there = value > end && l.get(value).is_some_and(|c| !ends(c));
    let found = flag && there && !redacted(l, value);
    found.then(|| {
        told(
            &l[value..value + run(l, value, bare)],
            place(&l[value..], true),
            "named_flag",
        )
    })
}

/// The end of the name with what may follow the word.
fn longer(l: &[u8], mut end: usize) -> usize {
    'more: loop {
        let from = end + usize::from(matches!(l.get(end), Some(b'_' | b'-')));
        for part in LONGER {
            if l[from..].starts_with(part) {
                end = from + part.len();
                continue 'more;
            }
        }
        return end;
    }
}

/// `= value` or `: value` after a name that ends at `end`. After a name in the
/// plural only a quoted value or a list counts: `tokens: 4096` is a number.
fn given(l: &[u8], at: usize, end: usize, many: bool) -> Option<&'static str> {
    let is = |i: usize, c: u8| l.get(i) == Some(&c);
    let quote = |i: usize| matches!(l.get(i), Some(b'"' | b'\''));
    let after = end + run(l, end, |c| c == b'\\');
    let name_quoted = quote(after);
    let after = blank(l, after + usize::from(name_quoted));
    let signs = run(l, after, |c| c == b'=' || c == b':');
    if signs == 0 {
        return None;
    }
    let after = after + signs;
    let value = blank(l, after + usize::from(is(after, b'>')));
    if is(value, b'[') && !redacted(l, value) {
        return listed(l, value + 1).then_some("named_list");
    }
    let open = value + run(l, value, |c| c == b'\\');
    if !quote(open) {
        let n = run(l, open, bare);
        let found = !many && n > 0 && !redacted(l, value);
        return found.then(|| told(&l[open..open + n], place(&l[open..], true), "named_value"));
    }
    let q = l[open];
    let inside = open + 1;
    let line = run(l, inside, |c| c != b'\n');
    let close = l[inside..inside + line].iter().position(|c| *c == q);
    let first = blank(l, inside);
    if first > inside {
        // `the word "token:" in the file`: the quote closes one before the name.
        let closes = !name_quoted && at > 0 && l[at - 1] == q;
        let far = close.is_some_and(|n| inside + n > first);
        return (!closes && far && !redacted(l, first)).then_some("named_quoted");
    }
    let n = match close {
        // An escaped quote is closed by an escaped quote.
        Some(n) => {
            n - l[inside..inside + n]
                .iter()
                .rev()
                .take(open - value)
                .filter(|c| **c == b'\\')
                .count()
        }
        None => run(l, inside, bare),
    };
    if n == 0 {
        // `""x""`: the value stands after more than one quote.
        let after = inside + run(l, inside, |c| c == q || c == b'\\');
        let there = after > inside && l.get(after).is_some_and(|c| !b"}])".contains(c));
        return (there && run(l, after, bare) > 0).then_some("named_quoted");
    }
    let found = !(redacted(l, inside) && REDACTED.contains(&&l[inside..inside + n]));
    let value = &l[inside..inside + n];
    found.then(|| told(value, place(value, false), "named_quoted"))
}

/// Whether a list that opened before `at` holds anything but redacted values.
fn listed(l: &[u8], mut at: usize) -> bool {
    loop {
        at += run(l, at, |c| c.is_ascii_whitespace() || b"\\\"',".contains(&c));
        match REDACTED.iter().find(|mark| l[at..].starts_with(mark)) {
            Some(mark) => at += mark.len(),
            None if l.get(at) == Some(&b']') => return goes_on(l, at),
            None => return at < l.len(),
        }
    }
}

/// Whether text goes on right behind the `]` at `at`, as in `password=[]x9`:
/// then the brackets are part of a value and not an empty list. Signs alone,
/// and an escaped line end or quote, are not such text.
fn goes_on(l: &[u8], at: usize) -> bool {
    let sign = |c: u8| c.is_ascii_punctuation() && c != b'\\' && bare(c);
    let at = at + run(l, at, sign);
    let escaped = l.get(at) == Some(&b'\\') && l.get(at + 1).is_none_or(|c| b"nrt\\\"'".contains(c));
    !escaped && l.get(at).is_some_and(|c| bare(*c))
}

/// How long the whole place for a value is that `t` starts with: `$NAME`,
/// `${NAME}`, `$(command)`, `<a name>`, `{name}` or `{{ name }}`.
fn held(t: &[u8]) -> Option<usize> {
    let inner = |c: u8| c.is_ascii_alphanumeric() || b" _.-".contains(&c);
    let braced = |from: usize| {
        let open = run(t, from, |c| c == b'{');
        let at = from + open + run(t, from + open, inner);
        let close = run(t, at, |c| c == b'}');
        ((1..=2).contains(&open) && close >= open).then_some(at + open)
    };
    match (t.first()?, t.get(1)) {
        (b'$', Some(b'(')) => {
            let end = 2 + run(t, 2, |c| c != b')' && c != b'\n');
            (t.get(end) == Some(&b')')).then_some(end + 1)
        }
        (b'$', Some(b'{')) => braced(1),
        (b'$', _) => {
            let n = run(t, 1, |c| c.is_ascii_alphanumeric() || c == b'_');
            (n > 0).then_some(1 + n)
        }
        (b'<', _) => {
            let end = 1 + run(t, 1, inner);
            (t.get(end) == Some(&b'>')).then_some(end + 1)
        }
        (b'{', _) => braced(0),
        _ => None,
    }
}

/// Whether the value that `t` starts with is nothing but places for a value,
/// with signs between and behind them. A password may start with `$`, `<` or
/// `{` too, so the start alone says nothing. `ends` tells that a blank or a
/// quote ends the value; without it `t` is all of a quoted value. A `{` that
/// opens an object counts as a place.
fn place(t: &[u8], ends: bool) -> bool {
    let next = t.get(blank(t, 1.min(t.len())));
    if t.first() == Some(&b'{') && matches!(next, None | Some(b'"' | b'\'' | b'\\')) {
        return true;
    }
    let Some(mut at) = held(t) else {
        return false;
    };
    while let Some(&c) = t.get(at) {
        // A chain of places longer than any walk here is not read to its end.
        if at > REACH {
            return false;
        }
        let escaped = c == b'\\' && t.get(at + 1).is_none_or(|c| b"nrt\\\"'".contains(c));
        if c == b'&' || escaped || (ends && !bare(c)) {
            break;
        }
        match held(&t[at..]) {
            Some(n) => at += n,
            None if c.is_ascii_punctuation() && !b"$<{".contains(&c) => at += 1,
            None => return false,
        }
    }
    true
}

/// A word such as `none`, or a place to put a value such as `$TOKEN` and
/// `<token>`, gets a name of its own, so that the likely ones stand out. A
/// password can be a plain word too, so it is named like the rest. So does a
/// number of up to six digits, which is a count more often than a secret.
fn told(value: &[u8], place: bool, name: &'static str) -> &'static str {
    let word = value.iter().all(|c| c.is_ascii_alphabetic() || b".)}".contains(c));
    let digits = value.iter().filter(|c| c.is_ascii_digit()).count();
    let number = digits > 0 && digits <= 6 && value.iter().all(|c| c.is_ascii_digit() || b".)}".contains(c));
    if place || word {
        "named_word"
    } else if number {
        "named_number"
    } else {
        name
    }
}

/// Whether a redaction's mark stands at `at` and the value ends with it.
fn redacted(l: &[u8], at: usize) -> bool {
    REDACTED.iter().any(|mark| {
        let ends = |i: usize| l.get(i).is_none_or(|c| !bare(*c));
        l[at..].starts_with(mark) && ends(at + mark.len())
    })
}

/// What an unquoted value is made of. A byte of a letter that is not ASCII is
/// part of it.
fn bare(c: u8) -> bool {
    !c.is_ascii_whitespace() && !b"\"',;".contains(&c)
}

/// What a login header's value is made of.
fn header(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"._~+/=-".contains(&c)
}

fn dashed(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

/// Whether a word starts at `at`.
fn starts_word(b: &[u8], at: usize) -> bool {
    at == 0 || !(b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_')
}

/// The first place from `at` on that is not blank.
fn blank(l: &[u8], at: usize) -> usize {
    at + run(l, at, |c| c.is_ascii_whitespace())
}

/// How many bytes from `from` on are `ok`, without a gap; [`REACH`] at most.
fn run(b: &[u8], from: usize, ok: impl Fn(u8) -> bool) -> usize {
    b.get(from..)
        .map_or(0, |rest| rest.iter().take(REACH).take_while(|c| ok(**c)).count())
}

fn find(l: &[u8], word: &[u8], from: usize) -> Option<usize> {
    let rest = l.get(from..)?;
    let at = rest.windows(word.len()).position(|w| w == word)?;
    Some(from + at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<&'static str> {
        matches(text).into_iter().collect()
    }

    // Every value below is made up.
    #[test]
    fn a_named_value_is_found_in_every_form_the_harvester_redacts() {
        for (text, name) in [
            ("APP_TOKEN=MADEUP-a1", "named_value"),
            ("DB_PASSWORD=MADEUP-a2 and more", "named_value"),
            ("SOME_API_KEY = MADEUP-a3", "named_value"),
            ("apiKey: MADEUP-a4", "named_value"),
            ("AWS_SECRET_ACCESS_KEY=MADEUP-d1", "named_value"),
            ("client_secret_key: MADEUP-d2", "named_value"),
            ("secret => MADEUP-d3", "named_value"),
            ("passwd:\n  MADEUP-d4", "named_value"),
            ("password=\"MADEUP-b1 MADEUP-b2\"", "named_quoted"),
            ("token='MADEUP-b3 MADEUP-b4'", "named_quoted"),
            ("{\"password\": \"MADEUP-c1\"}", "named_quoted"),
            ("{\"accessToken\":\"MADEUP-c2\"}", "named_quoted"),
            ("-d \"{\\\"password\\\": \\\"MADEUP-e1 e2\\\"}\"", "named_quoted"),
            ("token=\"MADEUP-f1 with no end", "named_quoted"),
            ("token=\"\"MADEUP-g1\"\"", "named_quoted"),
        ] {
            assert_eq!(names(text), [name], "{text}");
        }
    }

    #[test]
    fn what_those_rules_miss_is_found_too() {
        for (text, name) in [
            ("tool --password MADEUP-1 run", "named_flag"),
            ("tool --db-password MADEUP-1", "named_flag"),
            ("tool -token \"MADEUP-1\"", "named_flag"),
            ("[\"tool\", \"--api-key\", \"MADEUP-1\"]", "named_flag"),
            ("{\"token\": [\"MADEUP-1\"]}", "named_list"),
            ("{\"passwords\": [ \"MADEUP-1\", \"b\" ]}", "named_list"),
            ("secrets:\n  [MADEUP-1]", "named_list"),
            ("password=[]MADEUP-1", "named_list"),
            ("password: [ ]MADEUP-1", "named_list"),
            ("password=[]].-MADEUP-1", "named_list"),
            ("password=[]\\MADEUP-1", "named_list"),
            ("token: [\"[REDACTED]\"]MADEUP-1", "named_list"),
            ("password=\" MADEUP-1\"", "named_quoted"),
            ("{\"password\": \" MADEUP-1\"}", "named_quoted"),
            ("{\"tokens\": \"MADEUP-1\"}", "named_quoted"),
        ] {
            assert_eq!(names(text), [name], "{text}");
        }
    }

    #[test]
    fn a_plain_word_matches_under_a_name_of_its_own() {
        for text in [
            "token: none",
            "password=null",
            "the --password flag",
            "\"secret\": \"missing\"",
            "token=$TOKEN",
            "password: <the password>",
            "secret: {\"name\": 1}",
            "the token: it was rotated.",
        ] {
            assert_eq!(names(text), ["named_word"], "{text}");
        }
    }

    #[test]
    fn a_save_is_refused_for_a_value_and_not_for_a_word_or_a_count() {
        for text in [
            "APP_TOKEN=MADEUP-a1",
            "{\"password\": \"MADEUP-c1\"}",
            "tool --password MADEUP-1 run",
            "password: 0123456789",
            "the token: none, but DB_PASSWORD=MADEUP-2",
            "DB_PASSWORD=$MADEUP-1",
            "DB_PASSWORD=<MADEUP-1",
            "DB_PASSWORD={MADEUP-1}x9",
            "DB_PASSWORD=\"$TOKEN MADEUP-1\"",
            "tool --password $x9.MADEUP run",
        ] {
            assert!(refused(text).is_some(), "{text}");
        }
        let chain = format!("token={}", "$a.".repeat(REACH));
        assert!(refused(&chain).is_some(), "a chain of places past the walk's end");
        for text in [
            "",
            "token: none",
            "token=$TOKEN",
            "token=\"${TOKEN}\"",
            "password=$(cat /run/made-up)",
            "password: <the password>",
            "secret: {{ .Values.secret }}",
            "token: ${{ secrets.TOKEN }}",
            "send `token=$TOKEN`, then wait",
            "/run?token=$TOKEN&page=2",
            "APP_TOKEN=$USER:$PASS",
            "token: 4096",
            "max_token=4096.",
            "the token was rotated on Tuesday",
            "DB_PASSWORD=[REDACTED]",
        ] {
            assert_eq!(refused(text), None, "{text}");
        }
    }

    #[test]
    fn every_text_of_the_arguments_is_read() {
        use serde_json::json;
        for args in [
            json!({"text": "APP_TOKEN=MADEUP-a1"}),
            json!({"paths": ["a", {"b": "APP_TOKEN=MADEUP-a1"}]}),
            json!({"APP_TOKEN=MADEUP-a1": 1}),
            json!({"extra": {"password": "MADEUP-1"}}),
        ] {
            assert!(refused_in(&args).is_some(), "{args}");
        }
        let plain = json!({"text": "the pump runs", "limit": 5, "token": "none", "live": true, "x": null});
        assert_eq!(refused_in(&plain), None);
    }

    #[test]
    fn text_with_no_value_and_redacted_text_do_not_match() {
        for text in [
            "",
            "the token was rotated on Tuesday",
            "the word \"token:\" in the file",
            "the word \"token:\" in the \"file\"",
            "max tokens: 4096, tokens=12",
            "password=\"\" token='' secret:",
            "{\"password\": \\\"\\\"}",
            "{\"password\":\"\"}",
            "{\"token\": []}",
            "{\"a\": [{\"token\": [ ]}], \"b\": 1}",
            "{\\\"token\\\": []}\\n",
            "[\"token=[]\", 1]",
            "it says `token: []`.",
            "token: [] and more",
            "token=[]",
            "token: [REDACTED]",
            "DB_PASSWORD=[REDACTED] and more",
            "{\"password\": \"[REDACTED]\", \"token\": [\"[REDACTED]\"]}",
            "secret_key: [REDACTED PRIVATE KEY]",
            "Authorization: [REDACTED]",
            "Authorization: Bearer $TOKEN",
            "tool --password [REDACTED] run",
            "tool --token --verbose",
            "tool --max-tokens 4096",
            "tool --password-stdin < file",
            "- token rotation",
            "an api-key rotation, a per-token cost",
            "task-0123456789-abcdefghij",
        ] {
            assert_eq!(names(text), Vec::<&str>::new(), "{text}");
        }
        // The mark with a rest behind it hides nothing.
        for text in ["token: [REDACTED]x9", "token=\"[REDACTED] x9\""] {
            assert_eq!(matches(text).len(), 1, "{text}");
        }
        assert_eq!(names("token: [\"[REDACTED]\", \"x9\"]"), ["named_list"]);
    }

    #[test]
    fn headers_and_provider_tokens_are_found_by_the_shorter_rule_too() {
        for (text, name) in [
            ("Authorization:  Basic eA==", "login_header"),
            ("sent bearer abcdefghij012345", "login_header"),
            (concat!("sk", "-", "madeupmadeupmade"), "api_key"),
            (concat!("glpat", "-", "madeupmadeupmade"), "gitlab_token"),
        ] {
            assert_eq!(names(text), [name], "{text}");
        }
    }

    #[test]
    fn every_pattern_of_a_text_is_named_and_a_name_matches_none() {
        let key = concat!("-----BEGIN", " PRIVATE KEY-----");
        let cloud = concat!("AKIA", "ABCDEFGHIJKLMNOP");
        let text = format!("{key} {cloud} token: none, DB_PASSWORD=x9");
        let all = ["cloud_key_id", "key_block", "named_value", "named_word"];
        assert_eq!(names(&text), all);
        let ours = ["named_flag", "named_list", "named_quoted", "gitlab_token"];
        for name in all.iter().chain(&ours) {
            assert_eq!(names(name), Vec::<&str>::new());
        }
    }

    #[test]
    fn long_and_odd_text_is_read_to_its_end() {
        for part in ["token:\"", "token:", "token-", "sk-", "token: [", "é token=é "] {
            matches(&part.repeat(5_000));
        }
        for text in ["token", "tokens", "token=", "token=\"", "token=\\", "token: ["] {
            assert_eq!(names(text), Vec::<&str>::new(), "{text}");
        }
        for text in ["é token=é", "password=\"é\""] {
            assert_eq!(matches(text).len(), 1, "{text}");
        }
    }
}
