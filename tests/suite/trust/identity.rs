use super::Tmp;
use beachcomber::trust::{Change, How, Standing, What, key_path, main_checkout};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn approve(t: &Tmp, p: &Path) {
    let mut reg = t.registry();
    let c = reg.closure(p).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
}

fn standing(t: &Tmp, p: &Path) -> Standing {
    t.registry().open(p).unwrap().standing
}

#[test]
fn the_key_resolves_the_directory_and_keeps_the_name() {
    let t = Tmp::new();
    std::fs::create_dir(t.0.join("real")).unwrap();
    symlink(t.0.join("real"), t.0.join("alias")).unwrap();
    let f = t.file("real/.cfg", "x");
    assert_eq!(key_path(&t.0.join("alias/.cfg")).unwrap(), f);
    approve(&t, &t.0.join("alias/.cfg"));
    assert_eq!(
        standing(&t, &f),
        Standing::Approved,
        "one file through a linked directory is one key"
    );
}

#[test]
fn a_file_swapped_for_a_symlink_is_changed_even_with_the_same_content() {
    let t = Tmp::new();
    let f = t.file(".cfg", "same");
    let elsewhere = t.file("elsewhere", "same");
    approve(&t, &f);
    std::fs::remove_file(&f).unwrap();
    symlink(&elsewhere, &f).unwrap();
    assert_eq!(
        standing(&t, &f),
        Standing::Changed(vec![Change {
            path: f.clone(),
            what: What::Link
        }])
    );
}

#[test]
fn a_symlink_swapped_for_a_file_or_retargeted_is_changed() {
    let t = Tmp::new();
    let a = t.file("a", "same");
    let b = t.file("b", "same");
    let f = t.0.join(".cfg");
    symlink(&a, &f).unwrap();
    approve(&t, &f);
    assert_eq!(standing(&t, &f), Standing::Approved);
    assert_eq!(
        t.registry().open(&f).unwrap().link.as_deref(),
        Some(a.as_path())
    );

    std::fs::remove_file(&f).unwrap();
    symlink(&b, &f).unwrap();
    assert!(matches!(standing(&t, &f), Standing::Changed(c) if c[0].what == What::Link));

    std::fs::remove_file(&f).unwrap();
    std::fs::write(&f, "same").unwrap();
    assert!(matches!(standing(&t, &f), Standing::Changed(c) if c[0].what == What::Link));
}

#[test]
fn a_moved_or_copied_file_is_new() {
    let t = Tmp::new();
    let f = t.file("one/.cfg", "x");
    approve(&t, &f);
    let moved = t.0.join("two/.cfg");
    std::fs::create_dir(t.0.join("two")).unwrap();
    std::fs::rename(&f, &moved).unwrap();
    assert_eq!(standing(&t, &moved), Standing::New);
}

// ---------- git worktrees ----------

fn git(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A repository `main` with `.cfg` committed, and a linked worktree `wt`. None without git.
fn repo(t: &Tmp) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let main = t.0.join("main");
    std::fs::create_dir(&main).unwrap();
    if !git(&main, &["init", "-q", "-b", "main"]) {
        eprintln!("git is missing: worktree test skipped");
        return None;
    }
    std::fs::write(main.join(".cfg"), "approved\n").unwrap();
    assert!(git(&main, &["add", ".cfg"]));
    assert!(git(&main, &["commit", "-q", "-m", "c"]));
    assert!(git(&main, &["worktree", "add", "-q", "-b", "wt", "../wt"]));
    Some((main.join(".cfg"), t.0.join("wt/.cfg")))
}

#[test]
fn main_checkout_is_found_from_the_git_file() {
    let t = Tmp::new();
    let Some((m, w)) = repo(&t) else { return };
    assert_eq!(main_checkout(&w), Some(m.clone()));
    assert_eq!(main_checkout(&m), None);
    assert_eq!(
        main_checkout(&t.0.join("wt/sub/deep.cfg")),
        Some(t.0.join("main/sub/deep.cfg"))
    );
    assert_eq!(main_checkout(&t.file("plain/.cfg", "")), None);
}

#[test]
fn a_planted_git_file_does_not_make_a_worktree() {
    let t = Tmp::new();
    let Some((m, _)) = repo(&t) else { return };
    // a directory claiming to be a worktree of `main`, reusing the real worktree's git directory
    let gitdir = t.0.join("main/.git/worktrees/wt");
    t.file("evil/.git", &format!("gitdir: {}\n", gitdir.display()));
    let evil = t.file("evil/.cfg", "approved\n");
    approve(&t, &m);
    assert_eq!(main_checkout(&evil), None);
    assert_eq!(standing(&t, &evil), Standing::New);
}

#[test]
fn an_unedited_worktree_copy_is_approved_as_its_main_checkout_copy() {
    let t = Tmp::new();
    let Some((m, w)) = repo(&t) else { return };
    assert_eq!(standing(&t, &w), Standing::New);
    approve(&t, &m);
    assert_eq!(standing(&t, &w), Standing::Approved);
    let c = t.registry().closure(&w).unwrap();
    assert_eq!(
        c.approved(&w).map(|m| &m.sha256),
        Some(&c.root().sha256),
        "found at the main path"
    );
    std::fs::write(&w, "edited in the worktree\n").unwrap();
    assert_eq!(
        standing(&t, &w),
        Standing::Changed(vec![Change {
            path: w.clone(),
            what: What::Content
        }])
    );
}

#[test]
fn a_worktree_approval_carries_to_the_main_checkout_once_merged() {
    let t = Tmp::new();
    let Some((m, w)) = repo(&t) else { return };
    approve(&t, &m);
    std::fs::write(&w, "reviewed edit\n").unwrap();
    approve(&t, &w);
    assert_eq!(standing(&t, &w), Standing::Approved);
    assert_eq!(
        standing(&t, &m),
        Standing::Approved,
        "main is untouched, its own approval holds"
    );
    std::fs::write(&m, "reviewed edit\n").unwrap(); // the merge
    assert_eq!(standing(&t, &m), Standing::Approved);
    std::fs::write(&m, "something else\n").unwrap();
    assert!(matches!(standing(&t, &m), Standing::Changed(_)));
}

#[test]
fn a_worktree_closure_maps_its_members_to_the_main_checkout() {
    let t = Tmp::new();
    let Some((m, w)) = repo(&t) else { return };
    let mlib = t.file("main/lib.cfg", "lib");
    let wlib = t.file("wt/lib.cfg", "lib");
    let outside = t.file("shared.cfg", "shared");
    let mut reg = t.registry();
    let mut c = reg.closure(&m).unwrap();
    c.add(&mlib).unwrap();
    c.add(&outside).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
    let mut c = reg.closure(&w).unwrap();
    c.add(&wlib).unwrap();
    c.add(&outside).unwrap();
    assert_eq!(c.standing(), Standing::Approved);
    std::fs::write(&wlib, "edited").unwrap();
    let mut c = reg.closure(&w).unwrap();
    c.add(&wlib).unwrap();
    c.add(&outside).unwrap();
    assert_eq!(
        c.standing(),
        Standing::Changed(vec![Change {
            path: wlib.clone(),
            what: What::Content
        }])
    );
}
