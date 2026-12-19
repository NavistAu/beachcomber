---
sidebar_position: 4
---

# Python SDK

Python client for the beachcomber (`comb`) shell-state daemon. Published on [PyPI](https://pypi.org/project/libbeachcomber/).

## Requirements

- Python 3.9+
- No external dependencies (stdlib `ctypes` binds directly to the shared `libbeachcomber` C ABI — no subprocess, no wire-protocol code in this SDK)
- A running `comb` daemon

## Installation

```sh
pip install libbeachcomber
```

Or with `uv`:

```sh
uv add libbeachcomber
```

## Quick start

```python
import os

from libbeachcomber import Client

client = Client()

# What `comb get git.branch` prints in that directory; None on a miss
branch = client.get("git.branch", cwd="/path/to/repo")   # "main"

# A full provider (a dict)
git = client.get("git", cwd="/path/to/repo")
print(git["branch"], git["dirty"])

# The caller's environment for env.* refs; force a run, and wait for it
client.get("aws.profile", cwd="/path/to/repo", env=dict(os.environ))
client.get("git.branch", cwd="/path/to/repo", force=True, wait="forever")
# Answer at once with what is stored, however stale
client.get("git.branch", cwd="/path/to/repo", wait="0")

# The template itself, unrendered: a facet, read like any key
client.get("aws:template.profile")

# Force recomputation
client.refresh("git", path="/path/to/repo")

# Daemon status
status = client.status()
```

## Sessions

For multiple queries use a session to reuse a single connection:

```python
with client.session() as session:
    session.set_context("/path/to/repo")
    branch = session.get("git.branch")
    dirty = session.get("git.dirty")
    hostname = session.get("hostname")
```

## Custom socket path

```python
client = Client(socket_path="/run/user/1000/beachcomber/sock")
```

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

The SDK discovers the daemon socket at:

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.

## API reference

### `Client`

```python
client = Client()
client = Client(socket_path="/custom/path")
client = Client(exec=True)   # templates this client renders may call _.exec(); off by default
client = Client(timeout_ms=500, connect_timeout_ms=0)
```

| Option | Default | Meaning |
|---|---|---|
| `socket_path` | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | The daemon's socket. |
| `timeout_ms` | 250 | How long one read or write on the socket may take; at least 1. |
| `connect_timeout_ms` | 1500 | How long connecting keeps retrying before it gives up; 0 is one attempt. |
| `autostart` | on | Start a daemon when none answers an auto-discovered socket. |
| `exec` | off | Whether a template this client renders may call `_.exec()`. |

The defaults are the library's (`bc_client_new`): this SDK passes on the
options you give and adds none of its own.

#### `client.get(key, cwd=None, env=None, force=False, wait=None)` / `client.eval(template_str, cwd=None, env=None)`

`get` resolves `key` for the given `cwd` and `env`, returning the bare value that `comb get` prints or `None` on a cache miss. The daemon stores templates under `<provider>:template` (seeded from configuration or `put`) and the client renders them in-process. A plain field returns its cached value, a templated field (`kubecontext.context`, `python.version`) returns its rendered value, and a bare provider name returns the full merged namespace.

Parameters for `get`:

- `cwd` — directory addressed by the read. Passing `None` targets the global entry.
- `env` — environment mapping for `env.*` references. Passing `None` uses the calling process's environment.
- `force` — set to `True` to re-execute every Source (a command or probe that populates cached provider fields) required by the read before returning.
- `wait` — how long to wait for a required Source run before answering with stored data (equivalent to `comb get --wait`). Accepts a duration string (`"0"`, `"50ms"`, `"2s"`) or `"forever"`. Any other value raises `ParseError`.

Facets, `eval`, and `_.exec()`:

- **Facets:** Unrendered layers of a provider's namespace are read like any other key: `p:template.x` returns the stored template, while `p:put.x` and `p:source.x` return those layers' values.
- **`eval`:** Renders an ad-hoc template string in-process, returning the same value as `comb eval`. A single `{{ expr }}` tag preserves the expression's natural type. Literal text or multiple tags return a string, or `None` if the tags print only whitespace (a template with no tags returns its literal text).
- **`_.exec()`:** Calling `_.exec()` inside a template is disabled by default and requires `Client(exec=True)`. Without it, rendering fails with `exec() is disabled in this context`.

#### `client.refresh(key, path=None)`

Force the daemon to recompute a provider.

#### `client.status()`

Return typed cache rows as a list of `CacheRow` dataclasses (one per warm cache entry). A payload that is not an array of rows raises `ParseError`.

#### `client.hello()`

Perform a handshake and return a `HelloInfo` with daemon and protocol version strings.

#### `client.put(key, data=None, ttl=None, path=None, persist=False)`

Write a value into the cache as static data.

- `data=None` clears the entry.
- `ttl` sets a time-to-live duration string.
- `path` scopes the entry to a directory (defaults to the global entry).
- `persist=True` keeps the entry across a daemon restart on a best-effort basis.

#### `client.io(put_key, get_key, input, cwd=None, env=None, force=False, wait=None, ttl=None, persist=False)`

Write `input` (a `dict` or JSON string) to `put_key`, then read `get_key` on the same connection with the input bound as `input` in templates (the SDK equivalent of `comb io`). Returns the same value shape as `get`.

- **Placeholders:** Any `{field}` placeholder in `put_key` or `get_key` is substituted from the input's top-level string or number fields. A missing field raises `ParseError` without storing anything.
- **Non-object input:** If `input` is not a JSON object, the put step is skipped and the read proceeds immediately.
- **Options:** `cwd` applies to both the put and the read. `ttl` and `persist` behave as in `put`, while `force` and `wait` behave as in `get`.
- **Sessions:** `session.io` runs the same operation on the session's persistent connection.

#### `client.introspect(subject, duration_secs=None)`

Inspect a daemon subsystem. `subject` is an `IntrospectSubject` enum value (`DAEMON`, `PROVIDERS`, `CONFIG`, `CACHE`, `LIFECYCLE`, `WATCHES`, `TIMERS`, `DEMAND`, or `PROCS`). Returns an `IntrospectResponse`:

- For `DAEMON`, `response.daemon` is a typed `DaemonHealth` (containing `watch_backend`, a `ReaperStatus`, and `Verdict` entries).
- For all other subjects, `response.other` contains the parsed JSON returned by the daemon.

#### `client.watch(key, cwd=None, env=None)`

Subscribe to a key's resolved value (the same value returned by `get(key, cwd, env)`) and receive updates whenever it changes. Editing a template under the watch triggers an event just like updating a cache record. Passing `cwd=None` watches the global entry.

Returns a `WatchStream` (usable as a context manager or iterator) that yields `WatchEvent` instances. Events do not carry an `age_ms` field, since a resolved value can combine multiple cache records with different ages.

- `stream.next_event(timeout_ms=None)` — returns the next `WatchEvent`, or `None` once the stream has ended. If `timeout_ms` expires without an event, it raises `TimeoutError` and leaves the stream open.
- `stream.cancel()` — ends the stream safely from any thread.
- `stream.close()` — ends and frees the stream.

#### `client.session()`

Return a context manager that yields a `Session` backed by a persistent connection. `Session` supports `set_context(path)`, `get`, `put`, `io`, `refresh`, and `close`. `status`, `hello`, and `introspect` are available only on `Client`.

#### `client.close()`

Free the client's native handle.

## Exceptions

Each error kind in the [SDK API table](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md) maps to its own `CombError` subclass. Every exception instance exposes three attributes:

- `.kind` — the error kind slug.
- `.message` — the unchanged message from the native library (`str(exc)` returns the same string).
- `.library_version` — the loaded library's version string.

| Exception | `.kind` | When raised |
|---|---|---|
| `DaemonNotRunningError` | `daemon_not_running` | No daemon answers, and none was started |
| `ConnectionFailedError` | `connection_failed` | An explicit `socket_path` could not be connected to |
| `IoError` | `io_error` | A read or write on the socket failed |
| `ParseError` | `parse_error` | A request, a response or a template could not be read |
| `ServerError` | `server_error` | The daemon refused the request, or a template failed to render |
| `TimeoutError` | `timeout` | A read or write exceeded `timeout_ms`, or `next_event` exceeded its `timeout_ms` |
| `ProtocolMismatchError` | `protocol_mismatch` | The daemon speaks a protocol whose major is not the library's; restart the daemon (`comb kill`) or upgrade the library |
| `BusyError` | `busy` | A session or watch is in use by another caller |
| `PanicError` | `panic` | The library panicked |
| `LibraryNotFoundError` | `library_not_found` | No `libbeachcomber` was found where discovery looks |
| `LibrarySymbolError` | `library_symbol` | The library found lacks a function this SDK calls |
| `UnsupportedError` | `unsupported` | A transport cannot do this operation (never raised here) |
| `CombError` | varies | Base class for all of them |

## Wire protocol reference

All operations follow the wire contract defined in the [Protocol Reference](../reference/protocol-reference.mdx).
