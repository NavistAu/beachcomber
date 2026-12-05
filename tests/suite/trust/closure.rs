use super::Tmp;
use beachcomber::trust::{Change, How, Standing, What};

fn standing_of(t: &Tmp, root: &std::path::Path, deps: &[&std::path::Path]) -> Standing {
    let mut c = t.registry().closure(root).unwrap();
    for d in deps {
        c.add(d).unwrap();
    }
    c.standing()
}

#[test]
fn a_closure_is_approved_only_when_every_member_matches() {
    let t = Tmp::new();
    let root = t.file("p/.cfg", "import lib\n");
    let lib = t.file("lib/lib.cfg", "x = 1\n");
    let other = t.file("lib/other.cfg", "y = 1\n");
    let mut reg = t.registry();
    let mut c = reg.closure(&root).unwrap();
    c.add(&lib).unwrap();
    assert_eq!(c.standing(), Standing::New);
    reg.approve(&c, How::Terminal, false).unwrap();
    assert_eq!(standing_of(&t, &root, &[&lib]), Standing::Approved);

    // a dependency's content
    std::fs::write(&lib, "x = 2\n").unwrap();
    assert_eq!(
        standing_of(&t, &root, &[&lib]),
        Standing::Changed(vec![Change {
            path: lib.clone(),
            what: What::Content
        }])
    );
    std::fs::write(&lib, "x = 1\n").unwrap();

    // a dependency no longer reported, and one not approved
    assert_eq!(
        standing_of(&t, &root, &[]),
        Standing::Changed(vec![Change {
            path: lib.clone(),
            what: What::Removed
        }])
    );
    assert_eq!(
        standing_of(&t, &root, &[&lib, &other]),
        Standing::Changed(vec![Change {
            path: other.clone(),
            what: What::Added
        }])
    );

    // the root's own content: every changed member is named
    std::fs::write(&root, "import lib\nimport other\n").unwrap();
    std::fs::write(&lib, "x = 3\n").unwrap();
    let s = standing_of(&t, &root, &[&lib]);
    assert_eq!(
        s,
        Standing::Changed(vec![
            Change {
                path: root.clone(),
                what: What::Content
            },
            Change {
                path: lib.clone(),
                what: What::Content
            }
        ])
    );
}

#[test]
fn members_carry_their_own_standing() {
    let t = Tmp::new();
    let root = t.file(".cfg", "a");
    let lib = t.file("lib.cfg", "b");
    let mut reg = t.registry();
    let mut c = reg.closure(&root).unwrap();
    c.add(&lib).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
    std::fs::write(&lib, "c").unwrap();
    let mut c = reg.closure(&root).unwrap();
    assert_eq!(c.root().standing, Standing::Approved);
    assert!(matches!(
        c.add(&lib).unwrap().standing,
        Standing::Changed(_)
    ));
}

#[test]
fn approval_is_per_root_a_dependency_is_not_approved_elsewhere() {
    let t = Tmp::new();
    let a = t.file("a/.cfg", "import lib");
    let b = t.file("b/.cfg", "import lib");
    let lib = t.file("lib.cfg", "x");
    let mut reg = t.registry();
    let mut c = reg.closure(&a).unwrap();
    c.add(&lib).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
    assert_eq!(
        reg.open(&lib).unwrap().standing,
        Standing::New,
        "approved as a's dependency, not on its own"
    );
    assert_eq!(standing_of(&t, &b, &[&lib]), Standing::New);
}

#[test]
fn open_checks_the_file_alone() {
    let t = Tmp::new();
    let root = t.file(".cfg", "a");
    let lib = t.file("lib.cfg", "b");
    let mut reg = t.registry();
    let mut c = reg.closure(&root).unwrap();
    c.add(&lib).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
    std::fs::write(&lib, "changed").unwrap();
    assert_eq!(reg.open(&root).unwrap().standing, Standing::Approved);
}
