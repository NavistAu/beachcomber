//! The daemon's project files: found from each read's directory, each a layer of config at its
//! directory, kept while read.
//!
//! - **Found** by `lup('.comb.toml')` (all of them, files only) from the read's directory up to
//!   `$HOME`, outer first, and kept per directory with a stamp of each directory on the walk:
//!   a file made or removed in one moves its mtime, and the walk runs again. So a later read
//!   costs one `stat` per directory, the walk a `root` line's kept answer takes too
//!   ([`crate::provider::registry::walk_up`]).
//! - **Each file a layer** at its directory: its `[client]` templates and `[daemon.providers.<p>]
//!   template` lines are seeded as the user's config files are ([`crate::daemon::seed::plan`]),
//!   but at the file's directory, so a read beneath it takes the nearest file's leaf, as values
//!   merge up the chain. Never a `put`.
//! - **Kept current** as a record is: each read beneath a layer stamps its files (the file and
//!   what it includes), and an edit reloads the layer; a removed file drops it. A layer no read
//!   has reached for [`IDLE`] is dropped as an idle key is evicted.
//! - **Trust**: a layer whose closure is not approved applies with its acting calls off; a read
//!   is told which leaves those are ([`Untrusted`]). The registry file is stamped per read
//!   beneath a layer, and when it moved the layers' standings are looked up again by the hashes
//!   they were read with ([`crate::trust::Registry::lookup`]), no file read.

use super::{FILE_NAME, Read};
use crate::cache::{Cache, Origin, Validity};
use crate::provider::registry::ProviderRegistry;
use crate::query::{Dir, Home};
use crate::trust::{self, Standing};
use dashmap::DashMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a layer no read has reached stays loaded.
pub const IDLE: Duration = Duration::from_secs(30 * 60);

/// The project files on one directory's chain, outer first, and the stamps of the directories
/// the walk read.
struct Found {
    files: Arc<[PathBuf]>,
    /// The read's own canonicalising walk, when it gave one ([`crate::query::Walked`]): equal
    /// next time, nothing on the chain moved, and no `stat` was spent to know it.
    by: Option<crate::query::Walked>,
    /// Otherwise the walk's directories, stamped.
    walked: Option<Validity>,
}

/// One project file in force.
struct Layer {
    /// The directory it governs, as cache entries are keyed.
    dir: String,
    /// The label its records carry: `config(<file>)`.
    origin: Origin,
    /// Each member as read: key, hash, symlink target; the root first.
    members: Vec<(PathBuf, String, Option<PathBuf>)>,
    /// The members' stamps, taken before they were read.
    stamps: Option<Validity>,
    trusted: bool,
    /// What it ignored, what is wrong with it.
    warnings: Arc<[String]>,
    /// The namespaces it wrote at `dir`.
    namespaces: Vec<String>,
    used: Instant,
}

/// The trust registry as last read, and the stamp of its file.
struct TrustState {
    registry: Arc<trust::Registry>,
    stamp: Option<Validity>,
}

/// The project files the daemon has found and loaded.
pub struct Projects {
    enabled: bool,
    registry_path: PathBuf,
    trust: Mutex<TrustState>,
    found: DashMap<String, Found>,
    layers: DashMap<PathBuf, Layer>,
    /// Layers dropped where no cache was at hand: their records go at the next read.
    dropped: Mutex<Vec<Layer>>,
    swept: Mutex<Instant>,
}

/// The untrusted layers a read reaches, by the label their records carry: the leaves they set
/// render with their acting calls off, naming the file to trust.
#[derive(Debug, Default, Clone)]
pub struct Untrusted(pub HashMap<String, PathBuf>);

impl Projects {
    /// Project files read from the trust registry at `registry_path`.
    pub fn new(registry_path: PathBuf) -> Self {
        let registry = trust::Registry::load(&registry_path).unwrap_or_else(|e| {
            tracing::warn!("trust registry {}: {e}", registry_path.display());
            trust::Registry::load("/nonexistent/trust.json").expect("an empty registry")
        });
        Self {
            enabled: true,
            trust: Mutex::new(TrustState {
                registry: Arc::new(registry),
                stamp: Validity::take(vec![registry_path.clone()]),
            }),
            registry_path,
            found: DashMap::new(),
            layers: DashMap::new(),
            dropped: Mutex::new(Vec::new()),
            swept: Mutex::new(Instant::now()),
        }
    }

    /// None at all: a daemon handed a configuration in memory reads no file it was not given.
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::new(PathBuf::from("/nonexistent/trust.json"))
        }
    }

    /// The project files on `dir`'s chain, outer first: kept, or found again when a directory
    /// on the walk moved. No file is read.
    /// Whether it walked again comes back too: a layer may have gone.
    fn files(
        &self,
        dir: &str,
        by: Option<&crate::query::Walked>,
        home: &Home,
    ) -> (Arc<[PathBuf]>, bool) {
        if let Some(found) = self.found.get(dir) {
            let valid = match (&found.by, by) {
                // `$HOME` and below: what a walk that stops at `$HOME` reads.
                (Some(kept), Some(now)) => now.same_below(kept, home_depth(dir, home)),
                _ => found
                    .walked
                    .as_ref()
                    .is_some_and(|w| w.check() == libbeachcomber::validity::Check::Valid),
            };
            if valid {
                return (found.files.clone(), false);
            }
        }
        // Stamped before the walk looks: the read's walk was, or these are now.
        let walked = match by {
            Some(_) => None,
            None => Validity::take(crate::provider::registry::walk_up(dir, home)),
        };
        let mut files =
            libbeachcomber::library::fs::lup_files(FILE_NAME, Path::new(dir), home.dir());
        files.reverse();
        let files: Arc<[PathBuf]> = files.into();
        if let Some(was) = self.found.insert(
            dir.to_string(),
            Found {
                files: files.clone(),
                by: by.cloned(),
                walked,
            },
        ) {
            // A file the walk no longer finds may be gone: its layer goes with it.
            for file in was.files.iter().filter(|f| !files.contains(f)) {
                if !file.exists() {
                    self.forget(file);
                }
            }
        }
        (files, true)
    }

    /// Bring the layers on `dir`'s chain into force for a read there: found, loaded or
    /// reloaded, their standings current. A directory with no project file costs the kept
    /// walk's stamps only.
    pub async fn ensure(
        self: &Arc<Self>,
        dir: &Dir,
        by: Option<&crate::query::Walked>,
        cache: &Arc<Cache>,
        registry: &Arc<ProviderRegistry>,
    ) {
        let Dir::At(at) = dir else { return };
        if !self.enabled {
            return;
        }
        let (files, walked) = self.files(at, by, registry.home());
        if walked {
            self.pending_drop(cache);
        }
        if files.is_empty() {
            return;
        }
        self.recheck_trust();
        let now = Instant::now();
        let mut stale = Vec::new();
        for file in files.iter() {
            match self.layers.get_mut(file) {
                Some(mut layer) => {
                    layer.used = now;
                    let valid = layer
                        .stamps
                        .as_ref()
                        .is_some_and(|s| s.check() == libbeachcomber::validity::Check::Valid);
                    if !valid {
                        stale.push(file.clone());
                    }
                }
                None => stale.push(file.clone()),
            }
        }
        if !stale.is_empty() {
            let (me, cache, registry) = (self.clone(), cache.clone(), registry.clone());
            let _ = tokio::task::spawn_blocking(move || {
                for file in stale {
                    me.load(&file, &cache, &registry);
                }
            })
            .await;
        }
        self.sweep(cache);
    }

    /// The registry, read again when its file moved; each layer's standing looked up again.
    fn recheck_trust(&self) {
        let mut state = self.trust.lock().unwrap_or_else(|e| e.into_inner());
        let moved = state
            .stamp
            .as_ref()
            .is_none_or(|s| s.check() != libbeachcomber::validity::Check::Valid);
        if !moved {
            return;
        }
        let stamp = Validity::take(vec![self.registry_path.clone()]);
        let Ok(registry) = trust::Registry::load(&self.registry_path) else {
            return;
        };
        let changed = registry.digest() != state.registry.digest();
        state.registry = Arc::new(registry);
        state.stamp = stamp;
        if changed {
            for mut layer in self.layers.iter_mut() {
                layer.trusted = standing_of(&state.registry, &layer.members) == Standing::Approved;
            }
        }
    }

    fn registry(&self) -> Arc<trust::Registry> {
        self.trust
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .registry
            .clone()
    }

    /// Read `file` through the registry and put its layer in force at its directory: its
    /// seeded tables written there, replacing what it wrote before. A file that is gone drops
    /// its layer.
    fn load(&self, file: &Path, cache: &Cache, registry: &ProviderRegistry) {
        let Some(dir) = file.parent().map(|d| d.to_string_lossy().into_owned()) else {
            return;
        };
        let registry_now = self.registry();
        // Stamped before the read, so an edit during it is a change the next read sees.
        let pre = Validity::take(vec![file.to_path_buf()]);
        let read = match super::read(&registry_now, file, registry.home().dir()) {
            Ok(read) => read,
            Err(e) => {
                if !file.exists() {
                    self.forget(file);
                    self.pending_drop(cache);
                } else {
                    tracing::warn!("{}: {e}", file.display());
                }
                return;
            }
        };
        let Read {
            closure,
            layer,
            mut warnings,
            errors,
        } = read;
        let members: Vec<_> = closure
            .members()
            .iter()
            .map(|m| (m.path.clone(), m.sha256.clone(), m.link.clone()))
            .collect();
        let stamps = if members.len() == 1 {
            pre
        } else {
            Validity::take(members.iter().map(|(p, ..)| p.clone()).collect())
        };
        let trusted = closure.standing() == Standing::Approved;
        warnings.extend(errors.iter().cloned());
        let origin = crate::config::Config::config_label(file);
        let mut writes: HashMap<String, Vec<(Origin, crate::provider::Value)>> = HashMap::new();
        if errors.is_empty() {
            let config = crate::config::Config::from_layers(vec![(file.to_path_buf(), layer)]);
            let seed = crate::daemon::seed::plan(&config, registry);
            warnings.extend(seed.errors);
            warnings.extend(seed.warnings);
            for (namespace, list) in seed.writes {
                let keep = matches!(
                    libbeachcomber::key::split_facet(&namespace),
                    Ok((
                        _,
                        Some(
                            libbeachcomber::key::Facet::Template
                                | libbeachcomber::key::Facet::Macro
                        )
                    ))
                );
                if keep {
                    writes.insert(namespace, list);
                } else {
                    warnings.push(format!(
                        "{}: {namespace} is ignored: a project file sets templates and macros \
                         of [daemon.providers] and [client]",
                        file.display()
                    ));
                }
            }
            if let Some(providers) = config.daemon().providers.as_table() {
                for (p, table) in providers {
                    for key in table.as_table().into_iter().flat_map(|t| t.keys()) {
                        if key != "template" {
                            warnings.push(format!(
                                "{}: [daemon.providers.{p}] {key} is not applied: a project file \
                                 does not define Sources yet; put it in your own config",
                                file.display()
                            ));
                        }
                    }
                }
            }
        }
        for w in &warnings {
            tracing::warn!("{w}");
        }
        if !trusted {
            tracing::warn!(
                "{}: not trusted: its acting calls are off; review it with `comb trust {}`",
                file.display(),
                file.display()
            );
        }
        let before: Vec<String> = self
            .layers
            .get(file)
            .map(|l| l.namespaces.clone())
            .unwrap_or_default();
        let namespaces: Vec<String> = writes.keys().cloned().collect();
        for gone in before.iter().filter(|n| !writes.contains_key(*n)) {
            let _ = cache.reseed_static(gone, Some(&dir), Vec::new());
        }
        for (namespace, list) in writes {
            registry.register_static(&namespace);
            if let Err(e) = cache.reseed_static(&namespace, Some(&dir), list) {
                tracing::warn!("{}: could not seed {namespace}: {e}", file.display());
            }
        }
        self.layers.insert(
            file.to_path_buf(),
            Layer {
                dir,
                origin,
                members,
                stamps,
                trusted,
                warnings: warnings.into(),
                namespaces,
                used: Instant::now(),
            },
        );
        self.pending_drop(cache);
    }

    /// Drop `file`'s layer: the next read that reaches it drops its records
    /// ([`Self::pending_drop`]).
    fn forget(&self, file: &Path) {
        if let Some((_, layer)) = self.layers.remove(file) {
            self.dropped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(layer);
        }
    }

    /// Remove the records of every dropped layer.
    fn pending_drop(&self, cache: &Cache) {
        let dropped = std::mem::take(&mut *self.dropped.lock().unwrap_or_else(|e| e.into_inner()));
        for layer in dropped {
            for namespace in &layer.namespaces {
                let _ = cache.reseed_static(namespace, Some(&layer.dir), Vec::new());
            }
        }
    }

    /// Drop the layers no read has reached for [`IDLE`]; at most once a minute.
    fn sweep(&self, cache: &Cache) {
        {
            let mut swept = self.swept.lock().unwrap_or_else(|e| e.into_inner());
            if swept.elapsed() < Duration::from_secs(60) {
                drop(swept);
                self.pending_drop(cache);
                return;
            }
            *swept = Instant::now();
        }
        let idle: Vec<PathBuf> = self
            .layers
            .iter()
            .filter(|l| l.used.elapsed() >= IDLE)
            .map(|l| l.key().clone())
            .collect();
        for file in idle {
            self.forget(&file);
        }
        // shortcut: a crude bound on the directories kept, not their own idle time; track a
        // last use per directory if a daemon's walks ever churn past it.
        if self.found.len() > 4096 {
            self.found.clear();
        }
        self.pending_drop(cache);
    }

    /// The untrusted layers on `dir`'s chain, as a read's template half needs them.
    pub fn untrusted(&self, dir: &Dir) -> Untrusted {
        let Dir::At(at) = dir else {
            return Untrusted::default();
        };
        // Not `layers.is_empty()` first: that locks every shard, on every read.
        let Some(found) = self.found.get(at.as_str()) else {
            return Untrusted::default();
        };
        let mut out = HashMap::new();
        for file in found.files.iter() {
            if let Some(layer) = self.layers.get(file)
                && !layer.trusted
            {
                out.insert(layer.origin.presented_label(), file.clone());
            }
        }
        Untrusted(out)
    }

    /// What a read at `dir` is told of its project files: each one untrusted, and what each
    /// ignored. For `-v` and `comb check`.
    pub fn notes(&self, dir: &Dir) -> Vec<String> {
        let Dir::At(at) = dir else { return Vec::new() };
        let Some(found) = self.found.get(at.as_str()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for file in found.files.iter() {
            if let Some(layer) = self.layers.get(file) {
                if !layer.trusted {
                    out.push(format!(
                        "{} is not trusted: its acting calls are off (comb trust {})",
                        file.display(),
                        file.display()
                    ));
                }
                out.extend(layer.warnings.iter().cloned());
            }
        }
        out
    }

    /// Every layer in force: its file, directory, standing and warnings. For `comb check`.
    pub fn loaded(&self) -> Vec<(PathBuf, bool, Arc<[String]>)> {
        let mut out: Vec<_> = self
            .layers
            .iter()
            .map(|l| (l.key().clone(), l.trusted, l.warnings.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// How many directories of `dir`'s canonical path lie above `$HOME`: `/` is the 0th. A
/// directory outside `$HOME` is walked from `/`.
fn home_depth(dir: &str, home: &Home) -> usize {
    match home.dir() {
        Some(h) if Path::new(dir).starts_with(h) => Path::new(h).components().count() - 1,
        _ => 0,
    }
}

/// The standing of a closure read earlier, by the hashes it was read with.
fn standing_of(
    registry: &trust::Registry,
    members: &[(PathBuf, String, Option<PathBuf>)],
) -> Standing {
    let Some((root, sha, link)) = members.first() else {
        return Standing::New;
    };
    match registry.lookup(root, sha, link.as_deref()) {
        Standing::Approved => {}
        other => return other,
    }
    // Every member must be what the root's approval holds.
    let approval = registry
        .approval(root)
        .or_else(|| trust::main_checkout(root).and_then(|m| registry.approval(m)));
    let Some(approval) = approval else {
        return Standing::Approved;
    };
    let ok = members.iter().skip(1).all(|(p, sha, _)| {
        approval
            .members
            .get(p)
            .or_else(|| trust::main_checkout(p).and_then(|m| approval.members.get(&m)))
            .is_some_and(|m| m.sha256 == *sha)
    }) && approval.members.len() == members.len();
    if ok {
        Standing::Approved
    } else {
        Standing::Changed(Vec::new())
    }
}
