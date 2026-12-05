//! Where the daemon's socket is: one resolution for the CLI, the daemon and
//! every SDK.
//!
//! In order: the CLI's `--socket` flag, a configured `[daemon] socket_path`
//! (the CLI and daemon read the config file; the SDKs pass none), then
//! `$BEACHCOMBER_SOCKET`, then the stable per-user default
//! `/tmp/beachcomber-<uid>/sock`. No session-scoped environment (`$TMPDIR`,
//! `$XDG_RUNTIME_DIR`) is consulted: a daemon is one per user, not one per
//! session.

use std::path::{Path, PathBuf};

/// The longest unix socket path a daemon can bind, exclusive: `sun_path` is
/// 104 bytes on macOS and 108 on Linux, and the conservative bound is used on
/// both so the rule is the same everywhere.
pub const MAX_SOCKET_PATH_BYTES: usize = 104;

/// Which step of [`resolve`] chose the socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocketSource {
    /// The CLI's `--socket`.
    Flag,
    /// `[daemon] socket_path` in the configuration.
    Config,
    /// `$BEACHCOMBER_SOCKET`.
    Env,
    /// `/tmp/beachcomber-<uid>/sock`.
    Default,
}

impl SocketSource {
    /// Whether a daemon started on this socket is spared by the reaping
    /// daemon: one this process chose for itself (`--socket`,
    /// `$BEACHCOMBER_SOCKET`) is deliberate, not an orphan of the per-user
    /// one.
    pub fn no_reap(self) -> bool {
        matches!(self, SocketSource::Flag | SocketSource::Env)
    }
}

/// The socket the caller means, and which step chose it. `flag` is the CLI's
/// `--socket`; `configured` is `[daemon] socket_path`, `~` already expanded.
pub fn resolve(flag: Option<&Path>, configured: Option<&Path>) -> (PathBuf, SocketSource) {
    if let Some(p) = flag {
        return (p.to_path_buf(), SocketSource::Flag);
    }
    if let Some(p) = configured {
        return (p.to_path_buf(), SocketSource::Config);
    }
    if let Some(env) = std::env::var_os("BEACHCOMBER_SOCKET")
        && !env.is_empty()
    {
        return (PathBuf::from(env), SocketSource::Env);
    }
    (default_path(), SocketSource::Default)
}

/// `/tmp/beachcomber-<uid>/sock`.
pub fn default_path() -> PathBuf {
    let uid = unsafe { libc::getuid() };
    PathBuf::from("/tmp")
        .join(format!("beachcomber-{uid}"))
        .join("sock")
}

/// A socket path the kernel cannot bind, refused before anything is spawned
/// to fail on it.
pub fn check_length(socket: &Path) -> Result<(), String> {
    let len = socket.as_os_str().len();
    if len >= MAX_SOCKET_PATH_BYTES {
        return Err(format!(
            "socket path is {len} bytes; unix sockets are limited to {MAX_SOCKET_PATH_BYTES} \
             (SUN_LEN): {}",
            socket.display()
        ));
    }
    Ok(())
}

/// Ensure `dir` exists as a real (non-symlink) directory owned by the current
/// user with mode `0o700`. Refuses symlinks and directories owned by another
/// user to prevent `/tmp` pre-creation and symlink attacks.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink socket directory: {}", dir.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "socket directory path is not a directory: {}",
                        dir.display()
                    ),
                ));
            }
            let uid = unsafe { libc::getuid() };
            if meta.uid() != uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "socket directory {} is owned by uid {}, expected {uid}",
                        dir.display(),
                        meta.uid()
                    ),
                ));
            }
            if meta.mode() & 0o077 != 0 {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            let meta = std::fs::symlink_metadata(dir)?;
            let uid = unsafe { libc::getuid() };
            if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("socket directory verification failed: {}", dir.display()),
                ));
            }
            if meta.mode() & 0o077 != 0 {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Verify that the peer on a connected Unix domain socket belongs to the
/// current user's UID (`getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux).
pub fn verify_peer_uid(fd: std::os::unix::io::RawFd) -> std::io::Result<()> {
    let expected = unsafe { libc::getuid() };
    let peer_uid = peer_uid(fd)?;
    if peer_uid != expected {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket peer uid {peer_uid} does not match current uid {expected}"),
        ));
    }
    Ok(())
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn peer_uid(fd: std::os::unix::io::RawFd) -> std::io::Result<libc::uid_t> {
    let mut euid: libc::uid_t = 0;
    let mut egid: libc::gid_t = 0;
    if unsafe { libc::getpeereid(fd, &mut euid, &mut egid) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(euid)
}

#[cfg(target_os = "linux")]
fn peer_uid(fd: std::os::unix::io::RawFd) -> std::io::Result<libc::uid_t> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_beats_the_config_and_the_config_beats_the_rest() {
        let (p, s) = resolve(Some(Path::new("/f")), Some(Path::new("/c")));
        assert_eq!((p, s), (PathBuf::from("/f"), SocketSource::Flag));
        let (p, s) = resolve(None, Some(Path::new("/c")));
        assert_eq!((p, s), (PathBuf::from("/c"), SocketSource::Config));
    }

    #[test]
    fn beachcomber_socket_beats_the_default_and_an_empty_one_is_unset() {
        // SAFETY: nextest runs every test in its own process.
        unsafe { std::env::set_var("BEACHCOMBER_SOCKET", "/env/sock") };
        assert_eq!(
            resolve(None, None),
            (PathBuf::from("/env/sock"), SocketSource::Env)
        );
        unsafe { std::env::set_var("BEACHCOMBER_SOCKET", "") };
        assert_eq!(resolve(None, None), (default_path(), SocketSource::Default));
    }

    #[test]
    fn the_default_is_per_user_under_tmp() {
        let p = default_path();
        let uid = unsafe { libc::getuid() };
        assert_eq!(p, PathBuf::from(format!("/tmp/beachcomber-{uid}/sock")));
    }

    #[test]
    fn only_a_socket_this_process_chose_is_spared_reaping() {
        assert!(SocketSource::Flag.no_reap());
        assert!(SocketSource::Env.no_reap());
        assert!(!SocketSource::Config.no_reap());
        assert!(!SocketSource::Default.no_reap());
    }

    #[test]
    fn a_path_too_long_to_bind_is_refused_naming_it() {
        let long = format!("/{}", "x".repeat(MAX_SOCKET_PATH_BYTES));
        let err = check_length(Path::new(&long)).unwrap_err();
        assert!(err.contains("SUN_LEN") && err.contains(&long), "{err}");
        assert!(check_length(Path::new("/tmp/s")).is_ok());
    }

    #[test]
    fn ensure_private_dir_rejects_symlinks_and_tightens_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("real");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = ensure_private_dir(&link).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        // Must not have chmodded the symlink target.
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );

        ensure_private_dir(&target).unwrap();
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn verify_peer_uid_accepts_same_user_socket_pair() {
        use std::os::unix::io::AsRawFd;
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        verify_peer_uid(a.as_raw_fd()).unwrap();
    }
}
