---
sidebar_position: 8
---

# Ruby SDK

Ruby client for the beachcomber daemon. Binds via `fiddle` to the shared C library (`libbeachcomber.{so,dylib}`) — no external dependencies, stdlib only (`fiddle`, `json`, `etc`, `rbconfig`). Ruby 3.0+. Published on [RubyGems](https://rubygems.org/gems/libbeachcomber).

## Installation

```sh
gem install libbeachcomber
```

## Quick start

```ruby
require 'beachcomber'

client = Beachcomber::Client.new          # auto-discovers socket
# client = Beachcomber::Client.new(socket_path: '/custom/path')
# client = Beachcomber::Client.new(timeout_ms: 500)
# client = Beachcomber::Client.new(exec: true)    # templates this client renders may call _.exec()

# What `comb get git.branch` prints in that directory; nil on a miss
branch = client.get('git.branch', cwd: '/path/to/repo')   # "main"

# A full provider (a Hash)
git = client.get('git', cwd: '/path/to/repo')
puts git['branch']

# The caller's environment for env.* refs; force a run, and wait for it
client.get('aws.profile', cwd: '/path/to/repo', env: ENV.to_h)
client.get('git.branch', cwd: '/path/to/repo', force: true, wait: 'forever')
# Answer at once with what is stored, however stale
client.get('git.branch', cwd: '/path/to/repo', wait: '0')

# The template itself, unrendered: a facet, read like any key
client.get('aws:template.profile')
```

## Client options

```ruby
client = Beachcomber::Client.new(socket_path: '/custom/path', timeout_ms: 500, connect_timeout_ms: 0)
```

| Option | Default | Meaning |
|---|---|---|
| `socket_path:` | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | The daemon's socket. |
| `timeout_ms:` | 250 | How long one read or write on the socket may take; at least 1. |
| `connect_timeout_ms:` | 1500 | How long connecting keeps retrying before it gives up; 0 is one attempt. |
| `autostart:` | on | Start a daemon when none answers an auto-discovered socket. |
| `exec:` | off | Whether a template this client renders may call `_.exec()`. |

The defaults are the library's (`bc_client_new`): this SDK passes on the
options you give and adds none of its own.

## Sessions

Persistent connections avoid per-call socket overhead when making multiple queries:

```ruby
client.session do |s|
  s.set_context('/path/to/repo')   # this session's directory
  branch = s.get('git.branch')     # reads there
  dirty = s.get('git.dirty')
  s.refresh('git')
end
# connection closed automatically
```

## API reference

This SDK follows the SDK API table, [`docs/sdk-api.md`](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md):
the same methods, arguments, value shapes and error kinds as every other
SDK, checked against `sdks/api.json` by `test/test_api_surface.rb`.

### `Beachcomber::Client`

Opens a fresh socket connection for each call. Simple and stateless.

| Method | Description |
|--------|-------------|
| `get(key, cwd: nil, env: nil, force: false, wait: nil)` | Resolve `key` for `cwd` and `env`, returning the bare value or `nil` on a miss. |
| `eval(template, cwd: nil, env: nil)` | Render an ad-hoc template string in-process, returning the value `comb eval` prints. |
| `watch(key, cwd: nil, env: nil)` | Subscribe to a key's resolved value and receive updates whenever it changes. Returns a `WatchStream` (`Enumerable`). |
| `put(key, data, ttl: nil, path: nil, persist: false)` | Write static data into the cache (`nil` removes the node). Returns `nil`. |
| `refresh(key, path: nil)` | Force the daemon to recompute a provider. Returns `nil`. |
| `status` | Return daemon cache status as an `Array<CacheRow>`. |
| `hello` | Perform a handshake and return a `HelloInfo`. |
| `introspect(subject, duration_secs: nil)` | Inspect a daemon subsystem and return an `IntrospectResponse`. |
| `io(put_key, get_key, input, cwd: nil, env: nil, force: false, wait: nil, ttl: nil, persist: false)` | Write `input` to `put_key` and read `get_key` on the same connection (`comb io`). |
| `session { \|s\| }` | Open a persistent connection for multiple calls (see below). |
| `close` | Free the client's handle. Idempotent; calls on a closed client raise `IoError`. |

#### `get` and `eval` details

The daemon stores templates under `<provider>:template` (seeded from configuration or `put`) and the client renders them in-process. A plain field returns its cached value, a templated field returns its rendered value, and a bare provider name returns the full merged namespace.

- **`cwd:`** — directory addressed by the read for `get`, `eval`, and `watch`. Passing `nil` targets the global entry.
- **`env:`** — environment map used for `env.*` references. Passing `nil` uses the calling process's environment.
- **`force:`** — set to `true` to re-execute every Source (a command or probe that populates cached provider fields) required by the read before returning.
- **`wait:`** — how long to wait for a required Source run before answering with stored data (equivalent to `comb get --wait`). Accepts a duration string such as `'0'`, `'50ms'`, or `'2s'`, or `'forever'`. Any other value raises `ParseError`.
- **Facets** — unrendered layers of a provider's namespace are read like any other key: `p:template.x` returns the stored template, while `p:put.x` and `p:source.x` return those layers' values.
- **Template syntax** — `template` (and stored templates) accepts either a single `{{ expr }}` tag (preserving the expression's natural type, including after statements such as `{% set x = 1 %}{{ x }}` which evaluates to `1`) or literal text and multiple tags (always returning a string; a template with no tags returns its literal text).
- **`_.exec()`** — calling `_.exec()` inside a template is disabled by default and requires `Beachcomber::Client.new(exec: true)`. Without it, rendering fails with `exec() is disabled in this context`.

#### `put` and `io` details

- **`put`:** Passing `nil` for `data` removes the node. Setting `persist: true` keeps the entry across a daemon restart on a best-effort basis.
- **`io`:** Writes `input` (a `Hash` or JSON string) to `put_key`, then reads `get_key` on the same connection with the input bound as `input` in templates. Any `{field}` placeholder in either key is substituted from top-level string or number fields of `input`. A missing placeholder field raises `ParseError` without storing anything, while non-object input skips the put step and proceeds directly to the read. `cwd:` applies to both the put and the read, and the return value has the same shape as `get`.

### `Beachcomber::Session`

Persistent connection. Use a session when making multiple queries per invocation to avoid per-call socket overhead.

```ruby
client.session do |s|
  s.set_context('/path/to/repo')   # this session's directory
  branch = s.get('git.branch')     # reads there
  dirty = s.get('git.dirty')
  s.refresh('git')
end
# connection closed automatically
```

| Method | Description |
|--------|-------------|
| `set_context(path)` | Set the session's default directory for subsequent `get`, `put`, `io`, and `refresh` calls. |
| `get(key, cwd: nil, env: nil, force: false, wait: nil)` | Same as `Client#get` on this connection; `cwd: nil` uses the session's directory, or the global entry if unset. |
| `put(key, data, ttl: nil, path: nil, persist: false)` | Same as `Client#put` on this connection; `path: nil` uses the session's directory. |
| `io(put_key, get_key, input, cwd: nil, ...)` | Same as `Client#io` on this connection; `cwd: nil` uses the session's directory. |
| `refresh(key, path: nil)` | Same as `Client#refresh` on this connection; `path: nil` uses the session's directory. |
| `close` | Close the connection (called automatically when a `Client#session` block exits). |

`status`, `hello`, and `introspect` do not address a directory and do not need a persistent connection, so they are available only on `Beachcomber::Client`.

### `Beachcomber::WatchStream`

| Method | Description |
|--------|-------------|
| `next_event(timeout_ms = nil)` | Wait for the next `WatchEvent`, or return `nil` once the stream has ended. |
| `cancel` | End the stream. Safe to call from another thread while `next_event` is waiting. |
| `close` | Cancel and free the stream. Idempotent. |
| `each { \|event\| }` | Yield each `WatchEvent` until the stream ends. |

Watch stream behavior:

- **`timeout_ms`:** Passing `nil` waits indefinitely, and `0` polls once without blocking. If the timeout expires without an event, `next_event` raises `Beachcomber::TimeoutError` and leaves the stream open.
- **Event data:** Each event's `data` is the resolved value that `get` would return at that moment. A `nil` value in `event.data` represents a cache miss, not the end of the stream.

### Typed shapes

`CacheRow`, `HelloInfo`, `DaemonHealth` (with `ReaperStatus` and `Verdict`), `IntrospectResponse`, and `WatchEvent` are Ruby `Struct` classes with the exact fields defined by `libbeachcomber::protocol`. Any field omitted by the library is `nil`. A row's `kind` and `failure` fields, as well as the payload for any `introspect` subject other than `daemon`, are returned as parsed JSON values.

### Key format

- `"git"` — full provider, returns a Hash of all fields
- `"git.branch"` — single field, returns a scalar

## Errors

Every error is a subclass of `Beachcomber::CombError` (which inherits from `StandardError`), with one subclass per error kind. Each error exposes three attributes:

- `kind` — the error kind slug.
- `message` — the unchanged message from the native library.
- `library_version` — the loaded library's version string, or `nil` if no library was loaded.

| Class | `kind` | When raised |
|-------|--------|-------------|
| `DaemonNotRunningError` | `daemon_not_running` | No daemon answers, and none was started. |
| `ConnectionFailedError` | `connection_failed` | An explicit `socket_path` could not be connected to. |
| `IoError` | `io_error` | A read or write on the socket failed. |
| `ParseError` | `parse_error` | A request, a response or a template could not be read. |
| `ServerError` | `server_error` | The daemon refused the request, or a template failed to render. |
| `TimeoutError` | `timeout` | A read or write exceeded `timeout_ms`, or `next_event` exceeded its `timeout_ms`. |
| `ProtocolMismatchError` | `protocol_mismatch` | The daemon speaks a protocol whose major is not the library's; restart the daemon (`comb kill`) or upgrade the library. |
| `BusyError` | `busy` | A session or watch is in use by another caller. |
| `PanicError` | `panic` | The library panicked; the panic was caught at the boundary. |
| `LibraryNotFoundError` | `library_not_found` | No `libbeachcomber` was found where discovery looks. |
| `LibrarySymbolError` | `library_symbol` | The library found lacks a function this SDK calls. |
| `UnsupportedError` | `unsupported` | An operation this SDK cannot do. |

## Library discovery

The library is found by the one rule every SDK follows
([`docs/sdk-api.md`, "Library discovery"](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md#library-discovery)). The file is
`libbeachcomber.dylib` on macOS and `libbeachcomber.so` on every other
platform, and the SDK tries, in order:

1. `$BEACHCOMBER_LIB`, when it is set and not empty. It is then the only
   candidate: a path set on purpose that does not load is an error, not a
   reason to load some other library.
2. Beside `comb`: `<dir>/../lib/<file>`, where `<dir>` is the directory of
   the first executable `comb` on `$PATH`, its symlinks resolved. A Homebrew
   `comb` is a symlink into the Cellar, and the library sits in the Cellar
   beside it.
3. The system loader, given the bare file name.

When none loads, `LibraryNotFoundError` names every candidate and why each
failed; there is no fallback to spawning `comb` as a subprocess. The tests
check this against the shared fixture, `sdks/discovery.json`.

## Socket discovery

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.
