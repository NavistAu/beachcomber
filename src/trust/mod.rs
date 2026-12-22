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
pub mod ui;
mod worktree;

pub use read::{Change, Standing, Verified, What, key_path, sha256_hex};
pub use registry::{
    Approval, Closure, Decision, How, LeafDecision, LogEntry, Member, Registry, Slot, overlay_scope,
};
pub use worktree::main_checkout;

use std::io::{self, IsTerminal, Write};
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

/// Asks `question` on the terminal and takes one keypress, no Enter: `y` or `Y` approves,
/// anything else (`n`, Enter, Esc, Ctrl-C, Ctrl-D) declines. The choice is echoed (`y` / `n`).
/// Without a terminal it asks nothing and fails with `PermissionDenied`.
pub fn confirm(question: &str) -> io::Result<bool> {
    if !is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no terminal to ask on",
        ));
    }
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let yes = approves(read_key()?);
    println!("{}", if yes { "y" } else { "n" });
    Ok(yes)
}

/// Whether a keypress approves: `y` or `Y` alone.
pub fn approves(key: Option<u8>) -> bool {
    matches!(key, Some(b'y' | b'Y'))
}

/// A single keystroke read from the terminal in raw mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermKey {
    Char(char),
    Up,
    Down,
    Enter,
    Esc,
    CtrlC,
    Other,
}

/// Read one logical keystroke (including `\x1b[A` Up and `\x1b[B` Down arrow
/// escape sequences) from stdin in raw mode. Always restores terminal mode on
/// drop. Returns `None` on EOF.
pub fn read_term_key() -> io::Result<Option<TermKey>> {
    use std::os::fd::AsRawFd;
    if !is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no terminal to ask on",
        ));
    }
    let fd = io::stdin().as_raw_fd();
    // SAFETY: zeroed termios is a valid out-parameter for tcgetattr.
    let mut was: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut was) } != 0 {
        return Err(io::Error::last_os_error());
    }
    struct Restore(i32, libc::termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: restores the exact termios saved by tcgetattr.
            unsafe { libc::tcsetattr(self.0, libc::TCSANOW, &self.1) };
        }
    }
    let mut raw = was;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _restore = Restore(fd, was);

    let read_byte = |timeout_tenths: u8| -> io::Result<Option<u8>> {
        if timeout_tenths > 0 {
            let mut timed = raw;
            timed.c_cc[libc::VMIN] = 0;
            timed.c_cc[libc::VTIME] = timeout_tenths;
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &timed) };
        }
        let mut b = 0u8;
        let n = unsafe { libc::read(fd, (&mut b as *mut u8).cast(), 1) };
        if timeout_tenths > 0 {
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) };
        }
        match n {
            1 => Ok(Some(b)),
            0 => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    };

    let Some(first) = read_byte(0)? else {
        return Ok(None);
    };
    match first {
        0x03 | 0x04 => Ok(Some(TermKey::CtrlC)),
        b'\r' | b'\n' => Ok(Some(TermKey::Enter)),
        0x1b => {
            // Distinguish bare Esc from ANSI escape sequences (`\x1b[A` Up, `\x1b[B` Down,
            // and ignore other sequences like Left/Right arrows so they don't cancel).
            match read_byte(1)? {
                Some(b'[') => match read_byte(1)? {
                    Some(b'A') => Ok(Some(TermKey::Up)),
                    Some(b'B') => Ok(Some(TermKey::Down)),
                    Some(_) => Ok(Some(TermKey::Other)),
                    None => Ok(Some(TermKey::Esc)),
                },
                Some(_) => Ok(Some(TermKey::Other)),
                None => Ok(Some(TermKey::Esc)),
            }
        }
        b if b.is_ascii() => Ok(Some(TermKey::Char(b as char))),
        _ => Ok(Some(TermKey::Other)),
    }
}

/// One byte from the terminal on stdin, read with it in raw mode (no line buffering, no echo,
/// no signals: Ctrl-C is a byte that declines). The mode is restored on every path, an error
/// or a panic included. `None` at end of input.
fn read_key() -> io::Result<Option<u8>> {
    use std::os::fd::AsRawFd;
    let fd = io::stdin().as_raw_fd();
    // SAFETY: a zeroed termios is a valid out-parameter for tcgetattr.
    let mut was: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is stdin, open for the process's life; `was` is a valid termios.
    if unsafe { libc::tcgetattr(fd, &mut was) } != 0 {
        return Err(io::Error::last_os_error());
    }
    struct Restore(i32, libc::termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: the settings tcgetattr gave, put back on the same descriptor.
            unsafe { libc::tcsetattr(self.0, libc::TCSANOW, &self.1) };
        }
    }
    let mut raw = was;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    // SAFETY: as above, with settings derived from the terminal's own.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _restore = Restore(fd, was);
    // A key typed before the question was asked answers nothing.
    // SAFETY: discards pending input on an open descriptor.
    unsafe { libc::tcflush(fd, libc::TCIFLUSH) };
    let mut byte = 0u8;
    // SAFETY: one byte into a one-byte buffer, from an open descriptor.
    let n = unsafe { libc::read(fd, (&mut byte as *mut u8).cast(), 1) };
    match n {
        1 => Ok(Some(byte)),
        0 => Ok(None),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_y_approves() {
        assert!(approves(Some(b'y')) && approves(Some(b'Y')));
        for declines in [b'n', b'N', b'\r', b'\n', 0x1b, 0x03, 0x04, b' '] {
            assert!(!approves(Some(declines)), "{declines:#x}");
        }
        assert!(!approves(None), "end of input");
    }

    #[test]
    fn without_a_terminal_nothing_is_asked() {
        // nextest gives a test no terminal on stdin.
        if is_terminal() {
            return;
        }
        let e = confirm("Trust it?").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }
}
