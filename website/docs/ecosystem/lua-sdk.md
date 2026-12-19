---
sidebar_position: 7
---

# Lua SDK

Lua client for the beachcomber daemon. A binding over `libbeachcomber`'s C ABI, not a hand-rolled socket protocol. Published on [LuaRocks](https://luarocks.org/modules/navistau/libbeachcomber).

Two transports, selected automatically by `comb.connect()`: under LuaJIT (including Neovim, which always ships LuaJIT), `ffi` calls straight into the shared library (~0.3ms/call); under PUC Lua 5.1–5.4, which has no `ffi`, the SDK falls back to shelling out to the `comb` binary (~5ms/call). Call `client:transport()` to see which one is active.

It follows the [SDK API table](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md) every SDK follows: the same operations, names, value shapes and error kinds, which its test suite checks against `sdks/api.json`. Every method returns its value or `nil, err`; a miss is `nil` with no error, and a method that answers nothing returns `true`. Optional arguments are an options table.

## Requirements

- Lua 5.1+ or LuaJIT (Neovim-compatible)
- **LuaJIT (incl. Neovim):** no extra dependencies — `ffi` binds directly to `libbeachcomber.{so,dylib}`
- **PUC Lua 5.1–5.4:** no extra dependencies — subprocess fallback needs only a `comb` binary on `$PATH`

## Installation

### LuaRocks

```sh
luarocks install --local libbeachcomber
```

### Manual (Neovim)

Add `sdks/lua` to your `package.path`, or copy the `beachcomber/` directory somewhere on your `runtimepath`.

## Quick start

```lua
local comb = require('beachcomber')

-- Connect (LuaJIT: ffi into libbeachcomber; PUC Lua: comb subprocess)
local client, err = comb.connect()
if not client then
  error("beachcomber: " .. err)
end

-- get a single field: what `comb get git.branch` prints there, nil on a miss
local branch = client:get('git.branch', { cwd = '/my/repo' })
if branch then print(branch) end  -- "main"

-- get a full provider (returns a table)
local git = client:get('git', { cwd = '/my/repo' })
if git then print(git.branch) end  -- "main"

-- the template itself, unrendered: a facet, read like any key
local tpl = client:get('git:template.branch')

-- refresh (force recompute)
client:refresh('git', { path = '/my/repo' })

-- a session keeps a directory of its own for the calls that name none
local s = client:session()
s:set_context('/my/repo')
local branch2 = s:get('git.branch')  -- reads at the session's directory
s:close()

-- daemon cache status rows
local rows = client:status()
for _, row in ipairs(rows or {}) do
  print(row.provider, row.field, row.age_ms)
end

client:close()
```

### Custom socket path

```lua
local client = comb.connect({ socket_path = '/run/user/1000/beachcomber/sock' })
```

## API reference

### `comb.connect([opts])` → `Client | nil, error`

Connect to the daemon and return a `Client`. Omitted options use the `libbeachcomber` library defaults; the SDK adds no defaults of its own.

| Option | Type | Description |
|---|---|---|
| `socket_path` | string | Override automatic socket discovery. |
| `timeout_ms` | number | `ffi` transport: maximum read or write duration in ms (default `250`; `0` is refused). |
| `connect_timeout_ms` | number | `ffi` transport: how long to retry connecting in ms (default `1500`; `0` makes one attempt). |
| `autostart` | boolean | `ffi` transport: start a daemon when none serves the auto-discovered socket (default `true`). |
| `exec` | boolean | `ffi` transport: allow templates rendered by this client to call `_.exec()` (default `false`). |
| `library_path` | string | `ffi` transport: explicit path to `libbeachcomber.{dylib,so}`, equivalent to `$BEACHCOMBER_LIB`. |
| `backend` | module | Override the socket backend (advanced). |

Without `exec = true`, any template that calls `_.exec()` fails with `exec() is disabled in this context`. Because standard Lua has no `setenv`, `library_path` provides an alternative to `$BEACHCOMBER_LIB`.

The `subprocess` transport cannot bound a spawned `comb` process, so `comb.connect` rejects `timeout_ms` and `connect_timeout_ms` on that transport by returning `nil` and an `unsupported` error naming the `ffi` transport.

Returns `nil, err` on failure.

### `Client:get(key [, opts])` → `value | nil, error`

Resolve `key` (`"provider"` or `"provider.field"`) and return the value that `comb get` prints, or `nil` with no error on a cache miss. The daemon stores templates under `<provider>:template` (seeded from configuration or `put`) and the client renders them. A plain field returns its cached value, a templated field (`kubecontext.context`, `python.version`) returns its rendered value, and a bare provider name returns the full merged namespace.

Optional fields in `opts`:

- `cwd` — directory addressed by the read (defaults to the global entry).
- `env` — environment map for `env.*` references (defaults to the calling process's environment, matching `comb`).
- `force` — set to `true` to re-execute every Source (a command or probe that populates cached provider fields) required by the read before returning, matching `comb get --force`.
- `wait` — how long to wait for a required Source run before answering with stored data, matching `comb get --wait`. Accepts a duration string (`"0"`, `"50ms"`, `"2s"`) or `"forever"`. Any other value returns a `"parse_error"` on both transports.

Additional notes:

- **Facets:** Unrendered layers of a provider's namespace are read like any other key: `p:template.x` returns the stored template, while `p:put.x` and `p:source.x` return those layers' values.
- **Template `_.exec()`:** Calling `_.exec()` inside a template requires `exec = true` in `comb.connect`.
- **Subprocess transport:** The spawned `comb` process runs with `opts.env` as its full environment, so both `env.*` references and `_.exec()` child processes see that map. When `opts.env` is omitted, the subprocess inherits the current process's environment.

### `Client:refresh(key [, opts])` → `true | nil, error`

Re-execute the Sources required by `key` — every Source in the namespace for a bare `provider`, or the Source owning the field for `provider.field`.

- Passing `opts.path` scopes the refresh to that directory; omitting it targets the global entry.
- Passing a key that names no Source (a `put`-created namespace, a facet key, an unknown name, or a field no Source owns) returns an error.
- Over the `subprocess` transport, this runs `comb refresh <key>` and surfaces the daemon's refusal with `err.kind == "server_error"`.

### `Client:status()` → `table[] | nil, error`

Return the warm cache entries as an array of tables with the fields defined by `libbeachcomber::protocol::CacheRow`: `provider`, `path` (`nil` for the global entry), `source`, `field`, `value`, `age_ms`, and the lifecycle fields. If status cannot be read, this method returns `nil, err` on both transports rather than an empty list.

### `Client:hello()` → `table | nil, error`

Perform a handshake and return a table with `daemon_version` and `protocol_version` fields.

### `Client:put(key, data [, opts])` → `true | nil, error`

Write a value into the cache as static data. Pass `nil` (or `beachcomber.null`) for `data` to remove the node.

Optional fields in `opts`:

- `ttl` — time-to-live duration string (for example, `"30s"`).
- `path` — target directory (defaults to the global entry).
- `persist` — set to `true` to keep the entry across a daemon restart on a best-effort basis.

### `Client:io(put_key, get_key, input [, opts])` → `value | nil [, error]`

Write `input` (a table or JSON string) to `put_key`, then read `get_key` on the same connection with the input bound as `input` in templates (the SDK equivalent of `comb io`). Returns the same value shape as `get`.

- **Placeholders:** Any `{field}` placeholder in `put_key` or `get_key` is substituted from the input's top-level string or number fields. A missing field returns `nil, err` with `err.kind == "parse_error"` without storing anything.
- **Non-object input:** If `input` is not a JSON object, the put step is skipped and the read proceeds immediately.
- **Options:** `opts` accepts `get`'s options (`cwd`, `env`, `force`, `wait`) plus `ttl` and `persist`. `cwd` applies to both the put and the read.
- **Transports and sessions:** Over the `subprocess` transport, this runs `comb io`. `Session:io` runs the same operation on the session's persistent connection.

### `Client:introspect(subject [, opts])` → `table | nil, error`

Inspect a daemon subsystem. `subject` must be one of `"daemon"`, `"providers"`, `"config"`, `"cache"`, `"lifecycle"`, `"watches"`, `"timers"`, `"demand"`, or `"procs"`.

- `opts.duration_secs` is the only supported option and applies only to the `"procs"` subject.
- Returns `{ subject, daemon }` for `"daemon"` and `{ subject, other }` for all other subjects.

### `Client:watch(key [, opts])` → `WatchStream | nil, error`

Subscribe to a key's resolved value (the same value returned by `Client:get`) and receive updates whenever it changes. Editing a template under the watch triggers an event just like updating a cache record. Available on the `ffi` transport only.

- **`opts`:** Accepts `cwd` and `env` with the same semantics as `Client:get`.
- **`stream:next_event([timeout_ms])`:** Returns the next event table `{ data }` (with no age or staleness fields; `data == nil` indicates a cache miss), `nil` with no error once the stream has ended, or `nil, err` with `err.kind == "timeout"` if `timeout_ms` expires. Omitting `timeout_ms` waits indefinitely.
- **`stream:cancel()`:** Ends the stream.
- **`stream:close()`:** Cancels and releases the stream.
- **`stream:each()`:** Returns an iterator for `for event in stream:each() do ... end`.

### `Client:eval(template_str [, opts])` → `value | nil, error`

Render an ad-hoc template string in-process, returning the same value that `comb eval` prints. Every reference resolves the same way it would inside a stored template, so `eval("{{ p.f }}")` and `get("p.f")` return the same result.

- `opts.cwd` and `opts.env` work the same way as in `Client:get` (omitting `cwd` targets the global entry).

### `Client:session()` → `Session | nil, error`

Open a persistent session with a dedicated connection and default directory.

- `s:set_context(path)` — set the session's default directory.
- `s:get(key [, opts])`, `s:put(key, data [, opts])`, `s:io(put_key, get_key, input [, opts])`, and `s:refresh(key [, opts])` — behave like the corresponding `Client` methods, defaulting to the session's directory when no path or `cwd` is specified.
- `s:close()` — close the session.

Over the `subprocess` transport there is no persistent socket, so the session simply remembers its context directory across spawned `comb` calls.

### `Client:close()` → `true`

Release the client.

### Errors

Every error table `err` has three fields:

- `kind` — one of the slugs in `Error.KINDS`. Branch on this field when handling errors.
- `message` — the unchanged message from the native library.
- `library_version` — the loaded library's version string (`nil` over `subprocess`).

Supported error kinds in `Error.KINDS`:

- **C ABI kinds:** `daemon_not_running`, `connection_failed`, `io_error`, `parse_error`, `server_error`, `timeout`, `protocol_mismatch` (the daemon speaks a different protocol major version; restart the daemon or upgrade the library), `busy`, and `panic`.
- **Lua SDK kinds:** `library_not_found`, `library_symbol`, and `unsupported`.

## Wire protocol reference

All operations follow the wire contract defined in the [Protocol Reference](../reference/protocol-reference.mdx).

## Library discovery

The ffi transport finds `libbeachcomber` by the rule every SDK follows
([`docs/sdk-api.md`](https://github.com/NavistAu/beachcomber/blob/main/docs/sdk-api.md#library-discovery),
"Library discovery"). The file is `libbeachcomber.dylib` on macOS and
`libbeachcomber.so` on every other platform, and the candidates are, in
order:

1. `$BEACHCOMBER_LIB`, when it is set and not empty. It is then the only
   candidate: a path set on purpose that does not load is an error, not a
   reason to load some other library. `opts.library_path` is the same thing
   for a caller that cannot set the environment (standard Lua has no
   `setenv`).
2. Beside `comb`: `<dir>/../lib/<file>`, where `<dir>` is the directory of
   the first executable `comb` on `$PATH`, its symlinks resolved. A Homebrew
   `comb` is a symlink into the Cellar, and the library sits in the Cellar
   beside it; a `.deb` or `.rpm` puts them in `/usr/bin` and `/usr/lib`.
3. The system loader, given the bare file name.

The first candidate that loads is used. When none does, the error is
`library_not_found`, naming every candidate tried and why each failed — a
missing library is a broken install, not a silent downgrade to `subprocess`.

## Socket path discovery

The SDK looks for the daemon socket in this order:

1. `$BEACHCOMBER_SOCKET` (if set and non-empty)
2. `/tmp/beachcomber-<uid>/sock`

This mirrors the daemon's bind path; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell of one user reaches the same daemon.

## Neovim example

```lua
-- In your statusline plugin or lualine component:
local ok, comb = pcall(require, 'beachcomber')
if not ok then return '' end

local client = comb.connect()
if not client then return '' end

-- Keep a persistent client across calls for best performance
vim.api.nvim_create_autocmd('VimLeavePre', {
  callback = function() client:close() end,
})

local function git_branch()
  local branch = client:get('git.branch', { cwd = vim.fn.getcwd() })
  if not branch then return '' end
  return ' ' .. branch
end
```

Every `ffi` call is synchronous, so `git_branch()` can be called directly from a statusline evaluation without scheduling callbacks.
