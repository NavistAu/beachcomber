//! Background daemon worker: passive `events()` subscription, 2.2 polling
//! fallback, debounced snapshot + active-chain `layers()` refresh, passive
//! `:template` rendering, lazy `:stats`/`history()` detail fetch, and 1s
//! reconnect loop.

use crate::app::{ConnectionMode, DetailData, RowKey, Snapshot, WorkerCmd, WorkerMsg, row_key};
use crate::rows::{
    LayerRecord, address_chain, extract_layer_stack, flatten_rows, mark_shadowed, row_base,
    row_facet,
};
use beachcomber::trust::{
    Decision, How, Registry,
    ui::{ReviewItem, Staged, apply_review_decisions},
};
use libbeachcomber::protocol::{CacheRow, EventKind, FailureSnapshot, PendingTrustItem, RowKind};
use libbeachcomber::resolve::{Inputs, Slot, resolve_traced};
use libbeachcomber::{
    Client, ClientConfig, CombError, DaemonEvent, EventStream, HistoryOptions, IntrospectResponse,
    IntrospectSubject, Session, Wait,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TEMPLATE_FACET: &str = ":template";
const PRODUCT_SOURCE: &str = "product";
const MEMO_SOURCE: &str = "memo";
const DEFAULT_HISTORY_LIMIT: u64 = 50;

/// Configuration for the background daemon worker.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub socket_path: Option<PathBuf>,
    pub timeout: Duration,
    pub interval: Duration,
    pub template_interval: Duration,
    pub debounce: Duration,
    pub no_exec: bool,
    pub cwd: Option<String>,
    pub depth: usize,
    pub reconnect_delay: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            socket_path: None,
            timeout: Duration::from_millis(500),
            interval: Duration::from_secs(2),
            template_interval: Duration::from_secs(5),
            debounce: Duration::from_millis(100),
            no_exec: false,
            cwd: std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
            depth: 0,
            reconnect_delay: Duration::from_secs(1),
        }
    }
}

/// Outcome of negotiating the daemon connection mode from `events()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeNegotiation {
    pub mode: ConnectionMode,
    pub auto_templates: bool,
}

/// Build the [`ClientConfig`] used by the worker.
///
/// Always sets `auto_start: false` so `comb-ui` never spawns a daemon on its
/// own; instead it opens into `[disconnected]` and retries every 1s.
pub fn build_client_config(timeout: Duration, no_exec: bool) -> ClientConfig {
    ClientConfig {
        timeout,
        auto_start: false,
        exec: !no_exec,
    }
}

/// Build a [`Client`] configured for passive `comb-ui` operation (never auto-starts).
pub fn build_client(cfg: &WorkerConfig) -> Client {
    let client = Client::with_config(build_client_config(cfg.timeout, cfg.no_exec))
        .with_connect_timeout(Duration::ZERO);
    match &cfg.socket_path {
        Some(path) => client.with_socket_path(path.clone()),
        None => client,
    }
}

/// Returns `true` when `err` indicates the daemon does not support `{"op":"events"}`
/// (e.g., a protocol 2.2 daemon).
pub fn is_unsupported_events_error(err: &CombError) -> bool {
    match err {
        CombError::ServerError(msg) => {
            let lower = msg.to_lowercase();
            lower.contains("unknown variant")
                || lower.contains("unknown op")
                || lower.contains("unsupported")
        }
        _ => false,
    }
}

/// Negotiate [`ConnectionMode`] and automatic `:template` rendering from the
/// initial `events` stream result.
pub fn negotiate_mode_from_events_result<'a>(
    result: Result<&DaemonEvent, &'a CombError>,
) -> Result<ModeNegotiation, &'a CombError> {
    match result {
        Ok(_) => Ok(ModeNegotiation {
            mode: ConnectionMode::Live,
            auto_templates: true,
        }),
        Err(err) if is_unsupported_events_error(err) => Ok(ModeNegotiation {
            mode: ConnectionMode::Polling,
            auto_templates: false,
        }),
        Err(err) => Err(err),
    }
}

#[derive(Debug)]
enum Wake {
    Cmd(WorkerCmd),
    Event(u64, DaemonEvent),
    StreamClosed(u64, Option<String>),
}

/// Drop `Event` and `StreamClosed` wakes from stale `comb-ui-events` reader
/// threads belonging to an earlier connection (`conn_id != current_conn_id`).
fn filter_stream_wake(current_conn_id: u64, wake: Wake) -> Option<Wake> {
    match wake {
        Wake::Event(conn_id, _) | Wake::StreamClosed(conn_id, _) if conn_id != current_conn_id => {
            None
        }
        other => Some(other),
    }
}

/// Spawn the background daemon worker thread.
pub fn spawn_worker(cfg: WorkerConfig) -> (mpsc::Sender<WorkerCmd>, mpsc::Receiver<WorkerMsg>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (msg_tx, msg_rx) = mpsc::channel::<WorkerMsg>();
    let (wake_tx, wake_rx) = mpsc::channel::<Wake>();

    // Forward UI commands into the unified worker wake channel.
    let cmd_wake_tx = wake_tx.clone();
    std::thread::Builder::new()
        .name("comb-ui-cmd-fwd".into())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                let is_shutdown = matches!(cmd, WorkerCmd::Shutdown);
                if cmd_wake_tx.send(Wake::Cmd(cmd)).is_err() || is_shutdown {
                    break;
                }
            }
            let _ = cmd_wake_tx.send(Wake::Cmd(WorkerCmd::Shutdown));
        })
        .expect("spawn comb-ui command forwarder");

    std::thread::Builder::new()
        .name("comb-ui-worker".into())
        .spawn(move || worker_main(cfg, wake_tx, wake_rx, msg_tx))
        .expect("spawn comb-ui worker");

    (cmd_tx, msg_rx)
}

fn worker_main(
    mut cfg: WorkerConfig,
    wake_tx: mpsc::Sender<Wake>,
    wake_rx: mpsc::Receiver<Wake>,
    msg_tx: mpsc::Sender<WorkerMsg>,
) {
    let mut disconnected_reported = false;
    let mut next_conn_id: u64 = 0;

    loop {
        let client = build_client(&cfg);
        let mut session = match client.session() {
            Ok(s) => s,
            Err(err) => {
                if !disconnected_reported {
                    if msg_tx
                        .send(WorkerMsg::Disconnected {
                            reason: Some(err.to_string()),
                        })
                        .is_err()
                    {
                        return;
                    }
                    disconnected_reported = true;
                }
                if !wait_reconnect(&mut cfg, &wake_rx) {
                    return;
                }
                continue;
            }
        };

        let hello = session.hello().ok();

        // Attempt to open the passive event stream (`{"op":"events"}`).
        let (negotiation, live_stream) = match open_event_stream(&client) {
            Ok((neg, stream)) => (neg, stream),
            Err(err) => {
                if !disconnected_reported {
                    if msg_tx
                        .send(WorkerMsg::Disconnected {
                            reason: Some(err.to_string()),
                        })
                        .is_err()
                    {
                        return;
                    }
                    disconnected_reported = true;
                }
                if !wait_reconnect(&mut cfg, &wake_rx) {
                    return;
                }
                continue;
            }
        };

        if msg_tx
            .send(WorkerMsg::Connected {
                mode: negotiation.mode,
                hello,
                auto_templates: negotiation.auto_templates,
            })
            .is_err()
        {
            return;
        }

        next_conn_id = next_conn_id.wrapping_add(1);
        let current_conn_id = next_conn_id;

        // If live mode, hand the event stream to a reader thread feeding `wake_tx`.
        if let Some(stream) = live_stream {
            let ev_wake_tx = wake_tx.clone();
            let _ = std::thread::Builder::new()
                .name("comb-ui-events".into())
                .spawn(move || read_events_loop(stream, current_conn_id, ev_wake_tx));
        }

        let mut cached_config_errors = Vec::new();

        // Initial snapshot on connect.
        let mut last_raw_rows =
            match fetch_snapshot(&mut session, &cfg, true, &mut cached_config_errors) {
                Ok((snap, raw_rows)) => {
                    if msg_tx.send(WorkerMsg::Snapshot(snap)).is_err() {
                        return;
                    }
                    raw_rows
                }
                Err(err) => {
                    let _ = msg_tx.send(WorkerMsg::Disconnected {
                        reason: Some(err.to_string()),
                    });
                    disconnected_reported = true;
                    if !wait_reconnect(&mut cfg, &wake_rx) {
                        return;
                    }
                    continue;
                }
            };

        // Startup passive `:template` rendering (only when auto_templates is enabled).
        if negotiation.auto_templates {
            let rendered = render_templates(&mut session, &last_raw_rows, &cfg, true);
            if msg_tx.send(WorkerMsg::RenderedTemplates(rendered)).is_err() {
                return;
            }
        }

        let mut debounce_deadline: Option<Instant> = None;
        let mut pending_reload = false;
        let mut next_poll_at =
            (negotiation.mode == ConnectionMode::Polling).then(|| Instant::now() + cfg.interval);
        let mut next_template_at = (negotiation.auto_templates && !cfg.template_interval.is_zero())
            .then(|| Instant::now() + cfg.template_interval);

        let disconnect_reason: Option<String> = loop {
            let next_deadline = [debounce_deadline, next_poll_at, next_template_at]
                .into_iter()
                .flatten()
                .min();

            let wake_result = match next_deadline {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    wake_rx.recv_timeout(wait)
                }
                None => wake_rx
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };

            let wake_result = match wake_result {
                Ok(wake) => match filter_stream_wake(current_conn_id, wake) {
                    Some(wake) => Ok(wake),
                    None => continue,
                },
                Err(err) => Err(err),
            };

            match wake_result {
                Ok(Wake::Cmd(WorkerCmd::Shutdown)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return;
                }

                Ok(Wake::Cmd(WorkerCmd::SetCwd(new_cwd))) => {
                    cfg.cwd = new_cwd;
                    debounce_deadline = Some(Instant::now());
                }

                Ok(Wake::Cmd(WorkerCmd::ForceSnapshot)) => {
                    match fetch_snapshot(&mut session, &cfg, true, &mut cached_config_errors) {
                        Ok((snap, raw_rows)) => {
                            last_raw_rows = raw_rows;
                            if msg_tx.send(WorkerMsg::Snapshot(snap)).is_err() {
                                return;
                            }
                        }
                        Err(err) => break Some(err.to_string()),
                    }
                }

                Ok(Wake::Cmd(WorkerCmd::RenderTemplates)) => {
                    // Passive in Live mode (2.3+); non-passive on manual `R` in Polling mode (2.2).
                    // NEVER calls `write_back` / `Request::Memo`.
                    let passive = negotiation.mode == ConnectionMode::Live;
                    let rendered = render_templates(&mut session, &last_raw_rows, &cfg, passive);
                    if msg_tx.send(WorkerMsg::RenderedTemplates(rendered)).is_err() {
                        return;
                    }
                    if !session.is_open() {
                        break Some("daemon connection closed".into());
                    }
                }

                Ok(Wake::Cmd(WorkerCmd::RefreshRow { key, path })) => {
                    match session.refresh(&key, path.as_deref()) {
                        Ok(()) => {
                            let _ =
                                msg_tx.send(WorkerMsg::StatusNotice(format!("refreshed {key}")));
                            if negotiation.mode == ConnectionMode::Polling {
                                debounce_deadline = Some(Instant::now() + cfg.debounce);
                            }
                        }
                        Err(err) if is_transport_error(&err) => break Some(err.to_string()),
                        Err(err) => {
                            let _ = msg_tx.send(WorkerMsg::StatusNotice(format!(
                                "refresh {key} failed: {err}"
                            )));
                        }
                    }
                }

                Ok(Wake::Cmd(WorkerCmd::FetchDetail {
                    key,
                    provider,
                    field,
                    path,
                })) => {
                    let passive = negotiation.mode == ConnectionMode::Live;
                    let detail = fetch_detail(
                        &mut session,
                        key,
                        &provider,
                        &field,
                        path.as_deref(),
                        passive,
                    );
                    if msg_tx.send(WorkerMsg::Detail(detail)).is_err() {
                        return;
                    }
                    if !session.is_open() {
                        break Some("daemon connection closed".into());
                    }
                }

                Ok(Wake::Cmd(WorkerCmd::ApplyTrustDecisions(decisions))) => {
                    let reg_path = beachcomber::trust::registry_path();
                    match apply_trust_decisions_to_path(&reg_path, &decisions) {
                        Ok((approved, denied)) => {
                            let _ = msg_tx.send(WorkerMsg::StatusNotice(format!(
                                "trust applied: {approved} approved, {denied} denied"
                            )));
                            // Best-effort refresh for providers with approved items so sources
                            // re-evaluate promptly.
                            let mut refreshed = std::collections::HashSet::new();
                            for (item, dec) in &decisions {
                                if *dec == Decision::Approve
                                    && !item.provider.is_empty()
                                    && refreshed.insert((item.provider.clone(), item.path.clone()))
                                {
                                    let _ = session.refresh(&item.provider, item.path.as_deref());
                                }
                            }
                            match fetch_snapshot(
                                &mut session,
                                &cfg,
                                true,
                                &mut cached_config_errors,
                            ) {
                                Ok((snap, raw_rows)) => {
                                    last_raw_rows = raw_rows;
                                    if msg_tx.send(WorkerMsg::Snapshot(snap)).is_err() {
                                        return;
                                    }
                                    if negotiation.auto_templates {
                                        let rendered = render_templates(
                                            &mut session,
                                            &last_raw_rows,
                                            &cfg,
                                            true,
                                        );
                                        if msg_tx
                                            .send(WorkerMsg::RenderedTemplates(rendered))
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                Err(err) => break Some(err.to_string()),
                            }
                        }
                        Err(err) => {
                            let _ = msg_tx.send(WorkerMsg::StatusNotice(format!(
                                "trust apply failed: {err}"
                            )));
                        }
                    }
                }

                Ok(Wake::Event(_, ev)) => {
                    if ev.kind == EventKind::Reload {
                        pending_reload = true;
                    }
                    debounce_deadline.get_or_insert_with(|| Instant::now() + cfg.debounce);
                }

                Ok(Wake::StreamClosed(_, reason)) => {
                    break reason.or_else(|| Some("event stream closed".into()));
                }

                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }

            let now = Instant::now();

            if debounce_deadline.is_some_and(|d| now >= d) {
                debounce_deadline = None;
                let fetch_config = pending_reload;
                pending_reload = false;
                match fetch_snapshot(&mut session, &cfg, fetch_config, &mut cached_config_errors) {
                    Ok((snap, raw_rows)) => {
                        last_raw_rows = raw_rows;
                        if msg_tx.send(WorkerMsg::Snapshot(snap)).is_err() {
                            return;
                        }
                    }
                    Err(err) => break Some(err.to_string()),
                }
            }

            if next_poll_at.is_some_and(|d| now >= d) {
                next_poll_at = Some(now + cfg.interval);
                match fetch_snapshot(&mut session, &cfg, false, &mut cached_config_errors) {
                    Ok((snap, raw_rows)) => {
                        last_raw_rows = raw_rows;
                        if msg_tx.send(WorkerMsg::Snapshot(snap)).is_err() {
                            return;
                        }
                    }
                    Err(err) => break Some(err.to_string()),
                }
            }

            if next_template_at.is_some_and(|d| now >= d) {
                next_template_at = Some(now + cfg.template_interval);
                let rendered = render_templates(&mut session, &last_raw_rows, &cfg, true);
                if msg_tx.send(WorkerMsg::RenderedTemplates(rendered)).is_err() {
                    return;
                }
                if !session.is_open() {
                    break Some("daemon connection closed".into());
                }
            }
        };

        if msg_tx
            .send(WorkerMsg::Disconnected {
                reason: disconnect_reason,
            })
            .is_err()
        {
            return;
        }
        disconnected_reported = true;
        if !wait_reconnect(&mut cfg, &wake_rx) {
            return;
        }
    }
}

fn open_event_stream(client: &Client) -> Result<(ModeNegotiation, Option<EventStream>), CombError> {
    let mut stream = match client.events() {
        Ok(s) => s,
        Err(err) if is_unsupported_events_error(&err) => {
            return Ok((
                ModeNegotiation {
                    mode: ConnectionMode::Polling,
                    auto_templates: false,
                },
                None,
            ));
        }
        Err(err) => return Err(err),
    };

    match stream.next_event() {
        Ok(Some(ev)) => {
            let neg = negotiate_mode_from_events_result(Ok(&ev)).expect("Ok always negotiates");
            Ok((neg, Some(stream)))
        }
        Ok(None) => Err(CombError::IoError(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "event stream closed before initial connected frame",
        ))),
        Err(err) => match negotiate_mode_from_events_result(Err(&err)) {
            Ok(neg) => Ok((neg, None)),
            Err(_) => Err(err),
        },
    }
}

fn read_events_loop(mut stream: EventStream, conn_id: u64, wake_tx: mpsc::Sender<Wake>) {
    loop {
        match stream.next_event() {
            Ok(Some(ev)) => {
                if wake_tx.send(Wake::Event(conn_id, ev)).is_err() {
                    return;
                }
            }
            Ok(None) => {
                let _ = wake_tx.send(Wake::StreamClosed(
                    conn_id,
                    Some("daemon closed event stream".into()),
                ));
                return;
            }
            Err(err) => {
                let _ = wake_tx.send(Wake::StreamClosed(conn_id, Some(err.to_string())));
                return;
            }
        }
    }
}

/// Sleep for `cfg.reconnect_delay` while still servicing `Shutdown` and `SetCwd`.
/// Returns `false` if the worker should exit.
fn wait_reconnect(cfg: &mut WorkerConfig, wake_rx: &mpsc::Receiver<Wake>) -> bool {
    let deadline = Instant::now() + cfg.reconnect_delay;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        match wake_rx.recv_timeout(remaining) {
            Ok(Wake::Cmd(WorkerCmd::Shutdown)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return false;
            }
            Ok(Wake::Cmd(WorkerCmd::SetCwd(new_cwd))) => {
                cfg.cwd = new_cwd;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
        }
    }
}

fn is_transport_error(err: &CombError) -> bool {
    matches!(
        err,
        CombError::DaemonNotRunning
            | CombError::ConnectionFailed(_)
            | CombError::IoError(_)
            | CombError::Timeout
    )
}

fn fetch_snapshot(
    session: &mut Session,
    cfg: &WorkerConfig,
    fetch_config: bool,
    cached_config_errors: &mut Vec<String>,
) -> Result<(Snapshot, Vec<CacheRow>), CombError> {
    let raw_rows = session.status()?;

    let health = match session.introspect(IntrospectSubject::Daemon, None) {
        Ok(IntrospectResponse::Daemon(h)) => Some(h),
        Ok(IntrospectResponse::Other(_)) => None,
        Err(err) if is_transport_error(&err) => return Err(err),
        Err(_) => None,
    };

    if fetch_config {
        match session.introspect(IntrospectSubject::Config, None) {
            Ok(IntrospectResponse::Other(val)) => {
                *cached_config_errors = extract_config_errors(&val);
            }
            Ok(IntrospectResponse::Daemon(_)) => {}
            Err(err) if is_transport_error(&err) => return Err(err),
            Err(_) => {}
        }
    }

    let pending_trust = fetch_pending_trust(session)?;

    let mut rows = flatten_rows(raw_rows.clone(), cfg.depth);
    let layer_stacks = apply_active_chain_layers(session, &mut rows, cfg.cwd.as_deref());

    let now_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);

    Ok((
        Snapshot {
            rows,
            layer_stacks,
            health,
            config_errors: cached_config_errors.clone(),
            pending_trust,
            now_unix_ms,
        },
        raw_rows,
    ))
}

/// Passively query `IntrospectSubject::Trust`, gracefully returning an empty
/// list on older daemons or non-transport errors.
fn fetch_pending_trust(session: &mut Session) -> Result<Vec<PendingTrustItem>, CombError> {
    match session.introspect(IntrospectSubject::Trust, None) {
        Ok(IntrospectResponse::Other(val)) => Ok(val
            .get("pending")
            .and_then(|p| serde_json::from_value::<Vec<PendingTrustItem>>(p.clone()).ok())
            .unwrap_or_default()),
        Ok(IntrospectResponse::Daemon(_)) => Ok(Vec::new()),
        Err(err) if is_transport_error(&err) => Err(err),
        Err(_) => Ok(Vec::new()),
    }
}

/// Write hash-pinned trust decisions to `registry_path` using the shared
/// `beachcomber::trust::Registry` and `apply_review_decisions` entrypoint.
pub fn apply_trust_decisions_to_path(
    registry_path: &std::path::Path,
    decisions: &[(PendingTrustItem, Decision)],
) -> std::io::Result<(usize, usize)> {
    let mut registry = Registry::load(registry_path)?;
    let review_items: Vec<ReviewItem> = decisions
        .iter()
        .map(|(pending, dec)| {
            let mut item = ReviewItem::from_pending(pending);
            item.staged = Staged::from_decision(Some(*dec));
            item
        })
        .collect();
    apply_review_decisions(&mut registry, &review_items, How::Terminal)
}

fn extract_config_errors(val: &serde_json::Value) -> Vec<String> {
    val.get("errors")
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Fetch `layers()` for providers present on the active `cwd` ancestor chain
/// and mark `row.shadowed` for parity with `comb status`.
fn apply_active_chain_layers(
    session: &mut Session,
    rows: &mut [CacheRow],
    cwd: Option<&str>,
) -> HashMap<RowKey, Vec<LayerRecord>> {
    let Some(dir) = cwd else {
        return HashMap::new();
    };
    let canonical = std::fs::canonicalize(dir)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dir.to_string());
    let chain = address_chain(&canonical);

    let mut trees: HashMap<String, Option<serde_json::Value>> = HashMap::new();
    let stacks: Vec<Option<Vec<LayerRecord>>> = rows
        .iter()
        .map(|row| {
            if row_facet(&row.provider).is_some() || !chain.contains(&row.path) {
                return None;
            }
            let base = row_base(&row.provider).to_string();
            let tree = trees
                .entry(base.clone())
                .or_insert_with(|| session.layers(&base, Some(&canonical)).ok().flatten());
            extract_layer_stack(tree.as_ref(), &row.field)
        })
        .collect();

    mark_shadowed(rows, &stacks, &chain);

    rows.iter()
        .zip(stacks)
        .filter_map(|(row, stack)| stack.map(|s| (row_key(row), s)))
        .collect()
}

/// Render visible `:template` leaves via `resolve_traced`.
///
/// Strictly passive when `passive == true` (`Inputs { passive: true, .. }`),
/// and NEVER calls `write_back` / `Request::Memo`.
fn render_templates(
    session: &mut Session,
    raw_rows: &[CacheRow],
    cfg: &WorkerConfig,
    passive: bool,
) -> Vec<CacheRow> {
    let Some(cwd) = cfg.cwd.as_deref() else {
        return Vec::new();
    };
    let canonical = std::fs::canonicalize(cwd)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| cwd.to_string());
    let chain = address_chain(&canonical);

    let mut addrs: Vec<(String, String)> = Vec::new();
    for row in raw_rows {
        let Some(provider) = row.provider.strip_suffix(TEMPLATE_FACET) else {
            continue;
        };
        if chain.iter().any(|p| p.as_deref() == row.path.as_deref()) {
            collect_template_leaves(provider, &row.field, &row.value, &mut addrs);
        }
    }
    addrs.sort();
    addrs.dedup();

    if addrs.is_empty() {
        return Vec::new();
    }

    let env = libbeachcomber::env::Lazy::default();
    let inputs = Inputs {
        cwd: &canonical,
        env: &env,
        slot: Slot::Cwd,
        force: false,
        wait: Wait::Budget,
        allow_exec: !cfg.no_exec,
        now: SystemTime::now(),
        passive,
    };

    let mut rendered = Vec::with_capacity(addrs.len());
    for (provider, field) in addrs {
        let key = libbeachcomber::key::join(&provider, &field);
        let (value, age_ms, source, failure) = match resolve_traced(&key, &inputs, session) {
            Ok(traced) => (
                traced.value.unwrap_or(serde_json::Value::Null),
                traced.oldest_input_ms,
                if traced.memo_hit {
                    MEMO_SOURCE
                } else {
                    PRODUCT_SOURCE
                },
                None,
            ),
            Err(err) => (
                serde_json::Value::Null,
                None,
                PRODUCT_SOURCE,
                Some(FailureSnapshot {
                    consecutive_failures: 1,
                    suppressed_until_unix_ms: None,
                    stopped: false,
                    last_error: Some(err.to_string()),
                }),
            ),
        };
        rendered.push(CacheRow {
            provider,
            path: Some(canonical.clone()),
            source: source.to_string(),
            field,
            value,
            age_ms,
            failure,
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        });
    }

    flatten_rows(rendered, cfg.depth)
}

fn collect_template_leaves(
    provider: &str,
    field: &str,
    value: &serde_json::Value,
    out: &mut Vec<(String, String)>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, child) in map {
                collect_template_leaves(provider, &libbeachcomber::key::push(field, k), child, out);
            }
        }
        serde_json::Value::String(_) => out.push((provider.to_string(), field.to_string())),
        _ => {}
    }
}

fn stats_keys(provider: &str, field: &str) -> (String, String) {
    let base = format!("{provider}:stats");
    let source_base = format!("{provider}:comb:source:stats");
    if field.is_empty() {
        (base, source_base)
    } else {
        (
            libbeachcomber::key::join(&base, field),
            libbeachcomber::key::join(&source_base, field),
        )
    }
}

fn fetch_detail(
    session: &mut Session,
    key: RowKey,
    provider: &str,
    field: &str,
    path: Option<&str>,
    passive: bool,
) -> DetailData {
    let mut errors = Vec::new();

    let layers = match session.layers(provider, path) {
        Ok(tree) => extract_layer_stack(tree.as_ref(), field).unwrap_or_default(),
        Err(err) => {
            errors.push(format!("layers: {err}"));
            Vec::new()
        }
    };

    session.set_passive(passive);
    let (stats_key, fallback_stats_key) = stats_keys(provider, field);
    let stats = match session.get(&stats_key, path) {
        Ok(Some(val)) if !val.is_null() => Some(val),
        Ok(_) => match session.get(&fallback_stats_key, path) {
            Ok(Some(val)) if !val.is_null() => Some(val),
            Ok(_) => None,
            Err(err) => {
                errors.push(format!("stats: {err}"));
                None
            }
        },
        Err(err) => {
            errors.push(format!("stats: {err}"));
            None
        }
    };
    let cache_key = libbeachcomber::key::join(&format!("{provider}:cache"), field);
    let cache = match session.get(&cache_key, path) {
        Ok(Some(val)) if !val.is_null() => Some(val),
        Ok(_) => None,
        Err(err) => {
            errors.push(format!("cache: {err}"));
            None
        }
    };
    session.set_passive(false);

    let history_key = if field.is_empty() {
        provider.to_string()
    } else {
        libbeachcomber::key::join(provider, field)
    };
    let history = session
        .history(
            &history_key,
            &HistoryOptions {
                path,
                limit: Some(DEFAULT_HISTORY_LIMIT),
                ..HistoryOptions::default()
            },
        )
        .unwrap_or_default();

    DetailData {
        key,
        layers,
        stats,
        cache,
        history,
        loading: false,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::protocol::EventKind;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn client_config_never_auto_starts_daemon() {
        let cfg = build_client_config(Duration::from_millis(300), false);
        assert!(!cfg.auto_start, "comb-ui must never auto-start the daemon");
        assert!(cfg.exec);
        assert_eq!(cfg.timeout, Duration::from_millis(300));

        let no_exec_cfg = build_client_config(Duration::from_millis(300), true);
        assert!(!no_exec_cfg.auto_start);
        assert!(!no_exec_cfg.exec);
    }

    #[test]
    fn protocol_2_2_unknown_op_falls_back_to_polling_and_disables_auto_templates() {
        let unknown_op = CombError::ServerError(
            "unknown variant `events`, expected one of `get`, `refresh`, `status`".into(),
        );
        assert!(is_unsupported_events_error(&unknown_op));
        let negotiated = negotiate_mode_from_events_result(Err(&unknown_op)).unwrap();
        assert_eq!(
            negotiated,
            ModeNegotiation {
                mode: ConnectionMode::Polling,
                auto_templates: false,
            }
        );

        let connected = DaemonEvent {
            generation: 1,
            kind: EventKind::Connected,
            provider: None,
            path: None,
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        };
        let live = negotiate_mode_from_events_result(Ok(&connected)).unwrap();
        assert_eq!(
            live,
            ModeNegotiation {
                mode: ConnectionMode::Live,
                auto_templates: true,
            }
        );

        // Transport errors (e.g. Timeout) must NOT be misclassified as 2.2 fallback.
        let timeout = CombError::Timeout;
        assert!(!is_unsupported_events_error(&timeout));
        assert!(negotiate_mode_from_events_result(Err(&timeout)).is_err());

        // Unrelated 2.3 server errors mentioning "events" must NOT downgrade to polling.
        let transient = CombError::ServerError("too many events subscribers".into());
        assert!(!is_unsupported_events_error(&transient));
        assert!(negotiate_mode_from_events_result(Err(&transient)).is_err());
    }

    #[test]
    fn fetch_detail_queries_leaf_stats_and_falls_back_to_source_stats_on_miss() {
        let sock_path = std::env::temp_dir().join(format!(
            "comb-ui-mock-stats-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");

        let server = std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut writer = stream.try_clone().unwrap();
            let reader = BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap_or(json!({}));
                let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
                let key = req.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let passive = req
                    .get("passive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let resp = match op {
                    "get" if passive && key == "git:stats.branch" => json!({
                        "ok": true,
                        "data": { "run_ms": 14, "p50_ms": 10, "p95_ms": 22, "runs": 8 }
                    }),
                    "get" if passive && key == "git:stats.broken" => json!({
                        "ok": true,
                        "data": null
                    }),
                    "get" if passive && key == "git:comb:source:stats.broken" => json!({
                        "ok": true,
                        "data": { "run_ms": 50, "failed": 3, "runs": 3 }
                    }),
                    "get" if passive && key == "git:cache.branch" => json!({
                        "ok": true,
                        "data": { "decay": 0, "executing": false, "hash": "abc123" }
                    }),
                    "get" if passive && key == "git:cache.broken" => json!({
                        "ok": true,
                        "data": null
                    }),
                    "layers" => json!({ "ok": true, "data": null }),
                    "history" => json!({ "ok": true, "data": [] }),
                    _ => json!({ "ok": false, "error": format!("unexpected request: {req}") }),
                };
                let _ = writeln!(writer, "{resp}");
                let _ = writer.flush();
            }
        });

        let cfg = WorkerConfig {
            socket_path: Some(sock_path.clone()),
            ..WorkerConfig::default()
        };
        let client = build_client(&cfg);
        let mut session = client.session().expect("connect mock session");

        // 1. Field-level :stats query resolves git:stats.branch passively.
        let branch_key = (
            "git".to_string(),
            Some("/repo".to_string()),
            "branch".to_string(),
            "source(head)".to_string(),
        );
        let branch_detail = fetch_detail(
            &mut session,
            branch_key.clone(),
            "git",
            "branch",
            Some("/repo"),
            true,
        );
        assert_eq!(branch_detail.key, branch_key);
        assert_eq!(branch_detail.error, None);
        assert_eq!(
            branch_detail.stats,
            Some(json!({ "run_ms": 14, "p50_ms": 10, "p95_ms": 22, "runs": 8 }))
        );
        assert_eq!(
            branch_detail.cache,
            Some(json!({ "decay": 0, "executing": false, "hash": "abc123" }))
        );

        // 2. Failure-only Source with missing git:stats.broken falls back to git:comb:source:stats.broken.
        let broken_key = (
            "git".to_string(),
            Some("/repo".to_string()),
            "broken".to_string(),
            "source(err)".to_string(),
        );
        let broken_detail = fetch_detail(
            &mut session,
            broken_key.clone(),
            "git",
            "broken",
            Some("/repo"),
            true,
        );
        assert_eq!(broken_detail.key, broken_key);
        assert_eq!(broken_detail.error, None);
        assert_eq!(
            broken_detail.stats,
            Some(json!({ "run_ms": 50, "failed": 3, "runs": 3 }))
        );

        drop(session);
        let _ = server.join();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn spawn_worker_against_missing_socket_reports_disconnected_without_spawning_daemon() {
        let missing = std::env::temp_dir().join(format!(
            "comb-ui-nonexistent-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let (tx, rx) = spawn_worker(WorkerConfig {
            socket_path: Some(missing.clone()),
            reconnect_delay: Duration::from_millis(50),
            ..WorkerConfig::default()
        });

        let msg = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker should emit Disconnected promptly");
        assert!(
            matches!(msg, WorkerMsg::Disconnected { .. }),
            "expected Disconnected, got {msg:?}"
        );
        assert!(
            !missing.exists(),
            "worker must never spawn a daemon or create the socket"
        );

        let _ = tx.send(WorkerCmd::Shutdown);
    }

    #[test]
    fn worker_falls_back_to_polling_against_protocol_2_2_mock_daemon() {
        let sock_path = std::env::temp_dir().join(format!(
            "comb-ui-mock-22-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");

        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let Ok(stream) = stream else { break };
                std::thread::spawn(move || {
                    let mut writer = stream.try_clone().unwrap();
                    let reader = BufReader::new(stream);
                    for line in reader.lines().map_while(Result::ok) {
                        let req: serde_json::Value =
                            serde_json::from_str(&line).unwrap_or(json!({}));
                        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
                        let resp = match op {
                            "hello" => json!({
                                "ok": true,
                                "data": { "protocol_version": "2.2", "daemon_version": "0.13.0" }
                            }),
                            "events" => json!({
                                "ok": false,
                                "error": "unknown variant `events`, expected one of `get`, `status`"
                            }),
                            "status" => json!({ "ok": true, "data": [] }),
                            "introspect" => json!({ "ok": true, "data": { "errors": [] } }),
                            _ => json!({ "ok": true, "data": null }),
                        };
                        let _ = writeln!(writer, "{resp}");
                        let _ = writer.flush();
                        if op == "events" {
                            break;
                        }
                    }
                });
            }
        });

        let (tx, rx) = spawn_worker(WorkerConfig {
            socket_path: Some(sock_path.clone()),
            interval: Duration::from_secs(60),
            cwd: None,
            ..WorkerConfig::default()
        });

        let msg1 = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("should receive Connected");
        match msg1 {
            WorkerMsg::Connected {
                mode,
                auto_templates,
                ..
            } => {
                assert_eq!(mode, ConnectionMode::Polling);
                assert!(!auto_templates);
            }
            other => panic!("expected Connected(Polling), got {other:?}"),
        }

        let msg2 = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("should receive initial Snapshot");
        assert!(matches!(msg2, WorkerMsg::Snapshot(_)));

        let _ = tx.send(WorkerCmd::Shutdown);
        drop(server);
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn stale_conn_id_wakes_are_ignored() {
        let ev = DaemonEvent {
            generation: 7,
            kind: EventKind::Write,
            provider: Some("git".into()),
            path: Some("/repo".into()),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        };

        // Stale event and stream-closed wakes from conn_id 1 must be ignored on conn_id 2.
        assert!(filter_stream_wake(2, Wake::Event(1, ev.clone())).is_none());
        assert!(
            filter_stream_wake(2, Wake::StreamClosed(1, Some("old socket closed".into())))
                .is_none()
        );

        // Current connection wakes (conn_id 2) must be honored.
        assert!(matches!(
            filter_stream_wake(2, Wake::Event(2, ev)),
            Some(Wake::Event(2, _))
        ));
        assert!(matches!(
            filter_stream_wake(2, Wake::StreamClosed(2, Some("closed".into()))),
            Some(Wake::StreamClosed(2, Some(_)))
        ));

        // UI commands always pass through regardless of conn_id.
        assert!(matches!(
            filter_stream_wake(2, Wake::Cmd(WorkerCmd::ForceSnapshot)),
            Some(Wake::Cmd(WorkerCmd::ForceSnapshot))
        ));
    }

    #[test]
    fn apply_trust_decisions_writes_hash_pinned_entries_via_registry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let reg_path = dir.path().join("trust.json");

        let sha_ok = beachcomber::trust::sha256_hex(b"{{ _.exec('echo hi') }}");
        let sha_deny = beachcomber::trust::sha256_hex(b"{{ _.url('https://evil.example') }}");

        let p_approve = PendingTrustItem {
            kind: "put".into(),
            scope: "put:tools:template@~".into(),
            provider: "tools".into(),
            leaf: "greet".into(),
            path: None,
            text: "{{ _.exec('echo hi') }}".into(),
            was: None,
            sha256: sha_ok.clone(),
            calls: vec!["exec".into()],
            detail: None,
        };
        let p_deny = PendingTrustItem {
            kind: "persist".into(),
            scope: "persist:net:template@~".into(),
            provider: "net".into(),
            leaf: "probe".into(),
            path: None,
            text: "{{ _.url('https://evil.example') }}".into(),
            was: None,
            sha256: sha_deny.clone(),
            calls: vec!["url".into()],
            detail: None,
        };

        let (approved, denied) = apply_trust_decisions_to_path(
            &reg_path,
            &[(p_approve, Decision::Approve), (p_deny, Decision::Deny)],
        )
        .expect("apply trust decisions");
        assert_eq!((approved, denied), (1, 1));

        let reg = Registry::load(&reg_path).expect("reload trust.json");
        assert_eq!(
            reg.leaf_decision_hash("put:tools:template@~", "greet", &sha_ok),
            Some(Decision::Approve)
        );
        assert_eq!(
            reg.leaf_decision_hash("put:tools:template@~", "greet", "0000"),
            None,
            "decision must be strictly pinned to exact sha256"
        );
        assert_eq!(
            reg.leaf_decision_hash("persist:net:template@~", "probe", &sha_deny),
            Some(Decision::Deny)
        );
    }
}
