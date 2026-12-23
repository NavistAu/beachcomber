use beachcomber::cache::Cache;
use beachcomber::config::Config;
use beachcomber::protocol::{DaemonEvent, EventKind, Response};
use beachcomber::provider::registry::ProviderRegistry;
use beachcomber::provider::{
    FailbackConfig, FieldSchema, Schedule, Source, SourceMetadata, SourceResult, Value,
};
use beachcomber::query::{Dir, Instance};
use beachcomber::scheduler::{Scheduler, SchedulerHandle, SchedulerMessage};
use beachcomber::server::Server;
use beachcomber::watcher_registry::WatcherRegistry;
use libbeachcomber::{Client, EventStream};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

struct CountingSource {
    runs: Arc<AtomicUsize>,
    meta: SourceMetadata,
}

impl CountingSource {
    fn new(name: &str, field: &str, schedule: Schedule) -> (Self, Arc<AtomicUsize>) {
        let runs = Arc::new(AtomicUsize::new(0));
        let meta = SourceMetadata {
            name: name.into(),
            fields: vec![FieldSchema { name: field.into() }],
            schedule,
            stats: Default::default(),
        };
        (
            Self {
                runs: Arc::clone(&runs),
                meta,
            },
            runs,
        )
    }
}

impl Source for CountingSource {
    fn metadata(&self) -> &SourceMetadata {
        &self.meta
    }

    fn execute(&self, _dir: Option<&str>) -> Result<SourceResult, String> {
        let n = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let mut res = SourceResult::new();
        res.insert(&self.meta.fields[0].name, Value::Int(n as i64));
        Ok(res)
    }
}

async fn read_event(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    timeout: Duration,
) -> DaemonEvent {
    let mut line = String::new();
    let n = tokio::time::timeout(timeout, reader.read_line(&mut line))
        .await
        .expect("timed out waiting for event line")
        .expect("failed to read event line");
    assert!(n > 0, "unexpected EOF on events stream");
    EventStream::parse_line(&line).expect("failed to parse DaemonEvent frame")
}

#[tokio::test]
async fn events_stream_emits_connected_write_and_stats() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("events.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let mut registry = crate::common::registry::with_shipped_defaults();
    let (src, _runs) = CountingSource::new(
        "s",
        "v",
        Schedule {
            failback: FailbackConfig {
                reattempts: 3,
                interval_secs: 1,
            },
            ..Schedule::poll(60, 1)
        },
    );
    registry
        .register_sources("demo", vec![Box::new(src)])
        .unwrap();
    let registry = Arc::new(registry);

    let server = crate::common::scheduler::server(sock.clone(), cache, registry, watchers);
    let server_handle = server.spawn().unwrap();

    // Open events stream via libbeachcomber::Client::events() on a blocking thread.
    let sock_for_events = sock.clone();
    let (connected_tx, connected_rx) = tokio::sync::oneshot::channel::<()>();
    let reader_task = tokio::task::spawn_blocking(move || {
        let client = Client::new().with_socket_path(sock_for_events);
        let mut stream = client.events().expect("connect events stream");

        // 1. First frame must be Connected.
        let first = stream
            .next_event()
            .expect("read Connected")
            .expect("events stream closed before Connected");
        assert_eq!(first.kind, EventKind::Connected);
        let _ = connected_tx.send(());

        // 2 & 3. Wait for Write and Stats events for provider "demo".
        let mut saw_write = false;
        let mut saw_stats = false;
        for _ in 0..30 {
            let ev = stream
                .next_event()
                .expect("read event")
                .expect("events stream closed unexpectedly");
            if ev.provider.as_deref() == Some("demo") {
                if ev.kind == EventKind::Write {
                    saw_write = true;
                } else if ev.kind == EventKind::Stats {
                    saw_stats = true;
                }
            }
            if saw_write && saw_stats {
                break;
            }
        }
        assert!(saw_write, "expected EventKind::Write for provider demo");
        assert!(saw_stats, "expected EventKind::Stats for provider demo");
    });

    // Wait until Connected has been received before issuing put + get.
    tokio::time::timeout(Duration::from_secs(2), connected_rx)
        .await
        .expect("timed out waiting for Connected")
        .expect("events reader task exited before Connected");

    // 2. Put a key -> triggers EventKind::Write for provider "demo".
    let sock_for_put = sock.clone();
    tokio::task::spawn_blocking(move || {
        let client = Client::new().with_socket_path(sock_for_put);
        client
            .put("demo.note", serde_json::json!("hello"), None, None, false)
            .expect("put demo.note");
    })
    .await
    .unwrap();

    // 3. Get demo.v (executes cold Source) -> triggers EventKind::Stats for provider "demo".
    let sock_for_get = sock.clone();
    tokio::task::spawn_blocking(move || {
        let client = Client::new().with_socket_path(sock_for_get);
        let val = client.get("demo.v", None).expect("get demo.v");
        assert_eq!(val, Some(serde_json::json!(1)));
    })
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(5), reader_task)
        .await
        .expect("timed out waiting for Write + Stats events")
        .expect("events reader task panicked");

    server_handle.abort();
}

#[tokio::test(start_paused = true)]
async fn events_stream_is_strictly_passive() {
    // Part A: opening events emits zero SchedulerMessages.
    {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("passive-msg.sock");
        let watchers = Arc::new(WatcherRegistry::new());
        let cache = Arc::new(Cache::with_watchers(watchers.clone()));
        let registry = Arc::new(ProviderRegistry::new());
        let (tx, mut sched_rx) = tokio::sync::mpsc::channel(32);
        let handle = SchedulerHandle::new(tx);

        let server = Server::new(sock.clone(), cache, registry, handle, watchers);
        let server_handle = server.spawn().unwrap();

        let stream = UnixStream::connect(&sock).await.unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        writer.write_all(b"{\"op\":\"events\"}\n").await.unwrap();

        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        assert!(
            sched_rx.try_recv().is_err(),
            "opening events stream must not emit any SchedulerMessage"
        );

        drop(writer);
        drop(reader);
        server_handle.abort();
    }

    // Part B: an open events stream does not prevent an idle entry from decaying
    // and emits EventKind::Lifecycle when it transitions.
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("passive-decay.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let mut registry = ProviderRegistry::new();
    let (src, _runs) = CountingSource::new(
        "s",
        "v",
        Schedule {
            failback: FailbackConfig {
                reattempts: 3,
                interval_secs: 60,
            },
            ..Schedule::poll(1, 1)
        },
    );
    registry
        .register_sources("ephemeral", vec![Box::new(src)])
        .unwrap();
    let registry = Arc::new(registry);

    let (sched_handle, mut scheduler) = Scheduler::new(
        cache.clone(),
        registry.clone(),
        Config::default(),
        watchers.clone(),
    );
    scheduler.use_polling_watcher(Duration::from_millis(50));
    let sched_task = tokio::spawn(scheduler.run());

    let server = Server::new(
        sock.clone(),
        cache.clone(),
        registry,
        sched_handle.clone(),
        watchers,
    );
    let server_handle = server.spawn().unwrap();

    // Open events stream before demanding the entry.
    let stream = UnixStream::connect(&sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    writer.write_all(b"{\"op\":\"events\"}\n").await.unwrap();
    let connected = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);

    // Demand ephemeral once to make it Active (lifespan = 1s).
    sched_handle
        .send(SchedulerMessage::QueryActivity {
            provider: "ephemeral".into(),
            instances: vec![Instance {
                source: "s".into(),
                root: Dir::Global,
            }],
        })
        .await;
    tokio::task::yield_now().await;

    // Advance mock clock past the 1s active lifespan (with events still open).
    for _ in 0..4 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }

    // Confirm the entry decayed (or evicted) despite the open events stream.
    let snaps = sched_handle.get_lifecycle_snapshots().await;
    let decayed_or_evicted = snaps
        .values()
        .find(|s| s.source == "s")
        .is_none_or(|s| s.decay > 0);
    assert!(
        decayed_or_evicted,
        "entry should have decayed while events stream was open: {snaps:?}"
    );

    // Confirm we received at least one EventKind::Lifecycle for ephemeral.
    let mut saw_lifecycle = false;
    for _ in 0..20 {
        let mut line = String::new();
        let res =
            tokio::time::timeout(Duration::from_millis(50), reader.read_line(&mut line)).await;
        let Ok(Ok(n)) = res else { break };
        if n == 0 {
            break;
        }
        let ev = EventStream::parse_line(&line).unwrap();
        if ev.kind == EventKind::Lifecycle && ev.provider.as_deref() == Some("ephemeral") {
            saw_lifecycle = true;
            break;
        }
    }
    assert!(
        saw_lifecycle,
        "expected EventKind::Lifecycle for ephemeral during decay"
    );

    drop(writer);
    drop(reader);
    server_handle.abort();
    sched_task.abort();
}

#[tokio::test]
async fn events_stream_emits_resync_on_lag() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("lag.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server =
        crate::common::scheduler::idle_server(sock.clone(), cache, registry, watchers.clone());
    let server_handle = server.spawn().unwrap();

    let stream = UnixStream::connect(&sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    writer.write_all(b"{\"op\":\"events\"}\n").await.unwrap();

    // Ensure the server has subscribed to global_events by awaiting Connected.
    let connected = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);

    // Overflow the 256-slot broadcast channel before the handler can drain it.
    for i in 0..400 {
        watchers.notify(&format!("flood_{i}"), None);
    }

    // Drain until we see EventKind::Resync (stream must NOT terminate).
    let mut saw_resync = false;
    for _ in 0..450 {
        let ev = read_event(&mut reader, Duration::from_secs(2)).await;
        if ev.kind == EventKind::Resync {
            saw_resync = true;
            break;
        }
    }
    assert!(
        saw_resync,
        "expected EventKind::Resync when broadcast channel lags"
    );

    // Stream must remain alive and deliver subsequent events.
    watchers.notify("after_resync", None);
    let mut saw_after = false;
    for _ in 0..450 {
        let ev = read_event(&mut reader, Duration::from_secs(2)).await;
        if ev.kind == EventKind::Write && ev.provider.as_deref() == Some("after_resync") {
            saw_after = true;
            break;
        }
    }
    assert!(
        saw_after,
        "expected stream to continue emitting events after Resync"
    );

    drop(writer);
    drop(reader);
    server_handle.abort();
}

#[tokio::test]
async fn passive_get_reads_warm_cache_without_warming_cold_or_sending_demand() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("passive-get.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let mut registry = ProviderRegistry::new();
    let (src, runs) = CountingSource::new(
        "s",
        "n",
        Schedule {
            failback: FailbackConfig {
                reattempts: 3,
                interval_secs: 60,
            },
            ..Schedule::poll(60, 2)
        },
    );
    registry
        .register_sources("counted", vec![Box::new(src)])
        .unwrap();
    let registry = Arc::new(registry);

    let (tx, mut sched_rx) = tokio::sync::mpsc::channel(32);
    let handle = SchedulerHandle::new(tx);

    let server = Server::new(sock.clone(), cache.clone(), registry, handle, watchers);
    let server_handle = server.spawn().unwrap();

    let stream = UnixStream::connect(&sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    // 1. Cold passive get: must return miss, never run Source, never send QueryActivity.
    writer
        .write_all(b"{\"op\":\"get\",\"key\":\"counted.n\",\"passive\":true}\n")
        .await
        .unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert!(resp.ok, "cold passive get should be ok: {resp:?}");
    assert_eq!(resp.data, None, "cold passive get must return miss");
    assert_eq!(
        runs.load(Ordering::SeqCst),
        0,
        "cold passive get must never execute Source"
    );
    assert!(
        sched_rx.try_recv().is_err(),
        "cold passive get must not send QueryActivity"
    );

    // 2. Warm the cache directly and issue a passive get: must return cached value
    //    without executing the Source or sending QueryActivity.
    let mut fields = HashMap::new();
    fields.insert("n".to_string(), Value::Int(42));
    cache.put_source("counted", None, "s", fields, &Schedule::poll(60, 2), None);

    line.clear();
    writer
        .write_all(b"{\"op\":\"get\",\"key\":\"counted.n\",\"passive\":true}\n")
        .await
        .unwrap();
    reader.read_line(&mut line).await.unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert!(resp.ok, "warm passive get should be ok: {resp:?}");
    assert_eq!(
        resp.data,
        Some(serde_json::json!(42)),
        "warm passive get must return cached value"
    );
    assert_eq!(
        runs.load(Ordering::SeqCst),
        0,
        "warm passive get must not execute Source"
    );
    assert!(
        sched_rx.try_recv().is_err(),
        "warm passive get must not send QueryActivity"
    );

    drop(writer);
    drop(reader);
    server_handle.abort();
}

#[tokio::test]
async fn passive_get_skips_project_ensure_and_reload() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("passive-project.sock");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(
        proj_dir.join(".comb.toml"),
        "[daemon.providers.projdemo.sources.s]\n\
         data = \"{{ 'from-project' }}\"\n\
         result.v = \"{{ data }}\"\n",
    )
    .unwrap();

    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let home_path = tmp.path().canonicalize().unwrap();
    let home = beachcomber::query::Home::of(Some(&home_path.to_string_lossy()));
    let registry = Arc::new(crate::common::registry::with_shipped_defaults().with_home(home));
    let registry_handle = beachcomber::provider::registry::RegistryHandle::new(registry.clone());

    let (sched_handle, mut scheduler) =
        Scheduler::new(cache.clone(), registry, Config::default(), watchers.clone());
    scheduler.use_polling_watcher(Duration::from_millis(50));
    let sched_task = tokio::spawn(scheduler.run());

    let projects = Arc::new(beachcomber::project::Projects::new(
        tmp.path().join("trust.json"),
    ));
    projects.wire(
        &cache,
        &registry_handle,
        &sched_handle,
        Some(Duration::from_millis(50)),
    );

    let server = Server::new(
        sock.clone(),
        cache,
        registry_handle,
        sched_handle,
        watchers.clone(),
    )
    .with_projects(Arc::clone(&projects));
    let server_handle = server.spawn().unwrap();

    // Subscribe to events stream first.
    let ev_stream = UnixStream::connect(&sock).await.unwrap();
    let (ev_reader, mut ev_writer) = ev_stream.into_split();
    let mut ev_reader = BufReader::new(ev_reader);
    ev_writer.write_all(b"{\"op\":\"events\"}\n").await.unwrap();
    let connected = read_event(&mut ev_reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);

    // Issue passive get inside proj_dir (which contains .comb.toml).
    let req_stream = UnixStream::connect(&sock).await.unwrap();
    let (req_reader, mut req_writer) = req_stream.into_split();
    let mut req_reader = BufReader::new(req_reader);
    let passive_req = serde_json::json!({
        "op": "get",
        "key": "projdemo.v",
        "path": proj_dir.to_string_lossy(),
        "passive": true,
    });
    req_writer
        .write_all(format!("{passive_req}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    req_reader.read_line(&mut line).await.unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert!(resp.ok, "passive get should be ok: {resp:?}");
    assert_eq!(
        resp.data, None,
        "passive get must not load .comb.toml or execute its source"
    );
    assert!(
        projects.applied().is_empty(),
        "passive get must not load project layers"
    );

    // Send a sentinel write notification and confirm no Reload event arrived before it.
    watchers.notify("sentinel", None);
    let next = read_event(&mut ev_reader, Duration::from_secs(2)).await;
    assert_eq!(
        next.kind,
        EventKind::Write,
        "expected sentinel Write with no Reload event from passive get, got {next:?}"
    );
    assert_eq!(next.provider.as_deref(), Some("sentinel"));

    // Contrast: a non-passive get at the same directory DOES load the project layer
    // and triggers EventKind::Reload.
    let active_req = serde_json::json!({
        "op": "get",
        "key": "projdemo.v",
        "path": proj_dir.to_string_lossy(),
    });
    req_writer
        .write_all(format!("{active_req}\n").as_bytes())
        .await
        .unwrap();
    line.clear();
    req_reader.read_line(&mut line).await.unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert!(resp.ok, "active get should be ok: {resp:?}");
    assert_eq!(resp.data, Some(serde_json::json!("from-project")));
    assert!(
        !projects.applied().is_empty(),
        "active get should load project layer"
    );

    let mut saw_reload = false;
    for _ in 0..20 {
        let ev = read_event(&mut ev_reader, Duration::from_secs(2)).await;
        if ev.kind == EventKind::Reload {
            saw_reload = true;
            break;
        }
    }
    assert!(saw_reload, "active get at .comb.toml should emit Reload");

    drop(ev_writer);
    drop(ev_reader);
    drop(req_writer);
    drop(req_reader);
    server_handle.abort();
    sched_task.abort();
}

async fn read_event_line(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    timeout: Duration,
) -> (String, DaemonEvent) {
    let mut line = String::new();
    let n = tokio::time::timeout(timeout, reader.read_line(&mut line))
        .await
        .expect("timed out waiting for event line")
        .expect("failed to read event line");
    assert!(n > 0, "unexpected EOF on events stream");
    let ev = EventStream::parse_line(&line).expect("failed to parse DaemonEvent frame");
    (line, ev)
}

async fn open_events_raw(
    sock: &std::path::Path,
    req: serde_json::Value,
) -> (
    BufReader<tokio::net::unix::OwnedReadHalf>,
    tokio::net::unix::OwnedWriteHalf,
) {
    let stream = UnixStream::connect(sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    (BufReader::new(reader), writer)
}

#[tokio::test]
async fn concurrent_a_b_a_writes_never_drop_or_reorder_across_watermark() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("aba.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server =
        crate::common::scheduler::idle_server(sock.clone(), cache.clone(), registry, watchers);
    let server_handle = server.spawn().unwrap();

    // Prime a few writes before connecting.
    for i in 0..20u64 {
        let v = if i % 2 == 0 { "A" } else { "B" };
        cache
            .write_static(
                "aba",
                None,
                &beachcomber::cache::Origin::Put,
                "k",
                Value::String(format!("{v}-{i}")),
                None,
            )
            .unwrap();
    }

    // Spawn concurrent OS threads hammering A -> B -> A on a shared key while
    // a client connects with detail + recent: 512. Distinct per-write values
    // ensure no equal-value renewal collapses a transition.
    let writer_tasks: Vec<_> = (0..4)
        .map(|worker| {
            let cache = cache.clone();
            tokio::task::spawn_blocking(move || {
                for step in 0..40u64 {
                    let phase = match step % 3 {
                        0 => "A",
                        1 => "B",
                        _ => "A",
                    };
                    cache
                        .write_static(
                            "aba",
                            None,
                            &beachcomber::cache::Origin::Put,
                            "shared",
                            Value::String(format!("w{worker}-{phase}-{step}")),
                            None,
                        )
                        .unwrap();
                }
            })
        })
        .collect();

    let (mut reader, writer) = open_events_raw(
        &sock,
        serde_json::json!({
            "op": "events",
            "detail": true,
            "recent": 512,
        }),
    )
    .await;

    let connected = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);
    let watermark = connected.watermark.expect("Connected watermark");
    let daemon_id = connected.daemon_id.clone().expect("Connected daemon_id");

    let mut replayed = Vec::new();
    let replay_done = loop {
        let ev = read_event(&mut reader, Duration::from_secs(2)).await;
        if ev.kind == EventKind::ReplayDone {
            break ev;
        }
        replayed.push(ev);
    };
    assert_eq!(replay_done.watermark, Some(watermark));
    assert_eq!(replay_done.daemon_id.as_deref(), Some(daemon_id.as_str()));

    for task in writer_tasks {
        task.await.unwrap();
    }

    // Total writes = 20 initial + 4 * 40 concurrent = 180.
    let total_expected = 180usize;
    let mut all_events = replayed;
    while all_events.len() < total_expected {
        let ev = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_ne!(ev.kind, EventKind::Resync, "unexpected Resync during test");
        assert!(
            ev.generation > watermark,
            "live event generation {} must exceed watermark {watermark}",
            ev.generation
        );
        all_events.push(ev);
    }

    assert_eq!(all_events.len(), total_expected);
    for pair in all_events.windows(2) {
        assert_eq!(
            pair[0].generation + 1,
            pair[1].generation,
            "generations must be strictly contiguous with no drop or reorder: {} -> {}",
            pair[0].generation,
            pair[1].generation
        );
    }

    // Verify per-key `old == prev.new` continuity across all replay + live events.
    let mut prev_by_field: HashMap<String, Option<serde_json::Value>> = HashMap::new();
    for ev in &all_events {
        let changes = ev.changes.as_ref().expect("detail event changes");
        for change in changes {
            let expected_old = prev_by_field.get(&change.field).cloned().flatten();
            assert_eq!(
                change.old, expected_old,
                "inverted or dropped transition at gen {} for field {}: expected old {expected_old:?}, got {:?}",
                ev.generation, change.field, change.old
            );
            prev_by_field.insert(change.field.clone(), change.new.clone());
        }
    }

    drop(writer);
    drop(reader);
    server_handle.abort();
}

#[tokio::test]
async fn replay_done_emitted_for_empty_partial_and_zero_recent() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("replay.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server =
        crate::common::scheduler::idle_server(sock.clone(), cache.clone(), registry, watchers);
    let server_handle = server.spawn().unwrap();

    // 1. Empty ring with recent: 100.
    {
        let (mut reader, writer) = open_events_raw(
            &sock,
            serde_json::json!({"op": "events", "detail": true, "recent": 100}),
        )
        .await;
        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        let daemon_id = connected.daemon_id.clone().expect("daemon_id");
        let done = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(done.kind, EventKind::ReplayDone);
        assert_eq!(done.watermark, Some(0));
        assert_eq!(done.oldest_retained_gen, None);
        assert_eq!(done.daemon_id.as_deref(), Some(daemon_id.as_str()));
        drop(writer);
    }

    // Populate 17 write events.
    for i in 0..17 {
        cache
            .write_static(
                "part",
                None,
                &beachcomber::cache::Origin::Put,
                "n",
                Value::Int(i),
                None,
            )
            .unwrap();
    }

    // 2. Partial ring (17 < 100).
    {
        let (mut reader, writer) = open_events_raw(
            &sock,
            serde_json::json!({"op": "events", "detail": true, "recent": 100}),
        )
        .await;
        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        let daemon_id = connected.daemon_id.clone().expect("daemon_id");
        let mut seen = Vec::new();
        let done = loop {
            let ev = read_event(&mut reader, Duration::from_secs(2)).await;
            if ev.kind == EventKind::ReplayDone {
                break ev;
            }
            seen.push(ev);
        };
        assert_eq!(seen.len(), 17);
        assert_eq!(done.watermark, Some(17));
        assert_eq!(done.oldest_retained_gen, Some(1));
        assert_eq!(done.daemon_id.as_deref(), Some(daemon_id.as_str()));
        drop(writer);
    }

    // 3. Zero recent (recent: Some(0)).
    {
        let (mut reader, writer) = open_events_raw(
            &sock,
            serde_json::json!({"op": "events", "detail": true, "recent": 0}),
        )
        .await;
        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        let daemon_id = connected.daemon_id.clone().expect("daemon_id");
        let done = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(done.kind, EventKind::ReplayDone);
        assert_eq!(done.watermark, Some(17));
        assert_eq!(done.oldest_retained_gen, Some(1));
        assert_eq!(done.daemon_id.as_deref(), Some(daemon_id.as_str()));
        drop(writer);
    }

    server_handle.abort();
}

#[tokio::test]
async fn stats_flood_never_evicts_state_ring() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("stats-flood.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server = crate::common::scheduler::idle_server(
        sock.clone(),
        cache.clone(),
        registry,
        watchers.clone(),
    );
    let server_handle = server.spawn().unwrap();

    // Keep one live subscriber open so stats events are actively recorded.
    let _sub = watchers.subscribe_events();

    for i in 0..5 {
        cache
            .write_static(
                "important",
                None,
                &beachcomber::cache::Origin::Put,
                "seq",
                Value::Int(i),
                None,
            )
            .unwrap();
    }
    for i in 0..400 {
        watchers.notify_stats("noisy", Some(&format!("/p/{i}")));
    }

    let (mut reader, writer) = open_events_raw(
        &sock,
        serde_json::json!({"op": "events", "detail": true, "recent": 512}),
    )
    .await;
    let connected = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);

    let mut writes = Vec::new();
    let mut stats = 0usize;
    loop {
        let ev = read_event(&mut reader, Duration::from_secs(2)).await;
        if ev.kind == EventKind::ReplayDone {
            break;
        }
        match ev.kind {
            EventKind::Write => writes.push(ev),
            EventKind::Stats => stats += 1,
            _ => {}
        }
    }
    assert_eq!(
        writes.len(),
        5,
        "all 5 Write events must remain in state_ring"
    );
    assert_eq!(
        stats, 256,
        "stats_ring should retain capped 256 Stats events"
    );

    drop(writer);
    drop(reader);
    server_handle.abort();
}

#[tokio::test]
async fn since_generation_resumes_without_duplicates_and_reports_gap() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("since.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server = crate::common::scheduler::idle_server(
        sock.clone(),
        cache.clone(),
        registry,
        watchers.clone(),
    );
    let server_handle = server.spawn().unwrap();

    for i in 0..10 {
        cache
            .write_static(
                "resume",
                None,
                &beachcomber::cache::Origin::Put,
                "n",
                Value::Int(i),
                None,
            )
            .unwrap();
    }

    // Reconnect within ring at generation 6 -> expect 7, 8, 9, 10 with no Resync and no duplicates.
    {
        let (mut reader, writer) = open_events_raw(
            &sock,
            serde_json::json!({
                "op": "events",
                "detail": true,
                "since_generation": 6,
            }),
        )
        .await;
        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        let mut gens = Vec::new();
        let done = loop {
            let ev = read_event(&mut reader, Duration::from_secs(2)).await;
            assert_ne!(ev.kind, EventKind::Resync, "unexpected gap inside ring");
            if ev.kind == EventKind::ReplayDone {
                break ev;
            }
            gens.push(ev.generation);
        };
        assert_eq!(gens, vec![7, 8, 9, 10]);
        assert_eq!(done.watermark, Some(10));
        drop(writer);
    }

    // Evict past generation 10 (overflow 512-slot state_ring).
    for i in 10..600 {
        watchers.notify(&format!("evict_{i}"), None);
    }

    // Reconnect older than oldest_retained_gen -> expect Resync reporting gap cleanly, then ReplayDone.
    {
        let (mut reader, writer) = open_events_raw(
            &sock,
            serde_json::json!({
                "op": "events",
                "detail": true,
                "since_generation": 10,
            }),
        )
        .await;
        let connected = read_event(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(connected.kind, EventKind::Connected);
        let mut saw_gap_resync = false;
        let done = loop {
            let ev = read_event(&mut reader, Duration::from_secs(2)).await;
            if ev.kind == EventKind::Resync {
                saw_gap_resync = true;
            } else if ev.kind == EventKind::ReplayDone {
                break ev;
            }
        };
        assert!(saw_gap_resync, "expected Resync reporting gap");
        assert_eq!(done.watermark, Some(600));
        assert!(
            done.oldest_retained_gen.unwrap() > 10,
            "oldest_retained_gen should exceed 10: {done:?}"
        );
        drop(writer);
    }

    server_handle.abort();
}

#[tokio::test]
async fn multi_facet_put_memo_and_shadowed_writes_preserve_facet_and_source() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("facets.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server =
        crate::common::scheduler::idle_server(sock.clone(), cache.clone(), registry, watchers);
    let server_handle = server.spawn().unwrap();

    let (mut reader, writer) = open_events_raw(
        &sock,
        serde_json::json!({"op": "events", "detail": true, "recent": 0}),
    )
    .await;
    let connected = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);
    let done = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(done.kind, EventKind::ReplayDone);

    // 1. write_memo updates both <p>:memo (eval:memo) and <p>:cache (cache).
    cache.write_memo(
        "demo",
        None,
        "ctx",
        beachcomber::cache::MemoWrite {
            data: Some(Value::String("prod".into())),
            hash: "0123456789abcdef".into(),
            watch: Vec::new(),
            ttl_secs: Some(60),
            log: Vec::new(),
        },
    );
    let memo_ev = read_event(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(memo_ev.kind, EventKind::Write);
    let memo_changes = memo_ev.changes.expect("memo changes");
    assert!(
        memo_changes
            .iter()
            .any(|c| c.facet.as_deref() == Some("eval:memo")
                && c.source.as_deref() == Some("memo")
                && c.field == "ctx"),
        "expected eval:memo change in {memo_changes:?}"
    );
    assert!(
        memo_changes
            .iter()
            .any(|c| c.facet.as_deref() == Some("cache")
                && c.source.as_deref() == Some("memo")
                && c.field.starts_with("ctx.")),
        "expected cache change in {memo_changes:?}"
    );

    // 2. Shadowed :comb:source write still reports facet comb:source and source(head).
    cache
        .write_static(
            "git",
            Some("/repo"),
            &beachcomber::cache::Origin::Put,
            "branch",
            Value::String("pinned".into()),
            None,
        )
        .unwrap();
    let put_ev = read_event(&mut reader, Duration::from_secs(2)).await;
    let put_changes = put_ev.changes.expect("put changes");
    assert_eq!(put_changes[0].facet.as_deref(), Some("comb:put"));
    assert_eq!(put_changes[0].source.as_deref(), Some("put"));

    let mut fields = HashMap::new();
    fields.insert("branch".to_string(), Value::String("dev".into()));
    cache.put_source(
        "git",
        Some("/repo"),
        "head",
        fields,
        &Schedule::default(),
        None,
    );
    let src_ev = read_event(&mut reader, Duration::from_secs(2)).await;
    let src_changes = src_ev.changes.expect("source changes");
    assert!(
        src_changes.iter().any(|c| c.field == "branch"
            && c.facet.as_deref() == Some("comb:source")
            && c.source.as_deref() == Some("source(head)")
            && c.new == Some(serde_json::json!("dev"))),
        "expected shadowed comb:source change in {src_changes:?}"
    );

    drop(writer);
    drop(reader);
    server_handle.abort();
}

#[tokio::test]
async fn plain_events_stream_omits_detail_and_replay_done() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("plain.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(ProviderRegistry::new());

    let server = crate::common::scheduler::idle_server(
        sock.clone(),
        cache.clone(),
        registry,
        watchers.clone(),
    );
    let server_handle = server.spawn().unwrap();

    // Seed an existing write so replay would fire if plain mode accidentally triggered it.
    cache
        .write_static(
            "seed",
            None,
            &beachcomber::cache::Origin::Put,
            "k",
            Value::String("v".into()),
            None,
        )
        .unwrap();

    let (mut reader, writer) = open_events_raw(&sock, serde_json::json!({"op": "events"})).await;
    let (conn_line, connected) = read_event_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(connected.kind, EventKind::Connected);
    let conn_json: serde_json::Value = serde_json::from_str(&conn_line).unwrap();
    let conn_data = conn_json["data"].as_object().unwrap();
    for forbidden in [
        "at_ms",
        "daemon_id",
        "watermark",
        "oldest_retained_gen",
        "changes",
        "summary",
    ] {
        assert!(
            !conn_data.contains_key(forbidden),
            "plain Connected must omit {forbidden}: {conn_line}"
        );
    }

    cache
        .write_static(
            "live",
            None,
            &beachcomber::cache::Origin::Put,
            "x",
            Value::Int(42),
            None,
        )
        .unwrap();
    let (write_line, write_ev) = read_event_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(write_ev.kind, EventKind::Write);
    assert_ne!(write_ev.kind, EventKind::ReplayDone);
    let write_json: serde_json::Value = serde_json::from_str(&write_line).unwrap();
    let write_data = write_json["data"].as_object().unwrap();
    for forbidden in [
        "at_ms",
        "daemon_id",
        "watermark",
        "oldest_retained_gen",
        "changes",
        "summary",
    ] {
        assert!(
            !write_data.contains_key(forbidden),
            "plain Write must omit {forbidden}: {write_line}"
        );
    }

    drop(writer);
    drop(reader);
    server_handle.abort();
}
