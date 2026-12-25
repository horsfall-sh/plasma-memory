// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! The one pattern list for text that looks like it holds a secret.
//!
//! The service reads a save's text against this list before it stores
//! anything, and a reason before it keeps it. A match names the **kind** of
//! pattern. It never names, returns or logs the text.
//!
//! What the list is built for:
//!
//! - **A prefix alone is not a secret.** A token kind is matched by its
//!   prefix followed by enough of the characters such a token is made of, so
//!   a note that says "tokens start with `ghp_`" is kept.
//! - **Hashes are not secrets.** A run of hex digits up to 64 long is kept:
//!   commit ids, message ids and SHA-256 sums are what agents write down all
//!   day. A longer hex run is refused.
//! - **A long run is refused only when it is mixed**: 40 or more characters
//!   of the kind packed keys are made of, with upper-case letters,
//!   lower-case letters and a digit among them, and changing between those
//!   three all the time, as a packed key does. Lower-case paths and ids with
//!   dashes pass, and so does a long path that ends in an upper-case file
//!   name: its letters and digits come in blocks.
//!
//! What it does not catch is said in the page `docs/how-it-works.md`: a key written as 64 or fewer hex digits, a lower-case-only token, a
//! password in plain words, a secret split over two arguments.
//!
//! This module reads no store and no clock. It is pure, so every kind has a
//! test that runs without the service. There is no regex crate in the guest.

use serde_json::Value;

/// What a piece of text looks like it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A `-----BEGIN ...` block: a private key, or a certificate.
    KeyBlock,
    /// An `Authorization` header with its value, or `bearer` and a token.
    Header,
    /// A GitHub token.
    GitHub,
    /// A Slack token.
    Slack,
    /// A cloud access key id.
    CloudKey,
    /// An `sk-` API key.
    ApiKey,
    /// A signed web token: two packed parts that each start with `eyJ`.
    WebToken,
    /// A long run of packed characters in mixed case with a digit.
    MixedRun,
    /// A run of hex digits longer than a SHA-256 sum.
    HexRun,
}

impl Kind {
    /// The kind as the refusal's audit line names it.
    pub fn slug(self) -> &'static str {
        match self {
            Kind::KeyBlock => "key_block",
            Kind::Header => "login_header",
            Kind::GitHub => "github_token",
            Kind::Slack => "slack_token",
            Kind::CloudKey => "cloud_key_id",
            Kind::ApiKey => "api_key",
            Kind::WebToken => "web_token",
            Kind::MixedRun => "mixed_run",
            Kind::HexRun => "hex_run",
        }
    }

    /// The kind as the caller is told it.
    pub fn words(self) -> &'static str {
        match self {
            Kind::KeyBlock => "a key or certificate block",
            Kind::Header => "a login header or a bearer token",
            Kind::GitHub => "a GitHub token",
            Kind::Slack => "a Slack token",
            Kind::CloudKey => "a cloud access key id",
            Kind::ApiKey => "an API key",
            Kind::WebToken => "a signed web token",
            Kind::MixedRun => "a run of 40 or more letters and digits in mixed case",
            Kind::HexRun => "a run of more than 64 hex digits",
        }
    }
}

/// The shortest packed run that is looked at.
const RUN: usize = 40;

/// The longest hex run that is kept: a SHA-256 sum, a message id.
const HEX: usize = 64;

/// How many upper-case and how many lower-case letters make a run mixed.
const MIXED: usize = 4;
/// A mixed run changes between upper case, lower case and digits at least
/// once in this many characters. A packed key does so about six times in
/// ten; a path does so a few times in all.
const SWITCH: usize = 4;

/// The fewest token characters after `Authorization: Bearer` or `Basic`.
/// A placeholder such as `$TOKEN` or `<token>` has none.
const HEADER_VALUE: usize = 8;

/// The fewest token characters after a bare `bearer`.
const BEARER_VALUE: usize = 20;

/// The fewest characters after a GitHub prefix.
const GITHUB_BODY: usize = 20;

/// The fewest characters after a Slack prefix.
const SLACK_BODY: usize = 10;

/// The characters after a cloud access key id's prefix.
const CLOUD_BODY: usize = 16;

/// The fewest characters after `sk-`.
const API_BODY: usize = 20;

/// The fewest characters of one part of a signed web token, `eyJ` included.
const WEB_PART: usize = 13;

/// Header forms, in lower case, and the fewest token characters after each.
const HEADERS: [(&str, usize); 3] = [
    ("authorization: bearer ", HEADER_VALUE),
    ("authorization: basic ", HEADER_VALUE),
    ("bearer ", BEARER_VALUE),
];

/// GitHub token prefixes, in lower case.
const GITHUB: [&str; 6] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];

/// Slack token prefixes, in lower case.
const SLACK: [&str; 5] = ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"];

/// Cloud access key id prefixes, as written.
const CLOUD: [&str; 2] = ["AKIA", "ASIA"];

/// A letter, a digit or `_`.
fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// A letter, a digit, `-` or `_`.
fn dashed(c: u8) -> bool {
    word(c) || c == b'-'
}

/// What a header's token is made of.
fn token(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"._~+/=-".contains(&c)
}

/// What a packed key is made of: both base64 alphabets.
fn packed(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"+/=_-".contains(&c)
}

/// An upper-case letter or a digit.
fn upper_or_digit(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

/// How many bytes from `from` on are `ok`, without a gap.
fn run(b: &[u8], from: usize, ok: fn(u8) -> bool) -> usize {
    b.get(from..)
        .map_or(0, |rest| rest.iter().take_while(|c| ok(**c)).count())
}

/// Every place `word` starts in `b`.
fn places<'a>(b: &'a [u8], word: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    b.windows(word.len())
        .enumerate()
        .filter(move |(_, at)| *at == word)
        .map(|(i, _)| i)
}

/// Whether `b[at]` starts a word: nothing, or no letter or digit, is before it.
fn bare(b: &[u8], at: usize) -> bool {
    at == 0 || !b[at - 1].is_ascii_alphanumeric()
}

/// Whether `prefix` stands in `b` at the start of a word and at least
/// `least` bytes that are `ok` follow it.
fn follows(b: &[u8], prefix: &str, least: usize, ok: fn(u8) -> bool) -> bool {
    let prefix = prefix.as_bytes();
    places(b, prefix).any(|i| bare(b, i) && run(b, i + prefix.len(), ok) >= least)
}

/// `sk-` at the start of a word, then enough key characters with a digit
/// among them. Without the digit rule a dashed name such as
/// `sk-learn-...` would be refused.
fn api_key(b: &[u8]) -> bool {
    // A later `sk-` in a run already read has a shorter tail of the same run,
    // so it cannot pass where the first one failed: each run is read once.
    let mut read_to = 0;
    places(b, b"sk-").any(|i| {
        if i < read_to || !bare(b, i) {
            return false;
        }
        let n = run(b, i + 3, dashed);
        read_to = i + 3 + n;
        n >= API_BODY && b[i + 3..i + 3 + n].iter().any(u8::is_ascii_digit)
    })
}

/// Two packed parts joined by a dot, each starting with `eyJ`.
fn web_token(b: &[u8]) -> bool {
    // As in `api_key`: the first `eyJ` of a run is the longest, so one suffices.
    let mut read_to = 0;
    places(b, b"eyJ").any(|i| {
        if i < read_to {
            return false;
        }
        let n = run(b, i, dashed);
        read_to = i + n;
        n >= WEB_PART
            && b.get(i + n) == Some(&b'.')
            && b[i + n + 1..].starts_with(b"eyJ")
            && run(b, i + n + 1, dashed) >= WEB_PART
    })
}

/// Upper-case letter, lower-case letter or digit; `None` for a character
/// that only joins (a dash, a slash and the like).
fn class(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(0),
        b'a'..=b'z' => Some(1),
        b'0'..=b'9' => Some(2),
        _ => None,
    }
}

/// How often the class changes along `part`, joining characters skipped.
fn switches(part: &[u8]) -> usize {
    let mut last = None;
    let mut changed = 0;
    for now in part.iter().filter_map(|c| class(*c)) {
        if last.is_some_and(|before| before != now) {
            changed += 1;
        }
        last = Some(now);
    }
    changed
}

/// Every kind, in the order one is named.
const KINDS: [Kind; 9] = [
    Kind::KeyBlock,
    Kind::Header,
    Kind::GitHub,
    Kind::Slack,
    Kind::CloudKey,
    Kind::ApiKey,
    Kind::WebToken,
    Kind::MixedRun,
    Kind::HexRun,
];

/// What a run of packed characters is by its length and make-up: hex longer
/// than a SHA-256 sum, or packed and mixed.
fn long_run(part: &[u8]) -> Option<Kind> {
    if part.len() < RUN {
        return None;
    }
    if part.iter().all(u8::is_ascii_hexdigit) {
        return (part.len() > HEX).then_some(Kind::HexRun);
    }
    let upper = part.iter().filter(|c| c.is_ascii_uppercase()).count();
    let lower = part.iter().filter(|c| c.is_ascii_lowercase()).count();
    let digit = part.iter().any(u8::is_ascii_digit);
    let mixed = upper >= MIXED && lower >= MIXED && digit;
    (mixed && switches(part) * SWITCH >= part.len()).then_some(Kind::MixedRun)
}

/// The kinds of secret `text` looks like it holds, looked for one by one in
/// the order of [`KINDS`]. `low` is the text in lower case.
fn seen<'a>(text: &'a str, low: &'a str) -> impl Iterator<Item = Kind> + 'a {
    let (b, l) = (text.as_bytes(), low.as_bytes());
    KINDS.into_iter().filter(move |kind| match kind {
        Kind::KeyBlock => low.contains("-----begin"),
        Kind::Header => HEADERS.iter().any(|(form, least)| follows(l, form, *least, token)),
        Kind::GitHub => GITHUB.iter().any(|p| follows(l, p, GITHUB_BODY, word)),
        Kind::Slack => SLACK.iter().any(|p| follows(l, p, SLACK_BODY, dashed)),
        Kind::CloudKey => CLOUD.iter().any(|p| follows(b, p, CLOUD_BODY, upper_or_digit)),
        Kind::ApiKey => api_key(b),
        Kind::WebToken => web_token(b),
        Kind::MixedRun | Kind::HexRun => b.split(|c| !packed(*c)).any(|part| long_run(part) == Some(*kind)),
    })
}

/// The kind of secret `text` looks like it holds, if any. The first kind in
/// the order of [`Kind`] wins; which one is named does not change the
/// answer to "is it refused".
pub fn kind(text: &str) -> Option<Kind> {
    // Lower-casing ASCII keeps every byte in its place.
    seen(text, &text.to_ascii_lowercase()).next()
}

/// Every kind `text` looks like it holds, in the order of [`KINDS`].
pub fn kinds(text: &str) -> Vec<Kind> {
    seen(text, &text.to_ascii_lowercase()).collect()
}

/// The first kind found in any text of `value`: every string at any depth,
/// and every name inside an object. Numbers, booleans and null hold no text.
pub fn kind_in(value: &Value) -> Option<Kind> {
    match value {
        Value::String(text) => kind(text),
        Value::Array(items) => items.iter().find_map(kind_in),
        Value::Object(map) => map
            .iter()
            .find_map(|(name, inner)| kind(name).or_else(|| kind_in(inner))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_run_of_prefixes_is_read_once() {
        // A megabyte each: read once per prefix, this would not finish.
        for part in ["sk-", "eyJ"] {
            let text = part.repeat(350_000);
            assert!(!api_key(text.as_bytes()));
            assert!(!web_token(text.as_bytes()));
        }
        let key = format!("sk-sk-{}1", "a".repeat(API_BODY));
        assert!(api_key(key.as_bytes()));
        let token = format!("eyJeyJ{0}.eyJ{0}", "a".repeat(WEB_PART));
        assert!(web_token(token.as_bytes()));
    }
    use serde_json::json;

    /// A commit id: 40 hex digits.
    const SHA: &str = "1f3a9c0b7d2e5a8f4c6b1d0e9a8f7b6c5d4e3f2a";
    /// The SHA-256 sum of the word "test": 64 hex digits.
    const SUM: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    /// Fifty-one packed characters, made up: the base64 of a line of filler.
    /// Its first 40 already hold four upper-case and four lower-case letters
    /// and a digit; its first 39 are one short of a run.
    const PACKED: &str = "Zm9vYmFyQmF6UXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUpLTE1OT1A";

    // Every sample below is made up. Each is put together from its prefix and
    // a filler body, so no line of this file is itself such a token.
    const GITHUB_SAMPLE: &str = concat!("ghp", "_", "abcdefghijklmnopqrstuvwxyz0123456789");
    const SLACK_SAMPLE: &str = concat!("xoxb", "-", "0123456789-abcdefghij");
    const CLOUD_SAMPLE: &str = concat!("AKIA", "ABCDEFGHIJKLMNOP");
    const API_SAMPLE: &str = concat!("sk", "-", "made-up-0123456789abcdefghij");
    const WEB_SAMPLE: &str = concat!("eyJ", "hbGciOiJub25lIn0", ".", "eyJ", "zdWIiOiJtYWRlLXVwIn0", ".c2ln");

    #[test]
    fn every_kind_is_refused_and_named() {
        let twice = format!("{SHA}{SHA}");
        let cases: [(&str, Kind); 16] = [
            ("-----BEGIN PRIVATE KEY-----\nMIIB", Kind::KeyBlock),
            ("pasted: -----begin openssh private key-----", Kind::KeyBlock),
            ("-----BEGIN CERTIFICATE-----", Kind::KeyBlock),
            ("Authorization: Bearer abc.def.ghi", Kind::Header),
            ("authorization: basic dXNlcjpwYXNz", Kind::Header),
            ("curl -H 'bearer abcdefghij0123456789abcd'", Kind::Header),
            (GITHUB_SAMPLE, Kind::GitHub),
            (concat!("github_pat", "_", "11abcdefg0abcdefghijkl"), Kind::GitHub),
            (SLACK_SAMPLE, Kind::Slack),
            (CLOUD_SAMPLE, Kind::CloudKey),
            (concat!("ASIA", "0123456789ABCDEF"), Kind::CloudKey),
            (API_SAMPLE, Kind::ApiKey),
            (WEB_SAMPLE, Kind::WebToken),
            (PACKED, Kind::MixedRun),
            (&PACKED[..40], Kind::MixedRun),
            (twice.as_str(), Kind::HexRun),
        ];
        for (text, want) in cases {
            assert_eq!(kind(text), Some(want), "{}", want.slug());
            // In the middle of a sentence too.
            let inside = format!("the value was {text} and it was pasted");
            assert_eq!(kind(&inside), Some(want), "inside: {}", want.slug());
        }
        // Two in one text: the first is named, and both are listed.
        let two = format!("{twice} {SLACK_SAMPLE}");
        assert_eq!(kind(&two), Some(Kind::Slack));
        assert_eq!(kinds(&two), [Kind::Slack, Kind::HexRun]);
        // Each kind has a case above.
        for k in KINDS {
            assert!(cases.iter().any(|(_, want)| *want == k), "{}", k.slug());
        }
    }

    #[test]
    fn what_agents_write_all_day_is_kept() {
        let two_ids = format!("{SHA}/{SHA}");
        let kept = [
            "",
            "the build went green on the second run",
            SHA,
            SUM,
            two_ids.as_str(),
            "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "task=01234567-89ab-7cde-8f01-23456789abcd",
            "refs/ci/results/unit-tests/1f3a9c0b7d2e5a8f4c6b1d0e9a8f7b6c5d4e3f2a/1",
            "library/gardening/sources/greenhouse-watering-times/index",
            "notes/2026/order-of-work-0a1b2c3d4e5f.md",
            "docs/how-it-works.md section 7",
            // A prefix alone, or a word that only starts like one.
            "the bearer token was rotated on Tuesday",
            "Authorization: Bearer $TOKEN",
            "Authorization: Bearer <token>",
            "GitHub tokens start with ghp_ or github_pat_",
            "Slack tokens start with xoxb- or xoxp-",
            "such an id starts with AKIA",
            "keys with the sk- prefix",
            "sk-learn-compatible-estimators-are-fine",
            "task-0123456789-abcdefghij-0123456789",
            "the header of such a token starts with eyJ",
            // A long path with digits that ends in an upper-case file name.
            "/scratch/user-1000/s/0123456789/pad/wt/deploy/build-service/ALLOWLIST",
            "/home/user/git/some-repo/services/some-service-v2/README",
            "COMPACT_WINDOW_SETTING=200000_and_Some_more_Words_here_To_fill",
            // One short of each long run.
            &PACKED[..39],
        ];
        for text in kept {
            assert_eq!(kind(text), None, "{text}");
        }
    }

    #[test]
    fn the_long_run_rules_hold_at_their_edges() {
        // Hex: 64 is kept, 65 is not.
        assert_eq!(kind(SUM), None);
        assert_eq!(kind(&format!("{SUM}a")), Some(Kind::HexRun));
        // Upper-case hex is hex.
        assert_eq!(kind(&SUM.to_ascii_uppercase()), None);
        // Packed: 39 is kept, 40 is not.
        assert_eq!(kind(&PACKED[..39]), None);
        assert_eq!(kind(&PACKED[..40]), Some(Kind::MixedRun));
        // A long run in one case, or without a digit, is kept: paths and names.
        assert_eq!(kind(&"abcdefghij".repeat(5)), None);
        assert_eq!(kind(&"ghijk01234".repeat(5)), None);
        assert_eq!(kind(&"GHIJKghijk".repeat(5)), None);
        // Mixed, but in blocks: kept. A packed key changes all the time.
        let blocks = format!("{}{}{}", "GHIJKLMNOP", "ghijklmnop".repeat(2), "0123456789".repeat(2));
        assert_eq!(kind(&blocks), None);
        // Ten changes in 40 characters is refused, ten in 41 is kept.
        let at = format!("{}{}1", "Gg".repeat(5), "g".repeat(29));
        let under = format!("{}{}1", "Gg".repeat(5), "g".repeat(30));
        assert_eq!((at.len(), switches(at.as_bytes())), (40, 10));
        assert_eq!((under.len(), switches(under.as_bytes())), (41, 10));
        assert_eq!(kind(&at), Some(Kind::MixedRun));
        assert_eq!(kind(&under), None);
        // A gap ends a run: the same characters in two halves are kept.
        let halves = format!("{} {}", &PACKED[..25], &PACKED[25..]);
        assert_eq!(kind(&halves), None);
    }

    #[test]
    fn a_prefix_inside_a_word_is_not_a_token() {
        // "task-..." holds "sk-", "flask" ends in "sk", "PAKIA..." holds "AKIA".
        let inside = [
            concat!("ta", "sk-", "made-up-0123456789abcdefghij"),
            concat!("P", "AKIA", "ABCDEFGHIJKLMNOP"),
            concat!("ug", "ghp_", "abcdefghijklmnopqrstuvwxyz"),
        ];
        for text in inside {
            assert_eq!(kind(text), None, "{text}");
        }
    }

    #[test]
    fn the_names_of_the_kinds_differ_and_hold_no_sample() {
        let mut slugs: Vec<&str> = KINDS.iter().map(|k| k.slug()).collect();
        let mut words: Vec<&str> = KINDS.iter().map(|k| k.words()).collect();
        slugs.sort_unstable();
        slugs.dedup();
        words.sort_unstable();
        words.dedup();
        assert_eq!(slugs.len(), KINDS.len());
        assert_eq!(words.len(), KINDS.len());
        // A name is itself safe to store and to log.
        for k in KINDS {
            assert_eq!(kind(k.slug()), None);
            assert_eq!(kind(k.words()), None);
        }
    }

    #[test]
    fn every_text_of_a_value_is_read() {
        assert_eq!(kind_in(&json!(GITHUB_SAMPLE)), Some(Kind::GitHub));
        assert_eq!(kind_in(&json!({ "text": GITHUB_SAMPLE })), Some(Kind::GitHub));
        assert_eq!(kind_in(&json!({ "tags": ["a", SLACK_SAMPLE] })), Some(Kind::Slack));
        assert_eq!(
            kind_in(&json!({ "a": { "b": [{ "c": CLOUD_SAMPLE }] } })),
            Some(Kind::CloudKey)
        );
        // The name inside an object is text too.
        let mut named = serde_json::Map::new();
        named.insert(API_SAMPLE.to_string(), json!(1));
        assert_eq!(kind_in(&json!({ "meta": Value::Object(named) })), Some(Kind::ApiKey));
        // No text, no kind.
        assert_eq!(kind_in(&json!({ "n": 12345, "ok": true, "none": null })), None);
        assert_eq!(
            kind_in(&json!({ "text": "a plain note", "tags": ["x"], "sha": SHA })),
            None
        );
    }
}
