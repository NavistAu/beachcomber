use crate::config::EventsConfig;
use crate::protocol::{DaemonEvent, EventKind, FieldChange};
use dashmap::DashMap;
use libbeachcomber::EventsOptions;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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

/// Capacity of the compact `events` broadcast channel. Slow subscribers that
/// fall more than this many events behind receive `EventKind::Resync`.
const GLOBAL_EVENTS_CAPACITY: usize = 256;

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn generate_daemon_id() -> String {
    static NONCE: AtomicU64 = AtomicU64::new(1);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = NONCE.fetch_add(1, Ordering::Relaxed);
    format!("{ts:016x}-{pid:x}-{seq:x}")
}

/// Broadcast receiver returned by [`WatcherRegistry::subscribe_and_snapshot`].
pub enum EventReceiver {
    Compact(broadcast::Receiver<DaemonEvent>),
    Detail(broadcast::Receiver<Arc<DaemonEvent>>),
}

/// Atomic snapshot + live subscription returned by
/// [`WatcherRegistry::subscribe_and_snapshot`].
pub struct EventSubscription {
    pub daemon_id: String,
    pub watermark: u64,
    pub oldest_retained_gen: Option<u64>,
    pub gap: bool,
    pub replay: Vec<Arc<DaemonEvent>>,
    pub rx: EventReceiver,
}

/// Single-lock event hub serializing generation assignment, ring insertion,
/// broadcast publication, and atomic subscribe+snapshot handoff.
struct EventHub {
    next_gen: u64,
    state_ring: VecDeque<Arc<DaemonEvent>>,
    stats_ring: VecDeque<Arc<DaemonEvent>>,
    state_evicted_gen: u64,
    stats_evicted_gen: u64,
    compact_tx: broadcast::Sender<DaemonEvent>,
    detail_tx: broadcast::Sender<Arc<DaemonEvent>>,
    state_ring_capacity: usize,
    stats_ring_capacity: usize,
}

impl EventHub {
    fn new(config: &EventsConfig) -> Self {
        let (compact_tx, _) = broadcast::channel(GLOBAL_EVENTS_CAPACITY);
        let detail_cap = config
            .state_ring_capacity
            .saturating_add(config.stats_ring_capacity)
            .max(GLOBAL_EVENTS_CAPACITY);
        let (detail_tx, _) = broadcast::channel(detail_cap);
        Self {
            next_gen: 0,
            state_ring: VecDeque::with_capacity(config.state_ring_capacity.min(1024)),
            stats_ring: VecDeque::with_capacity(config.stats_ring_capacity.min(1024)),
            state_evicted_gen: 0,
            stats_evicted_gen: 0,
            compact_tx,
            detail_tx,
            state_ring_capacity: config.state_ring_capacity,
            stats_ring_capacity: config.stats_ring_capacity,
        }
    }

    fn oldest_retained_gen(&self) -> Option<u64> {
        match (self.state_ring.front(), self.stats_ring.front()) {
            (Some(a), Some(b)) => Some(a.generation.min(b.generation)),
            (Some(a), None) => Some(a.generation),
            (None, Some(b)) => Some(b.generation),
            (None, None) => None,
        }
    }

    fn merged_replay(
        &self,
        since_generation: Option<u64>,
        recent: Option<usize>,
    ) -> Vec<Arc<DaemonEvent>> {
        if recent == Some(0) {
            return Vec::new();
        }
        let mut merged =
            Vec::with_capacity(self.state_ring.len().saturating_add(self.stats_ring.len()));
        let (mut i, mut j) = (0usize, 0usize);
        let state_len = self.state_ring.len();
        let stats_len = self.stats_ring.len();
        while i < state_len || j < stats_len {
            let take_state = match (self.state_ring.get(i), self.stats_ring.get(j)) {
                (Some(a), Some(b)) => a.generation <= b.generation,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let ev = if take_state {
                let e = &self.state_ring[i];
                i += 1;
                e
            } else {
                let e = &self.stats_ring[j];
                j += 1;
                e
            };
            if since_generation.is_none_or(|since| ev.generation > since) {
                merged.push(Arc::clone(ev));
            }
        }
        if let Some(limit) = recent
            && merged.len() > limit
        {
            let drop_n = merged.len() - limit;
            merged.drain(..drop_n);
        }
        merged
    }
}

pub struct WatcherRegistry {
    channels: DashMap<WatchKey, broadcast::Sender<()>>,
    hub: Mutex<EventHub>,
    daemon_id: String,
    events_config: EventsConfig,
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
        Self::with_config(EventsConfig::default())
    }

    pub fn with_config(events_config: EventsConfig) -> Self {
        let hub = EventHub::new(&events_config);
        Self {
            channels: DashMap::new(),
            hub: Mutex::new(hub),
            daemon_id: generate_daemon_id(),
            events_config,
        }
    }

    /// Unique identifier for this daemon/registry instance.
    pub fn daemon_id(&self) -> &str {
        &self.daemon_id
    }

    /// Configured event ring capacities and diff budgets.
    pub fn events_config(&self) -> &EventsConfig {
        &self.events_config
    }

    /// Diff budgets derived from `[daemon.events]`.
    pub fn diff_limits(&self) -> crate::cache::diff::DiffLimits {
        crate::cache::diff::DiffLimits::from(&self.events_config)
    }

    /// Whether cache writes should compute bounded diffs (true whenever the
    /// state ring retains events or a detail subscriber is connected).
    pub fn should_capture_diff(&self) -> bool {
        if self.events_config.state_ring_capacity > 0 {
            return true;
        }
        self.hub
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detail_tx
            .receiver_count()
            > 0
    }

    /// Oldest retained generation across the event rings, if any.
    pub fn oldest_retained_gen(&self) -> Option<u64> {
        self.hub
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .oldest_retained_gen()
    }

    /// Subscribe to the global passive compact event stream (`{"op":"events"}`).
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.subscribe_compact().1
    }

    /// Atomically read the current generation watermark and subscribe to the
    /// compact event stream.
    pub fn subscribe_compact(&self) -> (u64, broadcast::Receiver<DaemonEvent>) {
        let hub = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        (hub.next_gen, hub.compact_tx.subscribe())
    }

    /// Atomically capture replay snapshot, gap status, watermark, and subscribe
    /// to live events under the single `EventHub` lock.
    pub fn subscribe_and_snapshot(&self, opts: EventsOptions) -> EventSubscription {
        let hub = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let watermark = hub.next_gen;
        let oldest_retained_gen = hub.oldest_retained_gen();
        let evicted_gen = hub.state_evicted_gen.max(hub.stats_evicted_gen);
        let gap = opts
            .since_generation
            .is_some_and(|since| since > watermark || since < evicted_gen);
        let replay = hub.merged_replay(opts.since_generation, opts.recent);
        let rx = if opts.detail {
            EventReceiver::Detail(hub.detail_tx.subscribe())
        } else {
            EventReceiver::Compact(hub.compact_tx.subscribe())
        };
        EventSubscription {
            daemon_id: self.daemon_id.clone(),
            watermark,
            oldest_retained_gen,
            gap,
            replay,
            rx,
        }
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
        self.hub.lock().unwrap_or_else(|e| e.into_inner()).next_gen
    }

    pub fn notify(&self, provider: &str, path: Option<&str>) {
        self.notify_write(provider, path, Vec::new());
    }

    /// Record a write event (with optional bounded leaf diffs) and wake any
    /// matching namespace watchers.
    pub fn notify_write(&self, provider: &str, path: Option<&str>, changes: Vec<FieldChange>) {
        self.record_write(provider, path, changes);
        self.wake_write(provider, path);
    }

    /// Assign the next generation, append the write event to `state_ring`, and
    /// publish to `compact_tx`/`detail_tx`. Safe to call while holding a cache
    /// entry or `memo_paths` guard: never touches `self.channels`, `Cache`, or
    /// `.await`, keeping `Cache -> EventHub` strictly acyclic.
    pub fn record_write(
        &self,
        provider: &str,
        path: Option<&str>,
        changes: Vec<FieldChange>,
    ) -> u64 {
        let changes = (!changes.is_empty()).then_some(changes);
        self.push_event(EventKind::Write, Some(provider), path, changes, None, true)
    }

    /// Wake any watchers subscribed to `(provider, path)`. Call only after
    /// releasing cache entry guards.
    pub fn wake_write(&self, provider: &str, path: Option<&str>) {
        self.wake_key(make_watch_key(provider, path));
    }

    /// A run of `provider`'s Source at `path` finished: what its `:stats`
    /// watches follow. One map lookup when nothing watches.
    pub fn notify_stats(&self, provider: &str, path: Option<&str>) {
        self.notify_stats_with(provider, path, String::new);
    }

    /// Emit a [`EventKind::Stats`] event with an optional summary string.
    /// Zero generation movement when no `:stats` watch and no `events` client
    /// is subscribed.
    pub fn notify_stats_detail(&self, provider: &str, path: Option<&str>, summary: String) {
        self.notify_stats_with(provider, path, move || summary);
    }

    /// Emit a [`EventKind::Stats`] event, evaluating `summary` only when a
    /// `:stats` watch or `events` subscriber needs the detail payload.
    pub fn notify_stats_with(
        &self,
        provider: &str,
        path: Option<&str>,
        summary: impl FnOnce() -> String,
    ) {
        let stats_key = if !self.channels.is_empty() {
            let key = stats_watch_key(provider, path);
            self.channels.contains_key(&key).then_some(key)
        } else {
            None
        };
        let (has_compact, has_detail) = {
            let hub = self.hub.lock().unwrap_or_else(|e| e.into_inner());
            (
                hub.compact_tx.receiver_count() > 0,
                hub.detail_tx.receiver_count() > 0,
            )
        };
        if stats_key.is_none() && !has_compact && !has_detail {
            return;
        }
        let summary = if has_detail || (has_compact && self.events_config.stats_ring_capacity > 0) {
            let text = summary();
            (!text.is_empty()).then_some(text)
        } else {
            None
        };
        let _gen = self.push_event(
            EventKind::Stats,
            Some(provider),
            path,
            None,
            summary,
            stats_key.is_some(),
        );
        if let Some(key) = stats_key {
            self.wake_key(key);
        }
    }

    /// Emit a lifecycle transition event into `state_ring` and any connected
    /// `events` streams.
    pub fn notify_lifecycle(&self, provider: &str, path: Option<&str>) {
        self.notify_lifecycle_detail(provider, path, String::new());
    }

    /// Emit a lifecycle transition event with an optional summary string into
    /// `state_ring` and any connected `events` streams.
    pub fn notify_lifecycle_detail(&self, provider: &str, path: Option<&str>, summary: String) {
        let summary = (!summary.is_empty()).then_some(summary);
        self.push_event(
            EventKind::Lifecycle,
            Some(provider),
            path,
            None,
            summary,
            true,
        );
    }

    /// Emit a config/registry reload event into `state_ring` and any connected
    /// `events` streams.
    pub fn notify_reload(&self) {
        self.push_event(EventKind::Reload, None, None, None, None, true);
    }

    /// Assign the next generation, insert into the appropriate ring buffer, and
    /// publish to `compact_tx` (no detail clone) and `detail_tx`
    /// (`Arc<DaemonEvent>`) under the single `EventHub` lock.
    fn push_event(
        &self,
        kind: EventKind,
        provider: Option<&str>,
        path: Option<&str>,
        changes: Option<Vec<FieldChange>>,
        summary: Option<String>,
        force_when_no_subscribers: bool,
    ) -> u64 {
        let at_ms = now_ms();
        let mut hub = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let has_compact = hub.compact_tx.receiver_count() > 0;
        let has_detail = hub.detail_tx.receiver_count() > 0;
        if !force_when_no_subscribers && !has_compact && !has_detail {
            return hub.next_gen;
        }
        hub.next_gen += 1;
        let generation = hub.next_gen;

        if has_compact {
            let _ = hub.compact_tx.send(DaemonEvent {
                generation,
                kind,
                provider: provider.map(str::to_string),
                path: path.map(str::to_string),
                at_ms: None,
                daemon_id: None,
                watermark: None,
                oldest_retained_gen: None,
                changes: None,
                summary: None,
            });
        }

        let is_stats = kind == EventKind::Stats;
        let ring_cap = if is_stats {
            hub.stats_ring_capacity
        } else {
            hub.state_ring_capacity
        };

        if has_detail || ring_cap > 0 {
            let detail_ev = Arc::new(DaemonEvent {
                generation,
                kind,
                provider: provider.map(str::to_string),
                path: path.map(str::to_string),
                at_ms: Some(at_ms),
                daemon_id: None,
                watermark: None,
                oldest_retained_gen: None,
                changes,
                summary,
            });
            if ring_cap > 0 {
                if is_stats {
                    if hub.stats_ring.len() == ring_cap
                        && let Some(evicted) = hub.stats_ring.pop_front()
                    {
                        hub.stats_evicted_gen = evicted.generation;
                    }
                    hub.stats_ring.push_back(Arc::clone(&detail_ev));
                } else {
                    if hub.state_ring.len() == ring_cap
                        && let Some(evicted) = hub.state_ring.pop_front()
                    {
                        hub.state_evicted_gen = evicted.generation;
                    }
                    hub.state_ring.push_back(Arc::clone(&detail_ev));
                }
            }
            if has_detail {
                let _ = hub.detail_tx.send(detail_ev);
            }
        }

        generation
    }

    fn wake_key(&self, key: WatchKey) {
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
    use super::{EventReceiver, WatcherRegistry};
    use crate::config::EventsConfig;
    use crate::protocol::{EventKind, FieldChange};
    use libbeachcomber::EventsOptions;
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
        let registry = WatcherRegistry::new();

        // With no events subscribers, stats is a no-op and does not bump generation.
        let gen0 = registry.generation();
        registry.notify_stats("demo", None);
        assert_eq!(registry.generation(), gen0);

        // Lifecycle and reload always record into state_ring even with no subscribers.
        registry.notify_lifecycle_detail("demo", Some("/repo"), "source(s) -> active".into());
        registry.notify_reload();
        let snap = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: Some(10),
            since_generation: None,
        });
        assert_eq!(snap.replay.len(), 2);
        assert_eq!(snap.replay[0].kind, EventKind::Lifecycle);
        assert_eq!(snap.replay[1].kind, EventKind::Reload);
        drop(snap);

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

    #[test]
    fn stats_with_skips_closure_when_unsubscribed() {
        let registry = WatcherRegistry::new();
        let mut called = false;
        registry.notify_stats_with("demo", None, || {
            called = true;
            "should not run".into()
        });
        assert!(!called);

        let _rx = registry.subscribe_events();
        registry.notify_stats_with("demo", None, || {
            called = true;
            "ran".into()
        });
        assert!(called);
    }

    #[test]
    fn dual_ring_oldest_retained_gen_and_gap_stay_consistent() {
        let registry = WatcherRegistry::with_config(EventsConfig {
            state_ring_capacity: 3,
            stats_ring_capacity: 2,
            ..EventsConfig::default()
        });
        let _sub = registry.subscribe_events();

        // Case 1: retained Stats event (gen 1) predates state_ring.front() (gen 3).
        registry.notify_stats_detail("s", None, "first".into()); // gen 1
        for i in 0..4 {
            registry.notify(&format!("w{i}"), None); // gens 2,3,4,5 (state evicted 2, retains 3,4,5)
        }
        let snap = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: Some(10),
            since_generation: Some(1),
        });
        assert_eq!(
            snap.oldest_retained_gen,
            Some(1),
            "oldest_retained_gen must cover both rings"
        );
        assert!(snap.gap, "state_evicted_gen=2 means since=1 has a gap");

        // Case 2: evicted Stats event triggers gap even when state_ring is non-empty.
        for i in 0..4 {
            registry.notify_stats_detail("s", None, format!("flood {i}")); // gens 6,7,8,9 (stats evicted 1,6,7)
        }
        let snap = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: Some(10),
            since_generation: Some(6),
        });
        assert!(snap.gap, "stats_evicted_gen=7 means since=6 has a gap");
        assert_eq!(snap.oldest_retained_gen, Some(3));

        let exact = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: Some(10),
            since_generation: Some(7),
        });
        assert!(!exact.gap, "since=7 equals stats_evicted_gen=7 (no gap)");
    }

    #[test]
    fn compact_channel_strips_detail_and_rings_stay_isolated() {
        let registry = WatcherRegistry::with_config(EventsConfig {
            state_ring_capacity: 10,
            stats_ring_capacity: 4,
            ..EventsConfig::default()
        });
        let mut compact_rx = registry.subscribe_events();

        for i in 0..5 {
            registry.notify_write(
                "p",
                None,
                vec![FieldChange {
                    field: "k".into(),
                    facet: Some("comb:put".into()),
                    source: Some("put".into()),
                    old: None,
                    new: Some(serde_json::json!(i)),
                    truncated: false,
                }],
            );
        }
        let c = compact_rx.try_recv().unwrap();
        assert_eq!(c.changes, None);
        assert_eq!(c.summary, None);
        assert_eq!(c.at_ms, None);

        for i in 0..20 {
            registry.notify_stats_detail("noisy", None, format!("run {i}"));
        }

        let sub = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: Some(50),
            since_generation: None,
        });
        assert!(!sub.gap);
        assert_eq!(sub.replay.len(), 9);
        assert_eq!(
            sub.replay
                .iter()
                .filter(|e| e.kind == EventKind::Write)
                .count(),
            5
        );
        assert_eq!(
            sub.replay
                .iter()
                .filter(|e| e.kind == EventKind::Stats)
                .count(),
            4
        );
        assert!(
            sub.replay
                .windows(2)
                .all(|w| w[0].generation < w[1].generation)
        );
    }

    #[test]
    fn since_generation_gap_boundary_is_exact() {
        let registry = WatcherRegistry::with_config(EventsConfig {
            state_ring_capacity: 3,
            stats_ring_capacity: 2,
            ..EventsConfig::default()
        });
        for i in 0..5 {
            registry.notify(&format!("p{i}"), None);
        }
        // Retained generations: 3, 4, 5 (evicted through 2).
        let at_boundary = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: None,
            since_generation: Some(2),
        });
        assert!(!at_boundary.gap);
        assert_eq!(
            at_boundary
                .replay
                .iter()
                .map(|e| e.generation)
                .collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        assert_eq!(at_boundary.oldest_retained_gen, Some(3));

        let behind = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: None,
            since_generation: Some(1),
        });
        assert!(behind.gap);
        assert_eq!(
            behind
                .replay
                .iter()
                .map(|e| e.generation)
                .collect::<Vec<_>>(),
            vec![3, 4, 5]
        );

        let future = registry.subscribe_and_snapshot(EventsOptions {
            detail: true,
            recent: None,
            since_generation: Some(99),
        });
        assert!(future.gap);
        assert!(future.replay.is_empty());
        assert!(matches!(future.rx, EventReceiver::Detail(_)));
    }
}
