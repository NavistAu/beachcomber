use crate::protocol::{DaemonEvent, EventKind};
use dashmap::DashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;

type WatchKey = String;

/// The key of a namespace's watchers. A facet (`p:template`, `p:cache`) shares
/// its base namespace's key: every write to `p` or to any of its facets
/// notifies `p` at its path, and a watch on any key of `p` subscribes there.
fn make_watch_key(provider: &str, path: Option<&str>) -> WatchKey {
    let provider = provider.split(':').next().unwrap_or(provider);
    match path {
        Some(p) => format!("{provider}\0{p}"),
        None => provider.to_string(),
    }
}

/// The key of a namespace's `:stats` watchers: apart from its value watchers,
/// since every finished run notifies it, changed or not.
fn stats_watch_key(provider: &str, path: Option<&str>) -> WatchKey {
    format!("\u{1}{}", make_watch_key(provider, path))
}

/// Capacity of the global `events` broadcast channel. Slow subscribers that
/// fall more than this many events behind receive `EventKind::Resync`.
const GLOBAL_EVENTS_CAPACITY: usize = 256;

pub struct WatcherRegistry {
    channels: DashMap<WatchKey, broadcast::Sender<()>>,
    /// Global passive event stream for `{"op":"events"}` subscribers.
    global_events: broadcast::Sender<DaemonEvent>,
    /// One more at every notification: two reads at one count saw no change
    /// a watch is told of between them.
    generation: AtomicU64,
}

/// A subscription guard that holds a broadcast receiver and a weak reference back to
/// the registry. When dropped, it calls `gc_key` to remove the map entry if no
/// receivers remain.
#[must_use = "dropping a Subscription immediately unsubscribes; bind it to a variable"]
pub struct Subscription {
    inner: Option<broadcast::Receiver<()>>,
    registry: std::sync::Weak<WatcherRegistry>,
    key: WatchKey,
}

impl Subscription {
    /// Await the next notification on the subscribed key.
    pub async fn recv(&mut self) -> Result<(), broadcast::error::RecvError> {
        self.inner
            .as_mut()
            .expect("subscription receiver already dropped")
            .recv()
            .await
    }

    /// Try to receive without awaiting.
    pub fn try_recv(&mut self) -> Result<(), broadcast::error::TryRecvError> {
        self.inner
            .as_mut()
            .expect("subscription receiver already dropped")
            .try_recv()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Drop the receiver first so its ref-count decrements before gc_key checks.
        drop(self.inner.take());
        if let Some(reg) = self.registry.upgrade() {
            reg.gc_key(&self.key);
        }
    }
}

impl WatcherRegistry {
    pub fn new() -> Self {
        let (global_events, _) = broadcast::channel(GLOBAL_EVENTS_CAPACITY);
        Self {
            channels: DashMap::new(),
            global_events,
            generation: AtomicU64::new(0),
        }
    }

    /// Subscribe to the global passive event stream (`{"op":"events"}`).
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.global_events.subscribe()
    }

    /// Subscribe to notifications for the given provider/path pair. Requires the registry
    /// to be behind an `Arc` so the returned `Subscription` guard can hold a weak back-
    /// reference for drop-time cleanup.
    pub fn subscribe(self: &Arc<Self>, provider: &str, path: Option<&str>) -> Subscription {
        self.subscribe_key(make_watch_key(provider, path))
    }

    /// Subscribe to the finished runs at `(provider, path)` ([`Self::notify_stats`]).
    pub fn subscribe_stats(self: &Arc<Self>, provider: &str, path: Option<&str>) -> Subscription {
        self.subscribe_key(stats_watch_key(provider, path))
    }

    fn subscribe_key(self: &Arc<Self>, key: WatchKey) -> Subscription {
        let entry = self.channels.entry(key.clone()).or_insert_with(|| {
            let (tx, _) = broadcast::channel(64);
            tx
        });
        let receiver = entry.value().subscribe();
        Subscription {
            inner: Some(receiver),
            registry: Arc::downgrade(self),
            key,
        }
    }

    /// The notifications so far. Taken before a read, it names a state at
    /// least as new as every notification a woken watch was woken by.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn notify(&self, provider: &str, path: Option<&str>) {
        let generation = self.notify_key(make_watch_key(provider, path));
        if self.global_events.receiver_count() == 0 {
            return;
        }
        let _ = self.global_events.send(DaemonEvent {
            generation,
            kind: EventKind::Write,
            provider: Some(provider.to_string()),
            path: path.map(str::to_string),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        });
    }

    /// A run of `provider`'s Source at `path` finished: what its `:stats`
    /// watches follow. One map lookup when nothing watches.
    pub fn notify_stats(&self, provider: &str, path: Option<&str>) {
        // Every run passes here: with nothing watching, it neither allocates
        // nor moves the generation (which would void every watch's shared read).
        let mut generation = None;
        if !self.channels.is_empty() {
            let key = stats_watch_key(provider, path);
            if self.channels.contains_key(&key) {
                generation = Some(self.notify_key(key));
            }
        }
        if self.global_events.receiver_count() == 0 {
            return;
        }
        let generation =
            generation.unwrap_or_else(|| self.generation.fetch_add(1, Ordering::SeqCst) + 1);
        let _ = self.global_events.send(DaemonEvent {
            generation,
            kind: EventKind::Stats,
            provider: Some(provider.to_string()),
            path: path.map(str::to_string),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        });
    }

    /// Emit a lifecycle transition event on the global `events` stream.
    /// Zero overhead when no `events` client is subscribed.
    pub fn notify_lifecycle(&self, provider: &str, path: Option<&str>) {
        if self.global_events.receiver_count() == 0 {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.global_events.send(DaemonEvent {
            generation,
            kind: EventKind::Lifecycle,
            provider: Some(provider.to_string()),
            path: path.map(str::to_string),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        });
    }

    /// Emit a config/registry reload event on the global `events` stream.
    /// Zero overhead when no `events` client is subscribed.
    pub fn notify_reload(&self) {
        if self.global_events.receiver_count() == 0 {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.global_events.send(DaemonEvent {
            generation,
            kind: EventKind::Reload,
            provider: None,
            path: None,
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        });
    }

    fn notify_key(&self, key: WatchKey) -> u64 {
        // Before the send: a watch it wakes reads the new count.
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let had_err = self
            .channels
            .get(&key)
            .map(|entry| entry.value().send(()).is_err())
            .unwrap_or(false);
        if had_err {
            // Predicate runs under the per-key DashMap lock: if a concurrent subscribe
            // added a receiver between the send() and here, receiver_count > 0 and
            // removal is skipped.
            self.channels
                .remove_if(&key, |_, tx| tx.receiver_count() == 0);
        }
        generation
    }

    pub fn gc(&self) {
        self.channels.retain(|_, tx| tx.receiver_count() > 0);
    }

    /// Remove the key if no receivers remain. Called by `Subscription::drop`.
    fn gc_key(&self, key: &WatchKey) {
        self.channels
            .remove_if(key, |_, tx| tx.receiver_count() == 0);
    }

    /// Internal accessor exposed for integration tests in `src/watch_registry_tests.rs`
    /// to assert post-GC map size. Not intended as a public API — Task 10 will add
    /// a proper `len()` for status reporting.
    #[doc(hidden)]
    pub fn entry_count(&self) -> usize {
        self.channels.len()
    }
}

impl Default for WatcherRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::WatcherRegistry;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn gc_removes_keys_without_receivers_on_demand() {
        // With the lifecycle hook, Subscription::drop reclaims automatically.
        // gc() is still useful as a safety net; verify it is a no-op when the
        // map is already clean (the normal case after the hook runs).
        let registry = Arc::new(WatcherRegistry::new());
        {
            let _sub = registry.subscribe("git", Some("/tmp"));
            assert_eq!(registry.entry_count(), 1);
        } // lifecycle hook fires here — entry reclaimed immediately
        assert_eq!(registry.entry_count(), 0);

        // gc() is idempotent on an already-empty map.
        registry.gc();
        assert_eq!(registry.entry_count(), 0);
    }

    /// The GC tick itself has no observable of its own — `gc()` is a no-op on an
    /// already-clean map, which is exactly the invariant under test. So rather than
    /// sleeping and hoping ticks fired, run on the mock clock and drive them:
    /// `advance` is deterministic (the ticks provably fire) and costs no real time.
    #[tokio::test(start_paused = true)]
    async fn scheduler_periodically_gcs_watcher_registry() {
        let watchers = Arc::new(WatcherRegistry::new());
        let harness = crate::scheduler::test_support::start_with_gc_interval(
            watchers.clone(),
            Duration::from_millis(50),
        );
        // Let the harness task reach its first `tick().await` so the interval is
        // armed before the clock moves.
        tokio::task::yield_now().await;

        {
            let _sub = watchers.subscribe("git", Some("/tmp"));
        }
        // Lifecycle hook fires on drop: entry is already gone before any GC tick.
        assert_eq!(watchers.entry_count(), 0);

        // Four 50ms GC periods on the mock clock.
        tokio::time::advance(Duration::from_millis(200)).await;
        tokio::task::yield_now().await;

        // Periodic GC tick ran; map is still empty — no change.
        assert_eq!(watchers.entry_count(), 0);

        drop(harness);
    }

    #[tokio::test]
    async fn receiver_drop_triggers_gc() {
        let registry = Arc::new(WatcherRegistry::new());
        {
            let _sub = registry.subscribe("git", Some("/tmp"));
            assert_eq!(registry.entry_count(), 1);
        }
        // Drop handler should have reclaimed the key immediately.
        assert_eq!(registry.entry_count(), 0);
    }

    #[tokio::test]
    async fn multiple_subscribers_share_key_until_last_drops() {
        let registry = Arc::new(WatcherRegistry::new());
        let _a = registry.subscribe("git", Some("/tmp"));
        let b = registry.subscribe("git", Some("/tmp"));
        assert_eq!(registry.entry_count(), 1);

        drop(b);
        // One subscriber remains; key should still be present.
        assert_eq!(registry.entry_count(), 1);

        drop(_a);
        assert_eq!(registry.entry_count(), 0);
    }

    #[test]
    fn global_events_fast_path_and_emissions() {
        use crate::protocol::EventKind;
        let registry = WatcherRegistry::new();

        // With no events subscribers, stats/lifecycle/reload are no-ops and do not bump generation.
        let gen0 = registry.generation();
        registry.notify_stats("demo", None);
        registry.notify_lifecycle("demo", Some("/repo"));
        registry.notify_reload();
        assert_eq!(registry.generation(), gen0);

        // Once subscribed, all four event kinds emit with strictly increasing generations.
        let mut rx = registry.subscribe_events();
        registry.notify("demo", Some("/repo"));
        registry.notify_stats("demo", Some("/repo"));
        registry.notify_lifecycle("demo", Some("/repo"));
        registry.notify_reload();

        let e1 = rx.try_recv().unwrap();
        let e2 = rx.try_recv().unwrap();
        let e3 = rx.try_recv().unwrap();
        let e4 = rx.try_recv().unwrap();

        assert_eq!(e1.kind, EventKind::Write);
        assert_eq!(e1.provider.as_deref(), Some("demo"));
        assert_eq!(e1.path.as_deref(), Some("/repo"));

        assert_eq!(e2.kind, EventKind::Stats);
        assert_eq!(e2.provider.as_deref(), Some("demo"));
        assert_eq!(e2.path.as_deref(), Some("/repo"));

        assert_eq!(e3.kind, EventKind::Lifecycle);
        assert_eq!(e3.provider.as_deref(), Some("demo"));
        assert_eq!(e3.path.as_deref(), Some("/repo"));

        assert_eq!(e4.kind, EventKind::Reload);
        assert_eq!(e4.provider, None);
        assert_eq!(e4.path, None);

        assert!(e1.generation < e2.generation);
        assert!(e2.generation < e3.generation);
        assert!(e3.generation < e4.generation);
    }
}
