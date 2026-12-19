---
sidebar_position: 1
title: Architecture
---

# beachcomber Architecture

This internal reference for contributors explains how the daemon (`comb daemon`) is structured, how its components interact, and why key design choices were made.

---

## 1. System Overview

```mermaid
graph TB
    CLI["CLI / consumer"] -->|"Unix socket (NDJSON)"| Server

    Server["Server · server.rs<br/>one tokio task per connection"] -->|cache| Cache["Cache · DashMap"]
    Server -->|"scheduler messages (mpsc)"| Scheduler

    Scheduler["Scheduler · scheduler.rs<br/>single async event loop"] --> SB["spawn_blocking<br/>(thread pool)"]
    Scheduler --> Registrar["Registrar · watcher.rs<br/>worker thread, owns the FsWatcher (notify crate)"]
    Scheduler --> Watchdog["Watchdog<br/>(heartbeat monitor)"]

    SB --> Provider["Arc‹dyn Source›<br/>Source::execute() → Result‹SourceResult›"]
    Provider --> Put["Cache.put_source()"]
```

Data flow summary:

- **Read path:** Client → Server → `Cache.get()` → response (no provider runs).
- **Write path:** Trigger (filesystem event or poll timer) → Scheduler → `spawn_blocking(source.execute())` → `Cache.put_source()`.
- **Miss path:** Client requests an uncached key → Server starts the instance's run (or joins the one in flight) → the run executes on `spawn_blocking` and writes its result to the cache → the waiting read answers from the new value.

The Server and Scheduler share `Arc<Cache>` and `Arc<ProviderRegistry>`. The Server sends messages to the Scheduler over an `mpsc::Sender<SchedulerMessage>`. The Scheduler owns all demand and poll state as well as the table that routes filesystem events to instances, while its `Registrar` worker thread owns the `FsWatcher` and performs every watch registration so the event loop never blocks.

---

## 2. Module Map

| File | Responsibility |
|---|---|
| `src/lib.rs` | Module declarations only. |
| `src/daemon/` | Process lifecycle (fork, PID file, socket wait, `run_daemon_with_cancel`) and scheduler heartbeat watchdog. |
| `src/singleton/` | Single-daemon enforcement via PID-file `flock`, build-identity supersession, binary self-watch, and orphan reaping. |
| `src/server.rs` | Unix socket accept loop; spawns one tokio task per connection. |
| `src/server/` | Request dispatch (`connection.rs`), per-op handlers (`read`, `put`, `refresh`, `status`, `introspect`, `watch`), response assembly (`answer.rs`), and `:cache` / `layers` formatting (`cache_facet.rs`). |
| `src/scheduler/mod.rs` | Single async event loop handling refreshes, filesystem events, query activity, poll ticks, and watchdog heartbeats. |
| `src/scheduler/lifecycle.rs` | `LifecycleRegistry` state machine (`Active` → `Decay` → `Evicted`) with exponential backoff; see §5. |
| `src/cache/` | Lock-free `DashMap` store (`"provider\0path"` → `CacheEntry`) with per-writer `Origin` maps; `src/persist.rs` manages bundled SQLite (`rusqlite`, WAL mode) stores via `PersistManager`. |
| `src/run.rs` | `Runs` coordinates at most one in-flight and one queued run per instance on the blocking pool under a timeout, and lets reloads supersede in-flight runs. |
| `src/watcher.rs` | `FsWatcher` (`notify` wrapper) and the `Registrar` worker thread that moves watched paths through `Pending` → `Active` (or `Failed`). |
| `src/protocol.rs` | Re-exports `libbeachcomber::protocol` (`Request`, `Response`, and `status`/`introspect`/`hello` payloads) shared by the daemon, CLI, C ABI, and SDKs. |
| `src/query.rs` | Request planning: `Key::parse` (provider, segments, and `:put`/`:source`/`:cache` facets via `libbeachcomber::key::split_facet`), `Dir` (path hierarchy anchored at `$HOME`), and `QueryPlan::build` (source demand for `Get` and `Watch`). |
| `src/config.rs` | Layered TOML configuration loading from XDG directories (`Config`, `DaemonConfig`). |
| `src/provider/mod.rs` | `Source` trait (`ConfigSource` in production), provider/source metadata, `FieldSchema`, `SourceResult`, and `expand_abs_path()`; `src/provider/schedule.rs` defines `Schedule`. |
| `src/provider/registry.rs` | `ProviderRegistry` storing declared Sources, metadata, `declared_sources` lookup (`sources_for_key`), and registration-time validation. |
| `src/watcher_registry.rs` | Broadcast channel registry for `watch` subscribers, keyed by `(provider, path, source)` with relative `patterns` and absolute `abs_paths`. |
| `src/plugin/` | Compiled-in plugins (`StaticLibrary` `extern "C"` tables checked before search paths): `sys/` for OS facts and `git/` for repository facts (git env isolated in `src/boundaries/git.rs`). |
| `src/provider/config_source.rs` | `ConfigSource`, executing Jinja `root`/`data`/`result` lines (`exec`, `url`, `plugin`) built from `[daemon.providers.<p>.sources.<s>]` by `src/shape/build.rs`. |
| `src/trust/` | Content-addressed approval for external files (`$XDG_STATE_HOME/beachcomber/trust.json`, audit log, snapshots, verified reads, git worktree rules, and `comb trust` review model). |
| `src/project/` | `.comb.toml` loading and trust integration; `Projects` caches per-directory project files (using `query::Walked` stamps) and marks untrusted leaves in read memos. |
| `src/client.rs` | Consumer-side socket clients: one-shot `Client` and persistent `ClientSession`. |

Every provider is defined as a shipped configuration file in `defaults/`:

- `git` (`defaults/git.toml`) defines six config Sources (`head`, `refs`, `diff`, `branches`, `lineage`, `status`), each calling the compiled-in `git` plugin (`src/plugin/git/`).
- `hostname`, `user`, `uname`, `load`, `uptime`, `battery`, and `network` (`defaults/<name>.toml`) each define a config Source calling the compiled-in `sys` plugin (`src/plugin/sys/`), while `mise` runs `mise ls --current --json`.
- `terraform`, `python`, `direnv`, `asdf`, `aws_profiles`, `gcloud_configs`, and `sudo` are pure config Sources that read files directly from disk with no Rust provider code behind them.
- `aws_profiles` and `gcloud_configs` act as **data providers** whose cached fields are indexed by client-side templates in `defaults/aws.toml` and `defaults/gcloud.toml` (exposing the `aws` and `gcloud` namespaces).
- `conda`, `op`, `kubecontext`, and `talos` are template-only namespaces in `defaults/` (the last two call `kubectl` and `talosctl` client-side via `_.exec()`).

Because the daemon writes `defaults/` and composes it as the lowest configuration layer, any line in a shipped provider can be overridden in `config.toml` or `conf.d/`.

### Provider→Source layering

The Provider/Source/Field model has three layers:

- **Provider** — a named namespace (for example, `git`) that declares one or more Sources. Cache entries are still keyed at this level (`"provider\0path"`).
- **Source** — a single execution unit with one schedule (its `return` line), one set of fields, and one lifecycle entry. Lifecycle state, watches, and failure backoff are keyed by `(provider, path, source)`. For example, `git` defines `head`, `refs`, `diff`, `branches`, `lineage`, and `status`.
- **Field** — a typed value belonging to exactly one Source within a Provider.

To route a query key to its Source, the registry walks upward through the key's path segments and picks the nearest ancestor node that declares a Source. For example, `mise.node.version` resolves to the Source declaring `node`. A Source whose field names are dynamic declares a sentinel (`<tool>`) that answers for the provider node itself.

**Lifecycle keying** uses `(provider, path, source)`. Each Source instance maintains its own `Active` / `Decay` / `Evicted` state independently of sibling Sources at the same `(provider, path)`.

**Cache layout.** Each `CacheEntry` stores one `CacheSourceEntry` (`fields`, `last_refreshed`, `expected_interval_secs`, `validity`) per writer: `CacheEntry.sources` is keyed by Source name, alongside dedicated slots for static writers (`put`, `memo`, and `configs` in configuration-layer order). Each record identifies its writer with an `Origin` (`Source(name)`, `Put`, `Memo`, `Config(file)`, `Computed(line)`), formatted for readers by `Origin::presented_label` as `source(head)`, `put`, `memo`, `config(<file>)`, or `computed(result)`. Writes target either a Source (`cache.put_source(provider, path, source_name, …)`) or a static writer (`cache.write_static(namespace, path, &origin, …)`). Facet namespaces (colon-prefixed metadata views such as `git:cache`) are constructed by `cache::facet_of(namespace, Facet)`.

**Persistence (`PersistManager`).** Named bundled-SQLite databases (`[daemon.persist.stores.*]`, with built-in `default` and `history` stores) run in WAL mode (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`):

- **Unified schema:** Every store writes to a `records` table `(id, key, path, layer, source_name, data, meta, deleted, recorded_at, expires, retain_until, schema)` indexed by `(layer, key, path, source_name, id DESC)`.
- **Startup replay vs on-demand reads:** `:put:persist` overlays and persisted `eval:memo` records replay into memory on startup. By contrast, `:comb:source:persist`, `:eval:memo:persist`, and `:history` are never duplicated in `DashMap`; they are read from SQLite only on cold misses or explicit facet and history queries, keeping warm reads SQLite-free.
- **Async writes and pruning:** Writes execute off the tokio runtime via `spawn_blocking` and enforce `dedupe` and `max_rows`. A periodic housekeeping pass prunes expired `retain_until` rows while always retaining the single latest non-deleted row per `(layer, key, path, source_name)` (unless expired by an explicit `--ttl`).

**Watch registration.** Watches are tracked per `(provider, path, source)`. Each Source declares relative `patterns` (matched within the instance's root) and/or absolute `abs_paths` (for example, `$XDG_CONFIG_HOME/mise`), with `expand_abs_path()` expanding `~`, `$HOME`, and XDG environment variables at registration time. When the first subscriber needs a path, the Scheduler requests registration from the `Registrar` worker thread, avoiding main-loop stalls (FSEvents can take seconds on a loaded host). While registration is in flight, the path is `Pending` and emits no events. A nonexistent path is watched via its nearest existing ancestor directory and promoted once an event reveals that it exists. Failed registrations are retried on the next demand and surfaced by `comb check daemon`.

### Provider execution

Sources implement `Source::execute(dir) -> Result<SourceResult, String>`. The Scheduler executes each Source independently on `tokio::task::spawn_blocking` and writes the result to `CacheEntry.sources[source_name]`, leaving sibling Sources untouched.

Each Source has one **instance** per resolved root directory. `Source::root(dir)` returns `Some(root)` for a project-rooted instance, or `None` for the single global instance at `~` (used when a config Source has no `root` line or does not override `root`). Each instance has its own lifecycle key and cache sub-entry at `(provider, root, source)`.

Instance resolution follows one of two modes:

- **Cascade (default):** A read checks the nearest instance (`root(dir)`) first. If the key is missing, it walks up to `root(parent(root))` and repeats until it reaches the instance at `~`. Namespace reads merge every instance along the chain with nearer instances winning per leaf. For example, `asdf` uses a single `tools` Source so `asdf.node` comes from the project's `.tool-versions` while `asdf.go` falls back to `~/.tool-versions`.
- **Nearest:** A `nearest` Source (`git`, `direnv`, `python`, `terraform`) answers only from the instance returned by `root(dir)`. Missing keys stay absent without walking upward, and finding no root means no instance runs and `~` is not used as a fallback.

Cache keys use `"provider\0root"` for rooted instances and bare `"provider"` for the instance at `~`. A single provider can hold both kinds of entries simultaneously.

### Config shape and reload

Configuration has two top-level roots: `[daemon]` holds daemon settings and `providers`, while `[client]` holds `providers.<p>.template`. A provider exists if either root references it. The shape layer (`src/shape/`) builds providers from the composed configuration files (`defaults/*.toml`, `config.toml`, `conf.d/*.toml`):

- Each config Source is a Jinja definition (`root`, `data`, `result`, `return`) whose `_` prototypes and `| super` chains are resolved at load time.
- Its `return` decorators (`poll`, `watch`, `ttl`, `failback`, `budget`, `timeout`, `nearest`) compile into the Source's `Schedule`.
- Provider-level `template`, `data`, `result` / `result.<field>`, and `return` lines are validated at load time (with no I/O).
- Setting `enabled = false` causes the registry to treat the provider as having no Sources.

A Source's lines may call other Sources via `sources.<s>()` or `daemon.providers.<p>.sources.<s>()`:

- **Load-time validation:** Call graphs are analyzed at load time, so unknown callees and static call cycles are load errors.
- **Runtime execution and cycle guard:** A call returns the callee's stored record. If the callee has nothing stored, it runs once inline while the caller waits on its blocking thread. If waiting would close a runtime cycle of runs waiting on one another, the caller reads the last stored value instead.
- **Demand and freshness propagation:** The Scheduler keeps any callee demanded by a Source's last run warm so callees decay alongside their callers. A caller's record is treated as changed whenever any transitive callee's input changes or a callee stores a newer value (expired callees do not count).
- **Decay depth:** Decay depth is stored as cache data and read from `<p>:cache._.decay` when a lifecycle entry registers.

The configuration self-watch classifies every edit. Changes confined to `[daemon.providers]` or `[client.providers]` reload in place: the new providers are built and the facet reseed is planned first, and only if both succeed are they swapped in and reconciled with the Scheduler (Sources whose body changed or disappeared are evicted, Sources whose schedule changed are retuned in place, and unchanged Sources remain untouched). Editing any bare `[daemon]` or `[client]` key restarts the daemon.

---

## 3. Request Lifecycle: `comb get git.branch .`

This traces the full path from CLI invocation to output on stdout.

**Step 1: CLI entry point (and client-local fast path)**

Before opening a socket, `comb get` checks whether the requested key qualifies for the **client-local fast path** (`src/cli/local_fast.rs`). Pure-file Sources (such as `git.sources.head` reading `.git/HEAD`) and pure `[client.providers.*]` templates with no `comb.*` references, no acting calls, and no active daemon overlay marker evaluate directly in-process with zero Unix-socket I/O (~19–22 µs).

Otherwise, `comb get` resolves the socket path in order: `--socket` → `[daemon] socket_path` → `$BEACHCOMBER_SOCKET` → `/tmp/beachcomber-<uid>/sock` (`libbeachcomber::socket::resolve`). If no daemon is listening, `cli::connect` first checks for fatal configuration errors (`Config::refusals`, such as an unusable `socket_path`) and reports them before spawning; non-fatal errors are excised so the daemon can still start (`config::excise`). Finally, `libbeachcomber::spawn::ensure` launches `comb daemon --socket <path>` as a detached child (appending stderr to the daemon log) and waits up to ~1.6 s for the socket to appear. Every SDK spawns through the same helper.

**Step 2: Socket connection**

The client opens a Unix stream to the socket and verifies peer credentials (`getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux) against `getuid()`. The server enforces the same peer-UID check on `accept()`, binds the socket `0600` inside a verified non-symlink `0700` directory owned by `getuid()`, and opens the PID file with `O_NOFOLLOW`. A one-shot `comb get` opens a fresh connection, whereas `ClientSession` consumers (prompts, status bars) reuse a persistent connection.

**Step 3: Request serialisation**

The CLI resolves `"."` against the caller's working directory to an absolute path (the daemon refuses relative paths), constructs:

```json
{"op":"get","key":"git.branch","path":"/home/user/myrepo"}
```

and writes it as a single newline-terminated line.

**Step 4: Server receives the request**

`Server::run()` has accepted the connection and spawned `handle_connection()` as a tokio task. The task reads lines from a `BufReader` and deserialises them into `Request::Get { key: "git.branch", path: Some("/home/user/myrepo"), .. }`.

**Step 5: Key splitting**

`protocol::split_key("git.branch")` returns `("git", Some("branch"))`, giving provider `"git"` and field `"branch"`.

**Step 6: Path resolution**

`QueryPlan::build` normalises the absolute path (skipping `realpath` on warm reads when the client sets `physical: true`). It then resolves which instance of each demanded Source answers for that directory via `Source::root`, nearest first. A Source with no `root` line has a single instance at `~` regardless of path.

**Step 7: Cache lookup**

`cache.record_state("git", Some(root), "head")` looks up `"git\0<root>"` in the `DashMap`. By default, warm reads serve directly from memory, checking lifetime/staleness and relying on background watchers and poll timers for invalidation (no per-read `kept_root` directory `stat`s, input `stat`s, or FSEvents `Barrier` waits). When `--fresh` (`fresh: true` on wire `get`, `Session::set_fresh(true)`) is set, the read synchronously validates the walked root directories, every stamped input (`Source::inputs`, `watch(...)`, and files read by the Source), and any tree-watch barrier before answering. A valid record is returned as-is without running the Source.

**Step 8: Field extraction**

The handler looks up the `head` Source (via `sources_for_key` for `git.branch`) and reads `entry.sources["head"].fields.get("branch")`. It converts the `Value::String` to a `serde_json::Value` and wraps it in `Response::ok(data, age_ms)`.

**Step 9: Response formatting**

The server sends the NDJSON response as-is, with no server-side text or shell rendering. The CLI's formatting layer converts the JSON `data` into the requested output format (text, shell, etc.) client-side.

**Step 10: CLI prints and exits**

The client reads the response line, strips metadata, and writes the formatted output to stdout.

**On a cache miss:**

When no record exists for the instance, the Server calls `Runs::start` to start a run (or join one already in flight). The run executes on `tokio::task::spawn_blocking` and writes its result to the cache itself. The read waits for that run and returns the new value in the same response, so the client receives data on its first query with no empty response or polling step. If the client disconnects while waiting, the run continues and still records its result.

**On a stale record, or an invalid record under `--fresh`:**

- **Stale vs invalid:** A record older than its Source's poll interval is `stale`. Under `--fresh`, a record whose stamped input files changed since its run (for example, `git checkout` rewrote `HEAD`) is `invalid`.
- **Budget and `--wait`:** In either case, the read triggers the Source and waits up to the Source's budget (`budget(...)`, else `[daemon] budget`, default `50ms`), measured from the start of the read. An explicit `wait` (`--wait 0`, `--wait 2s`, `--wait forever`) overrides the budget as well as the default wait-to-completion behavior of cold or `--force` reads.
- **Joining vs queuing:** A stale record joins any run already in flight. An invalid record joins the in-flight run only if that run's stamped inputs still match disk; otherwise it joins the run queued behind it.
- **Fallback and parallelism:** If the run finishes within the wait, the read returns the fresh value. Otherwise it returns the stored value while `:cache.<field>.executing` reports `true`, and the run updates the cache for subsequent reads and `watch` subscribers. Namespace reads start all needed Source runs in parallel before waiting on any of them.

When `--fresh` is passed, a read after a file change returns the new value even if the OS file event has not arrived yet; without `--fresh`, warm reads serve directly from memory and rely on background watchers and poll timers. Because each run stamps its declared inputs immediately before executing, a concurrent modification during execution fails the next `--fresh` check rather than leaving a stale answer.

A record's tracked inputs consist of its declared `watch(...)` paths plus up to 64 files read by the Source's lines during execution (`MOST_TOUCHED` in `libbeachcomber::fs`), stamped immediately before each read (`read`, `stat`, `realpath`, probed `lup` paths, and `glob` directories). Past 64 files, additional files are not checked on read and the daemon logs a one-time notice per Source. A `root` line's walk is cached separately per directory by the registry rather than stored as a run input.

Files read inside an `_.exec()` subprocess, or changes deeper than a checked directory, remain eventually consistent via background watches and polls. Reads of `:cache`, `:put`, or `:source`, `watch` frames, `status`, and `refresh` do not run input checks.

---

## 4. Provider Execution Lifecycle: Filesystem Event -> Cache Write

This traces what happens when the user saves a file in a watched git repository.

**Step 1: OS delivers an inotify/kqueue event**

The `notify` crate's `RecommendedWatcher` receives the event on a background thread and invokes the closure registered in `FsWatcher::new()`. The closure ignores read-only access events (inotify reports every open, while close-after-write events are kept) and sends `event.paths` over the `mpsc` channel via `tx.blocking_send`.

**Step 2: Scheduler receives the event**

The Scheduler's `tokio::select!` loop receives `Some(paths) = fs_rx.recv()`. Any path currently watched via an ancestor directory is re-checked first (`Registrar::look_again`), and the changed paths are then routed to subscribers.

**Step 3: Path matching**

`resolve_keys_from_paths` scans `watch_paths` (`HashMap<PathBuf, Vec<Subscription>>`, where each subscription maps a lifecycle key to the patterns an event below that path must match) for any registered watch path that equals or prefixes a changed path. A pattern containing `/` matches by whole path components: `.git/index` matches `.git/index` and `.git/refs` matches `.git/refs/heads/main`, while `.git/index.lock` matches neither.

**Step 4: Debounce and start the run**

An `Active` entry accepts the event via `LifecycleRegistry::on_fsevent` (decaying entries have no watches, so late events are ignored). Source instances wait for changes to settle — 30 ms after the last event, capped at 500 ms after the first (`Settling`) — so bursts of writes from a single command do not trigger mid-operation runs. `Scheduler::fire` then acts on the event: for a Source instance, `self.execute_source("git", "refs", Some("/home/user/myrepo"), Want::Fresh)` requests a run starting after the event (`Runs::start`); for a memo, it drops the memo's hash.

For a Source watching an entire tree (`watch('.', ...)`), filesystem events do not trigger a background run or reset decay. Instead, they increment a generation counter (`TreeEvents`) that the Source records before starting. When `--fresh` runs `Validity::check`, a mismatch marks the record invalid so the read triggers a fresh run. Until the root watch registration completes — and while the instance is decaying with no active watches — tree-watched records are treated as invalid under `--fresh`.

When `--fresh` is set, a read of a tree-watched Source first passes through `Barrier` (`src/watcher.rs`) so any already-completed filesystem writes are processed by the Scheduler before validity is checked. `Barrier` touches a daemon-owned sentinel file watched by the same watcher and waits up to 20 ms for that event to arrive at the Scheduler loop (because watcher delivery is ordered, all prior events have already been processed). On macOS, 17 extra touches push the kernel past its 16-event threshold so `fseventsd` flushes immediately (~0.9 ms instead of its ~11 ms timer). Concurrent `--fresh` readers share the next barrier, and a whole-provider read passes at most one. Default warm reads (without `--fresh`) skip `Barrier` and serve directly from memory; under the polling fallback, `Barrier` is a no-op.

**Step 5: One run per instance**

If a run of the instance is already in flight (whether started by a read, poll, or refresh), a fresh request queues one run behind it, and every subsequent fresh request before it starts shares that queued run. At most one run is in flight and one is queued per instance. A poll or cold read joins the in-flight run instead.

**Step 6: Failure backoff check**

Before starting a new run, `Runs::start` checks the failure state. If the Source has exceeded its failure threshold (default 3) and is inside its exponential backoff window (starting at the failback interval, default `1s`, doubling for 4 levels), no run starts unless `--force` is passed. A config Source configures both values on its `return` line (`| failback(interval, count)`; the shipped abstract Source uses `failback('1s', 3)`). Only the Source's compiled metadata is consulted at schedule time; no config table is read during scheduling.

**Step 7: spawn_blocking**

The run executes in its own task:

```rust
runtime.spawn(async move {
    let result = tokio::time::timeout(
        timeout,
        tokio::task::spawn_blocking(move || {
            let _here = Here::enter(run, reads.clone()); // the run's account, on its thread
            let declared = Stamped::take(source.inputs(&invalidation, root));
            let result = source.execute(dir);             // the lines stamp what they read into `reads`
            (result, Validity::of(declared.and_read(reads.touches())))
        }),
    ).await;
    settle.finish(result);
});
```

Declared inputs are stamped on the blocking thread immediately before `execute`, each file read by the Source's lines is stamped as it is read, and the combined validity is stored with the record.

`spawn_blocking` moves `Source::execute()` onto tokio's dedicated blocking thread pool so the Scheduler loop and connection tasks continue unblocked. The Scheduler does not wait on the task; a waiting read awaits the `Run` handle it received.

**Step 8: Source executes**

The matching config Source (for example, `git`'s `refs`) renders its `data` line, calling the compiled-in `git` plugin (`src/plugin/git/`) to read `.git/HEAD`, `.git/refs/`, the stash log, and related state, and returns a `SourceResult`.

**Step 9: Cache write**

Back in the run's task, under the run table's lock (the same lock a reload uses to supersede in-flight runs), a successful result calls `cache.put_source("git", Some("/home/user/myrepo"), "refs", fields, schedule)`. This replaces only that Source's record, leaves sibling Sources untouched, and writes the `Schedule` (poll interval and decay) into the adjacent `git:cache` entry. A failure writes nothing — preserving the last good value — and counts toward failback.

**Step 10: What follows**

Waiters receive the run's outcome, and any queued run starts immediately; otherwise the instance's slot is released.

**A memo's file event**

A **memo** (a cached template leaf value stored via `| cache()`) watches the absolute paths recorded by its write-back. Its subscription routes events to the memo's own lifecycle key (`source` = `Origin::Memo`, displayed as `memo`; `node` = the leaf). No provider runs: `fire` calls `Cache::drop_memo_hash`, removing the memo's `hash` from `<p>:cache.<leaf>` at the memo's directory and notifying the namespace so any watcher of the leaf re-renders, misses, and writes the memo afresh. The file event does not signal demand or extend the memo's window.

---

## 5. Demand-Driven Cache Lifecycle

**Demand signal**

Every `get` request sends `SchedulerMessage::QueryActivity { provider, instances }` to the Scheduler with one `(source, root)` entry for every instance the read touched. The Scheduler records the current timestamp in its `demand` map for each instance. If an instance is newly demanded, the Scheduler immediately registers polling (from provider metadata) and filesystem watches (relative `watch` paths under the instance's root; none for relative paths on the `~` instance), and starts a run if nothing is stored (or adopts the in-flight run started by a cold read).

**Active window and decay transition**

There is no fixed grace period. Each Source instance stays `Active` for its configured Active window (`poll_interval × poll_count` after its last read; watch-only Sources use the default `60s × 12`, or 12 minutes). When the Active window elapses with no reads:

- Filesystem watches for that instance are removed (if no other active instances share the watch path).
- The instance enters the exponential decay sequence managed by `LifecycleRegistry` (`src/scheduler/lifecycle.rs`).

**Cache lifecycle (decay sequence)**

Lifecycle state is tracked **per source instance** at `(provider, path, source)`. Sibling sources at the same `(provider, path)` decay independently. `LifecycleRegistry` in `src/scheduler/lifecycle.rs` owns the state machine:

```mermaid
stateDiagram-v2
    [*] --> Active : demand present
    Active --> Decay1 : Active window expires  (default depth 4)
    Decay1 --> Decay2
    Decay2 --> Decay3
    Decay3 --> Decay4
    Decay4 --> Evicted : cache.remove()
    Decay1 --> Active : QueryActivity
    Decay2 --> Active : QueryActivity
    Decay3 --> Active : QueryActivity
    Decay4 --> Active : QueryActivity
```

Each decay step doubles the poll interval and step duration relative to the previous step. The number of steps is the entry's `decay` (default `4`, configured via `<p>:cache._.decay`). At `Evicted`, `cache.remove()` is called. If `QueryActivity` arrives during any decay stage, the instance is immediately reinstated to `Active` and its watches are re-registered. Because an instance watches its files only while `Active`, an idle daemon holds no kernel watches and file events never reinstate a decaying entry; `--fresh` reads synchronously stat the record's inputs while watches are absent.

The state machine has only three states — `Active`, `Decay` (steps `1` through `decay`), and `Evicted` — with no separate grace, slow-poll, or frozen states.

**Static addresses: puts and memos**

- **Lifecycle ownership:** A `put` with a `--ttl` and every memo are independent lifecycle entries keyed by their address (`Key.node`). Reads never signal demand or renew them; only a new write (`PutWritten` or `MemoWritten`) starts the entry afresh and replaces any entries it displaced.
- **TTL expiration:** A `ttl` of `T` keeps the entry live for `T`, then stale for `T`, and evicts it at roughly `2T` (`Cache::evict_put`, `Cache::evict_memo`). A TTL never triggers a background run; for a memo, its hash is dropped when the live window ends.
- **Memo watches:** A memo's `watch` paths register through `Registrar` on write and exist only while the entry is `Active` (they are dropped on decay). A write-back naming an already-watched path reuses its registration.
- **Watch-only memos:** A memo without a `ttl` stays `Active` for the default 12-minute window, then steps down its provider's `_.decay` ladder and is evicted roughly six hours after its write at the default depth. If a watched file changes after the memo decays, the client catches it by folding the files' stamps into the memo's hash so the stored hash no longer matches.
- **Reload behavior:** Config reloads leave existing puts and memos intact; a memo picks up an updated `_.decay` on its next write.

**Idle shutdown**

When `[daemon] idle_shutdown` is unset (the default), the daemon stays resident. When it is set, the daemon exits once `lifecycle.is_empty()` holds, no client-written `put` records remain, and no activity has been seen for that duration. Records seeded from configuration (`config(...)` rows) do not keep the daemon alive.

---

## 6. Concurrency Model

**Tokio runtime**

The daemon runs on a multi-threaded tokio runtime. The Server spawns one lightweight async I/O task per connection, and the Scheduler runs as a single async task with a `tokio::select!` loop.

**spawn_blocking for providers**

All provider `execute()` calls run on `tokio::task::spawn_blocking`. This isolates blocking work on a dedicated thread pool (separate from async worker threads) so slow providers (`git`, `battery`, `network`) cannot starve the Scheduler loop or connection handlers. Tokio manages and scales the pool with available cores.

**DashMap for cache**

`Cache` wraps a `DashMap<String, CacheEntry>`. Fine-grained shard locking allows concurrent reads and writes without a global mutex, keeping cache reads — the hot path hit on every client request — effectively lock-free under contention.

**`Arc<dyn Source>` for registry**

Sources are stored as `Arc<dyn Source>` in the registry, keyed by `(provider_name, source_name)`. When the Scheduler executes a Source, it calls `registry.source(provider, source)` to obtain an `Option<Arc<dyn Source>>` and moves the cloned `Arc` into `spawn_blocking`. A registry is immutable once built (reloads swap in a new registry), so concurrent reads across tasks are contention-free.

**Scheduler-owned mutable state**

The Scheduler owns its coordination state — lifecycle entries (demand, poll, and decay timers) and the file-event routing table — exclusively from its single task, so it requires no locking. The run table (`src/run.rs`) and failure state are shared behind a `Mutex` across the Scheduler, request tasks, and run tasks, and persist across registry reloads.

**No source-side concurrency**

Sources are `Send + Sync` and stateless. The same `Arc<dyn Source>` can be passed to multiple concurrent `spawn_blocking` calls for different paths without coordination.

---

## 7. Key Design Decisions

**Single-string cache keys (`"provider\0path"`)**

Early versions used a `(String, Option<String>)` tuple as the `DashMap` key, requiring two heap allocations per lookup. Switching to a single string with a null-byte separator (`"git\0/home/user/repo"`) cut this to one allocation and improved cache read latency by 16% (183 ns to 157 ns). The null byte is safe as a separator because it cannot appear in valid filesystem paths. See [Performance §1.2](./performance.md#12-cache-key--reduce-allocations-per-lookup).

**spawn_blocking, not async sources**

`Source::execute` is intentionally synchronous (`fn execute(&self, dir: Option<&str>) -> Result<SourceResult, String>`). Sources invoke blocking APIs (`std::process::Command`, `std::fs::read_to_string`, `libc` syscalls) that would need `spawn_blocking` internally anyway. Keeping the trait synchronous and placing `spawn_blocking` at the call site keeps provider code simpler and puts thread-pool management in one place.

**One run per instance, whoever starts it**

Each run executes and records itself in its own task, so callers never have to wait on it: the Scheduler never blocks, and a read waits only as long as its budget allows without cancelling the run if it stops waiting. Consumers receive fresh values on their next `get` request rather than via push.

Without coalescing, a burst of filesystem events (such as `git commit` touching many `.git` files) or a concurrent read and poll would launch redundant runs of the same instance. The run table allows at most one run in flight per instance and queues at most one behind it, bounding both resource usage and cache write rate to at most two runs per burst.

When a Source's run reads another Source (`comb.<p>`, `sources.<s>()`), it waits on the callee's run from its blocking thread. The run table tracks wait edges and refuses any wait that would close a cycle, returning the last stored value instead so a Source never deadlocks on itself. When the daemon shuts down, dropping an unfinished run task still completes its run handle so nothing waits forever.

**Two independent backoff mechanisms**

Failure backoff (`FailureState`, exponential 1s–60s per key) suppresses execution when a provider repeatedly fails. Cache-entry lifecycle (`LifecycleRegistry`, `Active` → `Decay` → `Evicted`) handles resource cleanup when a key loses demand (see §5). They solve different problems and are kept separate.

**Watch connections are long-lived**

A `watch` request takes over its connection for the duration of the stream. Instead of returning to the request dispatch loop, the server task blocks on its broadcast receiver and emits an NDJSON line on each update for the watched key until the client disconnects or the daemon shuts down.

**Field-level deduplication for watch**

Watching `git.branch` emits a line only when the branch value itself changes, not on every `git` update. The watch handler records the last emitted value and suppresses identical updates so unrelated fields (such as `ahead` or `dirty`) do not produce spurious output.

**Daemon singleton, self-supervision, and orphan reaping**

- **Singleton lock and supersession:** At most one daemon runs per user, enforced by an exclusive `flock` on a PID file next to the socket. A starting daemon that finds the lock held compares binary build identities (device, inode, size, and mtime): a different build supersedes the owner (`SIGTERM`, then `SIGKILL`), while the same build probes the socket and exits silently if the owner is serving.
- **Binary self-supervision:** The running daemon monitors its own binary with both an fs-event watch (for fast reaction) and a 5 s mtime poll (as a guarantee when fs-event streams silently stop delivering). When the binary changes, it shuts down gracefully so the next query spawns the new build.
- **Event-delivery self-test:** At startup, the daemon tests kernel event delivery. If events do not arrive, provider watching falls back to a 1 s polling backend, surfaced by `comb check daemon`.
- **Orphan reaping:** On the default (canonical) socket, the daemon sweeps at startup and hourly for orphaned `comb daemon` processes reparented to PID 1 on sockets no client resolves (such as leftovers from killed test harnesses or deleted worktrees). Attended, self-cleaning (`--exit-with-parent`), and explicitly flagged (`--no-reap`) daemons are exempt.

**Broadcast channels for watch subscribers**

`src/watcher_registry.rs` maintains a `tokio::sync::broadcast` channel per `(provider, path)` key. `Cache::put()` notifies the registry after every write, allowing multiple simultaneous watchers on the same key without coordination.

**Static records via put**

External processes can write arbitrary data into the cache via the `put` protocol op. A namespace that no config registers is completely static — a `CacheEntry` holding only `put` and configuration-seed maps, with no `Arc<dyn Source>` — and is never polled. A `put --ttl` is the one exception: it creates a per-address lifecycle entry that stays live for `ttl`, stale (still served) for another `ttl`, and is evicted at roughly `2 × ttl`; reads do not renew it, only a subsequent `put` does.

There is no exclusive ownership over namespaces: a `put` can write into any namespace and override any record, while each supplier keeps its own layer inside the cache entry. Reads stack layers at each directory in order — Source, then `config:` seeds, then `put`, with templates on top. A `put` replaces the node it addresses, and clearing it (`put <node> null`) immediately reveals the layer underneath.
