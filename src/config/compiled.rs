//! A compiled config: the layers a load read from `defaults/`, `config.toml`
//! and `conf.d/`, kept as JSON beside the defaults with a stamp of every input
//! file, so a load whose inputs are unchanged skips reading, migrating and
//! parsing them (about 0.8 ms of every `comb` call). Composition still runs on
//! every load, so every `Config` has had the same checks run on it.
//!
//! Never wrong, only slower: any difference in the inputs, `$HOME` (error
//! labels name it) or the binary, or an artifact that cannot be read, is a
//! miss, and the load reads the sources and rewrites the artifact.

use super::ReadLayers;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// In a directory of its own under `defaults/`: writing it then changes
/// nothing a [`Watch`] of `defaults/` sees.
const FILE: &str = ".compiled/config.json";

/// What a load read and what it read it from.
#[derive(Serialize, Deserialize)]
struct Artifact {
    version: String,
    home: Option<String>,
    inputs: Vec<(PathBuf, Vec<i64>)>,
    /// Content hashes for small policy/registry files (`trust.json`,
    /// `ditties.toml`) so same-size edits within one mtime tick invalidate.
    #[serde(default)]
    hashes: Vec<(PathBuf, String)>,
    layers: Vec<(PathBuf, toml::Value)>,
    errors: Vec<String>,
    #[serde(default)]
    excised: Vec<super::excise::Excision>,
    #[serde(default)]
    ditties: crate::ditties::DittiesConfig,
}

/// Every file a load of `config_path` could read, with its stamp: each
/// `*.toml` in `defaults/`, `ditties.toml`, `ditties/<repo>/<name>/*.toml`,
/// the main file if it exists, each `*.toml` in `conf.d/`, and `trust.json`.
/// A missing shipped default is a missing name, so it changes the list too.
pub(super) fn inputs(config_path: &Path) -> Vec<(PathBuf, Vec<i64>)> {
    let mut files = toml_files(&super::Config::defaults_dir_for(config_path));
    files.push(crate::ditties::ditties_config_path_for(config_path));
    files.extend(crate::ditties::all_ditty_toml_files(config_path));
    files.push(config_path.to_path_buf());
    files.extend(toml_files(&super::Config::conf_d_dir_for(config_path)));
    files.push(crate::trust::registry_path());
    files
        .into_iter()
        .filter_map(|f| stamp(&f).map(|s| (f, s)))
        .collect()
}

/// SHA-256 digests of `ditties.toml` and `trust.json` (when present) so
/// same-size edits within one mtime tick still invalidate the cache.
fn hashes(config_path: &Path) -> Vec<(PathBuf, String)> {
    use sha2::{Digest, Sha256};
    let mut out = Vec::new();
    for file in [
        crate::ditties::ditties_config_path_for(config_path),
        crate::trust::registry_path(),
    ] {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let digest = Sha256::digest(&bytes);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        out.push((file, hex));
    }
    out
}

fn toml_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        .collect();
    files.sort();
    files
}

/// Size, mtime, ctime (each to the nanosecond) and inode of `file`, and of
/// what it links to when it is a symlink. A chmod moves the ctime, so a file
/// that turns unreadable is a change. `None`: not there.
///
/// shortcut: an edit that keeps the size within one mtime tick is not seen;
/// hash the contents if that ever bites (trust will hash them anyway).
fn stamp(file: &Path) -> Option<Vec<i64>> {
    let of = |m: std::fs::Metadata| {
        [
            m.len() as i64,
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
            m.ino() as i64,
        ]
    };
    let link = std::fs::symlink_metadata(file).ok()?;
    let mut out = of(link.clone()).to_vec();
    if link.file_type().is_symlink() {
        out.extend(std::fs::metadata(file).map(of).unwrap_or_default());
    }
    Some(out)
}

fn path(config_path: &Path) -> PathBuf {
    super::Config::defaults_dir_for(config_path).join(FILE)
}

fn home() -> Option<String> {
    std::env::var("HOME").ok()
}

/// The layers kept for `config_path`, if they were read from exactly `inputs`
/// (and matching policy/registry hashes) by this binary under this `$HOME`.
pub(super) fn read(config_path: &Path, inputs: &[(PathBuf, Vec<i64>)]) -> Option<ReadLayers> {
    let bytes = std::fs::read(path(config_path)).ok()?;
    let a: Artifact = serde_json::from_slice(&bytes).ok()?;
    (a.version == env!("BEACHCOMBER_VERSION")
        && a.home == home()
        && a.inputs == inputs
        && a.hashes == hashes(config_path))
    .then(|| ReadLayers {
        layers: a.layers,
        errors: a.errors,
        excised: a.excised,
        migrated: Vec::new(),
        ditties: a.ditties,
    })
}

/// Keep `read`, stamped with `inputs` as they were before it was read: an
/// edit during the read leaves a stale stamp, so the next load misses. A load
/// that migrated a file is not kept (the files it read are not the files on
/// disk now), nor is one where the directory cannot be written.
pub(super) fn write(config_path: &Path, inputs: Vec<(PathBuf, Vec<i64>)>, read: &ReadLayers) {
    if !read.migrated.is_empty() {
        return;
    }
    let artifact = Artifact {
        version: env!("BEACHCOMBER_VERSION").to_string(),
        home: home(),
        inputs,
        hashes: hashes(config_path),
        layers: read.layers.clone(),
        errors: read.errors.clone(),
        excised: read.excised.clone(),
        ditties: read.ditties.clone(),
    };
    let Ok(bytes) = serde_json::to_vec(&artifact) else {
        return;
    };
    let target = path(config_path);
    if let Some(dir) = target.parent()
        && !dir.is_dir()
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new().mode(0o700).create(dir);
    }
    let tmp = target.with_extension(format!("json.{}.tmp", std::process::id()));
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&bytes));
    if written.is_err() || std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The last config this process composed, for a process that loads more
/// than once (a resolver's worker loads for every request): its config path,
/// inputs and `$HOME`, and the config.
type Remembered = Option<(
    PathBuf,
    Vec<(PathBuf, Vec<i64>)>,
    Vec<(PathBuf, String)>,
    Option<String>,
    super::Config,
    Option<Watch>,
    // A change the watch reported, until a load reads the sources again.
    bool,
)>;
static REMEMBERED: std::sync::Mutex<Remembered> = std::sync::Mutex::new(None);

/// Whether this process watches its config's files rather than stamping
/// them on every load ([`Watch`]): a resolver worker, which loads for every
/// request. A process that loads once has nothing to gain.
static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_watching(on: bool) {
    WATCHING.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A kqueue over every file a load of `config_path` read and the
/// directories they are listed from, registered before the load reads them:
/// no event since means no input changed, so the remembered config is current
/// without a `stat` of each (~100 µs a load). Any event, or anything that
/// cannot be watched, falls back to the stamps.
#[cfg(target_os = "macos")]
pub struct Watch {
    kq: std::os::fd::OwnedFd,
    _fds: Vec<std::os::fd::OwnedFd>,
}

#[cfg(target_os = "macos")]
impl Watch {
    /// A watch of `paths` (those not there are left out): any change to any
    /// of them, its contents, name or links, and with `attributes` its mode
    /// and times too (left out for a binary: running it marks it accessed).
    pub fn paths(paths: Vec<PathBuf>, attributes: bool) -> Option<Watch> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: kqueue takes no arguments; a negative result is an error.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return None;
        }
        // SAFETY: `kq` is a new fd this function owns.
        let kq = unsafe { OwnedFd::from_raw_fd(kq) };
        let mut fds = Vec::new();
        let mut changes = Vec::new();
        for p in paths {
            let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
                return None;
            };
            // SAFETY: `c` is a valid path; O_EVTONLY opens for events only.
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
            if fd < 0 {
                // A file not there (no `config.toml`, no `conf.d/`) is seen
                // by its directory's watch when it comes.
                continue;
            }
            // SAFETY: `fd` is a new fd this function owns.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            changes.push(libc::kevent {
                ident: fd.as_raw_fd() as usize,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_EXTEND
                    | libc::NOTE_DELETE
                    | libc::NOTE_RENAME
                    | if attributes { libc::NOTE_ATTRIB } else { 0 }
                    | libc::NOTE_LINK
                    | libc::NOTE_REVOKE,
                data: 0,
                udata: std::ptr::null_mut(),
            });
            fds.push(fd);
        }
        // SAFETY: `changes` is a valid array of kevents; no events asked for.
        let n = unsafe {
            libc::kevent(
                kq.as_raw_fd(),
                changes.as_ptr(),
                changes.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        (n >= 0).then_some(Watch { kq, _fds: fds })
    }

    /// The kqueue: readable when something watched changed.
    pub fn fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.kq.as_raw_fd()
    }

    /// Whether nothing watched has changed since it was registered.
    fn quiet(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: room for one event; a zero timeout never blocks.
        let n = unsafe {
            libc::kevent(
                self.kq.as_raw_fd(),
                std::ptr::null(),
                0,
                event.as_mut_ptr(),
                1,
                &zero,
            )
        };
        n == 0
    }
}

/// An inotify watch of every input file and directory, as the kqueue one on
/// macOS: readable when anything watched changed.
#[cfg(target_os = "linux")]
pub struct Watch {
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Watch {
    pub fn paths(paths: Vec<PathBuf>, attributes: bool) -> Option<Watch> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: inotify_init1 takes flags; a negative result is an error.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: `fd` is a new fd this function owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mask = libc::IN_MODIFY
            | libc::IN_CLOSE_WRITE
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF
            | if attributes { libc::IN_ATTRIB } else { 0 };
        for p in paths {
            let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
                return None;
            };
            // SAFETY: `c` is a valid path; a path not there is left out, as
            // its directory's watch sees it come.
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c.as_ptr(), mask) };
        }
        Some(Watch { fd })
    }

    pub fn fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.fd.as_raw_fd()
    }

    /// Whether nothing watched has changed: no event waiting (they are read
    /// and dropped, so a change is told once).
    fn quiet(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut buf = [0u8; 4096];
        let mut quiet = true;
        // SAFETY: a read into a buffer of its length; non-blocking.
        while unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {
            quiet = false;
        }
        quiet
    }
}

/// Elsewhere, no watch: the stamps every time.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct Watch;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl Watch {
    pub fn paths(_paths: Vec<PathBuf>, _attributes: bool) -> Option<Watch> {
        None
    }

    pub fn fd(&self) -> i32 {
        -1
    }

    fn quiet(&self) -> bool {
        false
    }
}

impl Watch {
    pub(super) fn new(config_path: &Path) -> Option<Watch> {
        if !WATCHING.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        Self::of(config_path)
    }

    /// A watch of `config_path`'s inputs, for a process that waits on it
    /// itself ([`Self::fd`]): a resolver, which tells its workers.
    pub fn of(config_path: &Path) -> Option<Watch> {
        let dir = config_path.parent()?;
        // A config directory not there yet: nothing would see it come, so no
        // watch (stamps, every load).
        if !dir.is_dir() {
            return None;
        }
        let defaults = super::Config::defaults_dir_for(config_path);
        let conf_d = super::Config::conf_d_dir_for(config_path);
        let ditties_toml = crate::ditties::ditties_config_path_for(config_path);
        let ditties_dir = crate::ditties::ditties_dir_for(config_path);
        let trust_path = crate::trust::registry_path();
        let mut paths: Vec<PathBuf> = vec![
            dir.to_path_buf(),
            defaults.clone(),
            conf_d.clone(),
            ditties_toml,
            ditties_dir.clone(),
        ];
        if let Ok(repos) = std::fs::read_dir(&ditties_dir) {
            for repo in repos.flatten() {
                let repo_path = repo.path();
                if repo_path.is_dir() {
                    if let Ok(names) = std::fs::read_dir(&repo_path) {
                        for name in names.flatten() {
                            let name_path = name.path();
                            if name_path.is_dir() {
                                paths.push(name_path);
                            }
                        }
                    }
                    paths.push(repo_path);
                }
            }
        }
        paths.extend(crate::ditties::all_ditty_toml_files(config_path));
        if let Some(trust_dir) = trust_path.parent() {
            paths.push(trust_dir.to_path_buf());
        }
        paths.push(trust_path);
        paths.extend(toml_files(&defaults));
        paths.push(config_path.to_path_buf());
        paths.extend(toml_files(&conf_d));
        Self::paths(paths, true)
    }
}

/// What a watch says of the config this process last composed.
pub(super) enum Watched {
    /// Nothing changed: this config is current, with no stamps taken.
    Quiet(super::Config),
    /// Something changed: read the sources, trusting no stamp (two writes
    /// of one size in one clock tick stamp the same).
    Changed,
    /// No watch: stamp and look.
    Unwatched,
}

/// The generation of `config_path`'s inputs, as the process that watches
/// them for this one says ([`Watch::of`]): a resolver worker is told it with
/// each request, and a config loaded at the same generation is current.
static GENERATION: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);

/// Return the current compiled-config `(path, generation)` if set by the resolver.
pub fn current_generation() -> Option<(PathBuf, u64)> {
    GENERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}
/// The generation the remembered config was loaded at.
static LOADED_AT: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);

pub fn set_generation(generation: Option<(PathBuf, u64)>) {
    *GENERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = generation;
}

fn told(config_path: &Path) -> Option<(PathBuf, u64)> {
    GENERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .filter(|(p, _)| p == config_path)
}

pub(super) fn watched(config_path: &Path) -> Watched {
    if let Some(now) = told(config_path) {
        let kept = REMEMBERED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let loaded = LOADED_AT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        return match kept.as_ref() {
            Some((path, _, _, home_then, config, _, _))
                if path == config_path && *home_then == home() && loaded.as_ref() == Some(&now) =>
            {
                Watched::Quiet(config.clone())
            }
            Some(_) => Watched::Changed,
            None => Watched::Unwatched,
        };
    }
    let mut kept = REMEMBERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((path, _, _, home_then, config, Some(watch), changed)) = kept.as_mut() else {
        return Watched::Unwatched;
    };
    if path != config_path || *home_then != home() {
        return Watched::Unwatched;
    }
    // The kqueue tells of a change once: kept until a load reads it.
    if *changed || !watch.quiet() {
        *changed = true;
        Watched::Changed
    } else {
        Watched::Quiet(config.clone())
    }
}

/// The config this process last composed for `config_path`, if its inputs and
/// `$HOME` are as they were.
pub(super) fn remembered(
    config_path: &Path,
    inputs: &[(PathBuf, Vec<i64>)],
) -> Option<super::Config> {
    let mut kept = REMEMBERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (path, at, at_hashes, home_then, config, watch, _) = kept.as_mut()?;
    if !(path == config_path
        && at == inputs
        && *at_hashes == hashes(config_path)
        && *home_then == home())
    {
        return None;
    }
    // The stamps say nothing changed (an event that changed nothing, a
    // `touch` of a directory): watch afresh from here.
    *watch = Watch::new(config_path);
    Some(config.clone())
}

/// Remember `config`, composed from `inputs` as `watch` has watched them
/// since before they were read, for [`remembered`] and [`watched`].
pub(super) fn remember(
    config_path: &Path,
    inputs: Vec<(PathBuf, Vec<i64>)>,
    config: &super::Config,
    watch: Option<Watch>,
) {
    *REMEMBERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
        config_path.to_path_buf(),
        inputs,
        hashes(config_path),
        home(),
        config.clone(),
        watch,
        false,
    ));
    *LOADED_AT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = told(config_path);
}

/// Forget what [`remember`] kept, so the next load reads the artifact.
#[cfg(test)]
fn forget() {
    *REMEMBERED.lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    use super::super::Config;
    use std::path::{Path, PathBuf};

    /// A config directory with a `defaults/`, so the artifact has a home.
    fn dir() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("defaults")).unwrap();
        std::fs::create_dir_all(tmp.path().join("conf.d")).unwrap();
        let config = tmp.path().join("config.toml");
        (tmp, config)
    }

    /// `body` as a file at the current schema: one behind is migrated as it
    /// is read, and a migrating load is not kept.
    fn write(path: &Path, body: &str) {
        std::fs::write(path, format!("schema.version = 2\n{body}")).unwrap();
    }

    #[test]
    fn a_watching_process_sees_every_change_at_once() {
        super::set_watching(true);
        let (tmp, config) = dir();
        write(&config, "[daemon]\nidle_shutdown = \"10m\"\n");
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "10m");
        // The first load wrote the compiled copy beside the defaults, which
        // the watch saw; the next stamps them, finds nothing changed and
        // watches afresh.
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "10m");
        assert!(
            matches!(super::watched(&config), super::Watched::Quiet(_)),
            "quiet: reused without a stamp"
        );
        // The same size, and likely the same stamps: only the watch can tell.
        write(&config, "[daemon]\nidle_shutdown = \"20m\"\n");
        assert!(matches!(super::watched(&config), super::Watched::Changed));
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "20m");
        let drop_in = tmp.path().join("conf.d/50-mine.toml");
        write(&drop_in, "[daemon]\nidle_shutdown = \"30m\"\n");
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "30m");
        std::fs::remove_file(&drop_in).unwrap();
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "20m");
        // An edit by rename, as editors save.
        let tmp_file = tmp.path().join("config.toml.swp");
        write(&tmp_file, "[daemon]\nidle_shutdown = \"40m\"\n");
        std::fs::rename(&tmp_file, &config).unwrap();
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "40m");
        super::set_watching(false);
    }

    #[test]
    fn a_generation_told_reuses_or_rereads() {
        let (_tmp, config) = dir();
        write(&config, "[daemon]\nidle_shutdown = \"10m\"\n");
        super::set_generation(Some((config.clone(), 0)));
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "10m");
        assert!(matches!(super::watched(&config), super::Watched::Quiet(_)));
        // Same size, same tick: stamps cannot tell; the generation does.
        write(&config, "[daemon]\nidle_shutdown = \"20m\"\n");
        assert!(
            matches!(super::watched(&config), super::Watched::Quiet(_)),
            "until the watcher says so, the generation is the one loaded"
        );
        super::set_generation(Some((config.clone(), 1)));
        assert!(matches!(super::watched(&config), super::Watched::Changed));
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "20m");
        assert!(matches!(super::watched(&config), super::Watched::Quiet(_)));
        // A generation of another config says nothing of this one.
        super::set_generation(Some((config.with_file_name("other.toml"), 9)));
        assert!(!matches!(super::watched(&config), super::Watched::Quiet(_)));
        super::set_generation(None);
    }

    #[test]
    fn a_load_that_migrates_is_not_kept() {
        let (_tmp, config) = dir();
        std::fs::write(&config, "[daemon]\nidle_shutdown = \"10m\"\n").unwrap();
        Config::load_from(&config);
        assert!(!kept(&config));
        Config::load_from(&config);
        assert!(kept(&config), "the next load, of the migrated file, is");
    }

    fn kept(config: &Path) -> bool {
        super::path(config).is_file()
    }

    fn idle_shutdown(c: &Config) -> String {
        c.composed["daemon"]["idle_shutdown"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_second_load_is_the_kept_one_and_loads_the_same() {
        let (_tmp, config) = dir();
        write(&config, "[daemon]\nidle_shutdown = \"10m\"\n");
        let first = Config::load_from(&config);
        assert!(kept(&config), "the first load keeps what it read");
        let inputs = super::inputs(&config);
        assert!(
            super::read(&config, &inputs).is_some(),
            "unchanged inputs hit"
        );
        assert!(
            super::remembered(&config, &inputs).is_some(),
            "and this process remembers what it composed"
        );
        let second = Config::load_from(&config);
        assert_eq!(first.layers, second.layers);
        assert_eq!(first.errors, second.errors);
        assert_eq!(first.composed, second.composed);
    }

    #[test]
    fn an_edit_a_new_drop_in_or_a_removed_one_is_read_afresh() {
        let (tmp, config) = dir();
        write(&config, "[daemon]\nidle_shutdown = \"10m\"\n");
        Config::load_from(&config);
        write(&config, "[daemon]\nidle_shutdown = \"120m\"\n");
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "120m");

        let drop_in = tmp.path().join("conf.d/50-mine.toml");
        write(&drop_in, "[daemon]\nidle_shutdown = \"30m\"\n");
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "30m");

        std::fs::remove_file(&drop_in).unwrap();
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "120m");
    }

    #[test]
    fn errors_are_kept_and_a_fixed_file_clears_them() {
        let (_tmp, config) = dir();
        write(&config, "[daemon\n");
        assert!(!Config::load_from(&config).errors.is_empty());
        assert!(
            !Config::load_from(&config).errors.is_empty(),
            "a hit keeps the error"
        );
        write(&config, "[daemon]\n");
        assert!(Config::load_from(&config).errors.is_empty());
    }

    #[test]
    fn an_unreadable_artifact_is_a_miss() {
        let (_tmp, config) = dir();
        write(&config, "[daemon]\nidle_shutdown = \"10m\"\n");
        Config::load_from(&config);
        write(&super::path(&config), "not json");
        super::forget();
        assert_eq!(idle_shutdown(&Config::load_from(&config)), "10m");
        let inputs = super::inputs(&config);
        assert!(
            super::read(&config, &inputs).is_some(),
            "the miss rewrote it"
        );
    }

    #[test]
    fn a_same_size_ditties_toml_or_trust_json_hash_change_invalidates_cache() {
        let (tmp, config) = dir();
        write(&config, "[daemon]\n");
        let ditties = tmp.path().join("ditties.toml");
        std::fs::write(&ditties, "[[ditty]]\nid = \"cove/aaaa\"\n").unwrap();
        let mtime = std::fs::metadata(&ditties).unwrap().modified().unwrap();
        Config::load_from(&config);
        let inputs_before = super::inputs(&config);
        assert!(super::read(&config, &inputs_before).is_some());

        // Same byte length, same mtime: only the content hash catches it.
        std::fs::write(&ditties, "[[ditty]]\nid = \"cove/bbbb\"\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&ditties)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(
            super::read(&config, &super::inputs(&config)).is_none(),
            "ditties.toml hash change must invalidate compiled cache"
        );

        let trust_path = crate::trust::registry_path();
        std::fs::create_dir_all(trust_path.parent().unwrap()).unwrap();
        std::fs::write(
            &trust_path,
            "{\"version\":1,\"approvals\":{},\"merged\":{}}",
        )
        .unwrap();
        let trust_mtime = std::fs::metadata(&trust_path).unwrap().modified().unwrap();
        Config::load_from(&config);
        assert!(super::read(&config, &super::inputs(&config)).is_some());
        std::fs::write(
            &trust_path,
            "{\"version\":1,\"approvals\":{},\"merged\":{ }}",
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&trust_path)
            .unwrap()
            .set_modified(trust_mtime)
            .unwrap();
        assert!(
            super::read(&config, &super::inputs(&config)).is_none(),
            "trust.json hash change must invalidate compiled cache"
        );
    }
}
