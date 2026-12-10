---
sidebar_position: 3
title: Using comb as a Backend
---

# Using comb as a Backend

Apps and terminal UIs — scanlines, telemetry dashboards, status bars, editor plugins, and CLI companions — often end up reimplementing the same plumbing: polling loops, file watchers, TTL caches, SQLite history stores, and terminal formatting. You can delegate all of that to `comb` and keep your app thin.

Under this model, the beachcomber daemon owns collection, caching, invalidation, persistence, and template rendering. Your app only reads rendered values, subscribes to changes, and pushes the small slice of state that it owns itself.

## Architecture: thin client, shared daemon

| Responsibility | Owned by `comb` | Owned by your app |
|---|---|---|
| Polling & backoff | Sources (`poll`, `failback`, `decay`) | — |
| File watching | Source `watch` and template `\| watch(...)` | — |
| Caching & memoisation | Daemon cache and `<p>:memo` facets | — |
| Persistence & history | Bundled SQLite stores (`default`, `history`, custom) | — |
| Formatting & colour | MiniJinja templates, `_.bar()`, `_.spark()`, ANSI depth | Layout, chrome, user input |
| App-specific state | Stored via `comb put` / `comb persist` | Producing the state |

Because every user runs one shared daemon over a Unix socket, a value computed for a status bar is immediately warm for an editor plugin, a prompt, and a telemetry TUI in the same directory.

## Reading values: CLI vs SDK

### CLI reads (`comb get`, `comb eval`, `comb io`)

For shell scripts, status bars, and one-shot hooks, call the CLI directly:

```sh
# Single key, plain text (one line, no trailing newline)
comb g git.branch .

# Structured JSON for programmatic consumers
comb g.j battery --global

# Ad-hoc expression resolved in a single socket round-trip
comb e '{{ git.branch }} {{ battery.percent }}%' .

# Non-blocking read for tight refresh loops (accepts stale memos/records)
comb g --wait 0 dashboard.line .
```

If your host launches a fresh process per refresh and pipes JSON on stdin (for example, an editor or agent statusline), use [`comb io`](../reference/cli-commands.md#comb-io-put-key-get-key--p-path---global--f-format---force---wait-duration---ttl-duration---persist) to push the payload and read the rendered output on one connection:

```sh
# Push stdin JSON to a session key (with a 15s TTL) and render a template back
comb io --ttl 15s --wait 0 'myapp.{session_id}' myapp.statusline
```

`comb io` binds the incoming JSON object as `input` inside templates rendered during that call (`{{ input.session_id }}`) and ignores no-op updates when the payload is unchanged.

### Programmatic reads (SDKs)

When an app reads many keys, updates on a tight loop, or runs inside a long-lived process (a TUI, Neovim plugin, or desktop menu bar app), use one of the seven language SDKs — [Rust](../ecosystem/rust-sdk.md), [C](../ecosystem/c-sdk.md), [Go](../ecosystem/go-sdk.md), [Python](../ecosystem/python-sdk.md), [Node.js](../ecosystem/nodejs-sdk.md), [Ruby](../ecosystem/ruby-sdk.md), or [Lua](../ecosystem/lua-sdk.md). All seven share the same `libbeachcomber` renderer and expose the same API ([Ecosystem Overview](../ecosystem/overview.md)):

- **No process spawn per read** — calls go straight over the Unix socket through `libbeachcomber`.
- **Sessions** — open one connection with `session()`, call `set_context` once with the active directory, and reuse it for `get`, `put`, and `refresh`.
- **Typed values** — numbers, booleans, arrays, and maps arrive in the host language's native types (`null`/`None`/`nil` on a miss).

```python
from libbeachcomber import Client

with Client() as comb:
    session = comb.session()
    session.set_context("/path/to/project")
    branch = session.get("git.branch")
    line = comb.eval("{{ git.branch }} {{ battery.percent }}%", path="/path/to/project")
```

Note that `exec` is disabled by default on SDK clients so untrusted templates cannot spawn commands unless you explicitly opt in ([How the Libraries Work](../ecosystem/how-the-libraries-work.md#_exec-is-off-on-a-client)).

## Subscribing to live updates (`comb watch` and SDK watches)

Instead of polling `comb get` on a timer, subscribe to a key and react only when its resolved value changes.

From a shell or subprocess wrapper:

```sh
# One compact JSON value per line, emitting an initial frame plus every change
comb w.j dashboard.row /path/to/project
```

From an SDK, open a watch stream and iterate `next_event`:

```python
with Client() as comb:
    stream = comb.watch("dashboard.row", path="/path/to/project")
    for event in stream:
        render_row(event.value)
```

`watch` subscribes across every reference a template reads:

- The first frame is always the current resolved value (no waiting for the first mutation).
- Re-resolutions that produce the same value are suppressed — your UI only redraws on real changes.
- Editing a template, writing a `put`, or invalidating a memo wakes the stream automatically.
- You can watch a key that does not exist yet; the stream stays open and emits a frame the moment a `put` or Source populates it.

## Pushing app-owned state (`comb put` and `comb persist`)

Apps can publish their own state into beachcomber so other tools — prompts, tmux, dashboards, or other instances of the same app — can read and format it.

### Ephemeral state with `comb put`

Use [`comb put`](../reference/cli-commands.md#comb-p-put-key-json-data-path---ttl-duration--p-path---global) for live runtime state that should vanish when the daemon restarts or when a TTL elapses:

```sh
# Scoped to the current directory
comb p build '{"status":"running","progress":0.42}' --ttl 30s

# Global state visible from every directory
comb p pulse '{"fps":60,"mode":"focus"}' --global

# Pipe JSON from stdin (bounded to 1 MB / 1s EOF)
my-daemon --status-json | comb p pulse - --global
```

With `--ttl`, an entry is live for the duration, stale (still served) for the same duration again, and evicted at roughly `2 * ttl`. Re-putting the same value renews the expiry without waking watchers.

### Durable state and history with `comb persist`

Use [`comb persist`](../reference/cli-commands.md#comb-persist-key-json-data-path---store-name---ttl-duration--p-path---global) when state must survive daemon restarts or accumulate samples in SQLite:

```sh
# Survives daemon restarts (writes to the default store)
comb persist deploy.env '"staging"' --global

# Append a sample to the rolling history store for sparklines and trends
comb persist myapp.latency_ms '42' --store history --global
```

Every writable stage (`:comb`, `:final`, `:template`) keeps separate `:put` and `:persist` tiers, with `:put` layered above `:persist`. An ephemeral `comb put` temporarily shadows a persisted value without overwriting it; removing `:put` (`comb rm myapp:put.env`) or letting its `--ttl` expire immediately reveals the persisted value underneath.

### Session-scoped paths

The `--path` argument is a cache coordinate, not a filesystem check. When multiple instances of an app run in the same directory (such as parallel workers or editor windows), append a session discriminator so each instance owns its own slot:

```sh
comb p worker '{"task":"lint","pct":0.65}' --path "/path/to/project#pane-1" --ttl 60s
comb p worker '{"task":"test","pct":0.20}' --path "/path/to/project#pane-2" --ttl 60s

comb g worker.pct "/path/to/project#pane-1"   # 0.65
```

Readers must pass the exact same path coordinate. Because `project#pane-1` is a sibling of `project` rather than a child, it inherits from `/path/to` and up, not from `/path/to/project`.

## Sharing memoised renders across processes

When multiple apps or terminal panes display the same derived widget — a formatted gauge, a parsed config file, or an aggregated summary — put the rendering logic in a `[client.providers.<name>]` template and gate it with `watch()`, `ttl()`, and `cache()`:

```toml
[client.providers.scanline]
template.summary = '''{{
  _.bar(24,
    {'value': (battery.percent | default(0)) / 100,
     'colour': battery.percent | default(0) | ramp([20, 50], ['red', 'yellow', 'green']),
     'text': ' ' ~ (battery.percent | default(0)) ~ '%'},
    empty=236, fill_fg='black', text_fg='white', bold=true)
}}'''

template.kube_badge = '''{{ 'kubectl config current-context 2>/dev/null || true'
  | watch((env.KUBECONFIG or '~/.kube/config') | split(':'))
  | ttl('10m')
  | cache(env.KUBECONFIG)
  | exec() or none }}'''
```

How cross-process memoisation works ([Caching a template](../reference/template-library.md#caching-a-template)):

- **One render per change.** The first reader evaluates the expression and stores the final output in the daemon's `<provider>:memo` facet along with an FNV-1a hash of its `cache()` inputs and watched file stamps. Every subsequent reader — `comb get`, `comb watch`, or any SDK — receives the stored memo without re-running the pipeline.
- **Directory cascade.** A memo stored at a directory serves that directory and all directories beneath it.
- **Shared sub-computations.** Put expensive shared lookups in a cached `var.<name>` so several template fields read one memoised result instead of running the command per field.
- **Zero-wait hot paths.** Pass `--wait 0` (or `wait="0"` in an SDK) in latency-sensitive UIs so a stale memo is served immediately rather than blocking the frame.
- **Explicit invalidation.** Call `comb refresh <key>` (or `comb rm <provider>:eval:memo.<field>`) to drop the memo hash and force the next read or active watch to re-render.

## Graceful degradation

If your app is distributed to users who may not have beachcomber installed, follow the [For Integrators](./overview.md) guidance: do not bundle the `comb` binary (the daemon is shared per-user state). Instead, detect `comb` at runtime, handle exit code `1` (miss) separately from `2` (daemon unavailable), or pair shell integrations with the [Polyfill](./polyfill.md).
