use beachcomber::trust::review::{Class, Diff, Entry, Item, Itemize, Style, compare, diff, render};
use std::path::Path;

/// A toy format: `a.b.c = text`, acting when the text starts with `exec`.
struct Lines;

impl Itemize for Lines {
    fn items(&self, _: &Path, bytes: &[u8]) -> Vec<Item> {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter_map(|l| l.split_once(" = "))
            .map(|(k, v)| {
                let key: Vec<&str> = k.split('.').collect();
                if v.starts_with("exec") {
                    Item::new(&key, v, Class::Acts).label("exec")
                } else {
                    Item::new(&key, v, Class::Reads)
                }
            })
            .collect()
    }
}

const APPROVED: &str = "\
git.root = lup('.git')
git.branch = head()
git.hook = exec('make')
battery.percent = pmset()
";

const CURRENT: &str = "\
git.root = lup('.git')
git.branch = head(short)
git.hook = exec('make')
git.fetch = exec('git fetch')
";

#[test]
fn diff_matches_items_by_key() {
    let e = compare(
        &Lines,
        Path::new("x"),
        Some(APPROVED.as_bytes()),
        CURRENT.as_bytes(),
    );
    let kinds: Vec<_> = e
        .iter()
        .map(|e| (e.item.key.join("."), std::mem::discriminant(&e.diff)))
        .collect();
    let d = |x: Diff| std::mem::discriminant(&x);
    let same = d(Diff::Same);
    let changed = d(Diff::Changed {
        was: Item::new(&[], "", Class::Reads),
    });
    assert_eq!(
        kinds,
        [
            ("git.root".into(), same),
            ("git.branch".into(), changed),
            ("git.hook".into(), same),
            ("git.fetch".into(), d(Diff::Added)),
            ("battery.percent".into(), d(Diff::Removed)),
        ]
    );
}

#[test]
fn a_class_change_alone_is_a_change() {
    let was = Item::new(&["k"], "v", Class::Reads);
    let now = Item::new(&["k"], "v", Class::Acts);
    assert_eq!(
        diff(std::slice::from_ref(&was), std::slice::from_ref(&now)),
        [Entry {
            diff: Diff::Changed { was },
            item: now
        }]
    );
}

#[test]
fn repeated_keys_match_in_order() {
    let a = |t: &str| Item::new(&["k"], t, Class::Reads);
    let e = diff(&[a("1"), a("2"), a("3")], &[a("1"), a("x")]);
    assert_eq!(
        e,
        [
            Entry {
                diff: Diff::Same,
                item: a("1")
            },
            Entry {
                diff: Diff::Changed { was: a("2") },
                item: a("x")
            },
            Entry {
                diff: Diff::Removed,
                item: a("3")
            },
        ]
    );
}

#[test]
fn render_draws_a_tree_with_acts_and_changes_marked() {
    let e = compare(
        &Lines,
        Path::new("x"),
        Some(APPROVED.as_bytes()),
        CURRENT.as_bytes(),
    );
    assert_eq!(
        render(&e, &Style::default()),
        "   git
   ├─ root: lup('.git')
~  ├─ branch: head(short)
   │     was: head()
 ! ├─ hook: exec('make')  [exec]
+! └─ fetch: exec('git fetch')  [exec]
   battery
-  └─ percent: pmset()
"
    );
}

#[test]
fn render_ascii_and_changes_only() {
    let e = compare(
        &Lines,
        Path::new("x"),
        Some(APPROVED.as_bytes()),
        CURRENT.as_bytes(),
    );
    assert_eq!(
        render(
            &e,
            &Style {
                ascii: true,
                changes_only: true,
                ..Style::default()
            }
        ),
        "   git
~  |- branch: head(short)
   |     was: head()
+! `- fetch: exec('git fetch')  [exec]
   battery
-  `- percent: pmset()
"
    );
}

#[test]
fn a_new_file_is_all_added() {
    let e = compare(&Lines, Path::new("x"), None, b"a = exec(x)\nb.c = 1\n");
    assert_eq!(
        render(&e, &Style::default()),
        "+! a: exec(x)  [exec]\n   b\n+  └─ c: 1\n"
    );
}

#[test]
fn ansi_uses_bold_and_inverse_only() {
    let e = diff(
        &[],
        &[
            Item::new(&["a"], "exec(x)", Class::Acts),
            Item::new(&["b"], "1", Class::Reads),
        ],
    );
    let out = render(
        &e,
        &Style {
            ansi: true,
            ..Style::default()
        },
    );
    assert_eq!(
        out,
        "\x1b[7m+\x1b[27m! \x1b[1ma: exec(x)\x1b[22m\n\x1b[7m+\x1b[27m  b: 1\n"
    );
    // no colour codes (30-37, 38;..., 90-97): contrast stays the terminal's own
    assert!(!out.contains("[3") && !out.contains("[9"));
}

#[test]
fn a_file_cannot_draw_on_the_terminal() {
    let e = diff(
        &[],
        &[Item::new(
            &["k\x1b[2K"],
            "a\x1b[1A\rb\u{202e}c\nd",
            Class::Reads,
        )],
    );
    let out = render(&e, &Style::default());
    assert!(!out.contains('\x1b') && !out.contains('\r') && !out.contains('\u{202e}'));
    assert_eq!(out, "+  k\\u{1b}[2K: a\\u{1b}[1A\\u{d}b\\u{202e}c\\u{a}d\n");
}

#[test]
fn a_key_that_is_both_a_value_and_a_branch() {
    let e = diff(
        &[],
        &[
            Item::new(&["a"], "1", Class::Reads),
            Item::new(&["a", "b"], "2", Class::Reads),
        ],
    );
    assert_eq!(render(&e, &Style::default()), "+  a: 1\n+  └─ b: 2\n");
}
