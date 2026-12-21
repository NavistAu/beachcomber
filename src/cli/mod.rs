pub mod args;
pub mod commands;
pub mod config_origins;
pub mod connect;
pub mod exit;
pub mod external;
pub mod local_fast;
pub mod output_format;
pub mod report;
pub mod resolver;
pub mod status_format;
pub mod stdin;
pub mod style;

/// The calling shell's environment: [`libbeachcomber::env::process`], the one
/// function every edge reads ambient state with; only some of it when a
/// resolver answers with the variables a shell sent ([`set_track`]).
pub fn shell_env() -> ShellEnv {
    let vars = libbeachcomber::env::process();
    let track = TRACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match track.as_ref() {
        None => ShellEnv::Whole(vars),
        Some(track) => ShellEnv::Partial(libbeachcomber::env::Partial {
            vars,
            track: track.clone(),
        }),
    }
}

/// [`shell_env`]: the whole environment, or the part a shell sent.
pub enum ShellEnv {
    Whole(std::collections::HashMap<String, String>),
    Partial(libbeachcomber::env::Partial),
}

impl libbeachcomber::env::Vars for ShellEnv {
    fn vars(&self) -> &std::collections::HashMap<String, String> {
        match self {
            ShellEnv::Whole(v) => v,
            ShellEnv::Partial(p) => &p.vars,
        }
    }

    fn partial(&self) -> Option<&libbeachcomber::env::Partial> {
        match self {
            ShellEnv::Whole(_) => None,
            ShellEnv::Partial(p) => Some(p),
        }
    }
}

static TRACK: std::sync::Mutex<Option<std::sync::Arc<libbeachcomber::env::Track>>> =
    std::sync::Mutex::new(None);

/// Watch the caller's environment through `track`
/// ([`libbeachcomber::env::Track`]): what the process's env holds of it, and
/// what a resolution reads. `None`: not watched.
pub fn set_track(track: Option<std::sync::Arc<libbeachcomber::env::Track>>) {
    *TRACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = track;
}

/// The caller's directory, which a resolver worker has from the request:
/// the same as `std::env::current_dir`, without asking the system for it.
static CWD: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn set_cwd(cwd: Option<std::path::PathBuf>) {
    *CWD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = cwd;
}

/// The directory a command runs in.
pub fn current_dir() -> std::io::Result<std::path::PathBuf> {
    match CWD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        Some(cwd) => Ok(cwd.clone()),
        None => std::env::current_dir(),
    }
}

static FALLBACK: AtomicBool = AtomicBool::new(false);

/// A resolver worker must not do this: hand the command back to the binary
/// (starting or restarting a daemon, which would get the worker's partial
/// env for its whole life). Nothing it has printed is used.
pub fn ask_fallback() {
    FALLBACK.store(true, Ordering::Relaxed);
}

pub fn fallback_asked() -> bool {
    FALLBACK.load(Ordering::Relaxed)
}

/// [`fallback_asked`], cleared.
pub fn take_fallback() -> bool {
    FALLBACK.swap(false, Ordering::Relaxed)
}

/// What a resolver worker does with an answer once it is all written, before
/// the work that does not change it (memos written back): sends it. `false`:
/// the answer is not to be used (a partial env missed), and that work is not
/// to be done either.
pub type Deliver = Box<dyn FnMut(exit::Outcome) -> bool + Send>;
static DELIVER: std::sync::Mutex<Option<Deliver>> = std::sync::Mutex::new(None);
static STRICT: AtomicBool = AtomicBool::new(false);

pub fn set_deliver(deliver: Option<Deliver>) {
    *DELIVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = deliver;
}

/// Records `--strict`, as `main` parsed it, for [`deliver`]'s exit code.
pub fn set_strict(strict: bool) {
    STRICT.store(strict, Ordering::Relaxed);
}

pub fn strict() -> bool {
    STRICT.load(Ordering::Relaxed)
}

/// The answer is complete, ending in `outcome`: hand it over now if a
/// resolver asked to be told. Whether to go on with the rest.
pub fn deliver(outcome: exit::Outcome) -> bool {
    let mut deliver = DELIVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    deliver.as_mut().is_none_or(|d| d(outcome))
}

use libbeachcomber::Wait;
use libbeachcomber::resolve::{Inputs, Slot};
use std::sync::atomic::{AtomicBool, Ordering};

static NO_EXEC: AtomicBool = AtomicBool::new(false);
static NO_AUTOSTART: AtomicBool = AtomicBool::new(false);

/// Record `--no-autostart` so `connect` refuses to spawn a daemon when absent.
pub fn set_no_autostart(on: bool) {
    NO_AUTOSTART.store(on, Ordering::Relaxed);
}

pub fn no_autostart() -> bool {
    NO_AUTOSTART.load(Ordering::Relaxed)
}

/// Whether stdout and stderr are terminals, as the shell a resolver answers
/// for has them ([`set_terminals`]): 0 unset (this process's own), else
/// 1 + bit 0 stdout + bit 1 stderr.
static TERMINALS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Answer as if stdout and stderr were (or were not) terminals: a resolver
/// writes to files, for a shell whose own fds are what count.
pub fn set_terminals(stdout: bool, stderr: bool) {
    TERMINALS.store(
        4 | u8::from(stdout) | u8::from(stderr) << 1,
        Ordering::Relaxed,
    );
}

fn terminal(bit: u8, own: impl FnOnce() -> bool) -> bool {
    match TERMINALS.load(Ordering::Relaxed) {
        0 => own(),
        t => t & bit != 0,
    }
}

pub fn stdout_is_terminal() -> bool {
    use std::io::IsTerminal;
    terminal(1, || std::io::stdout().is_terminal())
}

pub fn stderr_is_terminal() -> bool {
    use std::io::IsTerminal;
    terminal(2, || std::io::stderr().is_terminal())
}

/// Records the global `--no-exec` flag, once, as `main` has parsed it.
pub fn set_no_exec(no_exec: bool) {
    NO_EXEC.store(no_exec, Ordering::Relaxed);
}

/// The one place the CLI builds a resolution's [`Inputs`]: the caller's
/// directory and environment, which slot is addressed, the read's flags, and
/// whether a template may call `_.exec()` (on unless `--no-exec` was given).
pub fn inputs<'a>(
    cwd: &'a str,
    env: &'a (dyn libbeachcomber::env::Vars + Sync),
    slot: Slot,
    force: bool,
    wait: Wait,
) -> Inputs<'a> {
    Inputs {
        cwd,
        env,
        slot,
        force,
        wait,
        allow_exec: !NO_EXEC.load(Ordering::Relaxed),
        now: libbeachcomber::engine::clock_now(),
        passive: false,
    }
}
