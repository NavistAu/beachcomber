//! The review model: a tool turns file content into items; the crate diffs approved items against
//! current ones and renders the result as a tree with acting items and changes marked.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

/// Whether an item only reads or acts on something else (runs a program, sends data, loads code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Reads,
    Acts,
}

/// One thing a file sets or does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Where in the file: a path of names (`["git", "hooks", "pre"]`). Items are matched by key.
    pub key: Vec<String>,
    /// What it is, as the review shows it.
    pub text: String,
    pub class: Class,
    /// A tool's own tag (`exec`, `url`); shown after the text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Item {
    pub fn new(key: &[&str], text: impl Into<String>, class: Class) -> Item {
        Item {
            key: key.iter().map(|s| s.to_string()).collect(),
            text: text.into(),
            class,
            label: None,
        }
    }

    pub fn label(mut self, l: impl Into<String>) -> Item {
        self.label = Some(l.into());
        self
    }
}

/// What a tool implements: its file's content as items. Parsing and classifying stay the tool's.
pub trait Itemize {
    fn items(&self, path: &Path, bytes: &[u8]) -> Vec<Item>;
}

/// How an item compares with its approved version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diff {
    Same,
    Added,
    Removed,
    /// Text, class or label differ; `was` is the approved item.
    Changed {
        was: Item,
    },
}

/// An item and its comparison. For `Removed`, `item` is the approved one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub diff: Diff,
    pub item: Item,
}

/// Matches items by key (the nth item with a key against the nth approved one with it). Current
/// items in their order, then removed ones.
pub fn diff(approved: &[Item], current: &[Item]) -> Vec<Entry> {
    let mut old: HashMap<&[String], Vec<&Item>> = HashMap::new();
    for it in approved.iter().rev() {
        old.entry(&it.key).or_default().push(it);
    }
    let mut out: Vec<Entry> = current
        .iter()
        .map(|it| {
            let diff = match old.get_mut(it.key.as_slice()).and_then(|v| v.pop()) {
                None => Diff::Added,
                Some(was) if was == it => Diff::Same,
                Some(was) => Diff::Changed { was: was.clone() },
            };
            Entry {
                diff,
                item: it.clone(),
            }
        })
        .collect();
    // approved items left over, in their own order
    for it in approved {
        if let Some(v) = old.get_mut(it.key.as_slice())
            && v.last().is_some_and(|x| std::ptr::eq(*x, it))
        {
            v.pop();
            out.push(Entry {
                diff: Diff::Removed,
                item: it.clone(),
            });
        }
    }
    out
}

/// `diff` of a tool's items for the approved content (none: everything is added) and the current.
pub fn compare(
    tool: &impl Itemize,
    path: &Path,
    approved: Option<&[u8]>,
    current: &[u8],
) -> Vec<Entry> {
    diff(
        &approved.map(|b| tool.items(path, b)).unwrap_or_default(),
        &tool.items(path, current),
    )
}

/// How `render` draws.
#[derive(Debug, Clone, Copy, Default)]
pub struct Style {
    /// `|-` and `` `- `` instead of box-drawing characters.
    pub ascii: bool,
    /// Bold for acting items, inverse for change marks. No colour: these keep the terminal's own
    /// foreground and background, whatever their contrast is, on dark and light themes alike.
    pub ansi: bool,
    /// Only changed, added and removed items (and the branches above them).
    pub changes_only: bool,
}

struct Node {
    name: String,
    entry: Option<usize>,
    kids: Vec<usize>,
}

/// Renders entries as a tree. Each line opens with two columns: the change (`+` added, `-` removed,
/// `~` changed, blank otherwise) and `!` for an acting item. A changed item's approved text follows
/// on a `was:` line. Control characters in names and text are escaped, so a file cannot draw on
/// the terminal.
pub fn render(entries: &[Entry], style: &Style) -> String {
    let mut nodes = vec![Node {
        name: String::new(),
        entry: None,
        kids: vec![],
    }];
    for (i, e) in entries.iter().enumerate() {
        if style.changes_only && e.diff == Diff::Same {
            continue;
        }
        let mut at = 0;
        for (n, seg) in e.item.key.iter().enumerate() {
            let last = n + 1 == e.item.key.len();
            let found = nodes[at]
                .kids
                .iter()
                .copied()
                .find(|&k| nodes[k].name == *seg && !(last && nodes[k].entry.is_some()));
            at = found.unwrap_or_else(|| {
                nodes.push(Node {
                    name: seg.clone(),
                    entry: None,
                    kids: vec![],
                });
                let k = nodes.len() - 1;
                nodes[at].kids.push(k);
                k
            });
        }
        nodes[at].entry = Some(i);
    }
    let mut out = String::new();
    for &k in &nodes[0].kids.clone() {
        walk(&nodes, k, "", None, entries, style, &mut out);
    }
    out
}

fn walk(
    nodes: &[Node],
    at: usize,
    indent: &str,
    last: Option<bool>,
    entries: &[Entry],
    s: &Style,
    out: &mut String,
) {
    let (tee, ell, bar) = if s.ascii {
        ("|- ", "`- ", "|  ")
    } else {
        ("├─ ", "└─ ", "│  ")
    };
    let (branch, more) = match last {
        None => ("", ""),
        Some(false) => (tee, bar),
        Some(true) => (ell, "   "),
    };
    let node = &nodes[at];
    let e = node.entry.map(|i| &entries[i]);
    let mark = match e.map(|e| &e.diff) {
        Some(Diff::Added) => '+',
        Some(Diff::Removed) => '-',
        Some(Diff::Changed { .. }) => '~',
        _ => ' ',
    };
    let acts = e.is_some_and(|e| e.item.class == Class::Acts);
    let mut line = format!("{indent}{branch}{}", clean(&node.name));
    if let Some(e) = e {
        let _ = write!(line, ": {}", clean(&e.item.text));
        if let Some(l) = &e.item.label {
            let _ = write!(line, "  [{}]", clean(l));
        }
    }
    let marks = format!("{mark}{}", if acts { '!' } else { ' ' });
    let (marks, line) = if s.ansi {
        (
            if mark == ' ' {
                marks
            } else {
                format!("\x1b[7m{mark}\x1b[27m{}", &marks[1..])
            },
            if acts {
                format!("\x1b[1m{line}\x1b[22m")
            } else {
                line
            },
        )
    } else {
        (marks, line)
    };
    let _ = writeln!(out, "{marks} {line}");
    let child_indent = format!("{indent}{more}");
    if let Some(Diff::Changed { was }) = e.map(|e| &e.diff) {
        let pad = if node.kids.is_empty() { "   " } else { bar };
        let tag = was
            .label
            .as_ref()
            .map(|l| format!("  [{}]", clean(l)))
            .unwrap_or_default();
        let act = if was.class == Class::Acts { '!' } else { ' ' };
        let _ = writeln!(
            out,
            " {act} {child_indent}{pad}was: {}{tag}",
            clean(&was.text)
        );
    }
    for (n, &k) in node.kids.iter().enumerate() {
        walk(
            nodes,
            k,
            &child_indent,
            Some(n + 1 == node.kids.len()),
            entries,
            s,
            out,
        );
    }
}

/// Escapes control characters and bidirectional overrides, which could hide or reorder what the
/// review shows.
fn clean(s: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    s.chars()
        .map(|c| {
            if hidden(c) {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}
