//! Verified reads: one read of a file, its hash, and the identity of what was read.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// A file's standing against its approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Every member matches what was approved.
    Approved,
    /// Nothing was approved at this path (or at its worktree counterpart).
    New,
    /// An approval exists and these members differ from it.
    Changed(Vec<Change>),
}

/// One member of a closure that differs from its approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub what: What,
}

/// How a member differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// Its bytes differ.
    Content,
    /// It was a regular file and is now a symlink, or the reverse, or a symlink now points elsewhere.
    Link,
    /// A member the approval did not include.
    Added,
    /// A member the approval included that was not reported this time.
    Removed,
}

/// Bytes read once, with their hash, how the path reached them, and their standing. Use `bytes`:
/// they are exactly what `sha256` and `standing` describe.
#[derive(Debug, Clone)]
pub struct Verified {
    /// The key: absolute, its directory resolved, its final component kept as named.
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    /// Lowercase hex SHA-256 of `bytes`.
    pub sha256: String,
    /// The final component's symlink target, when it is a symlink.
    pub link: Option<PathBuf>,
    pub standing: Standing,
}

/// The key a path is approved under: absolute, its directory resolved through symlinks, its final
/// component kept, so a symlink named as the file is part of its identity rather than resolved away.
pub fn key_path(p: &Path) -> io::Result<PathBuf> {
    let p = std::path::absolute(p)?;
    let name = p.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: not a file path", p.display()),
        )
    })?;
    let dir = p.parent().unwrap_or(Path::new("/")).canonicalize()?;
    Ok(dir.join(name))
}

pub(crate) fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Reads `path` once. Retries (a few times) when the file is written during the read or the path
/// is pointed at another file between the open and the final check, so the bytes returned are
/// those of the file the path named when the read ended.
pub(crate) fn read(path: &Path) -> io::Result<(PathBuf, Vec<u8>, String, Option<PathBuf>)> {
    let key = key_path(path)?;
    for _ in 0..5 {
        let l1 = fs::symlink_metadata(&key)?;
        let link = if l1.file_type().is_symlink() {
            Some(fs::read_link(&key)?)
        } else {
            None
        };
        if !fs::metadata(&key)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: not a regular file", key.display()),
            ));
        }
        // O_NONBLOCK: a path swapped for a FIFO after the check above must not hang the open
        let mut f = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&key)?;
        let m1 = f.metadata()?;
        if !m1.is_file() {
            continue;
        }
        let mut bytes = Vec::with_capacity(m1.len() as usize);
        f.read_to_end(&mut bytes)?;
        let m2 = f.metadata()?;
        let same_file =
            |a: &fs::Metadata, b: &fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
        let unwritten = (
            m1.mtime(),
            m1.mtime_nsec(),
            m1.ctime(),
            m1.ctime_nsec(),
            m1.len(),
        ) == (
            m2.mtime(),
            m2.mtime_nsec(),
            m2.ctime(),
            m2.ctime_nsec(),
            bytes.len() as u64,
        );
        let Ok(now) = fs::metadata(&key) else {
            continue;
        };
        let l2 = fs::symlink_metadata(&key)?;
        let link2 = if l2.file_type().is_symlink() {
            Some(fs::read_link(&key)?)
        } else {
            None
        };
        if unwritten && same_file(&now, &m1) && link == link2 {
            let h = sha256_hex(&bytes);
            return Ok((key, bytes, h, link));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::Interrupted,
        format!("{}: kept changing while it was read", key.display()),
    ))
}
