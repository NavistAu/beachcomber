---
sidebar_position: 6
---

# Go SDK

Go client for the beachcomber shell-state daemon. A binding over the shared `libbeachcomber` C ABI, using [`purego`](https://github.com/ebitengine/purego) (vendored) for pure-Go dynamic library loading — no cgo, no wire-protocol code in this SDK. Idiomatic Go with standard error returns. It follows the [SDK API table](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md) every beachcomber SDK follows: the same operations, arguments, value shapes and error kinds, in Go's casing.

## Requirements

- Go 1.21+
- A running `comb` daemon

## Installation

```sh
go get github.com/NavistAu/beachcomber/sdks/go
```

## Quick start

```go
package main

import (
    "fmt"
    "log"

    beachcomber "github.com/NavistAu/beachcomber/sdks/go"
)

func main() {
    c, err := beachcomber.NewClient()
    if err != nil {
        log.Fatal(err)
    }
    defer c.Close()

    branch, err := c.Get("git.branch", "/path/to/repo", nil) // what `comb get git.branch` prints there; nil on a miss
    if err != nil {
        log.Fatal(err)
    }
    if s, ok := branch.(string); ok {
        fmt.Printf("branch: %s\n", s)
    }
}
```

## Sessions

Open a persistent connection for multiple queries to avoid per-call socket overhead:

```go
sess, err := c.Session()
if err != nil {
    log.Fatal(err)
}
defer sess.Close()

sess.SetContext("/path/to/repo")

branch, err := sess.Get("git.branch", "", nil)
dirty, err  := sess.Get("git.dirty", "", nil)
```

## API reference

### `Client`

```go
c, err := beachcomber.NewClient()                                       // auto-discover socket
c, err := beachcomber.NewClient(beachcomber.WithSocketPath("/custom/path/sock")) // explicit socket path
c, err := beachcomber.NewClient(beachcomber.WithExec(true))             // templates this client renders may call _.exec()
c, err := beachcomber.NewClient(beachcomber.WithTimeoutMs(500), beachcomber.WithConnectTimeoutMs(0))
```

Each option is passed to the library's `bc_client_new` as it is given; the SDK has no defaults of its own, so an option left out is the library's default. `NewClient` locates and validates `libbeachcomber`, so a broken install is reported there (`ErrLibraryNotFound`, `ErrLibrarySymbol`). `c.Close()` frees the client; a call after it fails with `ErrIo`.

| Option | Library default | Meaning |
|---|---|---|
| `WithSocketPath(path string)` | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | The daemon's socket. |
| `WithTimeoutMs(ms uint64)` | 250 | How long one read or write on the socket may take. 0 is refused (`parse_error` on the first call). |
| `WithConnectTimeoutMs(ms uint64)` | 1500 | How long connecting keeps retrying a socket nobody answers yet; 0 is a single attempt. |
| `WithAutostart(enabled bool)` | on | Start a daemon when none serves the auto-discovered socket. |
| `WithExec(enabled bool)` | off | Whether a template this client renders may call `_.exec()`. |

#### `c.Get(key, cwd string, env map[string]string, options ...GetOption) (any, error)`

Resolve `key` for `cwd` and `env`, returning the value that `comb get` prints decoded via `encoding/json` (`string`, `float64`, `bool`, `map[string]interface{}`, or `[]interface{}`), or `nil` on a cache miss. The daemon stores templates under `<provider>:template`, and the client renders them in-process. A plain field returns its cached value, a templated field (`kubecontext.context`, `python.version`) returns its rendered value, and a bare provider name returns the full merged namespace.

Parameters and options:

- **`cwd`:** Directory addressed by the read (`~` expands to the home directory; relative paths resolve against the process working directory). Pass `""` for the global entry.
- **`env`:** Environment map for `env.*` references. Pass `nil` to use the calling process's environment, matching `comb`.
- **`beachcomber.Force`:** Re-execute every Source (a command or probe that populates cached provider fields) required by the read before returning, matching `comb get --force`.
- **`beachcomber.Wait(d)`:** How long to wait for a required Source run before answering with stored data, matching `comb get --wait`. Accepts a duration string (`"0"`, `"50ms"`, `"2s"`) or `"forever"`; any other value returns `ErrParse`.

Additional notes:

- **Facets:** Unrendered layers of a provider's namespace are read like any other key: `p:template.x` returns the stored template, while `p:put.x` and `p:source.x` return those layers' values.
- **Template `_.exec()`:** Calling `_.exec()` inside a template is disabled by default and requires `beachcomber.WithExec(true)`. Without it, rendering fails with `exec() is disabled in this context`.

```go
v, err := c.Get("git.branch", "/path/to/repo", nil)
v, err := c.Get("hostname", "", nil)                 // the global entry
v, err := c.Get("git", "/path/to/repo", nil)         // full provider object: a map[string]interface{}
v, err := c.Get("git.branch", "/path/to/repo", nil, beachcomber.Force)
v, err := c.Get("git:template.branch", "", nil)      // the template, unrendered
```

#### `c.Refresh(key, path) error`

Force the daemon to recompute a provider.

#### `c.Status() ([]CacheRow, error)`

Return cache rows as typed structs (one per warm cache entry).

#### `c.Hello() (*HelloInfo, error)`

Perform a handshake and return daemon version, protocol version, and build info.

#### `c.Put(key string, data interface{}, ttl, path string, persist bool) error`

Write a value into the cache as static data. Setting `persist` to `true` keeps the entry across a daemon restart on a best-effort basis.

#### `c.Io(putKey, getKey string, input interface{}, cwd string, env map[string]string, options ...IoOption) (interface{}, error)`

Write `input` (any `json.Marshal`-able value, or JSON text as a `string` or `[]byte`) to `putKey`, then read `getKey` on the same connection with the input bound as `input` in templates (the SDK equivalent of `comb io`). Returns the same value shape as `Get`.

- **Placeholders:** Any `{field}` placeholder in `putKey` or `getKey` is substituted from the input's top-level string or number fields. A missing field returns `ErrParse` without storing anything.
- **Non-object input:** If `input` is not a JSON object, the put step is skipped and the read proceeds immediately.
- **Directory and options:** `cwd` applies to both the put and the read. Supported options are `Force`, `Wait(d)`, `Ttl(d)`, and `Persist`.
- **Sessions:** `Session.Io` runs the same operation on the session's persistent connection.

#### `c.Introspect(subject IntrospectSubject, durationSecs ...uint64) (*IntrospectResponse, error)`

Inspect a daemon subsystem (`"daemon"`, `"providers"`, `"config"`, `"cache"`, `"lifecycle"`, `"watches"`, `"timers"`, `"demand"`, or `"procs"`). The optional `durationSecs` argument applies only to `"procs"` and is sent as given (including `0`); omitting it uses the daemon's default.

#### `c.Watch(key, cwd string, env map[string]string) (*WatchStream, error)`

Subscribe to a key's resolved value (the same value returned by `Get`) and receive updates whenever it changes. Editing a template under the watch triggers an event just like updating a cache record. `cwd` and `env` follow the same rules as `Get` (`""` targets the global entry).

Returns a `*WatchStream` with these methods:

- `NextEvent()` / `NextEvent(ms)` — waits indefinitely when called with no arguments, or up to `ms` milliseconds when given a timeout (returning `ErrTimeout` if none arrives). Returns `nil, nil` once the stream has ended.
- `Cancel()` — ends the stream; a `NextEvent` call waiting on another goroutine returns `nil, nil`.
- `Close()` — cancels and frees the stream.

`WatchEvent.Data` is `nil` on a cache miss and carries no age or staleness fields, since a resolved value can combine multiple cache records with different ages.

#### `c.Eval(templateStr, cwd string, env map[string]string) (any, error)`

Render an ad-hoc template string in-process, returning the same value that `comb eval` prints (decoded like `Get`, or `nil` when it renders nothing), so `Eval("{{ p.f }}", ...)` and `Get("p.f", ...)` agree.

- **`cwd` and `env`:** Follow the same rules as `Get`.
- **Template syntax:** A single `{{ expr }}` tag preserves the expression's natural type. Literal text or multiple tags return a string, or `nil` when the tags print only whitespace (a template with no tags returns its literal text).
- **`_.exec()`:** Requires a client constructed with `beachcomber.WithExec(true)`; otherwise rendering fails with `exec() is disabled in this context`.

#### `c.Session() (*Session, error)`

Open a persistent connection.

### `Session`

| Method | Description |
|---|---|
| `Get(key, cwd string, env map[string]string, options ...GetOption) (any, error)` | Same as `c.Get` on this session's connection; `cwd == ""` uses the session's directory when set, or the global entry otherwise. |
| `Refresh(key, path string) error` | Force recomputation. |
| `SetContext(path string) error` | Set this session's default directory for later `Get`, `Io`, `Put`, and `Refresh` calls. |
| `Put(key string, data interface{}, ttl, path string, persist bool) error` | Write a static-data entry. |
| `Io(putKey, getKey string, input interface{}, cwd string, env map[string]string, options ...IoOption) (interface{}, error)` | Same as `c.Io` on this session's connection; `cwd == ""` uses the session's directory when set, or the global entry otherwise. |
| `Close() error` | Close the connection. |

`Status`, `Hello`, and `Introspect` do not address a directory and do not need a persistent connection, so they are available only on `Client`.

### Values

`Get` and `Eval` return the value itself without a wrapper:

```go
v, _ := c.Get("git", "/repo", nil)
git, _ := v.(map[string]interface{})
branch, _ := git["branch"].(string) // "main"
dirty, _ := git["dirty"].(bool)     // false
```

`CacheRow`, `HelloInfo`, `DaemonHealth` (with `ReaperStatus` and `Verdict`), `IntrospectResponse`, and `WatchEvent` are typed structs.

## Errors

Every error returned by this SDK is an `*Error` with three fields:

- `Kind` — the error kind slug from the table below.
- `Message` — the unchanged message from the native library (`err.Error()` returns this message).
- `LibraryVersion` — the loaded library's version string.

Each error kind has a corresponding sentinel that matches with `errors.Is`:

| Sentinel | Kind |
|---|---|
| `ErrDaemonNotRunning` | `daemon_not_running` |
| `ErrConnectionFailed` | `connection_failed` |
| `ErrIo` | `io_error` |
| `ErrParse` | `parse_error` |
| `ErrServer` | `server_error` |
| `ErrTimeout` | `timeout` |
| `ErrProtocolMismatch` | `protocol_mismatch` |
| `ErrBusy` | `busy` |
| `ErrPanic` | `panic` |
| `ErrLibraryNotFound` | `library_not_found` |
| `ErrLibrarySymbol` | `library_symbol` |
| `ErrUnsupported` | `unsupported` |

```go
if errors.Is(err, beachcomber.ErrConnectionFailed) { … } // an explicit socket nobody serves
```

## Wire protocol reference

All operations follow the wire contract defined in the [Protocol Reference](../reference/protocol-reference.mdx).

## Library discovery

The library is `libbeachcomber.dylib` on macOS and `libbeachcomber.so` on
every other platform. It is located by the one rule every SDK follows
([docs/sdk-api.md](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md#library-discovery),
checked against the shared fixture `sdks/discovery.json`), trying in order:

1. `$BEACHCOMBER_LIB`, when it is set and not empty. It is then the only
   candidate: a path set on purpose that does not load is an error, not a
   reason to load some other library.
2. Beside `comb`: `<dir>/../lib/<file>`, where `<dir>` is the directory of
   the first executable `comb` on `$PATH`, its symlinks resolved. A Homebrew
   `comb` is a symlink into the Cellar, and the library sits in the Cellar
   beside it; a `.deb` or `.rpm` puts them in `/usr/bin` and `/usr/lib`.
3. The system loader, given the bare file name.

If none loads, `NewClient` returns `ErrLibraryNotFound`, naming every location tried and why each failed.

## Socket discovery

The SDK discovers the daemon socket at:

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.
