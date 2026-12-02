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

/// The items of a request that binone manages in its frontmatter block
/// (D1). Their names are kept here only (design Risk 5).
pub const PROTOCOL_KEY: &str = "protocol";
/// See [`PROTOCOL_KEY`].
pub const PROJECT_KEY: &str = "project";
/// See [`PROTOCOL_KEY`].
pub const KIND_KEY: &str = "kind";
/// See [`PROTOCOL_KEY`]; a list of strings.
pub const TAGS_KEY: &str = "tags";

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

/// The managed items of a request (D1); an empty value is "not written".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Managed {
    pub protocol: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
}

/// A request's text cut at its frontmatter block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestText {
    /// The managed items read from the block; all empty when there is none.
    pub managed: Managed,
    /// The text after the block, unchanged; the whole text when it has no
    /// block that reads as a YAML mapping.
    pub body: String,
}

/// Read the managed items of a request's text (D1, D2 when reading). The
/// block is found as [`part`] finds it; only a block that reads as a YAML
/// mapping is cut off. Never fails.
pub fn read_request(text: &str) -> RequestText {
    let Some((block, rest)) = block_of(text) else {
        return RequestText {
            managed: Managed::default(),
            body: text.to_string(),
        };
    };
    match mapping_of(block) {
        Some(items) => RequestText {
            managed: managed_of(&items),
            body: rest.to_string(),
        },
        None => RequestText {
            managed: Managed::default(),
            body: text.to_string(),
        },
    }
}

/// The block as a YAML mapping; `None` when it does not read as one.
fn mapping_of(block: &str) -> Option<yaml_rust2::yaml::Hash> {
    let docs = YamlLoader::load_from_str(block).ok()?;
    match docs.into_iter().next() {
        Some(Yaml::Hash(items)) => Some(items),
        _ => None,
    }
}

/// A scalar as the string it reads as; `None` for anything else.
fn scalar_text(v: &Yaml) -> Option<String> {
    match v {
        Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
        Yaml::Integer(i) => Some(i.to_string()),
        Yaml::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

fn managed_of(items: &yaml_rust2::yaml::Hash) -> Managed {
    let get = |key: &str| items.get(&Yaml::String(key.into()));
    let text = |key: &str| get(key).and_then(scalar_text).unwrap_or_default();
    let tags = match get(TAGS_KEY) {
        Some(Yaml::Array(vs)) => vs
            .iter()
            .filter_map(scalar_text)
            .filter(|t| !t.is_empty())
            .collect(),
        Some(v) => scalar_text(v)
            .filter(|t| !t.is_empty())
            .into_iter()
            .collect(),
        None => Vec::new(),
    };
    Managed {
        protocol: text(PROTOCOL_KEY),
        project: text(PROJECT_KEY),
        kind: text(KIND_KEY),
        tags,
    }
}

#[cfg(test)]
mod managed_tests {
    use super::*;

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_the_four_items_and_leaves_the_body() {
        let t = read_request(
            "---\nprotocol: spec-driven\nproject: binone\nkind: feature\ntags: [ui, perf]\naliases: [x]\n---\n# Title\n\nbody\n",
        );
        assert_eq!(
            t.managed,
            Managed {
                protocol: "spec-driven".into(),
                project: "binone".into(),
                kind: "feature".into(),
                tags: tags(&["ui", "perf"]),
            }
        );
        assert_eq!(t.body, "# Title\n\nbody\n");
    }

    #[test]
    fn a_number_reads_as_its_text() {
        let t = read_request("---\nproject: 2026\n---\nb");
        assert_eq!(t.managed.project, "2026");
    }

    #[test]
    fn one_string_is_one_tag() {
        let t = read_request("---\ntags: ui\n---\nb");
        assert_eq!(t.managed.tags, tags(&["ui"]));
    }

    #[test]
    fn a_list_of_tags() {
        let t = read_request("---\ntags:\n  - ui\n  - perf\n---\nb");
        assert_eq!(t.managed.tags, tags(&["ui", "perf"]));
    }

    #[test]
    fn missing_items_are_empty() {
        let t = read_request("---\naliases: [x]\n---\nb");
        assert_eq!(t.managed, Managed::default());
        assert_eq!(t.body, "b");
    }

    #[test]
    fn values_of_another_form_are_empty() {
        let t = read_request("---\ntags: {a: 1}\nkind: [a]\nproject: {b: 2}\n---\nb");
        assert_eq!(t.managed, Managed::default());
        assert_eq!(t.body, "b");
    }

    #[test]
    fn no_block_is_all_body() {
        let text = "# Title\nkind: feature\n";
        let t = read_request(text);
        assert_eq!(t.managed, Managed::default());
        assert_eq!(t.body, text);
    }

    #[test]
    fn an_unclosed_block_is_all_body() {
        let text = "---\nkind: feature\n# Title\n";
        let t = read_request(text);
        assert_eq!(t.managed, Managed::default());
        assert_eq!(t.body, text);
    }

    #[test]
    fn a_block_that_is_no_mapping_stays_in_the_body() {
        for text in [
            "---\nkind: [a\n---\nb",
            "---\n- a\n- b\n---\nb",
            "---\njust text\n---\nb",
        ] {
            let t = read_request(text);
            assert_eq!(t.managed, Managed::default(), "{text:?}");
            assert_eq!(t.body, text);
        }
    }

    #[test]
    fn other_items_are_not_read() {
        let t = read_request("---\naliases: [a, b]\nkind: bug\n---\nb");
        assert_eq!(t.managed.kind, "bug");
        assert!(t.managed.tags.is_empty());
    }
}
