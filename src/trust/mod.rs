//! Trust: approval of files comb did not get from the user, by their exact content.
//!
//! A project's `.comb.toml` (with what it includes) and a plugin library come from whoever wrote
//! the repository or built the library. comb reads such a file through a [`Registry`]: the bytes
//! with their [`Standing`] in one step ([`Registry::closure`]), so what is checked is what is used.
//! What it then lets run is comb's policy, not this module's: an untrusted project file applies its
//! read-only parts with its acting calls off, and an untrusted plugin does not load.
//!
//! - [`Registry`]: approvals of closures (a file and what it includes), keyed by the resolved
//!   path, with an audit log; [`main_checkout`]: a git worktree's copy counts as its main
//!   checkout's.
//! - [`review`]: what a file sets, as items, diffed against the approved version and drawn as a
//!   tree with acting items marked.
//! - [`is_terminal`], [`confirm`]: approval asks a person, on a terminal, or not at all.
//!
//! The registry is comb's own, `$XDG_STATE_HOME/beachcomber/trust.json` ([`registry_path`]).
//! Moved in from `vetted` (unpublished), with its port findings: `import`, `approve_all` (one
//! fsync), `lookup` (the worktree rule without a read) and `digest`.

mod read;
mod registry;
pub mod review;
mod worktree;

pub use read::{Change, Standing, Verified, What, key_path};
pub use registry::{Approval, Closure, How, LogEntry, Member, Registry, Slot};
pub use worktree::main_checkout;

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;

/// comb's trust registry: `trust.json` beside the daemon's log, in `$XDG_STATE_HOME/beachcomber/`
/// (else `~/.local/state/beachcomber/`).
pub fn registry_path() -> PathBuf {
    let log = crate::config::Config::log_path();
    log.parent()
        .map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf)
        .join("trust.json")
}

/// comb's registry, loaded; a missing file is an empty one.
pub fn load() -> io::Result<Registry> {
    Registry::load(registry_path())
}

/// Both stdin and stdout are a terminal: a person can see the review and answer.
pub fn is_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Asks `question` on the terminal; true only for an answer starting with `y` or `Y`. Without a
/// terminal it asks nothing and fails with `PermissionDenied`.
pub fn confirm(question: &str) -> io::Result<bool> {
    if !is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no terminal to ask on",
        ));
    }
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_start().starts_with(['y', 'Y']))
}
