// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! What a record is called, and the few rules about records that need no store.

use unicode_normalization::UnicodeNormalization;

use crate::sqlstore::text_hash;

/// How many characters of the hash stand in an id.
const ID_CHARS: usize = 32;

/// The one form of a subject or a relation: Unicode NFC, lower case, no space at
/// the ends and one space between words. Hyphens, dots and colons stay, so
/// `host-1` and `host1` are two subjects: joining them by guess would join two
/// things that are not the same.
pub fn normalize(s: &str) -> String {
    let nfc: String = s.nfc().collect();
    nfc.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The key under which only one record is current: `<scope>|<subject>|<relation>`.
/// `None` for a record without a subject or a relation. Such a record never
/// replaces another by itself.
pub fn state_key(scope: &str, subject: &str, relation: &str) -> Option<String> {
    let (s, r) = (normalize(subject), normalize(relation));
    (!s.is_empty() && !r.is_empty()).then(|| format!("{scope}|{s}|{r}"))
}

/// A hash of the parts in their order. The length of each part goes in too, so
/// that `a`, `bc` and `ab`, `c` are not the same.
fn hash_of(parts: &[&str]) -> String {
    let joined: String = parts.iter().map(|p| format!("{}:{p}", p.len())).collect();
    text_hash(&joined)[..ID_CHARS].to_string()
}

/// The id of a record. The same text of the same type in the same scope has the
/// same id, so a save that is sent twice makes one record.
pub fn id_for(scope: &str, entity_type: &str, text: &str) -> String {
    format!("mem:{scope}:{}", hash_of(&[scope, entity_type, text]))
}

/// The id of one turn of a session.
pub fn episode_id_for(scope: &str, session_id: &str, text: &str) -> String {
    format!("mem:{scope}:ep:{}", hash_of(&[scope, session_id, text]))
}

/// The types that a promotion may not write: a person or an agent saves them.
pub fn human_only_type(entity_type: &str) -> bool {
    matches!(entity_type, "invariant" | "project_state")
}

/// Two lists of ids, each joined by `|`, as one list without doubles.
pub fn merge_lineage(a: &str, extra: &[String]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for x in a.split('|').chain(extra.iter().map(String::as_str)) {
        if !x.is_empty() && !seen.contains(&x) {
            seen.push(x);
        }
    }
    seen.join("|")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_folded_by_case_and_space_only() {
        assert_eq!(normalize("  Host:Box 1  "), "host:box 1");
        assert_eq!(normalize("host:box \t  1"), "host:box 1");
        assert_ne!(normalize("box-1"), normalize("box1"));
        let once = normalize("Host: Big  Box");
        assert_eq!(normalize(&once), once);
    }

    #[test]
    fn a_state_key_needs_a_subject_and_a_relation() {
        assert_eq!(
            state_key("garden", " SVC:Pump", "Version ").as_deref(),
            Some("garden|svc:pump|version")
        );
        assert_eq!(state_key("garden", "", "version"), None);
        assert_eq!(state_key("garden", "svc:pump", "   "), None);
    }

    #[test]
    fn an_id_is_the_same_for_the_same_text_and_for_nothing_else() {
        let id = id_for("garden", "finding", "a text");
        assert_eq!(id, id_for("garden", "finding", "a text"));
        assert_eq!(id.len(), "mem:garden:".len() + ID_CHARS);
        for other in [
            id_for("garden", "finding", "a text."),
            id_for("garden", "decision", "a text"),
            id_for("kitchen", "finding", "a text"),
        ] {
            assert_ne!(id, other);
        }
        assert_ne!(hash_of(&["a", "bc"]), hash_of(&["ab", "c"]));
        assert!(episode_id_for("garden", "s1", "a text").starts_with("mem:garden:ep:"));
    }

    #[test]
    fn lineage_keeps_the_first_order_and_no_doubles() {
        let more = ["b".to_string(), "c".to_string(), String::new()];
        assert_eq!(merge_lineage("a|b", &more), "a|b|c");
        assert_eq!(merge_lineage("", &more), "b|c");
    }

    #[test]
    fn a_promotion_never_writes_the_two_types_of_people() {
        assert!(human_only_type("invariant") && human_only_type("project_state"));
        assert!(!human_only_type("finding"));
    }
}
