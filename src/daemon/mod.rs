pub mod config_watch;
pub mod defaults;
mod gate;
pub mod lifecycle;
pub mod seed;

use crate::cache::Cache;
use crate::config::Config;
use crate::provider::registry::{ProviderRegistry, RegistryHandle};
use crate::scheduler::{Scheduler, SchedulerMessage};
use crate::server::Server;
use crate::watcher_registry::WatcherRegistry;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Open the unified [`crate::persist::PersistManager`], replay persisted `:persist`
/// overlays and `:eval:memo` entries before the socket is served, and return the
/// shared manager so the daemon can schedule periodic retention pruning.
async fn init_persistence(
    cache: &Arc<Cache>,
    registry: &RegistryHandle,
    scheduler: &crate::scheduler::SchedulerHandle,
    acl: &Arc<libbeachcomber::acl::AclStore>,
    config: &Config,
    puts_file: PathBuf,
) -> Arc<crate::persist::PersistManager> {
    let legacy_json = puts_file.parent().map(|d| d.join("puts.json"));
    let manager = match config.resolved_persist_stores() {
        Ok(stores) => Arc::new(crate::persist::PersistManager::open(
            &stores,
            config.default_persist_store_name(),
            legacy_json.as_deref(),
        )),
        Err(errs) => {
            for e in errs {
                warn!("persist store config error: {e}");
            }
            let (store, _) = crate::persist::PutStore::open_sqlite(puts_file);
            Arc::clone(store.manager())
        }
    };

    let (store, entries) = crate::persist::PutStore::from_arc_with_stores(Arc::clone(&manager));
    cache.set_put_store(store);
    let registry = registry.current();
    let now = crate::persist::now_ms();
    for (origin_store, entry) in entries {
        let ttl = match entry.remaining_secs(now) {
            None => None,
            Some(Some(left)) => Some(format!("{left}s")),
            Some(None) => continue,
        };
        let replayed = crate::server::put_replay(
            cache,
            &registry,
            scheduler,
            acl,
            &entry.key,
            &entry.data,
            ttl.as_deref(),
            entry.path.as_deref(),
            Some(origin_store.as_str()),
        )
        .await;
        if !replayed.ok {
            warn!(
                "persisted put {} dropped: {}",
                entry.key,
                replayed.error.unwrap_or_default()
            );
        }
    }

    // Replay persisted `:eval:memo` entries from all stores (authorized against `:acl`).
    for memo in manager.load_all_memos() {
        let Ok((provider, field)) = libbeachcomber::key::split_key(&memo.key) else {
            continue;
        };
        if field.is_empty() {
            continue;
        }
        let acl_req = libbeachcomber::acl::AclRequest {
            principal: "tier:persist",
            action: libbeachcomber::acl::Action::Write,
            provider,
            facet: Some("eval:memo"),
            field: &field,
            path: memo.path.as_deref(),
            peer: None,
            user: None,
        };
        if let libbeachcomber::acl::Decision::Deny { rule_id, reason } = acl.evaluate(&acl_req) {
            tracing::warn!(
                key = %memo.key,
                rule = %rule_id,
                reason = %reason,
                "skipping persisted memo blocked by :acl"
            );
            continue;
        }
        let hash = memo
            .meta
            .as_ref()
            .and_then(|m| m.get("hash"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if hash.len() != 16 {
            continue;
        }
        let watch: Vec<String> = memo
            .meta
            .as_ref()
            .and_then(|m| m.get("watch"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let expired = memo.expires.is_some_and(|exp| now >= exp);
        let ttl_secs = memo.expires.and_then(|exp| {
            exp.checked_sub(now)
                .filter(|&ms| ms > 0)
                .map(|ms| ms.div_ceil(1000))
        });
        let watch_stamps = memo
            .meta
            .as_ref()
            .and_then(|m| m.get("watch_stamps"))
            .and_then(|v| v.as_object());
        let watch_changed = watch.iter().any(|p| {
            if let Some(stored) = watch_stamps.and_then(|m| m.get(p)).and_then(|v| v.as_str()) {
                crate::cache::watch_stamp_hex(p) != stored
            } else {
                match std::fs::metadata(p) {
                    Err(_) => true,
                    Ok(md) => md
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .is_some_and(|d| d.as_millis() as u64 > memo.recorded_at),
                }
            }
        });
        let write = crate::cache::MemoWrite {
            data: memo
                .data
                .as_ref()
                .and_then(crate::provider::Value::from_json),
            hash,
            watch: watch.clone(),
            ttl_secs,
            log: Vec::new(),
        };
        cache.write_memo(provider, memo.path.as_deref(), &field, write);
        if expired || watch_changed {
            cache.mark_memo_stale(provider, memo.path.as_deref(), &field);
        }
        if watch_changed {
            cache.drop_memo_hash(provider, memo.path.as_deref(), &field);
        }
        scheduler
            .send(SchedulerMessage::MemoWritten {
                provider: provider.to_string(),
                path: memo.path,
                node: field,
                ttl_secs,
                watch,
            })
            .await;
    }

    manager
}

/// Periodic retention pruning every 10 minutes (`retain_until` + explicit `expires`).
fn spawn_persist_prune(
    manager: Arc<crate::persist::PersistManager>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(10 * 60));
        // Skip immediate startup tick; prune every 10 minutes thereafter.
        interval.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = interval.tick() => {
                    let mgr = Arc::clone(&manager);
                    let _ = tokio::task::spawn_blocking(move || {
                        mgr.prune_expired(crate::persist::now_ms());
                    })
                    .await;
                }
            }
        }
    })
}

// ---------------------------------------------------------------------------
// OS-bound: in-process daemon startup (used by tests and embedded mode)
// ---------------------------------------------------------------------------

/// Resolves once the daemon's socket is bound and connectable. If the daemon
/// refuses to start (a configuration it cannot run on, a bind failure) the sender is dropped and
/// awaiting this yields `Err`, so a caller never waits on a daemon that is not
/// coming.
pub type DaemonReady = tokio::sync::oneshot::Receiver<()>;

/// Start a daemon on the running runtime. Its environment is the process's
/// as it stands: the env file is not loaded here, since nothing may set the
/// environment once threads run. A caller that wants it calls
/// [`Config::load_env_file`] before starting its runtime, as `comb daemon` does.
pub fn start_in_process_with_cancel(
    socket_path: PathBuf,
    config: Config,
    cancel: CancellationToken,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    start_in_process_with_reaper(socket_path, config, cancel, None)
}

/// Daemon-path variant: also attaches reaper health for introspect surfacing.
pub fn start_in_process_with_reaper(
    socket_path: PathBuf,
    config: Config,
    cancel: CancellationToken,
    reaper: Option<std::sync::Arc<crate::singleton::ReaperHealth>>,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    start_in_process_inner(socket_path, config, cancel, reaper, None, None)
}

/// How often a test daemon's file watching polls (the polling seam below):
/// a stat of each watched path, so a test sees a write within milliseconds.
#[cfg(any(test, feature = "test-helpers"))]
pub const TEST_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Test seam: an in-process daemon whose file watching — its providers' and
/// its own configuration's — polls every [`TEST_POLL_INTERVAL`] instead of
/// registering kernel watches, with the watch self-test skipped. Kernel
/// FSEvents registration costs ~1.2s per `watch()` call on macOS — paid once
/// by the self-test and again per watched path — so a test that is not about
/// the native backend should not start one.
#[cfg(any(test, feature = "test-helpers"))]
pub fn start_in_process_polling(
    socket_path: PathBuf,
    config: Config,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    start_in_process_polling_with(socket_path, config, CancellationToken::new(), None)
}

/// [`start_in_process_polling`] with a cancellation token and reaper health.
#[cfg(any(test, feature = "test-helpers"))]
pub fn start_in_process_polling_with(
    socket_path: PathBuf,
    config: Config,
    cancel: CancellationToken,
    reaper: Option<std::sync::Arc<crate::singleton::ReaperHealth>>,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    start_in_process_inner(
        socket_path,
        config,
        cancel,
        reaper,
        Some(TEST_POLL_INTERVAL),
        None,
    )
}

/// Test seam: [`start_in_process_polling`] whose `introspect procs` samples
/// process starts through `procs` instead of the system's tracer, which
/// takes the whole sampling window and, unprivileged, sees nothing.
#[cfg(any(test, feature = "test-helpers"))]
pub fn start_in_process_polling_sampling(
    socket_path: PathBuf,
    config: Config,
    procs: Arc<dyn crate::boundaries::proc_snap::ProcessSnapshotter>,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    start_in_process_inner(
        socket_path,
        config,
        CancellationToken::new(),
        None,
        Some(TEST_POLL_INTERVAL),
        Some(procs),
    )
}

fn start_in_process_inner(
    socket_path: PathBuf,
    config: Config,
    cancel: CancellationToken,
    reaper: Option<std::sync::Arc<crate::singleton::ReaperHealth>>,
    polling_watch: Option<std::time::Duration>,
    procs: Option<Arc<dyn crate::boundaries::proc_snap::ProcessSnapshotter>>,
) -> (tokio::task::JoinHandle<()>, DaemonReady) {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        run_daemon_with_cancel(
            socket_path,
            config,
            cancel,
            reaper,
            ready_tx,
            polling_watch,
            procs,
        )
        .await;
    });
    (task, ready_rx)
}

async fn run_daemon_with_cancel(
    socket_path: PathBuf,
    config: Config,
    cancel: CancellationToken,
    reaper: Option<std::sync::Arc<crate::singleton::ReaperHealth>>,
    ready: tokio::sync::oneshot::Sender<()>,
    polling_watch: Option<std::time::Duration>,
    procs: Option<Arc<dyn crate::boundaries::proc_snap::ProcessSnapshotter>>,
) {
    let watchers = Arc::new(WatcherRegistry::with_config(config.daemon().events.clone()));
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    cache.set_overlay_dir(crate::cache::overlay_dir_for_socket(&socket_path));
    // The daemon's own environment: what every config Source's lines see as
    // `env`, and what its commands inherit. Inside a running runtime nothing
    // may set it, so the env file is already in it: `comb daemon` loaded it
    // before its runtime started (an embedder does the same, or goes without).
    let vars: std::collections::HashMap<String, String> = std::env::vars().collect();
    let load = ProviderRegistry::load(&config, &vars);
    let refused = load.config.refusals();
    if !refused.is_empty() {
        refuse_to_start(&refused);
        return;
    }
    // Every error the configuration has, at once, and what each took out.
    for line in excision_report(load.config.excised()) {
        tracing::error!("{line}");
    }
    for w in &load.warnings {
        warn!("{w}");
    }
    // What runs is the configuration less what its errors excised.
    let config = load.config.clone();
    let registry = load.registry.share(&cache);

    let (handle, mut scheduler) = Scheduler::new(
        cache.clone(),
        registry.clone(),
        config.clone(),
        watchers.clone(),
    );

    // Facet tables seed their namespaces before the socket is served, so the
    // first `get` already sees them, and the same files are watched for changes:
    // an edit under `providers` reloads in place, a bare `[daemon]` or
    // `[client]` key cancels `cancel` and the daemon restarts. The seed is
    // the one the load planned.
    let registry = RegistryHandle::new(registry);
    // The project files reads find: none for a daemon whose configuration is in memory.
    let projects = Arc::new(if config.config_file().is_some() {
        crate::project::Projects::new(crate::trust::registry_path())
    } else {
        crate::project::Projects::off()
    });
    projects.wire(&cache, &registry, &handle, polling_watch);
    seed::spawn_config_seeding(
        &cache,
        &registry,
        &config,
        load.seed,
        &cancel,
        polling_watch,
        &handle,
        &projects,
    );

    match polling_watch {
        // Daemon path: probe fs-event delivery before trusting the native
        // backend.
        None => scheduler.self_test_watch_backend(),
        Some(interval) => scheduler.use_polling_watcher(interval),
    }
    let heartbeat = scheduler.heartbeat();
    // The providers' `enabled.template` checks, polled beside the scheduler.
    let gate_task = gate::spawn_gate_poll(registry.clone(), handle.clone(), cancel.clone());

    let scheduler_handle = handle.clone();
    let scheduler_task = tokio::spawn(async move { scheduler.run().await });

    // Seed built-in v1 system `:acl` rules before `put_replay` so stale or
    // tampered persisted SQLite rows on protected keys (e.g. `_.version`) are
    // blocked instead of replayed into memory.
    let acl = Arc::new(libbeachcomber::acl::AclStore::system());

    let persist = if let Some(file) = config.puts_file() {
        let mgr = init_persistence(
            &cache,
            &registry,
            &handle,
            &acl,
            &config,
            file.to_path_buf(),
        )
        .await;
        mgr.start_stats_writer();
        Some((Arc::clone(&mgr), spawn_persist_prune(mgr, cancel.clone())))
    } else {
        None
    };

    // Start watchdog if configured.
    let watchdog_task = spawn_watchdog(&config, heartbeat, cancel.clone());

    // Populate built-in `_` self-data provider (telemetry + themes) before
    // binding the socket so the first client read already sees warm values.
    let start_instant = std::time::Instant::now();
    let config_path = config.config_file().map(PathBuf::from);
    {
        let instances = handle.get_instances().await;
        crate::self_provider::refresh_telemetry(
            &cache,
            start_instant,
            config_path.as_deref(),
            &instances,
        );
        crate::self_provider::refresh_themes(&cache, config_path.as_deref());
        crate::self_provider::refresh_ditty_defaults(&cache, config_path.as_deref());
    }
    let self_provider_task = crate::self_provider::spawn_self_provider(
        cache.clone(),
        handle.clone(),
        start_instant,
        config_path,
        polling_watch,
        cancel.clone(),
    );

    let mut server = Server::new_with_config(
        socket_path,
        cache,
        registry,
        handle,
        watchers,
        config.clone(),
    )
    .with_start_instant(start_instant)
    .with_projects(projects)
    .with_acl(acl);
    if let Some(health) = reaper {
        server = server.with_reaper_health(health);
    }
    if let Some(procs) = procs {
        server = server.with_process_snapshotter(procs);
    }

    // Bind before serving so readiness can be signalled: whoever holds the
    // `DaemonReady` connects the moment the socket is live instead of guessing.
    let bound = server.bind();
    if bound.is_ok() {
        let _ = ready.send(());
    }

    let mut scheduler_task = scheduler_task;
    let mut scheduler_done = false;
    tokio::select! {
        result = async { server.serve(bound?).await } => {
            if let Err(e) = result {
                tracing::error!("Server error: {}", e);
            }
            cancel.cancel();
        }
        _ = &mut scheduler_task => {
            info!("Scheduler exited; shutting down daemon");
            scheduler_done = true;
            cancel.cancel();
        }
        _ = cancel.cancelled() => {
            info!("Shutdown signal received");
        }
    }

    if let Some(task) = watchdog_task {
        task.abort();
    }
    self_provider_task.abort();
    gate_task.abort();
    if scheduler_done || stop_scheduler(&scheduler_handle, scheduler_task).await {
        info!("Daemon shut down cleanly");
    } else {
        warn!("the scheduler did not stop within {SCHEDULER_STOP:?}; leaving it");
    }
    if let Some((mgr, prune)) = persist {
        prune.abort();
        // Last: the scheduler's final runs have queued their samples.
        let _ = tokio::task::spawn_blocking(move || mgr.stop_stats_writer()).await;
    }
}

/// How long a stopping daemon waits for its scheduler, which ends the moment
/// it reads its message. Past this it is wedged, and the process goes without
/// it: a daemon that cannot be stopped is one its supervisor must kill.
const SCHEDULER_STOP: std::time::Duration = std::time::Duration::from_secs(2);

/// Ask the scheduler to stop and wait for it, for [`SCHEDULER_STOP`] at most:
/// whether it did.
async fn stop_scheduler(
    handle: &crate::scheduler::SchedulerHandle,
    task: tokio::task::JoinHandle<()>,
) -> bool {
    handle.send(SchedulerMessage::Shutdown).await;
    tokio::time::timeout(SCHEDULER_STOP, task).await.is_ok()
}

/// How long a daemon told to stop has to do so. Past [`SCHEDULER_STOP`], so a
/// stop that is only slow finishes on its own.
pub const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Turn SIGINT and SIGTERM into `cancel`, on a thread and a runtime of their
/// own, so a daemon whose workers are all stuck still hears them. A daemon
/// still running `grace` later gets `overrun`.
pub fn spawn_signal_thread(
    cancel: CancellationToken,
    grace: std::time::Duration,
    overrun: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (mut sigint, mut sigterm) = {
        let _entered = rt.enter();
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        )
    };
    std::thread::Builder::new()
        .name("comb-signal".into())
        .spawn(move || {
            rt.block_on(async {
                tokio::select! {
                    _ = sigint.recv() => info!("Received SIGINT, shutting down..."),
                    _ = sigterm.recv() => info!("Received SIGTERM, shutting down..."),
                }
            });
            cancel.cancel();
            std::thread::sleep(grace);
            overrun();
        })?;
    Ok(())
}

/// The errors `config` cannot be started over: what the daemon finds once its
/// providers are loaded ([`ProviderRegistry::load`]), which a file-level
/// [`Config::refusals`] does not see. The daemon and a client about to spawn
/// one both ask this, so they agree.
pub fn refusals(config: &Config) -> Vec<String> {
    let vars: std::collections::HashMap<String, String> = std::env::vars().collect();
    ProviderRegistry::load(config, &vars).config.refusals()
}

/// What a daemon refusing its configuration says: one line per error it
/// cannot start over ([`Config::refusals`]), then the verdict. The same lines
/// whether it refuses before its logger is built (`comb daemon`, on stderr)
/// or after it (in the log).
pub fn refusal(errors: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = errors.iter().map(|e| format!("error: {e}")).collect();
    lines.push(format!(
        "error: daemon: refusing to start: the configuration has {} error(s) it cannot run without",
        errors.len()
    ));
    lines
}

/// What a daemon starting or reloading on a configuration with errors says:
/// one line per error and what it took out, then the count. Nothing when
/// there is no error.
pub fn excision_report(excised: &[crate::config::excise::Excision]) -> Vec<String> {
    if excised.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = excised.iter().map(|x| x.line()).collect();
    let kept = excised.iter().filter(|x| x.kept).count();
    let mut verdict = format!(
        "config: {} error(s): running without what they name, the rest in force",
        excised.len()
    );
    if kept > 0 {
        verdict.push_str(&format!(" ({kept} kept at their last good definition)"));
    }
    lines.push(verdict);
    lines
}

fn refuse_to_start(errors: &[String]) {
    for line in refusal(errors) {
        tracing::error!("{line}");
    }
}

/// Spawn a watchdog task that monitors the scheduler heartbeat.
/// On stall detection, cancels the daemon's CancellationToken to trigger a clean
/// shutdown. The process supervisor (launchd, systemd, etc.) handles restart.
/// Returns None if watchdog is not configured.
fn spawn_watchdog(
    config: &Config,
    heartbeat: Arc<AtomicU64>,
    cancel: CancellationToken,
) -> Option<tokio::task::JoinHandle<()>> {
    let check_interval = config.daemon().watchdog_interval_duration()?;
    // An interval has a threshold (its own, or 3x); `Config` refuses a
    // threshold without one.
    let threshold = config.daemon().watchdog_threshold_duration()?;

    info!(
        "Watchdog enabled: checking every {}, threshold {}",
        libbeachcomber::render::duration(check_interval),
        libbeachcomber::render::duration(threshold)
    );

    Some(tokio::spawn(async move {
        let mut tick = tokio::time::interval(check_interval);
        let mut last_seen_beat: u64 = heartbeat.load(Ordering::Relaxed);
        let mut stale_since: Option<tokio::time::Instant> = None;

        loop {
            tick.tick().await;
            let current_beat = heartbeat.load(Ordering::Relaxed);

            if current_beat != last_seen_beat {
                last_seen_beat = current_beat;
                stale_since = None;
            } else {
                let stale_start = *stale_since.get_or_insert(tokio::time::Instant::now());
                let stale_duration = stale_start.elapsed();

                if stale_duration >= threshold {
                    warn!(
                        "Watchdog: scheduler heartbeat stale for {:?} (threshold {:?}), triggering shutdown",
                        stale_duration, threshold
                    );
                    cancel.cancel();
                    break;
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a client asks before it spawns is what the daemon's own load
    /// finds: an error that names no file, which only refuses, is in it
    /// whether the file-level pass or the provider load found it.
    #[test]
    fn a_client_sees_the_refusal_the_daemons_load_makes() {
        crate::config::excise::allow_fallback();
        let mut config = Config::from_toml("[client.providers.t]\ntemplate.ok = \"{{ 'x' }}\"\n");
        assert!(refusals(&config).is_empty());
        config.excise(&["config: found only by the provider load".to_string()]);
        assert_eq!(
            refusals(&config),
            ["config: found only by the provider load"]
        );
    }

    /// No runtime but the signal thread's own exists here, as none is left
    /// for it in a daemon whose workers are stuck. nextest gives each test its
    /// own process, so the signal reaches only this one.
    #[test]
    fn a_stop_signal_is_heard_with_no_worker_running_and_then_overruns() {
        let cancel = CancellationToken::new();
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_signal_thread(
            cancel.clone(),
            std::time::Duration::from_millis(10),
            move || tx.send(()).unwrap(),
        )
        .unwrap();
        // SAFETY: raise has no preconditions; the signal thread handles it.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("the overrun runs");
        assert!(cancel.is_cancelled());
    }

    /// A scheduler that takes nothing and never ends does not keep the daemon
    /// from stopping: this wait, unbounded, is what SIGTERM got stuck on.
    #[tokio::test(start_paused = true)]
    async fn a_wedged_scheduler_does_not_hold_the_daemons_stop() {
        let (tx, _never_drained) = tokio::sync::mpsc::channel(1);
        let handle = crate::scheduler::SchedulerHandle::new(tx);
        handle.send(SchedulerMessage::Shutdown).await;
        let wedged = tokio::spawn(std::future::pending());
        assert!(!stop_scheduler(&handle, wedged).await);
    }

    #[tokio::test]
    async fn a_scheduler_that_ends_stops_the_daemon_at_once() {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let handle = crate::scheduler::SchedulerHandle::new(tx);
        assert!(stop_scheduler(&handle, tokio::spawn(async {})).await);
    }
}
