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
    registry.register_sources("demo", vec![Box::new(src)]).unwrap();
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
        .map_or(true, |s| s.decay > 0);
    assert!(
        decayed_or_evicted,
        "entry should have decayed while events stream was open: {snaps:?}"
    );

    // Confirm we received at least one EventKind::Lifecycle for ephemeral.
    let mut saw_lifecycle = false;
    for _ in 0..20 {
        let mut line = String::new();
        let res = tokio::time::timeout(Duration::from_millis(50), reader.read_line(&mut line)).await;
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

    let server = crate::common::scheduler::idle_server(sock.clone(), cache, registry, watchers.clone());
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
    cache.put_source(
        "counted",
        None,
        "s",
        fields,
        &Schedule::poll(60, 2),
        None,
    );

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
    let registry = Arc::new(
        crate::common::registry::with_shipped_defaults().with_home(home),
    );
    let registry_handle = beachcomber::provider::registry::RegistryHandle::new(registry.clone());

    let (sched_handle, mut scheduler) = Scheduler::new(
        cache.clone(),
        registry,
        Config::default(),
        watchers.clone(),
    );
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
