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

/// The managed items sent with a save; `None` leaves an item as it is, an
/// empty value removes it (D2 when writing).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedUpdate {
    pub protocol: Option<String>,
    pub project: Option<String>,
    pub kind: Option<String>,
    pub tags: Option<Vec<String>>,
}

impl ManagedUpdate {
    /// `(item name, the line to write or None to remove)` for each sent item.
    fn lines(&self) -> Vec<(&'static str, Option<String>)> {
        let text = |key: &'static str, v: &Option<String>| {
            v.as_ref().map(|v| {
                (
                    key,
                    (!v.is_empty()).then(|| format!("{key}: {}\n", scalar_yaml(v))),
                )
            })
        };
        let tags = self.tags.as_ref().map(|ts| {
            let ts: Vec<&String> = ts.iter().filter(|t| !t.is_empty()).collect();
            let line = (!ts.is_empty()).then(|| {
                let items: Vec<String> = ts.iter().map(|t| tag_yaml(t)).collect();
                format!("{TAGS_KEY}: [{}]\n", items.join(", "))
            });
            (TAGS_KEY, line)
        });
        [
            text(PROTOCOL_KEY, &self.protocol),
            text(PROJECT_KEY, &self.project),
            text(KIND_KEY, &self.kind),
            tags,
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// A double-quoted YAML string; JSON's form is one.
fn quoted(v: &str) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| format!("{v:?}"))
}

/// `v` as written after `key: `, plain when it reads back as the same string.
fn scalar_yaml(v: &str) -> String {
    let plain = YamlLoader::load_from_str(&format!("k: {v}"))
        .ok()
        .and_then(|d| match d.into_iter().next() {
            Some(Yaml::Hash(h)) => h.get(&Yaml::String("k".into())).cloned(),
            _ => None,
        });
    if plain == Some(Yaml::String(v.to_string())) {
        v.to_string()
    } else {
        quoted(v)
    }
}

/// `v` as an element of a flow list, plain when it reads back the same.
fn tag_yaml(v: &str) -> String {
    let plain = YamlLoader::load_from_str(&format!("[{v}]"))
        .ok()
        .and_then(|d| match d.into_iter().next() {
            Some(Yaml::Array(a)) if a.len() == 1 => a.into_iter().next(),
            _ => None,
        });
    if plain == Some(Yaml::String(v.to_string())) {
        v.to_string()
    } else {
        quoted(v)
    }
}

/// Whether `line` opens the top-level item `key`.
fn opens_item(line: &str, key: &str) -> bool {
    line.strip_prefix(key).is_some_and(|r| r.starts_with(':'))
}

/// Whether `line` belongs to the value of the item above it.
fn continues_item(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t') || line.starts_with('-')
}

/// Put the sent managed items into `text` (D2 when writing). Only the lines of
/// the sent items change; the other lines of the block and the text after it
/// stay as they are. A block left with no line, or only with comment and
/// blank lines, is removed. With no block that
/// reads as a mapping, a new block is put at the head when an item has a value.
pub fn write_managed(text: &str, update: &ManagedUpdate) -> String {
    let lines = update.lines();
    if lines.is_empty() {
        return text.to_string();
    }
    let parted = block_of(text).filter(|(block, _)| mapping_of(block).is_some());
    let Some((block, rest)) = parted else {
        let new: String = lines.into_iter().filter_map(|(_, l)| l).collect();
        if new.is_empty() {
            return text.to_string();
        }
        return format!("{FENCE}\n{new}{FENCE}\n{text}");
    };
    let mut kept: Vec<String> = block.split_inclusive('\n').map(str::to_string).collect();
    for (key, line) in lines {
        let Some(at) = kept.iter().position(|l| opens_item(l, key)) else {
            if let Some(line) = line {
                kept.push(line);
            }
            continue;
        };
        let end = at
            + 1
            + kept[at + 1..]
                .iter()
                .take_while(|l| continues_item(l))
                .count();
        kept.splice(at..end, line);
    }
    if kept.iter().all(|l| {
        let l = l.trim();
        l.is_empty() || l.starts_with('#')
    }) {
        return rest.to_string();
    }
    // `block` and `rest` are slices of `text`: keep its fence lines as written
    let start = block.as_ptr() as usize - text.as_ptr() as usize;
    let opening = &text[..start];
    let closing = &text[start + block.len()..text.len() - rest.len()];
    format!("{opening}{}{closing}{rest}", kept.concat())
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

    fn set(f: impl FnOnce(&mut ManagedUpdate)) -> ManagedUpdate {
        let mut u = ManagedUpdate::default();
        f(&mut u);
        u
    }

    #[test]
    fn changing_kind_changes_only_its_line() {
        let text = "---\naliases: [a, b]\nkind: feature\n# note\n---\n# Title\n\nbody\n";
        let got = write_managed(text, &set(|u| u.kind = Some("bug".into())));
        assert_eq!(
            got,
            "---\naliases: [a, b]\nkind: bug\n# note\n---\n# Title\n\nbody\n"
        );
    }

    #[test]
    fn tags_are_added_and_emptied() {
        let text = "---\nkind: feature\n---\nbody";
        let added = write_managed(text, &set(|u| u.tags = Some(tags(&["ui", "perf"]))));
        assert_eq!(added, "---\nkind: feature\ntags: [ui, perf]\n---\nbody");
        assert_eq!(read_request(&added).managed.tags, tags(&["ui", "perf"]));
        let listed = "---\ntags:\n  - ui\n  - perf\nkind: feature\n---\nbody";
        let emptied = write_managed(listed, &set(|u| u.tags = Some(Vec::new())));
        assert_eq!(emptied, text);
    }

    #[test]
    fn emptying_every_item_removes_the_block() {
        let text = "---\nprotocol: p\nproject: q\nkind: r\ntags: [s]\n---\n# Title\n";
        let got = write_managed(
            text,
            &ManagedUpdate {
                protocol: Some(String::new()),
                project: Some(String::new()),
                kind: Some(String::new()),
                tags: Some(Vec::new()),
            },
        );
        assert_eq!(got, "# Title\n");
    }

    #[test]
    fn a_block_left_with_only_comments_and_blank_lines_is_removed() {
        let text = "---\n# note\n\nkind: a\n  # more\n---\nbody\n";
        let got = write_managed(
            text,
            &ManagedUpdate {
                kind: Some(String::new()),
                ..Default::default()
            },
        );
        assert_eq!(got, "body\n");
        assert_eq!(read_request(&got).body, "body\n");
    }

    #[test]
    fn items_are_added_to_a_text_with_no_block() {
        let got = write_managed("# Title\n", &set(|u| u.project = Some("binone".into())));
        assert_eq!(got, "---\nproject: binone\n---\n# Title\n");
        let same = write_managed("# Title\n", &set(|u| u.kind = Some(String::new())));
        assert_eq!(same, "# Title\n");
    }

    #[test]
    fn an_unreadable_block_stays_as_body_under_a_new_block() {
        let text = "---\nkind: [a\n---\nbody";
        let got = write_managed(text, &set(|u| u.tags = Some(tags(&["ui"]))));
        assert_eq!(got, format!("---\ntags: [ui]\n---\n{text}"));
        let back = read_request(&got);
        assert_eq!(back.managed.tags, tags(&["ui"]));
        assert_eq!(back.body, text);
    }

    #[test]
    fn values_read_back_as_the_same_string() {
        for v in [
            "2026", "a: b", "a #b", "-x", "- x", "true", "", "\"q\"", "x\ny", "[a]", "plain",
        ] {
            let got = write_managed("body", &set(|u| u.project = Some(v.into())));
            assert_eq!(read_request(&got).managed.project, v, "{got:?}");
            let got = write_managed("body", &set(|u| u.tags = Some(tags(&[v, "z"]))));
            let want: Vec<String> = [v, "z"]
                .iter()
                .filter(|t| !t.is_empty())
                .map(|t| t.to_string())
                .collect();
            assert_eq!(read_request(&got).managed.tags, want, "{got:?}");
        }
        let got = write_managed("body", &set(|u| u.project = Some("2026".into())));
        assert_eq!(got, "---\nproject: \"2026\"\n---\nbody");
    }
}
