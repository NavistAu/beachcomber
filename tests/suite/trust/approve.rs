use super::{Tmp, mode};
use beachcomber::trust::{How, Registry, Standing};

#[test]
fn the_registry_and_its_siblings_are_private_and_versioned() {
    let t = Tmp::new();
    let f = t.file(".cfg", "x");
    let mut reg = t.registry();
    let c = reg.closure(&f).unwrap();
    reg.approve(&c, How::Terminal, true).unwrap();
    assert_eq!(mode(reg.path()), 0o600);
    assert_eq!(mode(&reg.log_path()), 0o600);
    assert_eq!(mode(reg.path().parent().unwrap()), 0o700);
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(reg.path()).unwrap()).unwrap();
    assert_eq!(json["version"], 1);
    let leftovers: Vec<_> = std::fs::read_dir(reg.path().parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp files left behind");
}

#[test]
fn a_newer_format_is_refused_not_overwritten() {
    let t = Tmp::new();
    let p = t.file("state/trust.json", r#"{"version": 99, "approvals": {}}"#);
    assert_eq!(
        Registry::load(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert!(
        Registry::load(t.0.join("none.json"))
            .unwrap()
            .approvals()
            .next()
            .is_none()
    );
}

#[test]
fn concurrent_writers_lose_nothing() {
    let t = Tmp::new();
    let files: Vec<_> = (0..8)
        .map(|i| t.file(&format!("d{i}/.cfg"), &format!("{i}")))
        .collect();
    std::thread::scope(|s| {
        for f in &files {
            let mut reg = t.registry(); // each loaded before any write: stale copies
            s.spawn(move || {
                let c = reg.closure(f).unwrap();
                reg.approve(
                    &c,
                    How::Api {
                        note: "test".into(),
                    },
                    false,
                )
                .unwrap();
            });
        }
    });
    let reg = t.registry();
    assert_eq!(reg.approvals().count(), 8);
    assert_eq!(reg.log().unwrap().len(), 8);
}

#[test]
fn the_audit_log_records_approvals_and_revocations() {
    let t = Tmp::new();
    let f = t.file(".cfg", "x");
    let mut reg = t.registry();
    let c = reg.closure(&f).unwrap();
    reg.approve(&c, How::Terminal, false).unwrap();
    assert!(reg.revoke(&f).unwrap());
    assert!(!reg.revoke(&f).unwrap());
    assert_eq!(reg.open(&f).unwrap().standing, Standing::New);
    let log = reg.log().unwrap();
    assert_eq!(
        log.iter().map(|e| e.op.as_str()).collect::<Vec<_>>(),
        ["approve", "revoke"]
    );
    assert_eq!(log[0].how, Some(How::Terminal));
    assert_eq!(
        log[0].members.get(&f).map(String::as_str),
        Some(c.root().sha256.as_str())
    );
    let a = reg.log().unwrap();
    assert!(a[0].at > 0);
}

#[test]
fn kept_content_is_in_the_snapshot_store_until_no_approval_needs_it() {
    let t = Tmp::new();
    let f = t.file(".cfg", "version one");
    let mut reg = t.registry();
    let c1 = reg.closure(&f).unwrap();
    reg.approve(&c1, How::Terminal, true).unwrap();
    let h1 = c1.root().sha256.clone();
    assert_eq!(
        reg.snapshot(&h1).unwrap().as_deref(),
        Some(&b"version one"[..])
    );
    assert_eq!(
        mode(&std::path::PathBuf::from(format!(
            "{}.snapshots/{h1}",
            reg.path().display()
        ))),
        0o600
    );

    // the changed file: the approved version is still there to run or diff against
    std::fs::write(&f, "version two").unwrap();
    let c2 = reg.closure(&f).unwrap();
    let approved = c2.approval().unwrap();
    assert!(approved.kept);
    assert_eq!(
        reg.snapshot(&approved.members[&f].sha256)
            .unwrap()
            .as_deref(),
        Some(&b"version one"[..])
    );

    // re-approved without keeping: the old content goes
    reg.approve(&c2, How::Terminal, false).unwrap();
    assert_eq!(reg.snapshot(&h1).unwrap(), None);
    assert!(reg.snapshot("../../etc/passwd").is_err());
}

#[test]
fn a_tampered_snapshot_is_refused() {
    let t = Tmp::new();
    let f = t.file(".cfg", "x");
    let mut reg = t.registry();
    let c = reg.closure(&f).unwrap();
    reg.approve(&c, How::Terminal, true).unwrap();
    let p = format!("{}.snapshots/{}", reg.path().display(), c.root().sha256);
    std::fs::write(&p, "y").unwrap();
    assert!(reg.snapshot(&c.root().sha256).is_err());
}

#[test]
fn confirm_refuses_without_a_terminal() {
    // the test harness captures stdout: not a terminal
    if !beachcomber::trust::is_terminal() {
        assert_eq!(
            beachcomber::trust::confirm("approve?").unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}

#[test]
fn imported_approvals_hold_as_given_and_are_logged() {
    use beachcomber::trust::{Approval, Member, Slot};
    use std::collections::BTreeMap;
    let t = Tmp::new();
    let f = t.file("a/.cfg", "x");
    let main = t.0.join("main/.cfg");
    let sha = reg_sha(&t, &f);
    let one = |p: &std::path::Path| Approval {
        members: BTreeMap::from([(
            p.to_path_buf(),
            Member {
                sha256: sha.clone(),
                link: None,
            },
        )]),
        at: 1,
        how: How::Api {
            note: "from an older store".into(),
        },
        kept: false,
    };
    let mut reg = t.registry();
    reg.import([
        (Slot::Own, f.clone(), one(&f)),
        (Slot::Merged, main.clone(), one(&main)),
    ])
    .unwrap();
    let reg = t.registry();
    assert_eq!(reg.open(&f).unwrap().standing, Standing::Approved);
    assert_eq!(reg.approval(&f).unwrap().at, 1);
    let log = reg.log().unwrap();
    assert_eq!(log.iter().filter(|e| e.op == "import").count(), 2);
}

fn reg_sha(t: &Tmp, p: &std::path::Path) -> String {
    t.registry().open(p).unwrap().sha256
}

#[test]
fn approve_all_approves_every_closure_in_one_write() {
    let t = Tmp::new();
    let (a, b) = (t.file("a/.cfg", "a"), t.file("b/.cfg", "b"));
    let mut reg = t.registry();
    let (ca, cb) = (reg.closure(&a).unwrap(), reg.closure(&b).unwrap());
    reg.approve_all(
        [(&ca, How::Terminal), (&cb, How::Api { note: "x".into() })],
        false,
    )
    .unwrap();
    let reg = t.registry();
    assert_eq!(reg.open(&a).unwrap().standing, Standing::Approved);
    assert_eq!(reg.approval(&b).unwrap().how, How::Api { note: "x".into() });
    assert_eq!(reg.log().unwrap().len(), 2);
}

#[test]
fn a_lookup_without_reading_agrees_with_a_read_and_the_digest_moves_with_records() {
    let t = Tmp::new();
    let f = t.file("a/.cfg", "x");
    let mut reg = t.registry();
    let before = reg.digest();
    let c = reg.closure(&f).unwrap();
    let sha = c.root().sha256.clone();
    assert_eq!(reg.lookup(&f, &sha, None), Standing::New);
    reg.approve(&c, How::Terminal, false).unwrap();
    assert_ne!(reg.digest(), before);
    assert_eq!(reg.lookup(&f, &sha, None), Standing::Approved);
    assert!(matches!(reg.lookup(&f, "00", None), Standing::Changed(_)));
    assert_eq!(t.registry().digest(), reg.digest(), "the same records");
}
