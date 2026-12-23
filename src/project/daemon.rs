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
//! - **Its Sources** (`[daemon.providers.<p>.sources.<s>]`) apply at its directory and below:
//!   the files in force are handed to the registry as overlays
//!   ([`crate::provider::scoped`]), and a change to them (a file loaded, edited, trusted or
//!   dropped) puts a registry with the new overlays in force as a config reload does, so the
//!   instances under it run again against the new definition, or go.
//! - **Kept current** by a file watch on the directories of its files (the file and what it
//!   includes): an edit reloads the layer, a removed file drops it, and a `watch` stream sees
//!   it. Each read beneath a layer also stamps its files, because a watch delivers late (an
//!   FSEvents batch, a poll interval) and a read right after an edit must see it. A layer no
//!   read has reached for [`IDLE`] is dropped, and its watches with it, as an idle key is
//!   evicted.
//! - **Trust**: a layer whose closure is not approved applies with its acting calls off; a read
//!   is told which leaves those are ([`Untrusted`]). The registry file is stamped per read
//!   beneath a layer, and when it moved the layers' standings are looked up again by the hashes
//!   they were read with ([`crate::trust::Registry::lookup`]), no file read.

use super::{FILE_NAME, Read};
use crate::cache::{Cache, Origin, Validity};
use crate::provider::registry::{ProviderRegistry, RegistryHandle};
use crate::provider::scoped::Overlay;
use crate::query::{Dir, Home};
use crate::scheduler::{SchedulerHandle, SchedulerMessage};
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
    /// Its `[daemon.providers]` Sources: each provider's `sources`.
    sources: toml::Table,
    /// The directories watched for its files.
    watched: Vec<PathBuf>,
    used: Instant,
}

/// What puts a registry with the project files' Sources in force: the daemon's.
struct Wiring {
    cache: Arc<Cache>,
    handle: RegistryHandle,
    scheduler: SchedulerHandle,
    /// The last registry sent to the scheduler, which the handle lags: the next reload, the
    /// config watch's or this one's, adopts from it.
    last: Arc<tokio::sync::Mutex<Arc<ProviderRegistry>>>,
}

/// The file watch on the project files' directories: a thread of its own registers them (a
/// registration can take a second on macOS), by count of the layers whose files are there.
struct Watching {
    commands: std::sync::mpsc::Sender<(PathBuf, bool)>,
    counts: HashMap<PathBuf, usize>,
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
    wiring: std::sync::OnceLock<Wiring>,
    watching: Mutex<Option<Watching>>,
    /// The overlays the registry in force was given, and what it said of them.
    applied: Mutex<(Vec<Overlay>, Vec<String>)>,
    /// Counts each change to the layers in force; `applied_at` is the count the overlays in
    /// force were taken at, so a read with nothing changed computes none.
    generation: std::sync::atomic::AtomicU64,
    applied_at: std::sync::atomic::AtomicU64,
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
            wiring: std::sync::OnceLock::new(),
            watching: Mutex::new(None),
            applied: Mutex::new((Vec::new(), Vec::new())),
            generation: std::sync::atomic::AtomicU64::new(0),
            applied_at: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Give the project files what they need to put their Sources in force (`last` is the
    /// registry in force, the one the config watch reloads from too) and watch their files:
    /// with the kernel's watcher, or by polling every `poll` (a test's daemon).
    pub fn wire(
        self: &Arc<Self>,
        cache: &Arc<Cache>,
        handle: &RegistryHandle,
        scheduler: &SchedulerHandle,
        poll: Option<Duration>,
    ) {
        let last = Arc::new(tokio::sync::Mutex::new(handle.current()));
        let _ = self.wiring.set(Wiring {
            cache: cache.clone(),
            handle: handle.clone(),
            scheduler: scheduler.clone(),
            last,
        });
        if self.enabled {
            self.start_watching(poll);
        }
    }

    /// The registry the config watch reloads from, shared with the project files' reloads.
    pub fn last(&self) -> Option<Arc<tokio::sync::Mutex<Arc<ProviderRegistry>>>> {
        self.wiring.get().map(|w| w.last.clone())
    }

    /// The overlays in force: what a reload of the user's config layers its Sources under.
    pub fn applied(&self) -> Vec<Overlay> {
        self.applied
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .clone()
    }

    /// Start the watch thread and the task that takes its events.
    fn start_watching(self: &Arc<Self>, poll: Option<Duration>) {
        let made = match poll {
            None => crate::watcher::FsWatcher::new(),
            Some(interval) => crate::watcher::FsWatcher::new_polling(interval),
        };
        let (mut watcher, mut events) = match made {
            Ok(made) => made,
            Err(e) => {
                tracing::warn!("project files: no file watch ({e}); a read notices an edit");
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, bool)>();
        let spawned = std::thread::Builder::new()
            .name("comb-project-watch".into())
            .spawn(move || {
                // Ends when the projects go, and their sender with them.
                while let Ok((dir, on)) = rx.recv() {
                    let done = if on {
                        watcher.watch_entries(&dir)
                    } else {
                        watcher.unwatch(&dir)
                    };
                    if let Err(e) = done {
                        tracing::debug!("project watch {}: {e}", dir.display());
                    }
                }
            });
        if spawned.is_err() {
            return;
        }
        *self.watching.lock().unwrap_or_else(|e| e.into_inner()) = Some(Watching {
            commands: tx,
            counts: HashMap::new(),
        });
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                let paths = tokio::select! {
                    got = events.recv() => match got {
                        Some(paths) => paths,
                        None => return,
                    },
                    _ = tick.tick() => Vec::new(),
                };
                let Some(me) = me.upgrade() else { return };
                me.heard(&paths).await;
            }
        });
    }

    /// Watch (`on`) or stop watching the directories of `files`, counted per layer.
    fn watch_dirs(&self, dirs: &[PathBuf], on: bool) {
        let mut watching = self.watching.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = watching.as_mut() else { return };
        for dir in dirs {
            let count = w.counts.entry(dir.clone()).or_default();
            let send = if on {
                *count += 1;
                *count == 1
            } else {
                *count = count.saturating_sub(1);
                *count == 0
            };
            if *count == 0 {
                w.counts.remove(dir);
            }
            if send {
                let _ = w.commands.send((dir.clone(), on));
            }
        }
    }

    /// File events from the watch (none: the idle sweep's tick): each layer with a file among
    /// `paths` is read again, or dropped when its file is gone; then its Sources are put in
    /// force.
    async fn heard(self: &Arc<Self>, paths: &[PathBuf]) {
        let Some(wiring) = self.wiring.get() else {
            return;
        };
        let cache = wiring.cache.clone();
        let registry = wiring.handle.current();
        let touched: Vec<PathBuf> = self
            .layers
            .iter()
            .filter(|l| l.members.iter().any(|(m, ..)| paths.contains(m)))
            .filter(|l| {
                !l.stamps
                    .as_ref()
                    .is_some_and(|s| s.check() == libbeachcomber::validity::Check::Valid)
            })
            .map(|l| l.key().clone())
            .collect();
        if !touched.is_empty() {
            let (me, cache, registry) = (self.clone(), cache.clone(), registry.clone());
            let _ = tokio::task::spawn_blocking(move || {
                for file in touched {
                    me.load(&file, &cache, &registry);
                }
            })
            .await;
        }
        self.sweep(&cache);
        self.put_sources_in_force(&registry).await;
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
    /// When that put a registry with other Sources in force, it comes back: the read goes
    /// on with it.
    pub async fn ensure(
        self: &Arc<Self>,
        dir: &Dir,
        by: Option<&crate::query::Walked>,
        cache: &Arc<Cache>,
        registry: &Arc<ProviderRegistry>,
    ) -> Option<Arc<ProviderRegistry>> {
        let Dir::At(at) = dir else { return None };
        if !self.enabled {
            return None;
        }
        let (files, walked) = self.files(at, by, registry.home());
        if walked {
            self.pending_drop(cache);
        }
        if files.is_empty() {
            // A layer the walk let go may have held Sources.
            return match walked {
                true => self.put_sources_in_force(registry).await,
                false => None,
            };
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
        self.put_sources_in_force(registry).await
    }

    /// The overlays of the layers in force: one per layer that sets Sources, holding those of
    /// every layer from the outermost above it down to it, nearer winning.
    fn overlays(&self) -> Vec<Overlay> {
        let reg_guard = self.trust.lock().unwrap_or_else(|e| e.into_inner());
        let reg = &reg_guard.registry;
        let mut with: Vec<(PathBuf, String, toml::Table, bool)> = self
            .layers
            .iter()
            .filter(|l| !l.sources.is_empty())
            .map(|l| {
                let file = l.key().clone();
                let all_sources_leaf_approved = if l.trusted {
                    true
                } else {
                    let scope = file.to_string_lossy();
                    let val = toml::Value::Table(toml::Table::from_iter([(
                        "daemon".into(),
                        toml::Value::Table(toml::Table::from_iter([(
                            "providers".into(),
                            toml::Value::Table(l.sources.clone()),
                        )])),
                    )]));
                    let acts: Vec<_> = super::items(&val, None)
                        .into_iter()
                        .filter(|it| it.class == trust::review::Class::Acts)
                        .collect();
                    !acts.is_empty()
                        && acts.iter().all(|it| {
                            reg.leaf_decision(&scope, &it.key.join("."), &it.text)
                                == Some(trust::Decision::Approve)
                        })
                };
                (
                    file,
                    l.dir.clone(),
                    l.sources.clone(),
                    l.trusted || all_sources_leaf_approved,
                )
            })
            .collect();
        drop(reg_guard);
        with.sort_by_key(|(_, dir, ..)| Path::new(dir).components().count());
        let mut out = Vec::new();
        for (file, dir, ..) in &with {
            let mut merged = toml::Value::Table(toml::Table::new());
            let mut untrusted = None;
            for (f, d, sources, trusted) in &with {
                if Path::new(dir).starts_with(d) {
                    crate::config::deep_merge_toml(
                        &mut merged,
                        toml::Value::Table(sources.clone()),
                    );
                    if !trusted && untrusted.is_none() {
                        untrusted = Some(shown(f));
                    }
                }
            }
            out.push(Overlay {
                file: file.clone(),
                scope: dir.clone(),
                providers: merged.as_table().cloned().unwrap_or_default(),
                untrusted,
            });
        }
        out
    }

    /// Put a registry with the overlays of the layers in force in place of `registry`, when
    /// they are not the ones it has, as a config reload does: the instances of each Source
    /// they change are evicted and run again. Waits until it is in force, and returns it.
    async fn put_sources_in_force(
        &self,
        registry: &Arc<ProviderRegistry>,
    ) -> Option<Arc<ProviderRegistry>> {
        use std::sync::atomic::Ordering::SeqCst;
        let generation = self.generation.load(SeqCst);
        if generation == self.applied_at.load(SeqCst) {
            return None;
        }
        let overlays = self.overlays();
        if overlays == self.applied() {
            self.applied_at.fetch_max(generation, SeqCst);
            return None;
        }
        let wiring = self.wiring.get()?;
        let mut last = wiring.last.lock().await;
        // Another read put these in force while this one waited.
        if overlays == self.applied() {
            self.applied_at.fetch_max(generation, SeqCst);
            return (!Arc::ptr_eq(&wiring.handle.current(), registry))
                .then(|| wiring.handle.current());
        }
        let previous = last.clone();
        let (cache, given) = (wiring.cache.clone(), overlays.clone());
        // Only the project files' Sources are built: the user's stay as they are.
        let (next, warnings) = tokio::task::spawn_blocking(move || {
            let (next, warnings) = previous.with_projects(&given);
            (next.adopt(&previous, &cache), warnings)
        })
        .await
        .ok()?;
        for w in &warnings {
            tracing::warn!("{w}");
        }
        *self.applied.lock().unwrap_or_else(|e| e.into_inner()) = (overlays, warnings);
        self.applied_at.fetch_max(generation, SeqCst);
        let mut swapped = wiring.handle.subscribe();
        wiring
            .scheduler
            .send(SchedulerMessage::Reload {
                next: next.clone(),
                registry: wiring.handle.clone(),
            })
            .await;
        *last = next.clone();
        drop(last);
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while !Arc::ptr_eq(&swapped.borrow_and_update(), &next) {
                if swapped.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        Some(wiring.handle.current())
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
            self.generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        let (layer, sources) = split_sources(file, layer, &mut warnings);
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
        type SeedWrite = (Origin, Option<Arc<str>>, crate::provider::Value);
        let mut writes: HashMap<String, Vec<SeedWrite>> = HashMap::new();
        if errors.is_empty() {
            let config = crate::config::Config::from_layers(vec![(file.to_path_buf(), layer)]);
            let seed = crate::daemon::seed::plan(&config, registry);
            warnings.extend(seed.errors);
            warnings.extend(seed.warnings);
            for (namespace, list) in seed.writes {
                let keep = namespace == crate::self_provider::SELF_PROVIDER
                    || matches!(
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
                        "{}: {namespace} is ignored: a project file sets templates, macros, and \
                         [theme] only",
                        file.display()
                    ));
                }
            }
        }
        for w in &warnings {
            tracing::warn!("{w}");
        }
        if !trusted {
            tracing::warn!(
                "not trusted, its acting calls are off: comb trust {}",
                shown(file)
            );
        }
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            if let Err(e) = cache.reseed_static_in(&namespace, Some(&dir), list) {
                tracing::warn!("{}: could not seed {namespace}: {e}", file.display());
            }
        }
        let mut watched: Vec<PathBuf> = members
            .iter()
            .filter_map(|(p, ..)| p.parent().map(Path::to_path_buf))
            .collect();
        watched.sort();
        watched.dedup();
        self.watch_dirs(&watched, true);
        if let Some(was) = self.layers.insert(
            file.to_path_buf(),
            Layer {
                dir,
                origin,
                members,
                stamps,
                trusted,
                warnings: warnings.into(),
                namespaces,
                sources: if errors.is_empty() {
                    sources
                } else {
                    toml::Table::new()
                },
                watched,
                used: Instant::now(),
            },
        ) {
            self.watch_dirs(&was.watched, false);
        }
        self.pending_drop(cache);
    }

    /// Drop `file`'s layer: the next read that reaches it drops its records
    /// ([`Self::pending_drop`]).
    fn forget(&self, file: &Path) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some((_, layer)) = self.layers.remove(file) {
            self.watch_dirs(&layer.watched, false);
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

    /// Presented labels (`config(<file>)`) of the project layers active on
    /// `dir`'s chain, outer first.
    pub fn project_origins(&self, dir: &Dir) -> Vec<String> {
        let Dir::At(at) = dir else {
            return Vec::new();
        };
        let Some(found) = self.found.get(at.as_str()) else {
            return Vec::new();
        };
        found
            .files
            .iter()
            .filter_map(|file| {
                self.layers
                    .get(file)
                    .map(|layer| layer.origin.presented_label())
            })
            .collect()
    }

    /// Canonical directories of active project layers on `dir`'s chain that
    /// define `daemon.providers.<provider>.sources.<source>`.
    pub fn project_source_dirs(&self, dir: &Dir, provider: &str, source: &str) -> Vec<PathBuf> {
        let Dir::At(at) = dir else {
            return Vec::new();
        };
        let Some(found) = self.found.get(at.as_str()) else {
            return Vec::new();
        };
        found
            .files
            .iter()
            .filter_map(|file| {
                let layer = self.layers.get(file)?;
                layer
                    .sources
                    .get(provider)
                    .and_then(|p| p.get("sources"))
                    .and_then(|s| s.get(source))
                    .map(|_| PathBuf::from(&layer.dir))
            })
            .collect()
    }

    /// Whether an active project layer on `dir`'s chain defines
    /// `daemon.providers.<provider>.sources.<source>`.
    pub fn project_defines_source(&self, dir: &Dir, provider: &str, source: &str) -> bool {
        !self.project_source_dirs(dir, provider, source).is_empty()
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
                        "not trusted, its acting calls are off: comb trust {}",
                        shown(file)
                    ));
                }
                out.extend(layer.warnings.iter().cloned());
                let shown = file.display().to_string();
                let applied = self.applied.lock().unwrap_or_else(|e| e.into_inner());
                out.extend(applied.1.iter().filter(|w| w.starts_with(&shown)).cloned());
            }
        }
        out
    }

    /// Pending acting leaves across all currently loaded untrusted `.comb.toml` layers.
    pub fn pending_trust(
        &self,
        trust_reg: Option<&trust::Registry>,
    ) -> Vec<libbeachcomber::protocol::PendingTrustItem> {
        let mut out = Vec::new();
        let reg_guard = self.trust.lock().unwrap_or_else(|e| e.into_inner());
        let reg = trust_reg.unwrap_or(&reg_guard.registry);
        for entry in self.layers.iter() {
            let file = entry.key();
            let layer = entry.value();
            if layer.trusted {
                continue;
            }
            let Ok(read) = super::read(reg, file, None) else {
                continue;
            };
            if read.closure.standing() == Standing::Approved {
                continue;
            }
            let file_scope = file.to_string_lossy().into_owned();
            let shown_path = shown(file);
            let dir_str = layer.dir.clone();
            let approved_items: Vec<trust::review::Item> =
                super::approved_layer(reg, &read.closure)
                    .map(|v| super::items(&v, None))
                    .unwrap_or_default();
            let current_items = super::items(&read.layer, None);
            for diff_entry in trust::review::diff(&approved_items, &current_items) {
                if diff_entry.item.class != trust::review::Class::Acts {
                    continue;
                }
                if matches!(diff_entry.diff, trust::review::Diff::Removed) {
                    continue;
                }
                let leaf_key = diff_entry.item.key.join(".");
                if reg
                    .leaf_decision(&file_scope, &leaf_key, &diff_entry.item.text)
                    .is_some()
                {
                    continue;
                }
                let provider = diff_entry.item.key.get(2).cloned().unwrap_or_default();
                let was = match &diff_entry.diff {
                    trust::review::Diff::Changed { was } => Some(was.text.clone()),
                    _ => None,
                };
                let calls = super::acting_calls(&diff_entry.item.text)
                    .into_iter()
                    .map(String::from)
                    .collect();
                out.push(libbeachcomber::protocol::PendingTrustItem {
                    kind: "file".into(),
                    scope: file_scope.clone(),
                    provider,
                    leaf: leaf_key,
                    path: Some(dir_str.clone()),
                    sha256: trust::sha256_hex(diff_entry.item.text.as_bytes()),
                    text: diff_entry.item.text,
                    was,
                    calls,
                    detail: Some(shown_path.clone()),
                });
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
    registry.standing_for(members)
}

/// `path` as `comb status` writes it: from `~` under the daemon's `$HOME`, found once.
fn shown(path: &Path) -> String {
    static HOME: std::sync::OnceLock<libbeachcomber::path::Home> = std::sync::OnceLock::new();
    HOME.get_or_init(libbeachcomber::path::Home::from_env)
        .compact_path(path)
}

/// Take the Sources out of a project file's `layer`: each provider's `sources` table (`_`'s
/// too), which the registry layers over the user's ([`Projects::overlays`]). What else a
/// provider's table holds besides its `template` is warned of: a provider's `result`,
/// `return`, `enabled` and `cache` are the user's (they shape every read of the provider), as
/// is a Source's `enabled`.
fn split_sources(
    file: &Path,
    mut layer: toml::Value,
    warnings: &mut Vec<String>,
) -> (toml::Value, toml::Table) {
    let mut sources = toml::Table::new();
    let Some(providers) = layer
        .get_mut("daemon")
        .and_then(|d| d.get_mut("providers"))
        .and_then(toml::Value::as_table_mut)
    else {
        return (layer, sources);
    };
    for (p, table) in providers.iter_mut() {
        let Some(table) = table.as_table_mut() else {
            continue;
        };
        for key in table.keys() {
            if key != "template" && key != "sources" {
                warnings.push(format!(
                    "{}: [daemon.providers.{p}] {key} is not applied: a project file sets a \
                     provider's templates and Sources; put it in your own config",
                    file.display()
                ));
            }
        }
        table.retain(|k, _| k == "template" || k == "sources");
        if let Some(mut own) = table.remove("sources") {
            for (s, source) in own.as_table_mut().into_iter().flatten() {
                if let Some(t) = source.as_table_mut()
                    && t.remove("enabled").is_some()
                {
                    warnings.push(format!(
                        "{}: [daemon.providers.{p}.sources.{s}] enabled is not applied: \
                         switching a Source is your own config's",
                        file.display()
                    ));
                }
            }
            let mut entry = toml::Table::new();
            entry.insert("sources".into(), own);
            sources.insert(p.clone(), toml::Value::Table(entry));
        }
    }
    (layer, sources)
}
