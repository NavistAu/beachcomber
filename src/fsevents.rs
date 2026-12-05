//! The daemon's own FSEvents watcher (macOS). notify's walks every path of an
//! event against every watched root as `Path` components and hands each event
//! on alone, a cross-thread wake each; a build's writes made that most of the
//! daemon's CPU. This one hands on what FSEvents delivers at once as one batch,
//! and looks at roots only for a watch of a directory's entries.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::mpsc;

type CFRef = *const c_void;
type Stream = *mut c_void;
type Queue = *mut c_void;
type Callback = extern "C" fn(Stream, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct StreamContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

const UTF8: u32 = 0x0800_0100; // kCFStringEncodingUTF8
const SINCE_NOW: u64 = u64::MAX; // kFSEventStreamEventIdSinceNow
const NO_DEFER: u32 = 0x02;
const FILE_EVENTS: u32 = 0x10;
const HISTORY_DONE: u32 = 0x10; // an event flag, not a create flag

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithBytes(a: CFRef, b: *const u8, n: isize, enc: u32, bom: u8) -> CFRef;
    fn CFArrayCreate(a: CFRef, v: *const CFRef, n: isize, cb: *const c_void) -> CFRef;
    fn CFRelease(r: CFRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        a: CFRef,
        cb: Callback,
        ctx: *const StreamContext,
        paths: CFRef,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> Stream;
    fn FSEventStreamSetDispatchQueue(s: Stream, q: Queue);
    fn FSEventStreamStart(s: Stream) -> u8;
    fn FSEventStreamFlushSync(s: Stream);
    fn FSEventStreamStop(s: Stream);
    fn FSEventStreamInvalidate(s: Stream);
    fn FSEventStreamRelease(s: Stream);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> Queue;
    fn dispatch_queue_attr_make_with_qos_class(
        attr: *const c_void,
        qos: u32,
        priority: i32,
    ) -> *const c_void;
    fn dispatch_sync_f(q: Queue, ctx: *mut c_void, f: extern "C" fn(*mut c_void));
    fn dispatch_release(q: Queue);
}

/// What a stream's callback needs: where batches go, and the watches of a
/// directory's entries, whose deeper events it leaves out.
struct Sink {
    tx: mpsc::Sender<Vec<PathBuf>>,
    recursive: HashSet<Vec<u8>>,
    entries: HashSet<Vec<u8>>,
    /// While the stream it replaces is still delivering, what this one has
    /// heard waits here, so nothing it heard later goes ahead of what that
    /// one heard earlier: a read's `Barrier` counts on the order.
    held: Mutex<Option<Vec<PathBuf>>>,
}

fn send_batch(tx: &mpsc::Sender<Vec<PathBuf>>, batch: Vec<PathBuf>) {
    match tx.try_send(batch) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(batch)) => {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let tx = tx.clone();
                handle.spawn(async move {
                    let _ = tx.send(batch).await;
                });
            } else {
                let _ = tx.blocking_send(batch);
            }
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}

impl Sink {
    fn send(&self, batch: Vec<PathBuf>) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        match held.as_mut() {
            Some(waiting) => waiting.extend(batch),
            None => {
                drop(held);
                send_batch(&self.tx, batch);
            }
        }
    }
}

/// On the queue, after the old stream's last callback: what the new one held
/// goes on, and from here it sends as it hears.
extern "C" fn release(info: *mut c_void) {
    // SAFETY: the running Sink, passed by `retire`, which holds it alive.
    let sink = unsafe { &*(info as *const Sink) };
    let waiting = sink.held.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(batch) = waiting.filter(|b| !b.is_empty()) {
        send_batch(&sink.tx, batch);
    }
}

impl Sink {
    /// Whether an event at `path` is one a watch asked for. FSEvents reports
    /// the whole tree below every path it is given.
    fn wanted(&self, path: &[u8]) -> bool {
        // A watch's own path: a watched file's change, or a root's removal.
        if self.entries.is_empty() || self.entries.contains(path) || self.recursive.contains(path) {
            return true;
        }
        let mut at = path;
        let mut first = true;
        while let Some(cut) = at.iter().rposition(|b| *b == b'/') {
            at = if cut == 0 { b"/" } else { &at[..cut] };
            if self.recursive.contains(at) || (first && self.entries.contains(at)) {
                return true;
            }
            first = false;
            if cut == 0 {
                break;
            }
        }
        false
    }
}

extern "C" fn callback(
    _stream: Stream,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    _ids: *const u64,
) {
    // SAFETY: `info` is the Sink this stream was made with, kept alive until
    // the stream is released; the arrays hold `count` entries (FSEvents' contract).
    let sink = unsafe { &*(info as *const Sink) };
    let paths = paths as *const *const c_char;
    let mut batch = Vec::with_capacity(count);
    for i in 0..count {
        let (path, flag) = unsafe { (CStr::from_ptr(*paths.add(i)), *flags.add(i)) };
        if flag & HISTORY_DONE != 0 {
            continue;
        }
        let bytes = path.to_bytes();
        if sink.wanted(bytes) {
            batch.push(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
        }
    }
    if !batch.is_empty() {
        sink.send(batch);
    }
}

extern "C" fn nothing(_: *mut c_void) {}

struct Running {
    stream: Stream,
    sink: *mut Sink,
}

/// An FSEvents stream over every watched path, made again when they change.
pub struct FsEvents {
    tx: mpsc::Sender<Vec<PathBuf>>,
    /// The paths as asked for, each with whether its whole tree is watched.
    watched: BTreeMap<PathBuf, bool>,
    queue: Queue,
    running: Option<Running>,
}

// SAFETY: the stream and queue are only touched through `&mut self`, and
// FSEvents' handles may be used from any thread.
unsafe impl Send for FsEvents {}

impl FsEvents {
    pub fn new(tx: mpsc::Sender<Vec<PathBuf>>) -> Self {
        // A read waits on these events (`Barrier`), so they are delivered at a
        // read's priority, not a background queue's: under load a queue with
        // none was heard past the read's wait.
        const QOS_CLASS_USER_INITIATED: u32 = 0x19;
        // SAFETY: a static label; a null base attribute is a serial queue.
        let queue = unsafe {
            let attr = dispatch_queue_attr_make_with_qos_class(
                std::ptr::null(),
                QOS_CLASS_USER_INITIATED,
                0,
            );
            dispatch_queue_create(c"comb-fsevents".as_ptr(), attr)
        };
        Self {
            tx,
            watched: BTreeMap::new(),
            queue,
            running: None,
        }
    }

    /// Stop `old`, once what it holds has been delivered, and let the
    /// running stream's held events go after it.
    fn retire(&self, old: Option<Running>) {
        if let Some(Running { stream, sink }) = old {
            // SAFETY: a started stream of ours; the empty sync waits out a
            // callback already running, so the Sink outlives every call.
            unsafe {
                FSEventStreamFlushSync(stream);
                FSEventStreamStop(stream);
                FSEventStreamInvalidate(stream);
                dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
                FSEventStreamRelease(stream);
                drop(Box::from_raw(sink));
            }
        }
        if let Some(running) = &self.running {
            // SAFETY: the running Sink lives until it is retired, by us.
            unsafe { dispatch_sync_f(self.queue, running.sink.cast(), release) };
        }
    }

    /// A stream over what is watched now. The new one starts before the old
    /// stops, and the old is flushed first, so a change while the watches
    /// change is heard, by one or both; the new one holds what it hears until
    /// the old is done, so the order stands. Neither replays history, which
    /// would keep `Barrier` waiting past its time.
    fn start(&mut self) -> notify::Result<()> {
        let old = self.running.take();
        if self.watched.is_empty() {
            self.retire(old);
            return Ok(());
        }
        // FSEvents reports real paths (`/private/tmp`, not `/tmp`): a watch's
        // own name is compared in that form.
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let of = |recursive: bool| {
            self.watched
                .iter()
                .filter(|(_, r)| **r == recursive)
                .map(|(p, _)| real(p).as_os_str().as_bytes().to_vec())
                .collect::<HashSet<_>>()
        };
        let sink = Box::into_raw(Box::new(Sink {
            tx: self.tx.clone(),
            recursive: of(true),
            entries: of(false),
            held: Mutex::new(old.is_some().then(Vec::new)),
        }));
        // SAFETY: CF objects made here and released here; FSEvents copies the
        // path array and the context it is given.
        let stream = unsafe {
            let strings: Vec<CFRef> = self
                .watched
                .keys()
                .map(|p| {
                    let b = p.as_os_str().as_bytes();
                    CFStringCreateWithBytes(std::ptr::null(), b.as_ptr(), b.len() as isize, UTF8, 0)
                })
                .collect();
            let array = CFArrayCreate(
                std::ptr::null(),
                strings.as_ptr(),
                strings.len() as isize,
                &kCFTypeArrayCallBacks,
            );
            for s in &strings {
                CFRelease(*s);
            }
            let context = StreamContext {
                version: 0,
                info: sink.cast(),
                retain: std::ptr::null(),
                release: std::ptr::null(),
                copy_description: std::ptr::null(),
            };
            // Latency 0 with no deferral, as notify's: the first change after a
            // quiet spell is delivered at once, which `Barrier` depends on.
            let stream = FSEventStreamCreate(
                std::ptr::null(),
                callback,
                &context,
                array,
                SINCE_NOW,
                0.0,
                FILE_EVENTS | NO_DEFER,
            );
            CFRelease(array);
            stream
        };
        if stream.is_null() {
            // SAFETY: never handed to a stream.
            drop(unsafe { Box::from_raw(sink) });
            self.running = old;
            return Err(notify::Error::generic("FSEventStreamCreate failed"));
        }
        // SAFETY: a stream just made, and our queue.
        unsafe {
            FSEventStreamSetDispatchQueue(stream, self.queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                drop(Box::from_raw(sink));
                // the old one goes on as it was
                self.running = old;
                return Err(notify::Error::generic("FSEventStreamStart failed"));
            }
        }
        self.running = Some(Running { stream, sink });
        self.retire(old);
        Ok(())
    }
}

impl notify::Watcher for FsEvents {
    fn new<F: notify::EventHandler>(_: F, _: notify::Config) -> notify::Result<Self> {
        Err(notify::Error::generic(
            "FsEvents is made with FsEvents::new",
        ))
    }

    fn watch(&mut self, path: &Path, mode: notify::RecursiveMode) -> notify::Result<()> {
        if !path.exists() {
            return Err(notify::Error::path_not_found().add_path(path.into()));
        }
        // FSEvents takes a path as a CFString: a name that is not UTF-8 has none.
        if path.to_str().is_none() {
            return Err(notify::Error::generic("not a UTF-8 path").add_path(path.into()));
        }
        let before = self
            .watched
            .insert(path.to_path_buf(), mode == notify::RecursiveMode::Recursive);
        let started = self.start();
        if started.is_err() {
            // what is watched stays what the running stream covers
            match before {
                Some(was) => self.watched.insert(path.to_path_buf(), was),
                None => self.watched.remove(path),
            };
        }
        started
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        let Some(was) = self.watched.remove(path) else {
            return Err(notify::Error::watch_not_found().add_path(path.into()));
        };
        let started = self.start();
        if started.is_err() {
            // what is watched stays what the running stream covers
            self.watched.insert(path.to_path_buf(), was);
        }
        started
    }

    fn kind() -> notify::WatcherKind {
        notify::WatcherKind::Fsevent
    }
}

impl Drop for FsEvents {
    fn drop(&mut self) {
        let running = self.running.take();
        self.retire(running);
        // SAFETY: ours, and no stream uses it any more.
        unsafe { dispatch_release(self.queue) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::{RecursiveMode, Watcher};
    use std::time::Duration;

    async fn heard(rx: &mut mpsc::Receiver<Vec<PathBuf>>, want: &Path) -> bool {
        let want = want.canonicalize().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(batch) = rx.recv().await {
                if batch.contains(&want) {
                    return;
                }
            }
        })
        .await
        .is_ok()
    }

    #[tokio::test]
    async fn a_tree_watch_hears_below_and_an_entries_watch_only_its_entries() {
        let dir = tempfile::tempdir().unwrap();
        let (tree, entries) = (dir.path().join("tree"), dir.path().join("entries"));
        std::fs::create_dir_all(tree.join("deep")).unwrap();
        std::fs::create_dir_all(entries.join("deep")).unwrap();
        let (tx, mut rx) = mpsc::channel(64);
        let mut w = FsEvents::new(tx);
        w.watch(&tree, RecursiveMode::Recursive).unwrap();
        w.watch(&entries, RecursiveMode::NonRecursive).unwrap();

        std::fs::write(tree.join("deep/a"), "1").unwrap();
        assert!(heard(&mut rx, &tree.join("deep/a")).await);
        std::fs::write(entries.join("deep/b"), "1").unwrap();
        std::fs::write(entries.join("c"), "1").unwrap();
        // in order, so `c` arriving without `deep/b` before it is the filter
        let want = entries.join("c").canonicalize().unwrap();
        let left_out = entries.join("deep/b").canonicalize().unwrap();
        let mut seen = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(batch) = rx.recv().await {
                seen.extend(batch);
                if seen.contains(&want) {
                    return;
                }
            }
        })
        .await;
        assert!(seen.contains(&want), "{seen:?}");
        assert!(!seen.contains(&left_out), "{seen:?}");
    }

    /// A watched file, and a watched directory itself, are heard alongside a
    /// watch of a directory's entries.
    #[tokio::test]
    async fn a_watch_hears_its_own_path_beside_an_entries_watch() {
        let dir = tempfile::tempdir().unwrap();
        let (file, home) = (dir.path().join("config"), dir.path().join("home"));
        std::fs::write(&file, "1").unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let (tx, mut rx) = mpsc::channel(64);
        let mut w = FsEvents::new(tx);
        w.watch(&home, RecursiveMode::NonRecursive).unwrap();
        w.watch(&file, RecursiveMode::Recursive).unwrap();
        std::fs::write(&file, "2").unwrap();
        assert!(heard(&mut rx, &file).await);
    }

    #[tokio::test]
    async fn a_change_made_while_the_watches_change_is_still_heard() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (tx, mut rx) = mpsc::channel(64);
        let mut w = FsEvents::new(tx);
        w.watch(&a, RecursiveMode::Recursive).unwrap();
        std::fs::write(a.join("first"), "1").unwrap();
        assert!(heard(&mut rx, &a.join("first")).await);
        std::fs::write(a.join("between"), "1").unwrap();
        w.watch(&b, RecursiveMode::Recursive).unwrap();
        assert!(heard(&mut rx, &a.join("between")).await);
        w.unwatch(&b).unwrap();
        assert!(w.unwatch(&b).is_err());
        assert!(
            w.watch(&dir.path().join("missing"), RecursiveMode::Recursive)
                .is_err()
        );
    }
}
