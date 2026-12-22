//! The registry: approvals of closures, keyed by root path, in one JSON file the caller locates.

use super::read::{Change, Standing, Verified, What, key_path, read, sha256_hex};
use super::worktree::main_checkout;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

/// A per-leaf trust decision stored in `trust.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Approve,
    Deny,
}

/// One per-leaf decision, pinned to the exact SHA-256 of the leaf's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeafDecision {
    pub decision: Decision,
    pub sha256: String,
    /// Seconds since the Unix epoch.
    pub at: u64,
    pub how: How,
}

/// Canonical scope string for a `comb put` or `comb persist` overlay leaf:
/// `"put:<namespace>@<path>"` or `"persist:<namespace>@<path>"` (`"~"` for global).
pub fn overlay_scope(persist: bool, namespace: &str, path: Option<&str>) -> String {
    let kind = if persist { "persist" } else { "put" };
    let dir = path.unwrap_or("~");
    format!("{kind}:{namespace}@{dir}")
}

/// One approval: every member of the closure as it was approved, and when and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// Each member's key and what it was. The root is one of them.
    pub members: BTreeMap<PathBuf, Member>,
    /// Seconds since the Unix epoch.
    pub at: u64,
    pub how: How,
    /// The members' content is in the snapshot store (`Registry::snapshot`).
    #[serde(default)]
    pub kept: bool,
}

/// A member as approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub sha256: String,
    /// The symlink target when the member was a symlink; absent for a regular file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<PathBuf>,
}

/// How an approval was given. The caller states it; the crate records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "lowercase")]
pub enum How {
    /// A person answered on a terminal.
    Terminal,
    /// A grant file covered every member (see `Grant`).
    Grant { file: PathBuf, until: u64 },
    /// A program approved through the API; `note` says which and why.
    Api { note: String },
}

/// Where `Registry::import` records an approval: as the root's own, or as one carried to a main
/// checkout path from a linked worktree (see `Registry::approve`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Own,
    Merged,
}

/// One line of the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: u64,
    /// `approve`, `import` or `revoke`.
    pub op: String,
    pub root: PathBuf,
    /// Approve: each member's hash.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub members: BTreeMap<PathBuf, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<How>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Data {
    version: u32,
    #[serde(default)]
    approvals: BTreeMap<PathBuf, Approval>,
    /// Approvals given in a linked worktree, keyed and mapped to the main checkout's paths: the
    /// main checkout's copy is approved once it holds the same content (the merge).
    #[serde(default)]
    merged: BTreeMap<PathBuf, Approval>,
    /// Per-leaf decisions keyed by scope (canonical file path, or `"put:<ns>@<path>"` /
    /// `"persist:<ns>@<path>"`) → canonical leaf address → decision pinned by SHA-256.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    leaves: BTreeMap<String, BTreeMap<String, LeafDecision>>,
}

impl Default for Data {
    fn default() -> Self {
        Data {
            version: VERSION,
            approvals: BTreeMap::new(),
            merged: BTreeMap::new(),
            leaves: BTreeMap::new(),
        }
    }
}

/// The registry file and what it held when loaded or last written.
#[derive(Debug, Clone)]
pub struct Registry {
    path: PathBuf,
    data: Data,
}

#[derive(Debug, Clone)]
struct Baseline {
    approval: Approval,
    /// The approval is the main checkout's: compare each member at its main checkout path.
    to_main: bool,
}

/// A root file and the dependencies the caller reports, each read once, with the approval they
/// are measured against.
#[derive(Debug, Clone)]
pub struct Closure {
    members: Vec<Verified>,
    baseline: Option<Baseline>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn bad_data(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn sibling(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

/// Writes `data` to `path` through a private temp file in the same directory and a rename.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = sibling(path, &format!(".tmp.{}", std::process::id()));
    let r = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

impl Closure {
    /// The root, read first.
    pub fn root(&self) -> &Verified {
        &self.members[0]
    }

    /// Every member in the order reported, the root first.
    pub fn members(&self) -> &[Verified] {
        &self.members
    }

    /// Reads a dependency once and adds it. A path already in the closure is not read again: the
    /// closure holds one version of each file. Use the returned bytes.
    pub fn add(&mut self, path: impl AsRef<Path>) -> io::Result<&Verified> {
        let key = key_path(path.as_ref())?;
        if let Some(i) = self.members.iter().position(|m| m.path == key) {
            return Ok(&self.members[i]);
        }
        let (path, bytes, sha256, link) = read(&key)?;
        let standing = member_standing(self.baseline.as_ref(), &path, &sha256, &link);
        self.members.push(Verified {
            path,
            bytes,
            sha256,
            link,
            standing,
        });
        Ok(self.members.last().expect("just pushed"))
    }

    /// The approval this closure is measured against, if any. With `kept`, its members' approved
    /// content is in the snapshot store.
    pub fn approval(&self) -> Option<&Approval> {
        self.baseline.as_ref().map(|b| &b.approval)
    }

    /// What the approval recorded for the member at `path` (a key, as in `Verified::path`), with
    /// a worktree path mapped to its main checkout's when that is the approval measured against.
    /// Its `sha256` finds the approved content with `Registry::snapshot`.
    pub fn approved(&self, path: &Path) -> Option<&Member> {
        let b = self.baseline.as_ref()?;
        b.approval.members.get(&lookup(b, path))
    }

    /// Approved only when every member matches the approval and no approved member is missing.
    pub fn standing(&self) -> Standing {
        let Some(b) = &self.baseline else {
            return Standing::New;
        };
        let mut changes = vec![];
        let mut seen = BTreeSet::new();
        for m in &self.members {
            seen.insert(lookup(b, &m.path));
            if let Standing::Changed(c) = &m.standing {
                changes.extend(c.iter().cloned());
            }
        }
        for p in b.approval.members.keys().filter(|p| !seen.contains(*p)) {
            changes.push(Change {
                path: p.clone(),
                what: What::Removed,
            });
        }
        if changes.is_empty() {
            Standing::Approved
        } else {
            Standing::Changed(changes)
        }
    }
}

/// Stores approvals in their slots; whether there were any.
fn put(d: &mut Data, list: Vec<(Slot, PathBuf, Approval)>) -> bool {
    let any = !list.is_empty();
    for (slot, root, a) in list {
        match slot {
            Slot::Own => d.approvals.insert(root, a),
            Slot::Merged => d.merged.insert(root, a),
        };
    }
    any
}

fn lookup(b: &Baseline, path: &Path) -> PathBuf {
    if b.to_main {
        main_checkout(path).unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

fn member_standing(
    b: Option<&Baseline>,
    path: &Path,
    sha: &str,
    link: &Option<PathBuf>,
) -> Standing {
    let Some(b) = b else { return Standing::New };
    let what = match b.approval.members.get(&lookup(b, path)) {
        None => What::Added,
        Some(m) if m.link != *link => What::Link,
        Some(m) if m.sha256 != sha => What::Content,
        Some(_) => return Standing::Approved,
    };
    Standing::Changed(vec![Change {
        path: path.to_path_buf(),
        what,
    }])
}

impl Registry {
    /// Loads the registry at `path`; a missing file is an empty registry. A newer format version
    /// is refused rather than overwritten.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Registry> {
        let path = std::path::absolute(path.as_ref())?;
        let data = Self::read_data(&path)?;
        Ok(Registry { path, data })
    }

    fn read_data(path: &Path) -> io::Result<Data> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Data::default()),
            Err(e) => return Err(e),
        };
        let data: Data = serde_json::from_slice(&bytes).map_err(bad_data)?;
        if data.version > VERSION {
            return Err(bad_data(format!(
                "{}: format version {} is newer than this library's {VERSION}",
                path.display(),
                data.version
            )));
        }
        Ok(data)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads one file and its standing on its own: the approval whose root it is, compared on
    /// that file alone. A file approved with dependencies is checked as a whole with `closure`.
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<Verified> {
        Ok(self.closure(path)?.members.swap_remove(0))
    }

    /// Reads `root` and starts its closure. The approval measured against is the first of these
    /// whose record of the root matches it, else the first that exists: the root's own; its main
    /// checkout copy's (an unedited worktree copy); one given in a worktree for this main checkout
    /// path (merged as reviewed).
    pub fn closure(&self, root: impl AsRef<Path>) -> io::Result<Closure> {
        let (path, bytes, sha256, link) = read(root.as_ref())?;
        let baseline = self.baseline(&path, &sha256, &link);
        let standing = member_standing(baseline.as_ref(), &path, &sha256, &link);
        Ok(Closure {
            members: vec![Verified {
                path,
                bytes,
                sha256,
                link,
                standing,
            }],
            baseline,
        })
    }

    /// The standing of one file whose content the caller has already hashed, without reading it:
    /// the approval measured against is chosen as `closure` chooses it, the worktree rule
    /// included. `path` is made a key; `link` is the final component's symlink target, if any.
    /// For a caller that keeps hashes (a daemon re-checking after the registry changed); one that
    /// will use the bytes reads through `closure`.
    pub fn lookup(&self, path: &Path, sha256: &str, link: Option<&Path>) -> Standing {
        let Ok(path) = key_path(path) else {
            return Standing::New;
        };
        let link = link.map(Path::to_path_buf);
        let baseline = self.baseline(&path, sha256, &link);
        member_standing(baseline.as_ref(), &path, sha256, &link)
    }

    /// The approval a root at the key `path` with this content is measured against: the first of
    /// these whose record of the root matches it, else the first that exists: the root's own; its
    /// main checkout copy's (an unedited worktree copy); one given in a worktree for this main
    /// checkout path (merged as reviewed).
    fn baseline(&self, path: &Path, sha256: &str, link: &Option<PathBuf>) -> Option<Baseline> {
        let d = &self.data;
        let mut candidates = vec![];
        if let Some(a) = d.approvals.get(path) {
            candidates.push(Baseline {
                approval: a.clone(),
                to_main: false,
            });
        }
        if let Some(a) = main_checkout(path).and_then(|m| d.approvals.get(&m)) {
            candidates.push(Baseline {
                approval: a.clone(),
                to_main: true,
            });
        }
        if let Some(a) = d.merged.get(path) {
            candidates.push(Baseline {
                approval: a.clone(),
                to_main: false,
            });
        }
        let pick = candidates
            .iter()
            .position(|b| member_standing(Some(b), path, sha256, link) == Standing::Approved)
            .unwrap_or(0);
        (!candidates.is_empty()).then(|| candidates.swap_remove(pick))
    }

    /// A fingerprint of every record: equal digests, equal registries. A daemon that holds
    /// standings re-checks them only when the digest moves.
    pub fn digest(&self) -> String {
        sha256_hex(&serde_json::to_vec(&self.data).unwrap_or_default())
    }

    /// The standing of an already-read closure `(path, sha256, link)` against this registry,
    /// checking root, worktree main checkout, merged worktree approvals, every included member,
    /// and symlink targets identically to [`Closure::standing`].
    pub fn standing_for(&self, members: &[(PathBuf, String, Option<PathBuf>)]) -> Standing {
        let Some((root, sha, link)) = members.first() else {
            return Standing::New;
        };
        let Some(b) = self.baseline(root, sha, link) else {
            return Standing::New;
        };
        let mut changes = Vec::new();
        for (p, s, l) in members {
            if let Standing::Changed(mut c) = member_standing(Some(&b), p, s, l) {
                changes.append(&mut c);
            }
        }
        let present: BTreeSet<PathBuf> = members.iter().map(|(p, ..)| lookup(&b, p)).collect();
        for p in b.approval.members.keys() {
            if !present.contains(p) {
                changes.push(Change {
                    path: p.clone(),
                    what: What::Removed,
                });
            }
        }
        if changes.is_empty() {
            Standing::Approved
        } else {
            Standing::Changed(changes)
        }
    }

    /// The approval recorded at `root` (a key, or a path made into one), if any.
    pub fn approval(&self, root: impl AsRef<Path>) -> Option<&Approval> {
        key_path(root.as_ref())
            .ok()
            .and_then(|k| self.data.approvals.get(&k))
    }

    /// Every approval, by root.
    pub fn approvals(&self) -> impl Iterator<Item = (&Path, &Approval)> {
        self.data.approvals.iter().map(|(p, a)| (p.as_path(), a))
    }

    /// All per-leaf decisions, keyed by scope → leaf → decision.
    pub fn leaves(&self) -> &BTreeMap<String, BTreeMap<String, LeafDecision>> {
        &self.data.leaves
    }

    /// Look up a per-leaf decision for `(scope, leaf)` matching the exact SHA-256 of `expr_text`.
    /// For file scopes, falls back to the main checkout path in linked git worktrees.
    pub fn leaf_decision(&self, scope: &str, leaf: &str, expr_text: &str) -> Option<Decision> {
        let hash = sha256_hex(expr_text.as_bytes());
        self.leaf_decision_hash(scope, leaf, &hash)
    }

    /// Look up a per-leaf decision for `(scope, leaf)` matching an already-computed `sha256`.
    pub fn leaf_decision_hash(&self, scope: &str, leaf: &str, sha256: &str) -> Option<Decision> {
        let check = |s: &str| {
            self.data
                .leaves
                .get(s)
                .and_then(|m| m.get(leaf))
                .filter(|d| d.sha256 == sha256)
                .map(|d| d.decision)
        };
        if let Some(d) = check(scope) {
            return Some(d);
        }
        // For file paths, try canonical key_path and worktree main_checkout fallback.
        if !scope.starts_with("put:") && !scope.starts_with("persist:") {
            let p = Path::new(scope);
            if let Ok(kp) = key_path(p) {
                let ks = kp.to_string_lossy();
                if ks != scope
                    && let Some(d) = check(&ks)
                {
                    return Some(d);
                }
                if let Some(main) = main_checkout(&kp)
                    && let Some(d) = check(&main.to_string_lossy())
                {
                    return Some(d);
                }
            }
        }
        None
    }

    /// Apply a batch of per-leaf decisions `(scope, leaf, sha256, decision)` in one atomic write.
    /// `None` removes the leaf entry (leaving it undecided/pending).
    pub fn apply_leaf_decisions(
        &mut self,
        updates: &[(String, String, String, Option<Decision>)],
        how: How,
    ) -> io::Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let at = now();
        let mut entries = Vec::new();
        for (scope, leaf, sha256, decision) in updates {
            let op = match decision {
                Some(Decision::Approve) => "approve_leaf",
                Some(Decision::Deny) => "deny_leaf",
                None => "revoke_leaf",
            };
            let mut members = BTreeMap::new();
            members.insert(PathBuf::from(leaf), sha256.clone());
            entries.push(LogEntry {
                at,
                op: op.into(),
                root: PathBuf::from(scope),
                members,
                how: decision.map(|_| how.clone()),
            });
        }
        self.update(&entries, &[], |d| {
            let mut changed = false;
            for (scope, leaf, sha256, decision) in updates {
                let norm_scope = if !scope.starts_with("put:") && !scope.starts_with("persist:") {
                    key_path(Path::new(scope))
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| scope.clone())
                } else {
                    scope.clone()
                };
                match decision {
                    Some(dec) => {
                        let map = d.leaves.entry(norm_scope).or_default();
                        map.insert(
                            leaf.clone(),
                            LeafDecision {
                                decision: *dec,
                                sha256: sha256.clone(),
                                at,
                                how: how.clone(),
                            },
                        );
                        changed = true;
                    }
                    None => {
                        if let Some(map) = d.leaves.get_mut(&norm_scope) {
                            if map.remove(leaf).is_some() {
                                changed = true;
                            }
                            if map.is_empty() {
                                d.leaves.remove(&norm_scope);
                            }
                        }
                    }
                }
            }
            changed
        })
    }

    /// Clear all per-leaf decisions under `scope` (e.g. `"put:tools:template@~"` or a file path).
    pub fn clear_scope_leaves(&mut self, scope: &str) -> io::Result<bool> {
        let norm_scope = if !scope.starts_with("put:") && !scope.starts_with("persist:") {
            key_path(Path::new(scope))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| scope.to_string())
        } else {
            scope.to_string()
        };
        let entry = LogEntry {
            at: now(),
            op: "revoke_leaf".into(),
            root: PathBuf::from(&norm_scope),
            members: BTreeMap::new(),
            how: None,
        };
        let mut found = false;
        self.update(&[entry], &[], |d| {
            found = d.leaves.remove(&norm_scope).is_some();
            found
        })?;
        Ok(found)
    }

    /// Approves exactly the bytes the closure read (not the files as they are now). With `keep`,
    /// each member's content goes to the snapshot store. Also records the approval for the main
    /// checkout's copy when the root is in a linked worktree.
    pub fn approve(&mut self, c: &Closure, how: How, keep: bool) -> io::Result<()> {
        self.approve_all([(c, how)], keep)
    }

    /// `approve` for several closures in one write: one lock, one fsync, a log entry each.
    pub fn approve_all<'a>(
        &mut self,
        closures: impl IntoIterator<Item = (&'a Closure, How)>,
        keep: bool,
    ) -> io::Result<()> {
        let at = now();
        let mut snaps: Vec<(&str, &[u8])> = vec![];
        let mut entries = vec![];
        let mut slots = vec![];
        for (c, how) in closures {
            let members: BTreeMap<PathBuf, Member> = c
                .members
                .iter()
                .map(|m| {
                    (
                        m.path.clone(),
                        Member {
                            sha256: m.sha256.clone(),
                            link: m.link.clone(),
                        },
                    )
                })
                .collect();
            if keep {
                snaps.extend(
                    c.members
                        .iter()
                        .map(|m| (m.sha256.as_str(), m.bytes.as_slice())),
                );
            }
            let root = c.root().path.clone();
            let approval = Approval {
                members,
                at,
                how: how.clone(),
                kept: keep,
            };
            if let Some(m) = main_checkout(&root) {
                let members = approval
                    .members
                    .iter()
                    .map(|(p, v)| (main_checkout(p).unwrap_or_else(|| p.clone()), v.clone()))
                    .collect();
                slots.push((
                    Slot::Merged,
                    m,
                    Approval {
                        members,
                        ..approval.clone()
                    },
                ));
            }
            entries.push(LogEntry {
                at,
                op: "approve".into(),
                root: root.clone(),
                members: approval
                    .members
                    .iter()
                    .map(|(p, m)| (p.clone(), m.sha256.clone()))
                    .collect(),
                how: Some(how),
            });
            slots.push((Slot::Own, root, approval));
        }
        self.update(&entries, &snaps, |d| {
            for (_, root, _) in &slots {
                d.leaves.remove(&root.to_string_lossy().into_owned());
            }
            put(d, slots)
        })
    }

    /// Removes the approval at `root` (and one carried to it from a worktree), plus any per-leaf
    /// decisions recorded for `root`. Returns whether anything was removed.
    pub fn revoke(&mut self, root: impl AsRef<Path>) -> io::Result<bool> {
        let root = key_path(root.as_ref())?;
        let scope = root.to_string_lossy().into_owned();
        let entry = LogEntry {
            at: now(),
            op: "revoke".into(),
            root: root.clone(),
            members: BTreeMap::new(),
            how: None,
        };
        let mut found = false;
        self.update(&[entry], &[], |d| {
            found = d.approvals.remove(&root).is_some()
                | d.merged.remove(&root).is_some()
                | d.leaves.remove(&scope).is_some();
            found
        })?;
        Ok(found)
    }

    /// Records approvals made elsewhere (another store, an earlier format) as given: no file is
    /// read, so the caller vouches for every hash. Each is logged as an `import`. For moving
    /// existing records in, not for new approvals, which go through `approve`.
    pub fn import(
        &mut self,
        approvals: impl IntoIterator<Item = (Slot, PathBuf, Approval)>,
    ) -> io::Result<()> {
        let mut list = vec![];
        for (slot, root, a) in approvals {
            list.push((slot, key_path(&root).unwrap_or(root), a));
        }
        let entries: Vec<LogEntry> = list
            .iter()
            .map(|(_, root, a)| LogEntry {
                at: a.at,
                op: "import".into(),
                root: root.clone(),
                members: a
                    .members
                    .iter()
                    .map(|(p, m)| (p.clone(), m.sha256.clone()))
                    .collect(),
                how: Some(a.how.clone()),
            })
            .collect();
        self.update(&entries, &[], |d| put(d, list))
    }

    /// Under the lock: stores `snaps`, reloads the file, applies `f`, writes it back and appends
    /// `entries` to the audit log when `f` changed something, then drops snapshots no approval keeps.
    fn update(
        &mut self,
        entries: &[LogEntry],
        snaps: &[(&str, &[u8])],
        f: impl FnOnce(&mut Data) -> bool,
    ) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(sibling(&self.path, ".lock"))?;
        lock.lock()?;
        for (sha, bytes) in snaps {
            self.put_snapshot(sha, bytes)?;
        }
        let mut data = Self::read_data(&self.path)?;
        if f(&mut data) {
            data.version = VERSION;
            write_private(
                &self.path,
                &serde_json::to_vec_pretty(&data).map_err(bad_data)?,
            )?;
            let mut line = vec![];
            for e in entries {
                line.extend(serde_json::to_vec(e).map_err(bad_data)?);
                line.push(b'\n');
            }
            OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(self.log_path())?
                .write_all(&line)?;
            self.gc(&data)?;
        }
        self.data = data;
        Ok(())
    }

    /// The append-only audit log: `<registry>.log`, one JSON object per line.
    pub fn log_path(&self) -> PathBuf {
        sibling(&self.path, ".log")
    }

    /// Every audit log entry, oldest first.
    pub fn log(&self) -> io::Result<Vec<LogEntry>> {
        match fs::read_to_string(self.log_path()) {
            Ok(t) => t
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| serde_json::from_str(l).map_err(bad_data))
                .collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    fn snapshot_dir(&self) -> PathBuf {
        sibling(&self.path, ".snapshots")
    }

    fn put_snapshot(&self, sha: &str, bytes: &[u8]) -> io::Result<()> {
        let dir = self.snapshot_dir();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let p = dir.join(sha);
        if p.exists() {
            Ok(())
        } else {
            write_private(&p, bytes)
        }
    }

    /// Approved content by hash, from the snapshot store; `None` when not kept. Content that no
    /// longer matches its hash is an error, never returned.
    pub fn snapshot(&self, sha256: &str) -> io::Result<Option<Vec<u8>>> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a sha256"));
        }
        match fs::read(self.snapshot_dir().join(sha256)) {
            Ok(b) if sha256_hex(&b) == sha256 => Ok(Some(b)),
            Ok(_) => Err(bad_data(format!(
                "snapshot {sha256} does not match its hash"
            ))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn gc(&self, d: &Data) -> io::Result<()> {
        let keep: BTreeSet<&str> = d
            .approvals
            .values()
            .chain(d.merged.values())
            .filter(|a| a.kept)
            .flat_map(|a| a.members.values().map(|m| m.sha256.as_str()))
            .collect();
        let Ok(rd) = fs::read_dir(self.snapshot_dir()) else {
            return Ok(());
        };
        for e in rd.flatten() {
            let name = e.file_name();
            if !keep.contains(name.to_string_lossy().as_ref()) {
                fs::remove_file(e.path())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod leaf_tests {
    use super::*;

    #[test]
    fn per_leaf_approve_deny_and_hash_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("trust.json");
        let mut reg = Registry::load(&reg_path).unwrap();

        let scope = overlay_scope(false, "tools:template", None);
        assert_eq!(scope, "put:tools:template@~");

        let expr_a = "{{ _.exec('echo a') }}";
        let expr_b = "{{ _.url('https://example.com') }}";
        reg.apply_leaf_decisions(
            &[
                (
                    scope.clone(),
                    "a".into(),
                    sha256_hex(expr_a.as_bytes()),
                    Some(Decision::Approve),
                ),
                (
                    scope.clone(),
                    "b".into(),
                    sha256_hex(expr_b.as_bytes()),
                    Some(Decision::Deny),
                ),
            ],
            How::Terminal,
        )
        .unwrap();

        let reloaded = Registry::load(&reg_path).unwrap();
        assert_eq!(
            reloaded.leaf_decision(&scope, "a", expr_a),
            Some(Decision::Approve)
        );
        assert_eq!(
            reloaded.leaf_decision(&scope, "b", expr_b),
            Some(Decision::Deny)
        );
        // Editing either leaf changes its hash -> returns to Pending (None).
        assert_eq!(
            reloaded.leaf_decision(&scope, "a", "{{ _.exec('echo a2') }}"),
            None
        );
        assert_eq!(
            reloaded.leaf_decision(&scope, "b", "{{ _.url('https://other.com') }}"),
            None
        );
    }

    #[test]
    fn put_and_persist_scopes_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("trust.json");
        let mut reg = Registry::load(&reg_path).unwrap();

        let put_scope = overlay_scope(false, "tools:template", Some("/proj"));
        let persist_scope = overlay_scope(true, "tools:template", Some("/proj"));
        assert_ne!(put_scope, persist_scope);

        let expr = "{{ _.exec('echo hi') }}";
        reg.apply_leaf_decisions(
            &[(
                put_scope.clone(),
                "p".into(),
                sha256_hex(expr.as_bytes()),
                Some(Decision::Approve),
            )],
            How::Terminal,
        )
        .unwrap();

        assert_eq!(
            reg.leaf_decision(&put_scope, "p", expr),
            Some(Decision::Approve)
        );
        assert_eq!(reg.leaf_decision(&persist_scope, "p", expr), None);
    }

    #[test]
    fn existing_v1_trust_json_loads_with_empty_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("trust.json");
        fs::write(&reg_path, r#"{"version":1,"approvals":{},"merged":{}}"#).unwrap();
        let reg = Registry::load(&reg_path).unwrap();
        assert!(reg.leaves().is_empty());
    }
}
