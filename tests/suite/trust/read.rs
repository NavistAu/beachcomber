use super::Tmp;
use beachcomber::trust::{How, Standing};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const A: &str = "first version\n";
const B: &str = "second version, which is longer\n";

fn sha(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[test]
fn open_returns_bytes_hash_and_standing_together() {
    let t = Tmp::new();
    let f = t.file("a.cfg", A);
    let reg = t.registry();
    let v = reg.open(&f).unwrap();
    assert_eq!(v.bytes, A.as_bytes());
    assert_eq!(v.sha256, sha(A.as_bytes()));
    assert_eq!(v.path, f);
    assert_eq!(v.link, None);
    assert_eq!(v.standing, Standing::New);
}

#[test]
fn approve_records_what_was_read_not_what_is_there_now() {
    let t = Tmp::new();
    let f = t.file("a.cfg", A);
    let mut reg = t.registry();
    let c = reg.closure(&f).unwrap();
    std::fs::write(&f, B).unwrap(); // swapped between the read (review) and the approval
    reg.approve(&c, How::Terminal, false).unwrap();
    let v = reg.open(&f).unwrap();
    assert_eq!(v.bytes, B.as_bytes());
    assert!(
        matches!(v.standing, Standing::Changed(_)),
        "the unreviewed version must not be approved"
    );
    std::fs::write(&f, A).unwrap();
    assert_eq!(reg.open(&f).unwrap().standing, Standing::Approved);
}

#[test]
fn a_path_added_twice_is_read_once() {
    let t = Tmp::new();
    let root = t.file("a.cfg", A);
    let dep = t.file("dep.cfg", A);
    let reg = t.registry();
    let mut c = reg.closure(&root).unwrap();
    c.add(&dep).unwrap();
    std::fs::write(&dep, B).unwrap();
    assert_eq!(
        c.add(&dep).unwrap().bytes,
        A.as_bytes(),
        "one version of each file per closure"
    );
    assert_eq!(c.members().len(), 2);
}

#[test]
fn reads_are_never_torn_while_a_writer_swaps_the_file() {
    let t = Tmp::new();
    let f = t.file("a.cfg", A);
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (f, stop) = (f.clone(), stop.clone());
        std::thread::spawn(move || {
            let tmp = f.with_extension("new");
            let mut i = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let text = if i.is_multiple_of(2) { B } else { A };
                if i.is_multiple_of(3) {
                    std::fs::write(&f, text).unwrap(); // in place
                } else {
                    std::fs::write(&tmp, text).unwrap();
                    std::fs::rename(&tmp, &f).unwrap(); // replaced
                }
                i += 1;
            }
        })
    };
    let reg = t.registry();
    let mut ok = 0;
    for _ in 0..2000 {
        match reg.open(&f) {
            Ok(v) => {
                assert_eq!(v.sha256, sha(&v.bytes));
                let s = String::from_utf8(v.bytes).unwrap();
                assert!(s == A || s == B || s.is_empty(), "torn read: {s:?}");
                ok += 1;
            }
            // the path briefly missing, or still changing after the retries
            Err(e) => assert!(
                matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::NotFound
                ),
                "{e}"
            ),
        }
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert!(ok > 0);
}

#[test]
fn a_directory_or_missing_file_is_an_error() {
    let t = Tmp::new();
    let reg = t.registry();
    std::fs::create_dir(t.0.join("d")).unwrap();
    assert_eq!(
        reg.open(t.0.join("d")).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        reg.open(t.0.join("missing")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn a_fifo_does_not_hang() {
    let t = Tmp::new();
    let p = t.0.join("fifo");
    let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(
        t.registry().open(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}
