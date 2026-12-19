---
sidebar_position: 5
---

# Node.js SDK

Node.js/TypeScript client for the beachcomber shell state daemon. A binding over the shared `libbeachcomber` C ABI, not a hand-rolled wire-protocol client: `koffi` (an optional peer dependency) gives direct FFI access to the native library when installed; without it, the SDK falls back to shelling out to `comb` (~5ms per call vs ~0.3ms via FFI). Published on [npm](https://www.npmjs.com/package/libbeachcomber).

It follows the one SDK API table every beachcomber SDK follows ([`docs/sdk-api.md`](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md)): the same operations, names, value shapes and error kinds, in camelCase.

## Requirements

- Node.js 18+
- A running `comb` daemon

## Installation

```sh
npm install libbeachcomber
```

## Quick start

```typescript
import { Client } from 'libbeachcomber';

const client = new Client();

// What `comb get git.branch` prints there; null on a miss.
const branch = await client.get('git.branch', { cwd: '/path/to/repo' });
console.log(branch); // e.g. "main"
```

## API reference

### `Client`

```typescript
const client = new Client();
const client = new Client({ socketPath: '/custom/path' });
const client = new Client({ socketPath: '/custom/path', timeoutMs: 2000, connectTimeoutMs: 0 });
const client = new Client({ exec: true }); // templates this client renders may call _.exec()
```

Each option is passed to the library's `bc_client_new` as it is given; the
SDK has no defaults of its own, so an option left unset is the library's
default.

| Option | Library default | Meaning |
|---|---|---|
| `socketPath` | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | The daemon's socket. |
| `timeoutMs` | 250 | How long one read or write on the socket may take. 0 is refused. |
| `connectTimeoutMs` | 1500 | How long connecting keeps retrying a socket nobody answers yet; 0 is a single attempt. |
| `autostart` | on | Start a daemon when none serves the auto-discovered socket. |
| `exec` | off | Whether a template this client renders may call `_.exec()`; a template that calls it without the option fails with `exec() is disabled in this context`. |

Over the subprocess transport `timeoutMs` bounds each spawned `comb`, and
`connectTimeoutMs` is refused with `UnsupportedError`: `comb` has
no flag to carry it.

#### `client.get(key, opts?)`

Resolve `key` for the given `cwd` and `env`, returning the value that `comb get` prints or `null` on a cache miss. The daemon stores templates under `<provider>:template` (seeded from configuration or `put`) and the client renders them in-process. A plain field returns its cached value, a templated field (`kubecontext.context`, `python.version`) returns its rendered value, and a bare provider name returns the full merged namespace.

Optional fields in `opts` (`{ cwd?, env?, force?, wait? }`):

- `cwd` — directory addressed by the read (`~` expands to the home directory; relative paths resolve against the process working directory). Omitting `cwd` targets the global entry.
- `env` — environment map for `env.*` references. Omitting `env` uses the calling process's environment, matching `comb`.
- `force` — set to `true` to re-execute every Source (a command or probe that populates cached provider fields) required by the read before returning, matching `comb get --force`.
- `wait` — how long to wait for a required Source run before answering with stored data, matching `comb get --wait`. Accepts a duration string (`'0'`, `'50ms'`, `'2s'`) or `'forever'`; any other value rejects with `ParseError`.

```typescript
const branch = await client.get('git.branch', { cwd: '/some/repo' });
const host   = await client.get('hostname.short');              // no cwd: the global entry
const git    = await client.get('git', { cwd: '/some/repo' });  // full provider (an object)
await client.put('myapp:template', { workspace: '{{ env.MYAPP_ENV or comb.myappcache.workspace }}' });
const workspace = await client.get('myapp.workspace', { cwd: '/some/repo', env: { MYAPP_ENV: 'prod' } });
```

Additional notes:

- **Facets:** Unrendered layers of a provider's namespace are read like any other key: `git:template.branch` returns the stored template, while `myapp:put.workspace` and `git:source.branch` return those layers' values.
- **Subprocess transport:** When using the subprocess fallback, `get` runs `comb get -f json`, `eval` runs `comb eval -f json`, and `watch` runs a long-lived `comb watch -f json`. The `env` map becomes the spawned `comb` process's entire environment (or inherits the current process's environment when omitted). `--socket` carries `socketPath` or `$BEACHCOMBER_SOCKET`, `--color` follows `NO_COLOR` in the render environment, and `--no-exec` is passed unless the client was created with `exec: true`, matching FFI rendering behavior.

#### `client.refresh(key, path?)`

Force the daemon to recompute a provider.

```typescript
await client.refresh('git', '/some/repo');
```

#### `client.status()`

Return typed cache rows as `CacheRow[]` (one per warm cache entry). Each row contains `provider`, `path`, `source`, `field`, `value`, `ageMs`, `kind`, `pollIntervalSecs`, `pollCount`, `pollsElapsed`, `nextPollInSecs`, and `failure`; any field with no value is `undefined`. If the daemon returns status data that is not an array, this method rejects with `ParseError`.

#### `client.hello()`

Perform a handshake and return a `HelloInfo` with daemon and protocol version strings.

#### `client.put(key, data?, opts?)`

Write a value into the cache as static data. Omit `data` or pass `null` to clear the entry.

Optional fields in `opts`:

- `ttl` — time-to-live duration string.
- `path` — target directory (defaults to the global entry).
- `persist` — set to `true` to keep the entry across a daemon restart on a best-effort basis.

#### `client.io(putKey, getKey, input, opts?)`

Write `input` (an object or JSON string) to `putKey`, then read `getKey` on the same connection with the input bound as `input` in templates (the SDK equivalent of `comb io`). Resolves to the same value shape as `get`.

- **Placeholders:** Any `{field}` placeholder in `putKey` or `getKey` is substituted from the input's top-level string or number fields. A missing field rejects with `ParseError` without storing anything.
- **Non-object input:** If `input` is not a JSON object, the put step is skipped and the read proceeds immediately.
- **Options:** `opts` accepts `get`'s options (`cwd`, `env`, `force`, `wait`) plus `ttl` and `persist`. `cwd` applies to both the put and the read.
- **Transports and sessions:** Over the subprocess transport, this runs `comb io`. `session.io` runs the same operation on the session's persistent connection.

#### `client.introspect(subject, opts?)`

Inspect a daemon subsystem (`"daemon"` | `"providers"` | `"config"` | `"cache"` | `"lifecycle"` | `"watches"` | `"timers"` | `"demand"` | `"procs"`). Returns `{ subject, daemon, other }`:

- For `"daemon"`, `daemon` is a typed `DaemonHealth` (`reaper` is `null` when the daemon has none) and `other` is `null`.
- For all other subjects, `other` contains the parsed JSON returned by the daemon and `daemon` is `null`.

#### `client.watch(key, opts?)`

Subscribe to a key's resolved value (the same value returned by `get(key, opts)`) and receive updates whenever it changes. Editing a template under the watch triggers an event just like updating a cache record.

- **`opts`:** Accepts `{ cwd?, env? }` with the same rules as `get` (omitting `cwd` watches the global entry).
- **`stream.nextEvent(timeoutMs?)`:** Resolves to the next `WatchEvent` (where `data` is the resolved value, or `null` on a cache miss), or `null` once the stream has ended. Omitting `timeoutMs` waits indefinitely; if `timeoutMs` expires with no event, it rejects with `TimeoutError`.
- **`stream.cancel()` / `stream.close()`:** `cancel()` ends the stream, and `close()` ends and releases it.
- **Async iteration:** `for await (const event of stream)` iterates until the stream ends.
- **Subprocess transport:** Runs a long-lived `comb watch -f json` child process with the same environment and flags as `get`; calling `cancel()` or `close()` stops the child process.

#### `client.eval(templateStr, opts?)`

Render an ad-hoc template string in-process, returning the same value that `comb eval` prints. Every reference resolves the same way it would inside a stored template, so `eval('{{ p.f }}')` and `get('p.f')` agree.

- **`opts`:** Accepts `{ cwd?, env? }` with the same rules as `get` (omitting `cwd` targets the global entry).
- **Template syntax:** A single `{{ expr }}` tag preserves the expression's natural type. Literal text or multiple tags return a string, or `null` when the tags print only whitespace (a template with no tags returns its literal text).

```typescript
const value = await client.eval('{{ myapp.workspace }}', {
  cwd: '/some/repo',
  env: { MYAPP_ENV: 'prod' },
});
```

#### `client.session()`

Open a persistent connection. Using a session is more efficient when querying multiple keys in sequence because it performs one Unix socket round-trip per query instead of opening a new connection each time.

```typescript
const session = await client.session();
await session.setContext('/some/repo');   // optional — sets the session's directory
const branch = await session.get('git.branch');
const dirty  = await session.get('git.dirty');
await session.refresh('git');
session.close();
```

Session behavior:

- `setContext(path)` sets the session's default directory for subsequent `get` and `io` calls that omit `cwd`, and for `put` and `refresh` calls that omit `path`.
- `session.get` accepts the same `opts` as `client.get`, and `session.io` accepts the same `opts` as `client.io`.
- `Session` exposes `setContext`, `get`, `put`, `io`, `refresh`, and `close`. `status`, `hello`, and `introspect` are available only on `Client`.

## Errors

Each error kind maps to its own class extending `CombError` (which extends `Error`). Every error instance exposes three properties:

- `kind` — the error kind slug.
- `message` — the unchanged message from the native library.
- `libraryVersion` — the version of the library that raised the error.

| Class | `kind` | When thrown |
|---|---|---|
| `DaemonNotRunningError` | `daemon_not_running` | No daemon answers, and none was started |
| `ConnectionFailedError` | `connection_failed` | An explicit `socketPath` could not be connected to |
| `IoError` | `io_error` | A read or write on the socket failed |
| `ParseError` | `parse_error` | A request, a response or a template could not be read |
| `ServerError` | `server_error` | The daemon refused the request, or a template failed to render |
| `TimeoutError` | `timeout` | A read or write exceeded `timeoutMs`, or `nextEvent` exceeded its timeout |
| `ProtocolMismatchError` | `protocol_mismatch` | The daemon speaks a protocol whose major is not the library's; restart the daemon (`comb kill`) or upgrade the library |
| `BusyError` | `busy` | A session or watch is in use by another caller |
| `PanicError` | `panic` | The native library panicked (caught at the FFI boundary) |
| `LibraryNotFoundError` | `library_not_found` | No `libbeachcomber` was found (FFI), or no `comb` to spawn (subprocess) |
| `LibrarySymbolError` | `library_symbol` | The loaded library lacks a required `bc_*` function |
| `UnsupportedError` | `unsupported` | The subprocess transport cannot do this operation |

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

If none loads, the FFI transport raises `LibraryNotFoundError`, naming every location tried and why each failed.

## Socket discovery

The socket path is resolved in this order:

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.

Override with the `socketPath` option.
