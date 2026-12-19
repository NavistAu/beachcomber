---
sidebar_position: 3
title: Performance
---

# beachcomber Performance Guide

This document records all performance optimizations applied to beachcomber, the design principles behind them, and the measured results. It serves as a reference for future development to ensure performance regressions are avoided and further optimization opportunities are understood.

## Design Principles

1. **Never fork a process when you can read a file or call libc.** Process spawns cost 2-6ms minimum. File reads and syscalls cost nanoseconds. For a daemon that must serve cached state in microseconds, every process spawn in a provider is a performance bug waiting to happen.

2. **Cache reads are the hot path.** Every consumer query hits the cache. Optimize cache lookups above all else — avoid allocations, minimize hashing, return data without copying when possible.

3. **Provider execution is the cold path (but still matters).** Providers only execute on invalidation (filesystem change or poll timer), not on every query. But slow providers block `spawn_blocking` thread pool slots and delay cache freshness. Keep them fast.

4. **Amortize connection overhead.** Consumers that read several values per render cycle (prompts, status bars) should keep one connection open (`Session`) instead of connecting for each read. A kept-open read of `git.branch` costs about 36 µs in Rust or through the C ABI on an Apple M2 Max MacBook Pro (12 cores, 32 GB, arm64) (Round 5).

5. **The scheduler must never block.** Provider execution happens on `spawn_blocking` threads. The scheduler's async loop must remain responsive to messages, filesystem events, and poll timers at all times.

---

## Optimization History

### Round 1: Core Infrastructure

#### 1.1 Git provider — read stash from file, not process

**Problem:** `git.rs` spawned TWO processes per execution: `git status --porcelain=v2 --branch` (6.2ms) and `git stash list` (~5ms). The stash count alone nearly doubled the provider's execution time.

**Fix:** Read `.git/logs/refs/stash` directly and count lines. Each line in that file is one stash entry.

```rust
// Before: ~5ms process spawn
fn count_stashes(dir: &Path) -> i64 {
    Command::new("git").args(["stash", "list"]).current_dir(dir).output()...
}

// After: ~1µs file read
fn count_stashes(dir: &Path) -> i64 {
    let stash_log = dir.join(".git").join("logs").join("refs").join("stash");
    std::fs::read_to_string(&stash_log)
        .map(|s| s.lines().count() as i64)
        .unwrap_or(0)
}
```

**Result:** 11.5ms → 5.6ms (-51%). Git provider now at parity with raw `git status`.

**Rule for future providers:** Before shelling out to a CLI for supplementary data, check if the information is available in a file. Git internals are mostly plain text files.

#### 1.2 Cache key — reduce allocations per lookup

**Problem:** Every `cache.get()` call allocated a `(String, Option<String>)` tuple — 2 heap allocations — just to look up a key in the DashMap.

**Fix:** Changed cache key to a single `String` using a null-byte separator: `"provider\0path"` for an entry at a directory, `"provider"` for the global entry. One allocation instead of two.

```rust
// Before: 2 allocations per lookup
let key = (provider.to_string(), path.map(|s| s.to_string()));

// After: 1 allocation per lookup
fn make_cache_key(provider: &str, path: Option<&str>) -> String {
    match path {
        Some(p) => format!("{}\0{}", provider, p),
        None => provider.to_string(),
    }
}
```

**Result:** 183ns → 157ns per read (-16%), 211ns → 182ns per write (-14%).

**Rule for future changes:** The cache key is on the hottest path in the system. Any change to the key type must be benchmarked. Zero-allocation lookups (via `Borrow` trait) would be the next step if needed.

#### 1.3 Scheduler — spawn_blocking for provider execution

**Problem:** `execute_provider()` ran synchronously on the scheduler's tokio task. A git provider taking 5.6ms blocked the entire scheduler loop — no messages processed, no poll timers fired, no filesystem events handled.

**Fix:** Changed `ProviderRegistry` to store its Sources as `Arc`s (today `Arc<dyn Source>`). The scheduler clones the Arc and moves it into `tokio::task::spawn_blocking`, making execution non-blocking.

```rust
// Before: blocks scheduler loop
fn execute_provider(&self, name: &str, path: Option<&str>) {
    let provider = self.registry.get(name).unwrap();
    let result = provider.execute(path); // blocks!
    self.cache.put(name, path, result);
}

// After: fire-and-forget on thread pool
fn execute_provider(&self, name: &str, path: Option<&str>) {
    let provider = self.registry.get(name).unwrap(); // Arc clone
    let cache = Arc::clone(&self.cache);
    tokio::task::spawn_blocking(move || {
        if let Some(result) = provider.execute(path) {
            cache.put(name, path, result);
        }
    });
}
```

**Result:** Scheduler loop stays responsive during provider execution. Multiple providers can execute concurrently.

**Rule for future changes:** Never add synchronous blocking calls to the scheduler's `run()` loop. All I/O, process spawns, and computation must go through `spawn_blocking` or be async.

#### 1.4 Client — persistent connection via ClientSession

**Problem:** Each `Client` method (get, refresh) opened a new Unix socket connection, sent one request, read one response, and closed the connection. A prompt querying 3 values paid 3× the connection overhead.

**Fix:** Added `ClientSession` that holds an open `UnixStream` split into reader/writer halves. Multiple requests share the same connection.

```rust
// Before: 3 queries = 3 connections = ~102µs
let branch = client.get("git.branch", path).await?;
let dirty = client.get("git.dirty", path).await?;
let host = client.get("hostname.name", None).await?;

// After: 3 queries = 1 connection = ~45µs
let mut session = client.connect().await?;
let branch = session.get("git.branch", path).await?;
let dirty = session.get("git.dirty", path).await?;
let host = session.get("hostname.name", None).await?;
```

**Result:** 34µs/query (cold) → 15µs/query (warm). 2.3x faster for multi-query consumers.

**Rule for future consumers:** Always use `ClientSession` for consumers that query multiple values per render cycle (prompts, status bars, editor plugins). The one-shot `Client::get()` is for scripts and CLI usage.

---

### Round 2: Provider Process Spawn Elimination

#### 2.1 GCloud — read config file instead of Python CLI

**Problem:** `gcloud.rs` spawned `gcloud config get-value project` and `gcloud config get-value account` — two invocations of a Python-based CLI. Python interpreter startup alone is 200-500ms. Two calls = 400ms-1000ms per provider execution.

**Fix:** Read `~/.config/gcloud/properties` directly. It's a simple INI file with `[core]` section containing `project` and `account`. Respects `CLOUDSDK_CONFIG` env var override.

```rust
// Before: ~400-1000ms (2 Python process spawns)
Command::new("gcloud").args(["config", "get-value", "project"]).output()
Command::new("gcloud").args(["config", "get-value", "account"]).output()

// After: ~1µs (file read + INI parse)
let content = std::fs::read_to_string(config_dir.join("properties")).ok()?;
// parse [core] section for project= and account= lines
```

**Result:** ~500ms → 1.08µs. **~500,000x improvement.**

**Rule for future providers:** If a CLI tool stores its state in a config file, read the file. Never spawn a Python/Ruby/Node CLI when you can parse a text file.

#### 2.2 Network — getifaddrs() instead of process spawns

**Problem:** `network.rs` spawned 3-4 processes per execution:
1. `route -n get default` — find default interface
2. `ifconfig <iface>` — get IP for that interface
3. `ifconfig` (full) — scan all interfaces for VPN (utun)
4. `airport -I` — get WiFi SSID

At ~5ms per spawn, this was ~15-20ms per provider execution.

**Fix:** Replaced the first three with a single `libc::getifaddrs()` call. One scan of the interface list extracts primary interface, IP address, and VPN detection simultaneously. Only the `airport` call for SSID remains (no practical non-ObjC alternative).

```rust
// Before: 3-4 process spawns (~15-20ms)
Command::new("route").args(["-n", "get", "default"]).output()
Command::new("ifconfig").arg(&iface).output()
Command::new("ifconfig").output()
Command::new("airport").args(["-I"]).output()

// After: 1 getifaddrs() call + 1 airport call (~2ms)
let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
libc::getifaddrs(&mut ifaddrs);
// single scan: find primary IPv4 interface, IP, and utun VPN interfaces
```

**Result:** ~20ms → 2ms (-90%). The remaining 2ms is the `airport` SSID lookup.

**Future opportunity:** Replace `airport` with CoreWLAN via `objc` crate to eliminate the last process spawn. This would bring network provider to sub-microsecond.

---

### Round 3: Client-Side Resolver

Every client renders templates through `libbeachcomber::resolve`, so its cost directly affects prompt and status-line latency. Benchmarked against a 12-widget status line (sharing an 11-leaf theme group and derived leaves, with 5 daemon reads) and `cargo bench --bench resolve`:

#### 3.1 Render each node once per resolution

**Problem:** The resolver memoised network fetches per `(key, path)`, avoiding duplicate socket round trips, but re-rendered shared template nodes on every reference. A widget reading the theme alongside two derived leaves rendered the 11-leaf theme four times in a single resolution.

**Fix:** Added a per-resolution render memo caching each resolved node (including failures) for the duration of the top-level call. Cycle detection runs on the active frame stack before consulting the memo, and dependency tracking / oldest-input ages remain owned by the top-level resolution.

**Result:** Status-line render dropped from 8.0 ms to 7.0 ms with a minimal environment, and from 22 ms to 17 ms with 140 environment variables. `resolve/widget/1` dropped from 0.92 ms to 0.61 ms, and `resolve/widget/140` from 4.5 ms to 1.4 ms.

**Rule for future changes:** Resolution memos must never outlive a single top-level call — callers pass different environments and working directories (such as per-widget width variables).

#### 3.2 Share the caller's environment across renders

**Problem:** To support `env[var]` and `env | items`, every template render cloned the caller's entire environment into a fresh JSON object and converted it to an engine value. With 140 environment variables, this accounted for over half of status-line render time.

**Fix:** Build the environment once in `Resolver::new` as a reference-counted MiniJinja value and bind it into each render context with zero copies.

**Result:** Status-line render with 140 variables dropped from 17 ms to 8.0 ms (within 1 ms of the minimal-environment 7.0 ms). `resolve/widget/140` dropped from 1.4 ms to 0.48 ms.

**Rule for future changes:** Values shared across all renders in a resolution (environment, working directory) are constructed once in `Resolver::new`, never per render.

### Round 4: Configuration Loading

Moving the built-in providers into `defaults/*.toml` expanded the shipped configuration from 3.7 KB to 17.3 KB, making `ProviderRegistry::load` the dominant cost in daemon startup, config reloads, `comb check config`, and the test suite. Profiling showed repeated work per line: rebuilding the template engine, re-collecting engine globals, planning facet seeds twice, and re-analysing the abstract `_` provider for every provider table.

**Fix:** Build load-scoped state once per load and pass it down without caching across loads:
- Share a single `Probe` engine (with globals collected once) across all config Source lines.
- Share one `return` decorator engine and its load variables across all `return` renders.
- Plan facet seeds directly from the loaded `Config` and compiled provider lines, computing file labels once per plan and converting each file's `[client]` tree to an engine value once instead of once per provider.
- Parse each Source's `data` line once for both refs and Source calls, and share the abstract provider's chains for providers that do not override them.
- Reuse the planned seed on daemon startup/reload and reuse the already-composed config in `comb check config`.

**Result** (alternating runs on a 12-core Apple M2 Max; medians with minimums in brackets):

| Benchmark | Before | After | Change |
|---|---:|---:|---:|
| `load/shipped` (debug) | 15.3 ms | 6.8 ms | −55% |
| `load/scanline` (debug) | 21.8 ms | 11.4 ms | −48% |
| `load/shipped` (release) | 8.0 ms | 3.9 ms (3.6) | −51% |
| `load/scanline` (release) | 11.3 ms | 6.1 ms (6.0) | −46% |
| `comb daemon` start to ready (release) | 29.6 ms (28.3) | 17.3 ms (16.3) | −42% |
| `comb check config` (release) | 20.8 ms (19.7) | 13.4 ms (12.8) | −36% |
| Full workspace test suite (CPU-seconds) | 97.0 s | 81.8 s | −16% |

**Remaining load cost (`load/scanline`, release):** ~25% linting client template leaves across multiple passes, ~25% rendering provider `template` lines per file, ~14% linting Source lines, ~8% TOML parsing, ~6% recording `return` schedules, and ~4% path label formatting.

**Rule for future changes:** Build load-wide resources once per load and pass them down; never cache config-dependent state in process-wide statics.

### Round 5: The Warm Read

**Problem:** A kept-open `Session` reading `git.branch` at a repository had grown to ~191 µs in Rust and ~235 µs through the C ABI on an Intel MacBook Pro. Profiling showed that plain cached reads were still building the template engine and collecting the entire process environment on every call, while the release profile used `opt-level = "z"`.

**Fix:**
- Defer constructing the template engine and `env` value in `Resolver` until a template actually renders.
- Read the process environment lazily via `env::Lazy` so plain cached reads never touch `std::env`, while long-lived sessions still observe live environment updates when templates render.
- Switch the release profile to `opt-level = 3` (binary size on x86_64 macOS: `comb` 6.74 → 10.63 MB, `libbeachcomber.dylib` 3.62 → 4.72 MB).

**Result** (medians of 3 × 5,000 reads on one connection, release builds):

| Read | Intel Mac (Before → After) | Apple M2 Max (Before → After) |
|---|---|---|
| Raw socket `get git.branch` at path | 98 → 83 µs | 42 → 34 µs |
| Raw socket `get hostname.name` (global) | 40 → 30 µs | 17 → 12 µs |
| Rust `Session::get("git.branch")` | 191 → 101 µs | 109 → 36 µs |
| C ABI `bc_session_get` | 235 → 101 µs | 170 → 36 µs |
| Python SDK `Session.get` | 301 → 133 µs | 179 → 39 µs |
| `comb get git.branch <dir>` (CLI wall) | 17.8 → 16.7 ms | 4.8 → 4.5 ms |

For CLI process-start context on the M2 Max, `comb --version` takes 3.0 ms and `/usr/bin/true` takes 1.2 ms.

**Follow-up (protocol 2.1):** Subsequent work eliminated the remaining daemon-side warm-read syscalls as well: clients can pass `physical: true` to skip `realpath` canonicalization on already-canonical paths, and synchronous input `stat` checks and tree-watch `Barrier` waits are gated behind `--fresh` (`fresh: true`), allowing default warm reads to serve directly from memory. Pure-file Sources and pure client templates can also execute via the in-process client-local fast path (~19–22 µs, zero socket I/O).

**Rule for future changes:** Reading a cached value must never build a template engine or inspect the process environment.

### Round 6: Watch Fan-In (`poll(2)`)

**Problem:** Previously, `ResolvedWatch` polled each dependency stream sequentially with a 50 ms timeout. For `k` dependencies, a change on the last stream waited up to `(k − 1) × 50 ms` (950 ms at `k = 20`), cancellation took up to 50 ms per stream, and an idle watch woke 20 times per second per stream.

**Fix:** Multiplex all dependency sockets and the cancellation pipe in a single `poll(2)` call.

**Result** (`cargo bench --bench watch`, release, 12-core M2 Max):

| Operation | min | p50 | p90 | p99 |
|---|---:|---:|---:|---:|
| `put` → `next()` delivery (`k = 1`) | 0.059 ms | 0.085 ms | 0.117 ms | 0.265 ms |
| `put` → `next()` delivery (`k = 5`) | 0.163 ms | 0.235 ms | 0.500 ms | 1.106 ms |
| `put` → `next()` delivery (`k = 20`) | 0.450 ms | 0.617 ms | 0.778 ms | 1.463 ms |
| Warm 20-dep watch open | 0.624 ms | 0.790 ms | 0.969 ms | 1.900 ms |
| `cancel()` → blocked `next()` return | 0.010 ms | 0.019 ms | 0.028 ms | 0.080 ms |

- Delivery latency no longer depends on stream order; cost scales linearly with re-resolution (~25–35 µs per dependency).
- An idle 20-dependency watch waiting 60 s made zero wakeups and consumed 0.12 ms of CPU over the minute.

### Round 7: Synchronous Input Validation (`--fresh`) & Non-Blocking Watch Registration

To guarantee that reads after an on-disk mutation never observe stale values when freshness is requested, each Source run stamps its declared `watch(...)` inputs and up to 64 files read during execution (`Option<Validity>`, 48 bytes per record). Watch registration was also moved off the scheduler loop onto a dedicated `Registrar` worker thread so slow OS watch registrations never stall `introspect`, `status`, or heartbeat ticks.

When `--fresh` is requested (or when validating a decaying record without active watches), the daemon stats the stamped inputs before answering. Default warm reads skip per-read `stat` passes and rely on background watchers and poll timers.

**Measured results** (release builds on 12-core M2 Max):

| Metric | Before | After |
|---|---|---|
| Warm raw-socket `get git.branch` p50 (with stat pass) | 68 µs (`head` ran per read) | 39 µs |
| Warm raw-socket `get git` p50 (with stat pass) | 97 µs | 72 µs |
| Stat pass overhead (`stat_pass/` criterion) | — | 1.4 µs / input (1.46 µs for 1, 14.4 µs for 10) |
| Read after `state.json` rewrite (`--fresh`, 100 trials) | 8/100 fresh | 100/100 fresh (0.15 ms p50) |
| `introspect watches` right after cold `get` | 1.8–5.2 ms (blocked on loop) | 0.03–0.04 ms |
| `--wait 0` against a 300 ms Source | 1.4–1.7 ms | 0.1–0.5 ms |
| Cold `comb get git` | 61.9–81.3 ms | 32.6–37.4 ms |
| Kernel watches held when idle after decay | non-zero | 0 |

Fixing `--wait 0` also uncovered a subtle tokio timer detail: waiting on an already-expired deadline still parked until the next 1 ms timer wheel tick. `Run::outcome_by` now checks expired deadlines immediately without registering a timer.

### Round 8: Template Memoization (`| cache()`)

Templates calling `_.exec()` (such as `kubecontext` and `talos`) previously spawned subprocesses on every `comb get` and every `comb status` row. Adding `| cache()` stores rendered results in `<p>:memo` keyed by an input hash and optional `ttl` / `watch` paths, with write-back performed after stdout is flushed.

**Measured results** (release builds, stub `kubectl` / `talosctl`, 12-core M2 Max):

| Metric | Before | After |
|---|---|---|
| `comb get kubecontext.context` (warm CLI median) | 48.4–51.3 ms | 4.4–4.7 ms (at `hostname.name` floor) |
| Subprocesses spawned by warm `comb status` | 3 | 0 |
| `resolve` memo hit vs `{{ env.X }}` (1 / 140 env vars) | — | +14.9 µs / +9.4 µs |
| Daemon memo-half overhead on warm `get` (`tpl.memo` vs `tpl.plain`) | — | +2.5 µs p50 |
| Read after kubeconfig rewrite (100 trials) | — | 100/100 fresh (within 0.1 ms of hit + spawn) |
| Post-output write-back delay on miss (`exit_after_output`) | — | +0.08 ms p50 (0.30 ms vs 0.22 ms hit) |

**Trade-off:** Memo records currently occupy ~635 B (absence) to ~1.58 KB (value + watch + ttl) because they are stored as generic `Value` maps across `:memo` and `:cache` rather than a packed struct.

### Round 9: Git Plugin & First-Read Latency After Git Activity

Migrating `git` from hardcoded Rust providers to `defaults/git.toml` backed by the compiled-in `git` plugin matched the previous refresh time (+0.78 ms across a full parallel refresh) and kept the exact same 10 git commands. However, prompt-style reads immediately after git commands initially hit the 50 ms budget too often, returning stale values.

Four changes fixed both latency and first-read accuracy:
1. **Per-file input tracking:** Replaced coarse `.git` directory mtime checks with exact per-file stamps recorded by the `git` plugin (and presence-only `lup` stamps), so transient lockfiles no longer invalidate every Source.
2. **Eliminated duplicate git spawns:** Moved `upstream`, `ahead`, and `behind` into `status`, combined push-remote config lookups into a single `git config --list`, and spawned `refs` and `diff` commands concurrently.
3. **Debounce + stale-run replacement:** File events settle for 30 ms (capped at 500 ms) so mid-command bursts do not launch doomed runs; a read that detects a newer change replaces an in-flight run rather than waiting behind it.
4. **Commit-pair diff caching:** `lineage` caches `git diff --numstat <base>..<head>` per commit pair and no longer polls on a timer.

**Forced single-Source execution time** (alternating, 20 rounds):

| Source | Before (400-commit branch) | After (400-commit branch) | Before (ordinary branch) | After (ordinary branch) |
|---|---:|---:|---:|---:|
| `head` | 0.75 ms | 0.57 ms | 0.79 ms | 0.65 ms |
| `status` | 14.8 ms | 15.3 ms | 12.5 ms | 13.5 ms |
| `refs` | 53.7 ms | 13.5 ms | 40.5 ms | 10.8 ms |
| `diff` | 17.8 ms | 11.6 ms | 15.9 ms | 10.7 ms |
| `lineage` | 126.7 ms | 25.3 ms (cached pair; ~125 ms new) | 22.4 ms | 14.5 ms |
| All Sources together | 131.2 ms | 31.8 ms | 46.8 ms | 21.9 ms |

**First read immediately after git activity** (raw socket p50 on an ordinary branch):
- Lockfile creation/removal: `51.5 ms` → **0.29 ms** (0 git processes spawned, down from 17).
- `git add` (`get git`): `42.0 ms` → **14.4 ms** (4 git processes, down from 18; 5/5 accurate).
- `git commit` (`get git`): `51.5 ms` → **33.5 ms** (5/5 accurate; `git.ahead` 12.1 ms).
- `git fetch` / `git push`: previously returned stale `ahead`/`behind` (0/5 accurate); now 12.5–12.9 ms with 5/5 accuracy.

On very long branches (400+ commits), `git diff --numstat` with rename detection takes 100–130 ms, so `lineage` keeps a 50 ms budget while `branch_parent` and `branch_default` live in their own fast `branches` Source and update immediately.

### Round 10: Working-Tree Watching & `Barrier`

Edits to tracked or untracked files touch nothing inside `.git`, so `git.status` and `git.diff` previously stayed stale until the next poll. Both now declare `watch('.', '!.git')`, which marks the record invalid via an in-memory generation counter (`TreeEvents`) without spawning background runs during builds.

On macOS, `fseventsd` batches events on a ~10 ms timer unless more than 16 events are pending, causing fast shell commands (`echo x >> f`, `sed -i`, 0.1–0.6 ms to `precmd`) to race ahead of event delivery regardless of repository size (10.8 ms p50 on both 608-file and 100,000-file repos).

When `--fresh` is passed on a tree-watched Source, `Barrier` ([Architecture](./architecture.md#4-provider-execution-lifecycle-filesystem-event---cache-write)) touches a daemon-owned sentinel file (plus 17 touches on macOS to cross the kernel's 16-event flush threshold) and waits up to 20 ms for that event to arrive at the scheduler loop:
- **Delivery latency on macOS:** drops from 10.9 ms to **0.88 ms**.
- **Prompt accuracy (`zsh` + `comb get git.dirty`, 10 trials each):** `echo`, `sed -i`, `vim`, `nvim`, and untracked files improved from **0/10** (base) and **6–7/10** (watch-only) to **9–10/10** with `Barrier`.
- **Unchanged read cost:** `--fresh` adds ~0.9 ms on `git.dirty` (0.26 → 1.12 ms raw socket; 7.85 → 8.74 ms CLI) and 0 ms on `git.branch` (which does not watch the working tree). Default warm reads (without `--fresh`) skip `Barrier` altogether.
- **Evaluated and rejected alternatives:** `FSEventStreamFlushAsync` cannot see events still buffered in the kernel during the first 10 ms; full-tree `lstat` scales linearly with repo size (0.7 ms at 608 files); APFS `ATTR_CMNEXT_RECURSIVE_GENCOUNT` requires a private API that persistently mutates user directories.

### A read from a shell without a process

**Problem:** A CLI `comb get` took 5.1 ms, of which only ~0.04 ms was the socket read — process startup (`comb --version`, 3.4 ms) and config loading accounted for almost everything else.

**Fix:** Cache compiled config while source files are unchanged, and provide `comb init <shell>` shell functions that dispatch `get` and `eval` to a persistent per-user resolver ([Faster shell calls](../integrations/shell/fast-shell.md)).

**Result** (`comb get git.branch`, median per call across 20 × 500 calls, Apple M2 Max):

| Invocation | Before | After |
|---|---:|---:|
| `comb get` (new process) | 5.12 ms | 4.37 ms |
| zsh function | — | **0.193 ms** |
| zsh `comb_into x get …` | — | **0.181 ms** |
| zsh `x=$(comb get …)` | 5.05 ms | 0.92 ms (command-substitution fork) |
| bash 5.3 function / `comb_into` | — | 0.249 / 0.244 ms |
| bash `x=$(comb get …)` | — | 1.17 ms |
| fish 4 function / `set x (comb get …)` | — | 0.497 / 0.503 ms |

Shell function calls are ~26× faster than spawning `comb` in zsh (~10× in fish). Because `$(…)` forks a subshell, use `comb let` / `comb_into` in prompts to avoid the ~0.7 ms fork overhead.

---

## Current Performance Profile

### Provider Execution Time Tiers

| Tier | Time | Providers | Method |
|---|---|---|---|
| **A file's lines** | ~90–170 µs (`git.head` ~0.3–0.6 ms) | `hostname`, `user`, `load`, `uptime`, `gcloud_configs`, `git.head` | Shipped Source + `sys`/`git` plugin or file read; no subprocess |
| **One process** | 3–12 ms | `network` (2.7 ms), `battery` (11.8 ms) | One spawn inside `sys` (`airport`, `pmset`) |
| **Commands** | 10–50 ms | `mise`, `direnv`, user `_.exec()` Sources | Subprocess spawn |
| **Git repository** | 11–15 ms per Source (`lineage` ~125 ms on 400-commit branches) | `git` (`status`, `diff`, `refs`, `lineage`) | Compiled-in `git` plugin; no shell |

These are single executions through `ProviderRegistry::shipped` (`cargo bench --bench providers -- --quick`). Provider runs happen on background threads on invalidation or poll timers, never on warm cache reads.

### Socket and Cache Latency

| Operation | Latency |
|---|---|
| Cache read (global key) | 157 ns |
| Cache read (key with a path) | 205 ns |
| Cache write | 182 ns |
| Client-local fast path (pure-file Source / pure template) | ~19–22 µs |
| Raw socket `get` (kept-open): `hostname.name` / `git.branch` | 12 µs / 34 µs |
| Rust `Session::get`, `git.branch` at path | 36 µs |
| C ABI `bc_session_get` / Python SDK `Session.get` | 36 µs / 39 µs |
| 100 sequential gets on 1 connection | 945 µs (9.5 µs/get) |

Cache microbenchmarks are from `cargo bench --bench cache`; socket/SDK latencies are Round 5 measurements on an Apple M2 Max MacBook Pro (12 cores, 32 GB, arm64).

### Throughput

| Concurrent clients | Requests/second |
|---|---|
| 1 | ~28,000 |
| 10 | ~45,000 |
| 50 | ~42,000 |
| 100 | ~41,000 |

### Real-World Impact

| Scenario | Before beachcomber | With beachcomber |
|---|---|---|
| Prompt: 3 reads on a kept-open `Session` | 3 `git` spawns | ~0.1 ms (3 × 36 µs) |
| zsh prompt: 3 reads via `comb init zsh` + `comb_into` | 3 `git` spawns | ~0.55 ms (3 × 0.18 ms) |
| tmux status (100 panes, 10s refresh) | 2.5 s CPU (500 shell forks) | ~17 ms (500 × 34 µs socket reads) |
| `fseventsd` load (`N` watchers) | `N` watchers × `N` dispatches | 1 watcher, shared cache |

---

## Remaining Optimization Opportunities

### High value, not yet implemented

1. **ProviderResult: Vec instead of HashMap.** Providers have 2-10 fields. HashMap's hashing overhead dominates for small collections. A `Vec<(String, Value)>` with linear scan would be faster for `<16` fields. Estimated 20-30% improvement in provider construction + field lookup.

2. **Response serialization: skip serde_json::Value intermediate.** The get handler converts `Value` → `serde_json::Value` → JSON string (double serialization). A direct serializer writing the Response in one pass would cut ~30% from response formatting.

3. **Battery: IOKit direct read.** Replace `pmset -g batt` (6ms) with `IOPSCopyPowerSourcesInfo()` via IOKit FFI. Would bring battery to sub-microsecond. Complexity: moderate (requires linking IOKit framework).

4. **Network SSID: CoreWLAN via objc.** Replace `airport -I` (2ms) with CoreWLAN framework call. Would bring network to sub-microsecond. Complexity: moderate (requires objc crate).

5. **metadata() allocation.** Every `metadata()` call allocates Strings for provider name and field names. Use `Cow<'static, str>` to allow zero-allocation for built-in providers while supporting dynamic names for config Sources.

### Low value / deferred

6. **Connection pooling in CLI.** Done for shells by `comb init` ([above](#a-read-from-a-shell-without-a-process)); callers that are not a shell still start a process.

7. **mmap shared memory for cache reads.** Eliminate socket round-trip entirely by exposing cache via memory-mapped file. Consumers read directly from shared memory. This is the theoretical minimum latency (just a memory read) but adds significant complexity for lifecycle management.

---

## How to Run Benchmarks

```bash
# Run all benchmarks
cargo bench

# Run specific benchmark suite
cargo bench --bench cache
cargo bench --bench protocol
cargo bench --bench providers
cargo bench --bench socket
cargo bench --bench throughput
cargo bench --bench resolve       # the client-side resolver, no daemon
cargo bench --bench validity      # warm reads (incl. template leaves with/without memo), post-cold reads, budget accuracy
cargo bench --bench watch         # the watch fan-in: delivery, open, cancel, deadline, idle cost
cargo bench --bench prompt_race   # needs a host whose native watcher delivers; read after a change, a memo after a rewrite, comb's exit after its output
cargo bench --bench load          # a configuration loaded from text: the shipped files, and with scanline's drop-in
cargo bench --profile dev --bench load   # the same in the debug build the test suite runs

# Run with baseline comparison (after making changes)
cargo bench -- --baseline main
```

Benchmark results with historical comparison are stored in `target/criterion/`. HTML reports are generated in `target/criterion/*/report/index.html` (requires gnuplot for full reports, falls back to plotters).

---

## Performance Regression Checklist

When modifying beachcomber, verify these properties:

- [ ] Cache read latency stays under 200ns (run `cargo bench --bench cache`)
- [ ] Socket round-trip stays under 40µs cold, 20µs warm (run `cargo bench --bench socket`)
- [ ] A full `git` refresh runs the commands `git_a_refresh_spawns_the_same_commands` lists and no others (run `cargo bench --bench providers`)
- [ ] No new process spawns added to providers that poll frequently (< 30s interval)
- [ ] Provider execution does not block the scheduler loop (must use `spawn_blocking`)
- [ ] New providers that shell out document why a file read is not feasible
- [ ] Throughput sustains >30k req/s at 100 concurrent clients (run `cargo bench --bench throughput`)
- [ ] CLI invocation (`comb get` against a running daemon) stays under 6ms median (run `cargo bench --bench cli`; baseline `pre-sync` measured ~4.0ms median / ~4.35ms mean — process spawn benchmarks are noisier than in-process ones)
