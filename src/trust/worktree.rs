//! The git worktree rule's one question: where is this file's copy in the main checkout?

use std::fs;
use std::path::{Path, PathBuf};

/// The main checkout's copy of `path` when `path` sits in a linked git worktree; `None` in a main
/// checkout, a plain directory, a submodule or a bare repository's worktree. Reads the worktree's
/// `.git` file and its git directory's `commondir`; runs no git process. `path` should be a key
/// (`key_path`): its directory resolved.
///
/// The repository must list the worktree too (its `worktrees/<name>/gitdir` names this `.git`
/// file), so a `.git` file planted in some directory cannot claim another repository's approvals.
pub fn main_checkout(path: &Path) -> Option<PathBuf> {
    for root in path.ancestors().skip(1) {
        let g = root.join(".git");
        let Ok(meta) = fs::symlink_metadata(&g) else {
            continue;
        };
        if meta.is_dir() {
            return None; // a main checkout or a plain repository
        }
        let text = fs::read_to_string(&g).ok()?;
        let gitdir = root
            .join(text.strip_prefix("gitdir:")?.trim())
            .canonicalize()
            .ok()?;
        // a linked worktree's git directory names the shared one; a submodule's has no commondir
        let common = fs::read_to_string(gitdir.join("commondir")).ok()?;
        let common = gitdir.join(common.trim()).canonicalize().ok()?;
        if common.file_name()? != ".git" {
            return None; // a bare repository: no main checkout to carry approval to or from
        }
        let listed = fs::read_to_string(gitdir.join("gitdir")).ok()?;
        let listed = Path::new(listed.trim()).canonicalize().ok()?;
        if gitdir.parent()? != common.join("worktrees") || listed != g.canonicalize().ok()? {
            return None;
        }
        let rel = path.strip_prefix(root).ok()?;
        return Some(common.parent()?.join(rel));
    }
    None
}
