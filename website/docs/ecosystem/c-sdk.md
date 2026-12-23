---
sidebar_position: 9
---

# C SDK

A thin C binding for the beachcomber (`comb`) shell-state daemon, built directly on `libbeachcomber`'s C ABI (`bc_*`). Unlike the other SDKs, this binding links against the shared library at build time and resolves it through the platform linker and run-path, just like any standard C library consumer.

The SDK consists of `beachcomber.h` (a `cbindgen`-generated header) and build glue (`Makefile` and a `libbeachcomber.pc.in` pkg-config template). There is no hand-written client code: every `bc_*` call is a direct entry point into `libbeachcomber-ffi`, the same C ABI that the other SDKs bind through FFI. It requires no external dependencies beyond the shared library and the C standard library.

## Installing

### Debian/Ubuntu

```sh
curl -L -o libbeachcomber-dev.deb https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/libbeachcomber-dev_0.15.0_amd64.deb
sudo dpkg -i libbeachcomber-dev.deb
```

### Fedora/RHEL

```sh
curl -L -o libbeachcomber-devel.rpm https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/libbeachcomber-devel-0.15.0-1.x86_64.rpm
sudo dnf install ./libbeachcomber-devel.rpm
```

### Arch Linux (AUR)

```sh
yay -S libbeachcomber
```

### From source

Available as a source tarball in [GitHub Releases](https://github.com/NavistAu/beachcomber/releases), or build from the repo:

```sh
cd sdks/c
make               # builds libbeachcomber (via `cargo build -p libbeachcomber-ffi`) if needed,
                    # then the conformance runner
make test          # builds and runs the conformance runner against a real daemon
make install       # installs beachcomber.h + libbeachcomber.pc to /usr/local (override with PREFIX=...)
```

`make` builds `libbeachcomber` itself from the workspace root if it isn't
already present at `../../target/debug`. Override `BC_LIB_DIR` /
`BC_INCLUDE_DIR` to build against an installed copy instead.

## Quick start

```c
#include <stdio.h>
#include "beachcomber.h"

int main(void) {
    BcClient *c = bc_client_new(NULL);   /* default socket discovery */

    /* What `comb get git.branch` prints there; NULL env_json is the calling process's environment */
    char *r = bc_get(c, "git.branch", "/path/to/repo", NULL, NULL);
    printf("%s\n", r);
    /* {"ok":true,"data":"main"}
     * or {"ok":true,"data":null} on miss
     * or {"ok":false,"error":{"kind":"...","message":"..."}} on error */
    bc_string_free(r);

    bc_client_free(c);
    return 0;
}
```

Every `bc_*` call returns a caller-owned, NUL-terminated `char *` JSON
string. There is no typed C struct layer over it — parse the envelope with
your own JSON library. This SDK does not ship one; free every returned
string with `bc_string_free()` (except `bc_version()`, which is static and
must never be freed).

Compile with pkg-config (recommended):

```sh
cc -o myapp myapp.c $(pkg-config --cflags --libs libbeachcomber)
```

Or specify paths directly:

```sh
cc -o myapp myapp.c -I/usr/local/include -L/usr/local/lib -lbeachcomber \
   -Wl,-rpath,/usr/local/lib
```

## The JSON envelope

Every operation returns one of two shapes:

```json
{"ok": true, "data": <op result>}
{"ok": false, "error": {"kind": "...", "message": "..."}}
```

`bc_get` / `bc_session_get`'s `data` is the value itself — what `comb get`
prints — or `null` on a miss.

`bc_watch_next` uses a five-outcome shape instead of the plain `data` field,
so a binding can tell the cases apart without string matching:

```json
{"ok": true, "outcome": "event", "data": <event>}
{"ok": true, "outcome": "timeout"}
{"ok": true, "outcome": "eof"}
{"ok": true, "outcome": "cancelled"}
{"ok": false, "error": {"kind": "...", "message": "..."}}
```

### Error kinds

| `error.kind` | Meaning |
|---|---|
| `daemon_not_running` | Cannot connect to the socket |
| `connection_failed` | Connection attempt failed |
| `io_error` | Socket read or write failure |
| `parse_error` | Malformed request, response, or template |
| `server_error` | Daemon returned `ok: false` or template rendering failed |
| `timeout` | Call exceeded its timeout (applies to any client or session operation) |
| `protocol_mismatch` | Daemon protocol major version differs from the library's; restart the daemon (`comb kill`) or upgrade the library |
| `busy` | Handle's connection is already in use by another caller |
| `panic` | Internal panic caught at the FFI boundary |

When `protocol_mismatch` occurs, every operation is refused and the error message names both protocol versions.

## API reference

### Version

| Function | Description |
|---|---|
| `const char *bc_version(void)` | Return the library build version as a static string. Never pass this pointer to `bc_string_free`. |

### Client lifecycle

| Function | Description |
|---|---|
| `BcClient *bc_client_new(const char *options_json)` | Create a client handle from an optional JSON options object. Never returns `NULL`. |
| `void bc_client_free(BcClient *client)` | Free a client handle. Null-safe. |

`options_json` may be `NULL` to use library defaults. When provided, it accepts the following optional keys:

- `socket_path` — explicit path to the daemon socket.
- `timeout_ms` — maximum duration for a single read or write in milliseconds (default `250`, minimum `1`).
- `connect_timeout_ms` — how long to retry connecting to the socket in milliseconds (default `1500`; `0` makes a single attempt).
- `autostart` — whether to start a daemon automatically when none answers the auto-discovered socket (default `true`).
- `exec` — set to `true` (`{"exec":true}`) to allow templates rendered by this client to call `_.exec()` (default `false`).

Any unrecognized key in `options_json` is rejected with a `parse_error` envelope on the handle's first operation.

### Operations

`BcClient` operations open a fresh connection for each call.

| Function | Description |
|---|---|
| `char *bc_put(BcClient *c, const char *key, const char *json_data, const char *ttl, const char *path, bool persist)` | Write static JSON data into the cache, or pass `"null"` to remove the node. |
| `char *bc_io(BcClient *c, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json)` | Write `json_input` to `put_key` and read `get_key` on the same connection (`comb io`). |
| `char *bc_refresh(BcClient *c, const char *key, const char *path)` | Re-execute the Sources that `key` depends on for `path`. |
| `char *bc_status(BcClient *c)` | List all cache entries currently held by the daemon. |
| `char *bc_introspect(BcClient *c, const char *subject, const char *options_json)` | Inspect a daemon subsystem. |
| `char *bc_hello(BcClient *c)` | Perform a handshake and return daemon and protocol version info. |

Operation details:

- **`bc_put`:** `json_data` must parse as valid JSON; passing `"null"` removes the node. `ttl` and `path` are nullable. Setting `persist` to `true` keeps the entry across a daemon restart on a best-effort basis.
- **`bc_io`:** Writes `json_input` (a JSON object) to `put_key`, then reads `get_key` on the same connection with the input bound as `input` in templates. Any `{field}` placeholder in either key is substituted from top-level string or number fields of `json_input`. A missing placeholder field returns a `parse_error` envelope without storing anything. Non-object input skips the put step and proceeds directly to the read. `cwd` applies to both the put and the read, and `options_json` accepts `force`, `wait`, `ttl`, and `persist`. Returns the same envelope shape as `bc_get`.
- **`bc_refresh`:** Re-executes every Source (a command or probe that populates cached provider fields) demanded by `key`, scoped to the instance answering for `path` (`NULL` targets the global entry). Passing a key that names no Source — such as a static namespace, a facet, an unknown name, or a field no Source owns — returns an error: `nothing to refresh: <key> has no sources`.
- **`bc_introspect`:** The only recognized key in `options_json` is `duration_secs`, which is consulted only by the `procs` subject.

### Get / eval

Both `bc_get` and `bc_eval` go through `libbeachcomber::resolve`, the same resolver used by `comb get` and `comb eval`. The daemon stores templates under `<provider>:template` (seeded from configuration or `bc_put`), and the client renders them in-process using the `cwd` and `env_json` you provide.

| Function | Description |
|---|---|
| `char *bc_get(BcClient *c, const char *key, const char *cwd, const char *env_json, const char *options_json)` | Resolve `key` for `cwd` and `env_json`, returning the value `comb get` prints or `data: null` on a miss. |
| `char *bc_eval(BcClient *c, const char *template_str, const char *cwd, const char *env_json)` | Render an ad-hoc template string in-process, returning the value `comb eval` prints. |

Parameters and behavior for `bc_get`:

- **Return values:** A plain field returns its cached value, a templated field returns its rendered value, and a bare provider name returns the full merged namespace. A cache miss returns `data: null`.
- **`cwd`:** Directory addressed by every fetch during resolution, parsed like `comb get --path` (`~` expands to the home directory, and relative paths resolve against the process working directory). Pass `NULL` for the global entry.
- **`env_json`:** Nullable JSON object of environment variables for `env.*` references. Pass `NULL` to use the calling process's environment, matching `comb`.
- **`options_json`:** Nullable JSON object accepting two optional keys:
  - `force` — set to `true` to re-execute every Source the read demands before returning (equivalent to `comb get --force`).
  - `wait` — how long to wait for a needed Source run before answering with stored data (equivalent to `comb get --wait`). Accepts a duration string such as `"0"` or `"50ms"`, or `"forever"`.
  - Any unknown key or invalid `wait` value returns a `parse_error` envelope. The total call duration may take up to `timeout_ms` plus the requested wait time.

Template rules and facets:

- **`bc_eval`:** Accepts either a single `{{ expr }}` tag (preserving the expression's natural JSON type) or literal text and multiple tags (returning a string, or `data: null` when its tags print only whitespace; a template with no tags returns its literal text). `cwd` behaves as in `bc_get`, and every daemon reference in the expression is fetched scoped to it.
- **Facets:** Unrendered layers of a provider's namespace are addressed as facets and read with `bc_get` like any other key: `p:template.x` returns the stored template, while `p:put.x` and `p:source.x` return those layers' values. There is no separate raw-read function.
- **Template `_.exec()` and errors:** Calling `_.exec()` inside a template requires a client created with `bc_client_new("{\"exec\":true}")`; otherwise it fails with `exec() is disabled in this context`. A template that fails to compile or contains a cycle returns `kind: "parse_error"`, while a runtime failure (such as a failed or disabled `_.exec()`) returns `kind: "server_error"`.

### Sessions

`BcSession` holds a single persistent connection. Use a session when `bc_session_set_context` needs to apply across subsequent calls. The connection is guarded by an internal mutex, so a concurrent caller receives `kind: "busy"` instead of blocking.

| Function | Description |
|---|---|
| `BcSession *bc_session_open(BcClient *client)` | Open a persistent session using `client`'s configuration. Never returns `NULL`. |
| `void bc_session_close(BcSession *session)` | Close and free a session handle. Null-safe. |
| `char *bc_session_get(BcSession *s, const char *key, const char *cwd, const char *env_json, const char *options_json)` | Same as `bc_get` on the session's persistent connection; a `NULL` `cwd` uses the session's context directory. |
| `char *bc_session_put(BcSession *s, const char *key, const char *json_data, const char *ttl, const char *path, bool persist)` | Same as `bc_put` on the session's persistent connection. |
| `char *bc_session_io(BcSession *s, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json)` | Same as `bc_io` on the session's persistent connection; a `NULL` `cwd` uses the session's context directory. |
| `char *bc_session_refresh(BcSession *s, const char *key, const char *path)` | Trigger a background refresh for `key` on the session's persistent connection. |
| `char *bc_session_set_context(BcSession *s, const char *path)` | Set a default context directory so later queries on this session do not need an explicit `path`. |

```c
BcSession *s = bc_session_open(c);
char *r = bc_session_set_context(s, "/path/to/repo");
bc_string_free(r);
r = bc_session_get(s, "git.branch", NULL, NULL, NULL);   /* reads at the context path */
bc_string_free(r);
bc_session_close(s);
```

### Watch

A watch subscribes to the resolved value of a key — the same value returned by `bc_get(key, cwd, env_json, NULL)` — and emits an event whenever it changes. Under the hood, the watch fans in subscriptions to every key read during resolution. Because writes to a namespace or any of its facets wake watchers, editing a template triggers an event just like updating a cache record. Events do not carry an `age_ms` field, since a resolved value can combine multiple cache records with different ages.

Polling is blocking and returns one of five machine-readable outcomes (see [The JSON envelope](#the-json-envelope)). `bc_watch_cancel` is the only function in this SDK documented as safe to call from another thread while `bc_watch_next` is in flight.

| Function | Description |
|---|---|
| `BcWatch *bc_watch_open(BcClient *client, const char *key, const char *cwd, const char *env_json)` | Open a watch on `key`, resolved with `cwd` and `env_json`. |
| `char *bc_watch_next(BcWatch *w, int32_t timeout_ms)` | Wait for the next watch event up to `timeout_ms` milliseconds. |
| `void bc_watch_cancel(BcWatch *w)` | Cancel a pending or future `bc_watch_next` call. Null-safe and thread-safe. |
| `void bc_watch_free(BcWatch *w)` | Free a watch handle. Null-safe. |

Watch details:

- **`bc_watch_open`:** `cwd` and `env_json` follow the same rules as `bc_get` (`NULL` `cwd` watches the global entry; `NULL` `env_json` uses the calling process's environment). Returns `NULL` only if the process runs out of memory or file descriptors.
- **`bc_watch_next`:** Pass `-1` to block indefinitely, `0` to poll immediately, or a positive integer to wait that many milliseconds.
- **`bc_watch_cancel`:** Immediately wakes any in-flight `bc_watch_next` call with the `cancelled` outcome.

```c
BcWatch *w = bc_watch_open(c, "git.branch", "/path/to/repo", NULL);
char *r = bc_watch_next(w, 5000);   /* ms; -1 blocks, 0 polls */
printf("%s\n", r);   /* {"ok":true,"outcome":"event"|"timeout"|"eof"|"cancelled",...} */
bc_string_free(r);
bc_watch_free(w);
```

### Memory

| Function | Description |
|---|---|
| `void bc_string_free(char *ptr)` | Free a caller-owned string returned by any `bc_*` function. Null-safe. Never call on `bc_version()`. |

## Key format

- `"git"` — full provider, `data` is an object with all fields
- `"git.branch"` — single field, `data` is a scalar string

## Wire protocol reference

All operations follow the wire contract defined in the [Protocol Reference](../reference/protocol-reference.mdx).

## Socket discovery

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment
(`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user
reaches the same daemon.

## Files

| File | Purpose |
|---|---|
| `beachcomber.h` | Passthrough to the cbindgen-generated ABI header |
| `runner_json.h` / `runner_json.c` | JSON parser used only by `conformance_runner.c` — not part of the public API |
| `conformance_runner.c` | Protocol conformance runner, driven over the ABI |
| `libbeachcomber.pc.in` | pkg-config template for an installed `libbeachcomber` |
| `Makefile` | Build system |
