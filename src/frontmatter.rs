//! The frontmatter block at the head of an artifact's document, and the
//! approval written in it (D9). Used by the request's detail (to read the
//! approval) and by the artifact read (to give the text without the block).
//!
//! PROVISIONAL: the names of the two items and the word that says "approved"
//! are a proposal the user has not settled yet. They are kept here only
//! ([`APPROVAL_KEY`], [`APPROVED_WORD`], [`APPROVED_AT_KEY`]); when they are
//! settled, change them here (and, if the form of the values changes,
//! [`read_approval`] and its tests).

use crate::service::Approval;
use yaml_rust2::{Yaml, YamlLoader};

/// The item that says how the document was approved.
pub const APPROVAL_KEY: &str = "approval";
/// The one value of [`APPROVAL_KEY`] read as approved.
pub const APPROVED_WORD: &str = "approved";
/// The item that holds the day of approval, `YYYY-MM-DD` (a day that exists).
pub const APPROVED_AT_KEY: &str = "approved_at";

/// The line that opens and closes a frontmatter block.
const FENCE: &str = "---";

/// A document cut at its frontmatter block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parted {
    /// The approval written in the block; [`Approval::none`] for anything but
    /// both items in their form (no block, a block that is not YAML, ...).
    pub approval: Approval,
    /// The text after the closing line, to the end, unchanged; the whole
    /// document when it has no block or its opening line is never closed.
    pub body: String,
}

/// Cut `text` at its frontmatter block and read the approval in it. The
/// block is the first line `---`, the next line `---` and what lies between.
/// The block is cut off even when it is not YAML. Never fails.
pub fn part(text: &str) -> Parted {
    match block_of(text) {
        Some((block, rest)) => Parted {
            approval: read_approval(block),
            body: rest.to_string(),
        },
        None => Parted {
            approval: Approval::none(),
            body: text.to_string(),
        },
    }
}

/// `(block, the text after the closing line)`; `None` when the first line is
/// not `---` or no line `---` follows it.
fn block_of(text: &str) -> Option<(&str, &str)> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if !is_fence(first) {
        return None;
    }
    let start = first.len();
    let mut at = start;
    for line in lines {
        if is_fence(line) {
            return Some((&text[start..at], &text[at + line.len()..]));
        }
        at += line.len();
    }
    None
}

fn is_fence(line: &str) -> bool {
    line.trim_end_matches('\n').trim_end_matches('\r') == FENCE
}

/// The approval of a block: approved only when [`APPROVAL_KEY`] is
/// [`APPROVED_WORD`] and [`APPROVED_AT_KEY`] is a `YYYY-MM-DD` day that
/// exists; the day is returned as written.
fn read_approval(block: &str) -> Approval {
    let Ok(docs) = YamlLoader::load_from_str(block) else {
        return Approval::none();
    };
    let Some(Yaml::Hash(items)) = docs.first() else {
        return Approval::none();
    };
    let text_of = |key: &str| match items.get(&Yaml::String(key.into())) {
        Some(Yaml::String(s)) => Some(s.as_str()),
        _ => None,
    };
    match (text_of(APPROVAL_KEY), text_of(APPROVED_AT_KEY)) {
        (Some(word), Some(day)) if word == APPROVED_WORD && is_day(day) => Approval::approved(day),
        _ => Approval::none(),
    }
}

/// `YYYY-MM-DD` and a day that exists in the Gregorian calendar.
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| {
        b[r.clone()]
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| s[r].parse::<u32>().ok())
            .flatten()
    };
    let (Some(y), Some(m), Some(d)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}
