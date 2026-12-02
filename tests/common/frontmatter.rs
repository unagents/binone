//! Frontmatter blocks for the data of tests, built from the item names the
//! server reads ([`binone::frontmatter`]), so that a change of those names is
//! made in one place.
#![allow(dead_code)] // each user takes a part

use binone::frontmatter::{APPROVAL_KEY, APPROVED_AT_KEY, APPROVED_WORD};

/// A block with the lines `key: value`, in order.
pub fn block(items: &[(&str, &str)]) -> String {
    let mut s = String::from("---\n");
    for (k, v) in items {
        s.push_str(&format!("{k}: {v}\n"));
    }
    s.push_str("---\n");
    s
}

/// A block that says "approved on `day`".
pub fn approved_on(day: &str) -> String {
    block(&[(APPROVAL_KEY, APPROVED_WORD), (APPROVED_AT_KEY, day)])
}

/// A block with only the approval word.
pub fn approval_only() -> String {
    block(&[(APPROVAL_KEY, APPROVED_WORD)])
}

/// A block with only the day of approval.
pub fn day_only(day: &str) -> String {
    block(&[(APPROVED_AT_KEY, day)])
}

/// A block with the approval item set to `word` and the day `day`.
pub fn with_word(word: &str, day: &str) -> String {
    block(&[(APPROVAL_KEY, word), (APPROVED_AT_KEY, day)])
}

/// A block that is not YAML, though it names both items.
pub fn not_yaml() -> String {
    format!("---\n{APPROVAL_KEY}: [{APPROVED_WORD}\n{APPROVED_AT_KEY}: {{2026-12-01\n---\n")
}
