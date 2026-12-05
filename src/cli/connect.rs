//! The one step every command that talks to the daemon takes first.

use crate::cli::exit::Outcome;
use crate::config::Config;
use std::path::PathBuf;

/// Where a command finds the daemon and, when it has to, the configuration:
/// `socket` is where [`Config::socket_only`] found it, and `config` loads the
/// whole configuration, called only when it is needed: to start a daemon
/// (which checks it first), to restart an older one, or at `-vv`. Every command
/// that only talks to a running daemon is built this way.
pub struct Daemon<'a> {
    pub socket: (PathBuf, libbeachcomber::socket::SocketSource),
    pub config: &'a dyn Fn() -> &'a Config,
}

/// The daemon's socket, with a daemon serving it. When none is running, the
/// configuration is checked first — one the daemon would refuse
/// ([`Config::refusals`]) is reported here, rather than a daemon spawned only
/// to time out waiting for it — and one is started: this binary, its stderr in the daemon's log
/// ([`libbeachcomber::spawn::ensure`], the spawn every SDK makes too). A
/// running daemon is used as it is: a configuration edited to be invalid
/// leaves it on the last one it loaded — unless it is an older release than
/// this `comb`, which it is restarted to become ([`restart_if_older`]).
pub fn connect(daemon: &Daemon<'_>) -> Result<PathBuf, Outcome> {
    connect_inner(daemon.socket.clone(), daemon.config, true)
}

/// [`connect`] that leaves a running daemon as it is, whatever its version:
/// for `status`, which reports the daemon it finds.
pub fn connect_as_is(daemon: &Daemon<'_>) -> Result<PathBuf, Outcome> {
    connect_inner(daemon.socket.clone(), daemon.config, false)
}

fn connect_inner<'c>(
    (socket, source): (PathBuf, libbeachcomber::socket::SocketSource),
    config: &dyn Fn() -> &'c Config,
    restart_older: bool,
) -> Result<PathBuf, Outcome> {
    // A resolver worker: a session it kept open is a daemon serving it, one
    // already asked its version. Without one, a daemon serving and no older
    // than this comb is used; otherwise the binary answers, which starts or
    // restarts it, with the caller's env rather than the worker's part of it.
    if crate::client::pooling() {
        if crate::client::pooled_is_open(&socket) {
            return Ok(socket);
        }
        let usable = libbeachcomber::spawn::is_serving(&socket)
            && daemon_version(&socket)
                .is_some_and(|theirs| !older(&theirs, libbeachcomber::VERSION));
        if usable {
            return Ok(socket);
        }
        crate::cli::ask_fallback();
        return Err(Outcome::Error);
    }
    let serving = libbeachcomber::spawn::is_serving(&socket);
    let restarted = if restart_older && serving {
        restart_if_older(&socket, config)
    } else {
        None
    };
    // A daemon left running is the one to use; one stopped for being older
    // may have been replaced already by another client.
    if serving && restarted.is_none()
        || restarted.is_some() && libbeachcomber::spawn::is_serving(&socket)
    {
        return Ok(socket);
    }
    // A daemon starts on a configuration with errors, without what they name
    // (its log, `comb check config` and `comb status` say what): only one it
    // cannot run without is refused here, before anything is spawned: the
    // check the daemon makes, over the full provider load.
    let errors = crate::daemon::refusals(config());
    if !errors.is_empty() {
        for line in crate::daemon::refusal(&errors) {
            eprintln!("{line}");
        }
        return Err(Outcome::Error);
    }
    if crate::cli::no_autostart() {
        crate::cli::report::error(
            "daemon",
            format_args!(
                "not running at {} (--no-autostart)",
                socket.display()
            ),
        );
        return Err(Outcome::Error);
    }
    let start = || -> Result<(), libbeachcomber::spawn::Error> {
        let binary = std::env::current_exe().map_err(libbeachcomber::spawn::Error::Io)?;
        let log = Config::log_path();
        let spawn = libbeachcomber::spawn::Spawn {
            binary: &binary,
            no_reap: source.no_reap(),
            log: &log,
        };
        libbeachcomber::spawn::ensure(&socket, &spawn)
    };
    match start() {
        Ok(()) => {
            if let Some(old) = restarted {
                // The new daemon's own word: a spawner resolving to an old
                // binary shows here, and is used as it is — no second try.
                let new = daemon_version(&socket).unwrap_or_else(|| "?".into());
                crate::cli::report::note(format_args!("restarted daemon {old} -> {new}"));
            }
            Ok(socket)
        }
        Err(e) => {
            crate::cli::report::daemon_start(e);
            Err(Outcome::Error)
        }
    }
}

/// Stop the daemon serving `socket` if it reports a release older than this
/// `comb` (a package upgrade left it running), returning the version it had.
/// Only an older one: a newer daemon serves an old pinned `comb` as it is, or
/// two installed versions would knock each other over in turn. Not under a
/// configuration the new daemon would refuse ([`Config::refusals`]): the old
/// one still serves the last configuration it loaded.
fn restart_if_older<'c>(
    socket: &std::path::Path,
    config: &dyn Fn() -> &'c Config,
) -> Option<String> {
    // Asked once per process and socket: a resolver's worker answers many
    // reads, and the daemon it found new enough stays so.
    static CHECKED: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);
    let mut checked = CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if checked.as_deref() == Some(socket) {
        return None;
    }
    let theirs = daemon_version(socket)?;
    if !older(&theirs, libbeachcomber::VERSION) {
        *checked = Some(socket.to_path_buf());
        return None;
    }
    if !crate::daemon::refusals(config()).is_empty() {
        return None;
    }
    let timeout = std::time::Duration::from_secs(5);
    match crate::cli::commands::kill::stop(socket, timeout) {
        Ok(_) => Some(theirs),
        Err(e) => {
            crate::cli::report::warning(format_args!("could not restart daemon {theirs}: {e}"));
            None
        }
    }
}

fn daemon_version(socket: &std::path::Path) -> Option<String> {
    let hello = crate::client::build_client(socket).hello().ok()?;
    Some(hello.daemon_version)
}

/// Whether `theirs` precedes `ours` in semver precedence (build metadata
/// ignored). Either unparseable → `false`.
pub fn older(theirs: &str, ours: &str) -> bool {
    matches!(
        (Semver::parse(theirs), Semver::parse(ours)),
        (Some(a), Some(b)) if a < b
    )
}

/// `MAJOR.MINOR.PATCH[-PRE]`, ordered by semver precedence.
#[derive(PartialEq, Eq)]
struct Semver<'a> {
    core: (u64, u64, u64),
    pre: Option<Vec<&'a str>>,
}

impl<'a> Semver<'a> {
    fn parse(v: &'a str) -> Option<Self> {
        let v = v.split_once('+').map_or(v, |(v, _build)| v);
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre.split('.').collect::<Vec<_>>())),
            None => (v, None),
        };
        let mut parts = core.split('.').map(|n| n.parse::<u64>().ok());
        let core = (parts.next()??, parts.next()??, parts.next()??);
        if parts.next().is_some() || pre.as_ref().is_some_and(|p| p.iter().any(|i| i.is_empty())) {
            return None;
        }
        Some(Self { core, pre })
    }
}

impl PartialOrd for Semver<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Semver<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        // An identifier: numeric ones compare as numbers, and before alphanumeric ones.
        let ident = |a: &str, b: &str| match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => a.cmp(b),
        };
        self.core
            .cmp(&other.core)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A pre-release precedes its release.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a
                    .iter()
                    .zip(b)
                    .map(|(x, y)| ident(x, y))
                    .find(|o| o.is_ne())
                    .unwrap_or_else(|| a.len().cmp(&b.len())),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::older;

    #[test]
    fn only_a_strictly_older_daemon_is_older() {
        assert!(older("0.10.0", "0.10.1"));
        assert!(older("0.9.9", "0.10.0"));
        assert!(older("1.2.3", "2.0.0"));
        assert!(!older("0.10.1", "0.10.1"), "equal");
        assert!(!older("0.10.2", "0.10.1"), "newer");
        assert!(!older("1.0.0", "0.99.99"), "newer");
    }

    #[test]
    fn build_metadata_is_ignored() {
        assert!(!older("0.10.1+sha.aaaa", "0.10.1+sha.bbbb"));
        assert!(!older("0.10.1", "0.10.1+sha.db75e72a"));
        assert!(older("0.10.0+sha.ffff", "0.10.1+sha.0000"));
    }

    #[test]
    fn prerelease_precedes_its_release() {
        assert!(older("0.11.0-rc.1", "0.11.0"));
        assert!(!older("0.11.0", "0.11.0-rc.1"));
        assert!(older("0.11.0-alpha", "0.11.0-alpha.1"));
        assert!(older("0.11.0-alpha.1", "0.11.0-beta"));
        assert!(
            older("0.11.0-rc.2", "0.11.0-rc.10"),
            "numeric identifiers compare as numbers"
        );
        assert!(
            older("0.11.0-1", "0.11.0-alpha"),
            "numeric before alphanumeric"
        );
        assert!(older("0.10.1", "0.11.0-rc.1"));
    }

    #[test]
    fn unparseable_is_never_older() {
        for garbage in [
            "",
            "dev",
            "0.10",
            "0.10.x",
            "0.10.1.2",
            "v0.10.0",
            "0.10.0-",
            "0.10.0-a..b",
        ] {
            assert!(!older(garbage, "0.10.1"), "{garbage:?} as daemon");
            assert!(!older("0.0.1", garbage), "{garbage:?} as comb");
        }
    }
}
