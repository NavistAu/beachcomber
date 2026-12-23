//! Collect-N backfill merger, live event/log multiplex worker, exponential-backoff
//! reconnect loop, and passive `_` theme hot-reload.

use crate::entry::{TailEntry, flatten_event};
use crate::filter::FilterSet;
use crate::tailer::{LogCursor, LogTailer, backfill_log, spawn_log_watcher};
use crate::theme::{TailTheme, TerminalCaps, ThemeMode, load_passive_theme};
use libbeachcomber::protocol::{DaemonEvent, EventKind};
use libbeachcomber::{
    Client, ClientConfig, CombError, EventStream, EventStreamShutdown, EventsOptions,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default poll fallback interval alongside `notify` log watching.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Default initial reconnect delay after a socket drop.
pub const DEFAULT_RECONNECT_INITIAL: Duration = Duration::from_millis(100);
/// Default maximum reconnect backoff delay.
pub const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Connection status reported to streaming CLI or TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Live,
    LogOnly,
    Disconnected,
}

/// Events produced by the background worker for both streaming mode and TUI.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Snapshot(Vec<TailEntry>),
    Entry(TailEntry),
    Status {
        state: ConnectionState,
        detail: Option<String>,
    },
    Theme(TailTheme),
    ReplayDone,
}

/// Configuration for [`collect_snapshot`] and [`spawn_worker`].
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub socket: PathBuf,
    pub log_file: PathBuf,
    pub cwd: Option<String>,
    pub lines: usize,
    pub max_scan_bytes: u64,
    pub filter: FilterSet,
    pub follow: bool,
    pub theme_caps: TerminalCaps,
    pub theme_override: Option<ThemeMode>,
    pub poll_interval: Duration,
    pub reconnect_initial: Duration,
    pub reconnect_max: Duration,
}

/// Merged initial backfill snapshot plus handoff cursors for live follow.
#[derive(Debug, Clone)]
pub struct SnapshotBundle {
    pub entries: Vec<TailEntry>,
    pub log_cursor: LogCursor,
    pub last_log_ts: Option<u64>,
    pub connection: ConnectionState,
    pub daemon_id: Option<String>,
    pub last_generation: Option<u64>,
    pub disconnect_reason: Option<String>,
    pub truncated_by_scan_cap: bool,
}

type ActiveStream = Arc<Mutex<Option<EventStreamShutdown>>>;

fn clear_active_stream(active: &ActiveStream) {
    let prev = active.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(handle) = prev {
        handle.shutdown();
    }
}

fn install_active_stream(
    active: &ActiveStream,
    stop: &AtomicBool,
    handle: Option<EventStreamShutdown>,
) -> bool {
    let mut guard = active.lock().unwrap_or_else(|e| e.into_inner());
    if stop.load(Ordering::Relaxed) {
        drop(guard);
        if let Some(handle) = handle {
            handle.shutdown();
        }
        return false;
    }
    let prev = std::mem::replace(&mut *guard, handle);
    drop(guard);
    if let Some(handle) = prev {
        handle.shutdown();
    }
    true
}

struct ActiveStreamGuard(ActiveStream);

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        clear_active_stream(&self.0);
    }
}

/// Handle controlling a spawned worker thread.
pub struct WorkerHandle {
    stop: Arc<AtomicBool>,
    active_stream: ActiveStream,
    wake_tx: mpsc::Sender<Wake>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    /// Request cooperative shutdown of the worker thread.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        clear_active_stream(&self.active_stream);
        let _ = self.wake_tx.send(Wake::Stop);
    }

    /// Signal stop and wait for the main worker thread to exit.
    pub fn join(mut self) {
        self.stop();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Wake {
    Event {
        conn_id: u64,
        event: DaemonEvent,
    },
    StreamClosed {
        conn_id: u64,
        reason: Option<String>,
    },
    LogChanged,
    Theme(Box<TailTheme>),
    Stop,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn build_passive_client(cfg: &WorkerConfig) -> Client {
    Client::with_config(ClientConfig {
        timeout: Duration::from_millis(500),
        auto_start: false,
        exec: false,
    })
    .with_connect_timeout(Duration::ZERO)
    .with_socket_path(cfg.socket.clone())
}

/// Deterministically merge `≤ N` matching log entries and `≤ N` matching event
/// entries by `(at_ms, source_rank, sequence_no)` and trim to the newest `limit`.
pub fn merge_and_trim(
    log_entries: Vec<TailEntry>,
    event_entries: Vec<TailEntry>,
    limit: usize,
) -> Vec<TailEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut keyed: Vec<((u64, u8, usize), TailEntry)> =
        Vec::with_capacity(log_entries.len().saturating_add(event_entries.len()));
    for (idx, e) in log_entries.into_iter().enumerate() {
        keyed.push(((e.at_ms, 0, idx), e));
    }
    for (idx, e) in event_entries.into_iter().enumerate() {
        keyed.push(((e.at_ms, 1, idx), e));
    }
    keyed.sort_by_key(|(k, _)| *k);
    let len = keyed.len();
    let skip = len.saturating_sub(limit);
    keyed.into_iter().skip(skip).map(|(_, e)| e).collect()
}

fn is_theme_trigger(ev: &DaemonEvent) -> bool {
    ev.provider.as_deref() == Some("_") || matches!(ev.kind, EventKind::Reload | EventKind::Resync)
}

struct InitialEvents {
    stream: Option<EventStream>,
    events: Vec<TailEntry>,
    daemon_id: Option<String>,
    last_generation: Option<u64>,
    saw_theme_trigger: bool,
    error: Option<String>,
}

fn collect_initial_events(
    client: &Client,
    filter: &FilterSet,
    limit: usize,
    recv_ts: u64,
    keep_stream: bool,
) -> InitialEvents {
    let mut stream = match client.events_with_options(EventsOptions {
        detail: true,
        recent: Some(usize::MAX),
        since_generation: None,
    }) {
        Ok(s) => s,
        Err(err) => {
            return InitialEvents {
                stream: None,
                events: Vec::new(),
                daemon_id: None,
                last_generation: None,
                saw_theme_trigger: false,
                error: Some(err.to_string()),
            };
        }
    };

    let mut events = Vec::new();
    let mut daemon_id: Option<String> = None;
    let mut last_generation: Option<u64> = None;
    let mut saw_theme_trigger = false;
    let mut stream_alive = true;

    loop {
        match stream.next_event() {
            Ok(Some(ev)) => {
                if is_theme_trigger(&ev) {
                    saw_theme_trigger = true;
                }
                match ev.kind {
                    EventKind::Connected => {
                        daemon_id = ev.daemon_id.clone();
                        // Older daemons omit `daemon_id` and never emit `ReplayDone`.
                        if ev.daemon_id.is_none() && ev.watermark.is_none() {
                            last_generation = Some(ev.generation);
                            break;
                        }
                    }
                    EventKind::ReplayDone => {
                        if let Some(id) = ev.daemon_id {
                            daemon_id = Some(id);
                        }
                        let wm = ev.watermark.unwrap_or(ev.generation);
                        last_generation = Some(last_generation.map_or(wm, |g| g.max(wm)));
                        break;
                    }
                    EventKind::Resync => {
                        saw_theme_trigger = true;
                    }
                    _ => {
                        last_generation =
                            Some(last_generation.map_or(ev.generation, |g| g.max(ev.generation)));
                        for entry in flatten_event(&ev, recv_ts) {
                            if filter.matches(&entry) {
                                events.push(entry);
                            }
                        }
                    }
                }
            }
            Ok(None) | Err(_) => {
                stream_alive = false;
                break;
            }
        }
    }

    if limit > 0 && events.len() > limit {
        events.drain(..events.len() - limit);
    } else if limit == 0 {
        events.clear();
    }

    InitialEvents {
        stream: (keep_stream && stream_alive).then_some(stream),
        events,
        daemon_id,
        last_generation,
        saw_theme_trigger,
        error: None,
    }
}

/// Collect and merge the initial bounded snapshot (`<= cfg.lines` matching entries)
/// from both the daemon event ring and `daemon.log` without ever auto-starting the daemon.
pub fn collect_snapshot(cfg: &WorkerConfig, recv_ts: u64) -> SnapshotBundle {
    let client = build_passive_client(cfg);
    let init = if cfg.filter.logs_only {
        InitialEvents {
            stream: None,
            events: Vec::new(),
            daemon_id: None,
            last_generation: None,
            saw_theme_trigger: false,
            error: None,
        }
    } else {
        collect_initial_events(&client, &cfg.filter, cfg.lines, recv_ts, false)
    };

    let log_res = if cfg.filter.events_only {
        Default::default()
    } else {
        backfill_log(
            &cfg.log_file,
            cfg.lines,
            cfg.max_scan_bytes,
            &cfg.filter,
            recv_ts,
        )
    };

    let log_exists = cfg.log_file.exists();
    let connection = if !cfg.filter.logs_only && init.error.is_none() {
        ConnectionState::Live
    } else if log_exists {
        ConnectionState::LogOnly
    } else {
        ConnectionState::Disconnected
    };

    let entries = merge_and_trim(log_res.entries, init.events, cfg.lines);
    SnapshotBundle {
        entries,
        log_cursor: log_res.cursor,
        last_log_ts: log_res.last_ts,
        connection,
        daemon_id: init.daemon_id,
        last_generation: init.last_generation,
        disconnect_reason: init.error,
        truncated_by_scan_cap: log_res.truncated_by_scan_cap,
    }
}

/// Spawn the background worker performing collect-N backfill, live follow
/// multiplexing, exponential-backoff reconnect, and passive `_` theme refresh.
pub fn spawn_worker(cfg: WorkerConfig) -> (mpsc::Receiver<WorkerEvent>, WorkerHandle) {
    let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
    let (wake_tx, wake_rx) = mpsc::channel::<Wake>();
    let stop = Arc::new(AtomicBool::new(false));
    let active_stream: ActiveStream = Arc::new(Mutex::new(None));
    let stop_worker = Arc::clone(&stop);
    let active_worker = Arc::clone(&active_stream);
    let wake_tx_worker = wake_tx.clone();

    let join = thread::Builder::new()
        .name("comb-tail-worker".into())
        .spawn(move || {
            worker_main(
                cfg,
                stop_worker,
                active_worker,
                wake_tx_worker,
                wake_rx,
                ev_tx,
            );
        })
        .expect("spawn comb-tail worker");

    (
        ev_rx,
        WorkerHandle {
            stop,
            active_stream,
            wake_tx,
            join: Some(join),
        },
    )
}

fn spawn_theme_refresher(
    cfg: &WorkerConfig,
    stop: Arc<AtomicBool>,
    wake_tx: mpsc::Sender<Wake>,
) -> mpsc::SyncSender<()> {
    let (trigger_tx, trigger_rx) = mpsc::sync_channel::<()>(1);
    let socket = cfg.socket.clone();
    let cwd = cfg.cwd.clone();
    let caps = cfg.theme_caps;
    let mode_override = cfg.theme_override.clone();

    let _ = thread::Builder::new()
        .name("comb-tail-theme".into())
        .spawn(move || {
            while trigger_rx.recv().is_ok() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let theme =
                    load_passive_theme(&socket, cwd.as_deref(), caps, mode_override.as_ref());
                if wake_tx.send(Wake::Theme(Box::new(theme))).is_err() {
                    return;
                }
            }
        });

    trigger_tx
}

fn spawn_event_reader(stream: EventStream, conn_id: u64, wake_tx: mpsc::Sender<Wake>) {
    let _ = thread::Builder::new()
        .name("comb-tail-events".into())
        .spawn(move || read_events_loop(stream, conn_id, wake_tx));
}

fn read_events_loop(mut stream: EventStream, conn_id: u64, wake_tx: mpsc::Sender<Wake>) {
    loop {
        match stream.next_event() {
            Ok(Some(event)) => {
                if wake_tx.send(Wake::Event { conn_id, event }).is_err() {
                    return;
                }
            }
            Ok(None) => {
                let _ = wake_tx.send(Wake::StreamClosed {
                    conn_id,
                    reason: Some("daemon closed event stream".into()),
                });
                return;
            }
            Err(err) => {
                let _ = wake_tx.send(Wake::StreamClosed {
                    conn_id,
                    reason: Some(err.to_string()),
                });
                return;
            }
        }
    }
}

fn open_reconnect_stream(
    client: &Client,
    since_generation: Option<u64>,
) -> Result<EventStream, CombError> {
    client.events_with_options(EventsOptions {
        detail: true,
        recent: Some(usize::MAX),
        since_generation,
    })
}

fn send_filtered_status(
    ev_tx: &mpsc::Sender<WorkerEvent>,
    filter: &FilterSet,
    at_ms: u64,
    message: impl Into<String>,
) -> bool {
    let entry = TailEntry::status(at_ms, message);
    if filter.matches(&entry) {
        return ev_tx.send(WorkerEvent::Entry(entry)).is_ok();
    }
    true
}

fn emit_eviction_gap(
    ev_tx: &mpsc::Sender<WorkerEvent>,
    filter: &FilterSet,
    dedup_floor: Option<u64>,
    event: &DaemonEvent,
) -> Result<bool, ()> {
    if filter.logs_only {
        return Ok(false);
    }
    let Some(prev) = dedup_floor else {
        return Ok(false);
    };
    let Some(oldest) = event.oldest_retained_gen else {
        return Ok(false);
    };
    if oldest <= prev.saturating_add(1) {
        return Ok(false);
    }
    if !send_filtered_status(
        ev_tx,
        filter,
        event.at_ms.unwrap_or_else(now_ms),
        format!(
            "[gap: events {}..{oldest} evicted before reconnect]",
            prev.saturating_add(1)
        ),
    ) {
        return Err(());
    }
    Ok(true)
}

fn worker_main(
    cfg: WorkerConfig,
    stop: Arc<AtomicBool>,
    active_stream: ActiveStream,
    wake_tx: mpsc::Sender<Wake>,
    wake_rx: mpsc::Receiver<Wake>,
    ev_tx: mpsc::Sender<WorkerEvent>,
) {
    let _active_guard = ActiveStreamGuard(Arc::clone(&active_stream));
    let recv_ts = now_ms();
    let client = build_passive_client(&cfg);

    // Phase 1: open events stream first (when following or not --logs) so no writes
    // fall between backfill and live streaming.
    let need_events = cfg.follow || !cfg.filter.logs_only;
    let init = if need_events {
        collect_initial_events(&client, &cfg.filter, cfg.lines, recv_ts, cfg.follow)
    } else {
        InitialEvents {
            stream: None,
            events: Vec::new(),
            daemon_id: None,
            last_generation: None,
            saw_theme_trigger: false,
            error: None,
        }
    };
    let initial_stream = init.stream;
    let event_entries = init.events;
    let mut daemon_id = init.daemon_id;
    let mut last_generation = init.last_generation;
    let theme_dirty = init.saw_theme_trigger;
    let err_opt = init.error;

    let log_res = if cfg.filter.events_only {
        Default::default()
    } else {
        backfill_log(
            &cfg.log_file,
            cfg.lines,
            cfg.max_scan_bytes,
            &cfg.filter,
            recv_ts,
        )
    };

    let initial_conn = if initial_stream.is_some() || (!cfg.filter.logs_only && err_opt.is_none()) {
        ConnectionState::Live
    } else if cfg.log_file.exists() {
        ConnectionState::LogOnly
    } else {
        ConnectionState::Disconnected
    };

    let _ = ev_tx.send(WorkerEvent::Status {
        state: initial_conn,
        detail: err_opt.clone(),
    });

    let merged = merge_and_trim(log_res.entries, event_entries, cfg.lines);
    if ev_tx.send(WorkerEvent::Snapshot(merged)).is_err() {
        return;
    }

    if !cfg.follow {
        let _ = ev_tx.send(WorkerEvent::ReplayDone);
        return;
    }

    // Phase 2: live follow multiplex.
    let theme_trigger = spawn_theme_refresher(&cfg, Arc::clone(&stop), wake_tx.clone());
    if theme_dirty {
        let _ = theme_trigger.try_send(());
    }

    let mut log_tailer = (!cfg.filter.events_only)
        .then(|| LogTailer::open(cfg.log_file.clone(), log_res.cursor, log_res.last_ts));

    let _log_watcher = if !cfg.filter.events_only {
        spawn_log_watcher(&cfg.log_file).map(|(watcher, rx)| {
            let log_wake_tx = wake_tx.clone();
            let stop_log = Arc::clone(&stop);
            let _ = thread::Builder::new()
                .name("comb-tail-log-watch".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        if stop_log.load(Ordering::Relaxed) {
                            return;
                        }
                        if log_wake_tx.send(Wake::LogChanged).is_err() {
                            return;
                        }
                    }
                });
            watcher
        })
    } else {
        None
    };

    let mut current_conn_id: u64 = 0;
    let mut connected = false;
    let mut is_reconnect = false;
    let mut dedup_floor: Option<u64> = None;
    let mut emitted_gap = false;
    let mut backoff = cfg.reconnect_initial;
    let mut next_reconnect_at: Option<Instant> = None;

    if let Some(stream) = initial_stream {
        let shutdown = stream.shutdown_handle().ok();
        if install_active_stream(&active_stream, &stop, shutdown) {
            current_conn_id = current_conn_id.wrapping_add(1);
            connected = true;
            spawn_event_reader(stream, current_conn_id, wake_tx.clone());
        } else {
            return;
        }
    } else if !cfg.filter.events_only || need_events {
        next_reconnect_at = Some(Instant::now() + backoff);
    }

    let mut next_log_poll = Instant::now() + cfg.poll_interval;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        let now = Instant::now();
        let next_deadline = [
            log_tailer.as_ref().map(|_| next_log_poll),
            next_reconnect_at,
        ]
        .into_iter()
        .flatten()
        .min();

        let wake = match next_deadline {
            Some(deadline) => wake_rx.recv_timeout(deadline.saturating_duration_since(now)),
            None => wake_rx
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };

        match wake {
            Ok(Wake::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,

            Ok(Wake::Theme(theme)) => {
                if ev_tx.send(WorkerEvent::Theme(*theme)).is_err() {
                    return;
                }
            }

            Ok(Wake::LogChanged) => {
                if let Some(tailer) = log_tailer.as_mut() {
                    let ts = now_ms();
                    for entry in tailer.poll(ts) {
                        if cfg.filter.matches(&entry)
                            && ev_tx.send(WorkerEvent::Entry(entry)).is_err()
                        {
                            return;
                        }
                    }
                }
            }

            Ok(Wake::Event { conn_id, event }) if conn_id == current_conn_id => {
                // ALWAYS intercept `_` / `Reload` / `Resync` BEFORE display filters hide `_`.
                if is_theme_trigger(&event) {
                    let _ = theme_trigger.try_send(());
                }

                match event.kind {
                    EventKind::Connected => {
                        if let Some(new_id) = event.daemon_id.clone() {
                            if let Some(old_id) = &daemon_id
                                && old_id != &new_id
                            {
                                // Daemon restarted: reset generation cursor and reconnect cleanly
                                // with `since_generation: None` so new generation 1..=N events are not suppressed.
                                daemon_id = Some(new_id);
                                last_generation = None;
                                dedup_floor = None;
                                emitted_gap = true;
                                clear_active_stream(&active_stream);
                                if !cfg.filter.logs_only
                                    && !send_filtered_status(
                                        &ev_tx,
                                        &cfg.filter,
                                        event.at_ms.unwrap_or_else(now_ms),
                                        "[gap: daemon restarted; cursor reset]",
                                    )
                                {
                                    return;
                                }
                                current_conn_id = current_conn_id.wrapping_add(1);
                                connected = false;
                                is_reconnect = true;
                                next_reconnect_at = Some(Instant::now());
                                continue;
                            }
                            daemon_id = Some(new_id);
                            if is_reconnect && !emitted_gap {
                                match emit_eviction_gap(&ev_tx, &cfg.filter, dedup_floor, &event) {
                                    Ok(true) => emitted_gap = true,
                                    Ok(false) => {}
                                    Err(()) => return,
                                }
                            }
                        } else if event.watermark.is_none() && is_reconnect {
                            // Older daemon plain stream emits no ReplayDone.
                            is_reconnect = false;
                            emitted_gap = false;
                            backoff = cfg.reconnect_initial;
                            let _ = theme_trigger.try_send(());
                            let _ = ev_tx.send(WorkerEvent::Status {
                                state: ConnectionState::Live,
                                detail: Some("reconnected".into()),
                            });
                        }
                    }

                    EventKind::Resync => {
                        if !cfg.filter.logs_only && (!is_reconnect || !emitted_gap) {
                            if is_reconnect {
                                emitted_gap = true;
                            }
                            let detail =
                                event.summary.as_deref().unwrap_or("event stream resynced");
                            if !send_filtered_status(
                                &ev_tx,
                                &cfg.filter,
                                event.at_ms.unwrap_or_else(now_ms),
                                format!("[gap: {detail}]"),
                            ) {
                                return;
                            }
                        }
                    }

                    EventKind::ReplayDone => {
                        if is_reconnect {
                            if !emitted_gap
                                && emit_eviction_gap(&ev_tx, &cfg.filter, dedup_floor, &event)
                                    .is_err()
                            {
                                return;
                            }
                            is_reconnect = false;
                            emitted_gap = false;
                            dedup_floor = None;
                            backoff = cfg.reconnect_initial;
                            let _ = theme_trigger.try_send(());
                            let _ = ev_tx.send(WorkerEvent::Status {
                                state: ConnectionState::Live,
                                detail: Some("reconnected".into()),
                            });
                        }
                        let wm = event.watermark.unwrap_or(event.generation);
                        last_generation = Some(last_generation.map_or(wm, |g| g.max(wm)));
                    }

                    _ => {
                        if is_reconnect
                            && dedup_floor.is_some_and(|floor| event.generation <= floor)
                        {
                            continue;
                        }
                        last_generation = Some(
                            last_generation.map_or(event.generation, |g| g.max(event.generation)),
                        );
                        if !cfg.filter.logs_only {
                            let ts = now_ms();
                            for entry in flatten_event(&event, ts) {
                                if cfg.filter.matches(&entry)
                                    && ev_tx.send(WorkerEvent::Entry(entry)).is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            Ok(Wake::StreamClosed { conn_id, reason }) if conn_id == current_conn_id => {
                clear_active_stream(&active_stream);
                if connected {
                    connected = false;
                    let state = if cfg.log_file.exists() && !cfg.filter.events_only {
                        ConnectionState::LogOnly
                    } else {
                        ConnectionState::Disconnected
                    };
                    if ev_tx
                        .send(WorkerEvent::Status {
                            state,
                            detail: reason,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                next_reconnect_at = Some(Instant::now() + backoff);
                backoff = (backoff.saturating_mul(2)).min(cfg.reconnect_max);
            }

            Ok(Wake::Event { .. } | Wake::StreamClosed { .. }) => {
                // Stale event from a superseded connection; ignore.
            }

            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        let now = Instant::now();

        if let Some(tailer) = log_tailer.as_mut()
            && now >= next_log_poll
        {
            next_log_poll = now + cfg.poll_interval;
            let ts = now_ms();
            for entry in tailer.poll(ts) {
                if cfg.filter.matches(&entry) && ev_tx.send(WorkerEvent::Entry(entry)).is_err() {
                    return;
                }
            }
        }

        if let Some(reconnect_at) = next_reconnect_at
            && now >= reconnect_at
        {
            next_reconnect_at = None;
            let since = last_generation;
            match open_reconnect_stream(&client, since) {
                Ok(stream) => {
                    let shutdown = stream.shutdown_handle().ok();
                    if install_active_stream(&active_stream, &stop, shutdown) {
                        current_conn_id = current_conn_id.wrapping_add(1);
                        connected = true;
                        is_reconnect = true;
                        dedup_floor = since;
                        emitted_gap = false;
                        spawn_event_reader(stream, current_conn_id, wake_tx.clone());
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    next_reconnect_at = Some(Instant::now() + backoff);
                    backoff = (backoff.saturating_mul(2)).min(cfg.reconnect_max);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::AtomicUsize;

    fn test_config(socket: PathBuf, log_file: PathBuf, follow: bool) -> WorkerConfig {
        WorkerConfig {
            socket,
            log_file,
            cwd: Some("/tmp".into()),
            lines: 50,
            max_scan_bytes: 1024 * 1024,
            filter: FilterSet {
                include_global_logs: true,
                ..Default::default()
            },
            follow,
            theme_caps: TerminalCaps::default(),
            theme_override: None,
            poll_interval: Duration::from_millis(25),
            reconnect_initial: Duration::from_millis(25),
            reconnect_max: Duration::from_millis(100),
        }
    }

    #[test]
    fn worker_intercepts_underscore_and_reload_events_for_theme_before_display_filter() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("theme-reload.sock");
        let log_path = dir.path().join("daemon.log");
        std::fs::write(&log_path, "").unwrap();

        let listener = UnixListener::bind(&sock_path).unwrap();
        let get_calls = Arc::new(AtomicUsize::new(0));
        let get_calls_srv = Arc::clone(&get_calls);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);

        let srv = thread::spawn(move || {
            let mut ev_conn = None;
            while !stop_srv.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                if stop_srv.load(Ordering::Relaxed) {
                    break;
                }
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                    match req.get("op").and_then(|v| v.as_str()) {
                        Some("hello") => {
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                            )
                            .unwrap();
                            writer.flush().unwrap();
                        }
                        Some("events") => {
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"generation":0,"kind":"connected","daemon_id":"d1","watermark":0}}}}"#
                            )
                            .unwrap();
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"generation":0,"kind":"replay_done","daemon_id":"d1","watermark":0}}}}"#
                            )
                            .unwrap();
                            // Emit a `_` write event (which FilterSet hides by default!).
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"generation":1,"kind":"write","provider":"_","at_ms":1700000000001,"changes":[{{"field":"theme","old":"dark","new":"light"}}]}}}}"#
                            )
                            .unwrap();
                            writer.flush().unwrap();
                            ev_conn = Some(writer);
                            break;
                        }
                        Some("get") => {
                            get_calls_srv.fetch_add(1, Ordering::Relaxed);
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"theme":"light"}},"age_ms":0}}"#
                            )
                            .unwrap();
                            writer.flush().unwrap();
                            break;
                        }
                        _ => break,
                    }
                }
            }
            drop(ev_conn);
        });

        let cfg = test_config(sock_path.clone(), log_path, true);
        let (rx, handle) = spawn_worker(cfg);

        let mut saw_theme_light = false;
        let mut saw_underscore_entry = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_theme_light {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    WorkerEvent::Theme(t) if t.appearance() == crate::theme::Appearance::Light => {
                        saw_theme_light = true;
                    }
                    WorkerEvent::Entry(e) if e.provider.as_deref() == Some("_") => {
                        saw_underscore_entry = true;
                    }
                    _ => {}
                }
            }
        }
        handle.join();
        stop.store(true, Ordering::Relaxed);
        let _ = std::os::unix::net::UnixStream::connect(&sock_path);
        let _ = srv.join();

        assert!(
            saw_theme_light,
            "worker must trigger passive `_` theme reload even when `_` is hidden by display filters"
        );
        assert!(
            !saw_underscore_entry,
            "FilterSet must still hide `_` from displayed timeline entries"
        );
        assert!(get_calls.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn worker_reconnects_with_since_generation_gap_marker_and_daemon_restart_reset() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("reconnect.sock");
        let log_path = dir.path().join("daemon.log");
        std::fs::write(&log_path, "").unwrap();

        let listener = UnixListener::bind(&sock_path).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let (v5_tx, v5_rx) = mpsc::channel::<()>();

        let srv = thread::spawn(move || {
            let mut conn_num = 0usize;
            let mut saw_clean_reset = false;
            while !stop_srv.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                if stop_srv.load(Ordering::Relaxed) {
                    break;
                }
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                    match req.get("op").and_then(|v| v.as_str()) {
                        Some("hello") => {
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                            )
                            .unwrap();
                            writer.flush().unwrap();
                        }
                        Some("get") => {
                            writeln!(writer, r#"{{"ok":true,"data":null}}"#).unwrap();
                            writer.flush().unwrap();
                            break;
                        }
                        Some("events") => {
                            conn_num += 1;
                            match conn_num {
                                1 => {
                                    // Initial connection: daemon d1, gen 1, then drop socket.
                                    for f in [
                                        r#"{"ok":true,"data":{"generation":1,"kind":"connected","daemon_id":"d1","watermark":1,"oldest_retained_gen":1}}"#,
                                        r#"{"ok":true,"data":{"generation":1,"kind":"write","provider":"app","at_ms":1000,"changes":[{"field":"k","new":"v1"}]}}"#,
                                        r#"{"ok":true,"data":{"generation":1,"kind":"replay_done","daemon_id":"d1","watermark":1,"oldest_retained_gen":1}}"#,
                                    ] {
                                        writeln!(writer, "{f}").unwrap();
                                    }
                                    writer.flush().unwrap();
                                }
                                2 => {
                                    // Reconnect on same daemon d1 with gap (oldest=5 > since=1+1).
                                    assert_eq!(
                                        req.get("since_generation").and_then(|v| v.as_u64()),
                                        Some(1)
                                    );
                                    for f in [
                                        r#"{"ok":true,"data":{"generation":5,"kind":"connected","daemon_id":"d1","watermark":5,"oldest_retained_gen":5}}"#,
                                        r#"{"ok":true,"data":{"generation":5,"kind":"write","provider":"app","at_ms":5000,"changes":[{"field":"k","new":"v5"}]}}"#,
                                        r#"{"ok":true,"data":{"generation":5,"kind":"replay_done","daemon_id":"d1","watermark":5,"oldest_retained_gen":5}}"#,
                                    ] {
                                        writeln!(writer, "{f}").unwrap();
                                    }
                                    writer.flush().unwrap();
                                    let _ = v5_rx.recv_timeout(Duration::from_secs(2));
                                }
                                3 => {
                                    // Daemon restarted (d2). Client must drop old cursor and reconnect without since_generation.
                                    writeln!(
                                        writer,
                                        r#"{{"ok":true,"data":{{"generation":1,"kind":"connected","daemon_id":"d2","watermark":1,"oldest_retained_gen":1}}}}"#
                                    )
                                    .unwrap();
                                    writer.flush().unwrap();
                                }
                                4 => {
                                    saw_clean_reset = req.get("since_generation").is_none();
                                    for f in [
                                        r#"{"ok":true,"data":{"generation":1,"kind":"connected","daemon_id":"d2","watermark":1,"oldest_retained_gen":1}}"#,
                                        r#"{"ok":true,"data":{"generation":1,"kind":"write","provider":"app","at_ms":9000,"changes":[{"field":"k","new":"after-restart"}]}}"#,
                                        r#"{"ok":true,"data":{"generation":1,"kind":"replay_done","daemon_id":"d2","watermark":1,"oldest_retained_gen":1}}"#,
                                    ] {
                                        writeln!(writer, "{f}").unwrap();
                                    }
                                    writer.flush().unwrap();
                                }
                                _ => {}
                            }
                            break;
                        }
                        _ => break,
                    }
                }
            }
            saw_clean_reset
        });

        let cfg = test_config(sock_path.clone(), log_path, true);
        let (rx, handle) = spawn_worker(cfg);

        let mut messages = Vec::new();
        let mut values = Vec::new();
        let mut timeline = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !values.iter().any(|v| v == "\"after-restart\"") {
            if let Ok(WorkerEvent::Entry(e)) = rx.recv_timeout(Duration::from_millis(50)) {
                if e.kind == EntryKind::Status
                    && let Some(m) = e.message
                {
                    timeline.push(m.clone());
                    messages.push(m);
                } else if let Some(new_val) = e.new {
                    let s = new_val.to_string();
                    if s == "\"v5\"" {
                        let _ = v5_tx.send(());
                    }
                    timeline.push(s.clone());
                    values.push(s);
                }
            }
        }
        handle.join();
        stop.store(true, Ordering::Relaxed);
        let _ = std::os::unix::net::UnixStream::connect(&sock_path);
        let saw_clean_reset = srv.join().unwrap();

        let eviction_gap_idx = timeline
            .iter()
            .position(|m| m.contains("[gap:") && m.contains("evicted"))
            .unwrap_or_else(|| panic!("expected eviction gap marker, got {messages:?}"));
        let v5_idx = timeline
            .iter()
            .position(|m| m == "\"v5\"")
            .unwrap_or_else(|| panic!("expected post-gap v5 write, got {timeline:?}"));
        assert!(
            eviction_gap_idx < v5_idx,
            "eviction [gap: ...] marker must precede post-gap replayed write: {timeline:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("daemon restarted")),
            "expected daemon restart gap marker, got {messages:?}"
        );
        assert!(
            saw_clean_reset,
            "restart reconnect must omit since_generation"
        );
        assert!(values.iter().any(|v| v == "\"after-restart\""));
    }

    #[test]
    fn worker_emits_gap_marker_for_every_live_resync() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("live-resync.sock");
        let log_path = dir.path().join("daemon.log");
        std::fs::write(&log_path, "").unwrap();

        let listener = UnixListener::bind(&sock_path).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);

        let srv = thread::spawn(move || {
            let mut ev_conn = None;
            while !stop_srv.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                if stop_srv.load(Ordering::Relaxed) {
                    break;
                }
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                    match req.get("op").and_then(|v| v.as_str()) {
                        Some("hello") => {
                            writeln!(
                                writer,
                                r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                            )
                            .unwrap();
                            writer.flush().unwrap();
                        }
                        Some("get") => {
                            writeln!(writer, r#"{{"ok":true,"data":null}}"#).unwrap();
                            writer.flush().unwrap();
                            break;
                        }
                        Some("events") => {
                            for f in [
                                r#"{"ok":true,"data":{"generation":0,"kind":"connected","daemon_id":"d1","watermark":0}}"#,
                                r#"{"ok":true,"data":{"generation":0,"kind":"replay_done","daemon_id":"d1","watermark":0}}"#,
                                r#"{"ok":true,"data":{"generation":1,"kind":"resync","daemon_id":"d1","summary":"first lag"}}"#,
                                r#"{"ok":true,"data":{"generation":2,"kind":"resync","daemon_id":"d1","summary":"second lag"}}"#,
                            ] {
                                writeln!(writer, "{f}").unwrap();
                            }
                            writer.flush().unwrap();
                            ev_conn = Some(writer);
                            break;
                        }
                        _ => break,
                    }
                }
            }
            drop(ev_conn);
        });

        let cfg = test_config(sock_path.clone(), log_path, true);
        let (rx, handle) = spawn_worker(cfg);

        let mut gaps = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && gaps.len() < 2 {
            if let Ok(WorkerEvent::Entry(e)) = rx.recv_timeout(Duration::from_millis(50))
                && e.kind == EntryKind::Status
                && let Some(m) = e.message
            {
                gaps.push(m);
            }
        }
        handle.join();
        stop.store(true, Ordering::Relaxed);
        let _ = std::os::unix::net::UnixStream::connect(&sock_path);
        let _ = srv.join();

        assert_eq!(
            gaps,
            vec!["[gap: first lag]", "[gap: second lag]"],
            "consecutive live Resync events must each emit a gap marker"
        );
    }
}
