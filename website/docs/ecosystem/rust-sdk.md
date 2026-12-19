---
sidebar_position: 3
---

# Rust SDK (`libbeachcomber`)

The `libbeachcomber` crate provides a typed, synchronous Rust API with no tokio dependency. Published on [crates.io](https://crates.io/crates/libbeachcomber).

## Installation

```sh
cargo add libbeachcomber
```

## Quick start

```rust
use libbeachcomber::Client;

let client = Client::new(); // auto-discovers socket, starts daemon if needed

// What `comb get git.branch` prints in that directory; `None` is a miss
match client.get("git.branch", Some("/path/to/repo"))? {
    Some(branch) => println!("branch: {branch}"),
    None => println!("nothing there"),
}

// A provider is its whole object
if let Some(git) = client.get("git", Some("/path/to/repo"))? {
    println!("dirty: {}", git["dirty"]);
}

// The unrendered daemon-stored value is addressed via the :comb facet
let stored = client.get("git:comb.branch", Some("/path/to/repo"))?;

// Persistent session for multiple queries (one connection, multiple requests)
let mut session = client.session()?;
session.set_context("/path/to/repo")?;
let branch = session.get("git.branch", None)?;
let battery = session.get("battery.percent", None)?;
```

## Features

- **Synchronous** — no async runtime needed
- **Socket activation** — starts the daemon automatically if not running
- **The value `comb get` prints** — templates rendered, `serde_json::Value` out
- **Persistent sessions** — reuse one connection for multiple queries (about 36 µs a read)
- **Configurable timeouts** — default 250ms, adjustable via `ClientConfig`

## API reference

### `Client`

```rust
let client = Client::new();                          // auto-discover socket
let client = Client::with_config(ClientConfig { .. }); // explicit config
let client = Client::with_config(ClientConfig { exec: true, ..Default::default() }); // templates may call _.exec()
```

`ClientConfig.exec` is off by default: a template that calls `_.exec()` on a client without it fails with `exec() is disabled in this context`.

#### `client.get(key, path)`

Resolve `key` through `libbeachcomber::resolve` and return `Result<Option<serde_json::Value>, ResolveError>` (the value that `comb get` prints, or `Ok(None)` on a cache miss).

- Any template stored in the daemon is rendered in-process using the current process's environment.
- Passing `None` for `path` targets the global entry.
- Unrendered layers of a provider's namespace are addressed as facets: `git:comb.branch`, `aws:template.profile`, `p:put.x`, and `p:source.x` (while `git:cache.branch` returns cache metadata).
- To format the result as text, pass it to `render::render_value(key, value.as_ref(), Format::Text)`.

```rust
client.get("git.branch", Some("/path/to/repo"))?;
client.get("hostname", None)?;  // no root: one instance, no path needed
client.get("git", Some("/path/to/repo"))?;  // full provider object
```

To pass a custom `env`, `force`, or `wait` setting, call `resolve::resolve` directly (see below).

#### `client.refresh(key, path)`

Force the daemon to recompute a provider.

```rust
client.refresh("git", Some("/path/to/repo"))?;
```

#### `client.status()`

Return daemon scheduler and cache status.

#### `client.hello()`

Perform a handshake and return a `HelloInfo` with daemon and protocol version strings.

#### `client.put(key, data, ttl, path, persist)`

Write a JSON value into the cache as static data. `ttl` and `path` are `Option<&str>`. Pass `serde_json::Value::Null` as `data` to remove the node. Setting `persist` to `true` keeps the entry across a daemon restart on a best-effort basis.

#### `io::io(&mut session, text, put_key, get_key, put, &inputs)`

Implements `comb io` for a single key, and serves as the backing implementation for `bc_io` and every SDK's `io` method. It writes `text` (a JSON object) to `put_key`, then reads `get_key` on the session's connection with the input bound as `input` in templates.

- **Placeholders:** Any `{field}` placeholder in `put_key` or `get_key` is substituted from the input's top-level string or number fields. A missing field returns `IoError::Prepare` without storing anything.
- **Non-object input:** If `text` is not a JSON object, the put step is skipped and the read proceeds immediately.
- **Arguments and return value:** `put` is `io::Put { ttl, persist, path }` and `inputs` is `resolve::Inputs`. Returns `Option<serde_json::Value>`, matching `resolve::resolve`.

#### `client.introspect(subject, duration_secs)`

Inspect a daemon subsystem. `subject` is an `IntrospectSubject` enum variant (`Daemon`, `Providers`, `Config`, `Cache`, `Lifecycle`, `Watches`, `Timers`, `Demand`, or `Procs`). `duration_secs` is `Option<u64>` and applies only to `Procs`.

#### `client.watch(key, path)`

Subscribe to raw daemon cache updates for a single key. Returns a `WatchStream`; call `next_event()` in a loop and drop the stream when done. The first event always contains the current cached value, and each `WatchEvent` includes the cache entry's `age_ms`.

To watch a fully resolved value across templates and multiple keys — matching `comb watch` and the other SDKs, where events have no single `age_ms` — use `libbeachcomber::watch::ResolvedWatch`.

```rust
let mut stream = client.watch("git.branch", Some("/path/to/repo"))?;
while let Some(event) = stream.next_event()? {
    println!("branch update: {:?} (age {}ms)", event.data, event.age_ms);
}
```

#### `client.session()`

Open a persistent connection to avoid per-query socket setup — about 36 µs per read of `git.branch` at a path on an Apple M2 Max MacBook Pro (see [Performance](../internals/performance.md#round-5-the-warm-read)).

```rust
let mut session = client.session()?;
session.set_context("/path/to/repo")?;
let branch = session.get("git.branch", None)?;
let dirty = session.get("git.dirty", None)?;
```

### `libbeachcomber::resolve`

The shared client-side resolver behind `comb get`, `comb eval`, `bc_get`/`bc_eval`, and every SDK's `get` and `eval`. `Client::get` and `Session::get` wrap this function using the current process's environment.

The daemon stores templates as data under `<provider>:template` (seeded from configuration or `put`) and never evaluates them; the client renders them with the caller's environment and directory. A plain field returns its cached value, a templated field (`kubecontext.context`, `python.version`) returns its rendered value, and a bare provider name returns the full merged namespace.

Return outcomes:

- `Ok(None)` — cache miss.
- `Err(ResolveError::Config)` — template failed to compile or contains a cycle.
- `Err(ResolveError::Runtime)` — runtime template failure, such as a failed or disabled `_.exec()`.
- `Err(ResolveError::Fetch)` — daemon could not be reached or refused the key.

```rust
use libbeachcomber::{Client, Wait};
use libbeachcomber::resolve::{resolve, Inputs, Slot};
use std::collections::HashMap;
use std::time::Duration;

let client = Client::new();
let env: HashMap<String, String> = std::env::vars().collect();
let inputs = Inputs {
    cwd: "/path/to/repo",
    env: &env,
    slot: Slot::Cwd,               // or Slot::Path(..) / Slot::Global
    force: false,
    wait: Wait::Budget,            // or Wait::For(Duration::ZERO) / Wait::Forever
    allow_exec: client.allow_exec(),
    now: std::time::SystemTime::now(),
};
let value = resolve("python.version", &inputs, &mut &client)?;
// Option<serde_json::Value> — the same value `comb get python.version` prints here
```

Additional details:

- **`resolve::eval(template_str, &inputs, &mut fetch)`:** Renders an ad-hoc template string the same way `comb eval` does. The library reads no ambient state; every input comes from `Inputs`.
- **`Fetch` implementations:** Pass `&Client` to open one connection per node, or `&mut Session` to reuse one connection for the entire resolution.
- **Error classification:** `CombError`, `ResolveError`, and `WatchError` all implement `kind()`, mapping failures to the same error slugs used by the C ABI's `error.kind`. Any read or write exceeding the client's timeout returns `CombError::Timeout` on both `Client` and `Session`.

## Socket discovery

The SDK discovers the daemon socket at:

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.
