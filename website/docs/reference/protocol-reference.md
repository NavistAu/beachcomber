---
sidebar_position: 4
title: Protocol Reference
---

# Protocol Reference

Beachcomber uses a newline-delimited JSON protocol over a Unix domain socket. Any language that can open a Unix socket and read or write JSON can act as a client without a client library.

This page defines the wire contract for SDK and client implementers. Every request, response, and payload corresponds to a type in `libbeachcomber::protocol`: the daemon serializes them directly, and `bc_status` and `bc_introspect` pass them through to SDKs as written.

## Connection

The daemon socket path is resolved in this order:

1. `daemon.socket_path` in configuration, if set (used by the CLI and daemon only; SDKs skip this step).
2. The `BEACHCOMBER_SOCKET` environment variable, if non-empty.
3. `/tmp/beachcomber-<uid>/sock`.

Connect with `AF_UNIX` and `SOCK_STREAM`. Each request is a single JSON object followed by `\n`, and each response uses the same single-line format with no framing beyond the newline.

1. **Connect** to the socket.
2. **Handshake (recommended):** Send `hello` and verify that the returned `protocol_version` matches the major version the client was built against (see [Versioning](#versioning)). Shipped clients refuse a daemon with a different major version. The daemon does not require a handshake, but skipping it leaves a client with no signal when the daemon advertises a breaking change.
3. **Interact:** Send one or more operations and read one response per operation, in any order.
4. **Close:** Close the socket when finished. The daemon does not send a goodbye message.

A connection holds no state of its own except during a `watch` stream, which occupies the connection until the client disconnects. Connections have no working directory; every directory-scoped request carries its own `path`.

## Request Format

```json
{"op": "get", "key": "git.branch", "path": "/home/user/project"}
{"op": "get", "key": "git", "path": "/home/user/project"}
{"op": "get", "key": "battery"}
{"op": "refresh", "key": "git", "path": "/home/user/project"}
{"op": "status"}
{"op": "introspect", "subject": "daemon"}
```

**Common fields:**

| Field | Type | Description |
|---|---|---|
| `op` | string | Operation: `hello`, `get`, `refresh`, `status`, `introspect`, `put`, `memo`, `history`, `watch`, or `layers`. |
| `key` | string | Provider name (`git`) or field path (`git.branch`); see [Keys](#keys). |
| `path` | string | Absolute directory the request addresses. |

Additional fields vary by operation. Every operation, including `status` and `hello`, refuses unknown fields rather than ignoring them: ``{"ok":false,"error":"invalid request: unknown field `format`, expected …"}``.

**`path` rules:**

- Omitting `path`, or setting it to `$HOME`, addresses the **global entry** (the fallback record shared across all directories).
- Every operation that accepts `path` requires an absolute path. Clients must convert relative or `~`-prefixed paths against the caller's own working directory and home directory (`libbeachcomber::path::normalise`), because the daemon cannot see the caller's environment.
- Any non-absolute path (`""`, `"."`, `"rel/x"`, `"~/x"`) is rejected with `path must be absolute: "<path>"` and is never joined to the daemon's working directory.

## Response Format

```json
{"ok": true, "data": {"branch": "main", "dirty": true}, "age_ms": 1240}
{"ok": true, "data": "main", "age_ms": 1240}
{"ok": true}
{"ok": false, "error": "invalid facet key: a:b:c (a facet is final, eval, comb, template, macro, memo, put, persist, source or cache (or a chained layer like template:put, eval:live, final:put))"}
```

**Fields:**

| Field | Type | Description |
|---|---|---|
| `ok` | bool | Whether the operation succeeded. |
| `data` | any | Result object (full provider) or scalar (single field); omitted on a miss. |
| `age_ms` | int | Milliseconds since the answering record was computed ([Freshness](#freshness)); `0` on `hello`, `status`, and `introspect`. |
| `error` | string | Human-readable error message when `ok` is `false`; not stable for parsing. |
| `template` | any | On `get` and `watch`: the [template half](#template-half). |
| `rest` | string | On `get` and `watch`: key segments the template walk could not consume. |
| `memo` | any | On `get` and `watch`: the [memo half](#memo-half), alongside `template`. |
| `var` | object | On `get` and `watch`: the provider's [vars](#var-half); omitted when none exist. |
| `var_memo` | object | On `get` and `watch`: cached memos for vars by name; omitted when none exist. |
| `log` | array | On `get` with a `log` level: log entries behind the answer (format below); omitted when empty. |

Fields with no value are omitted rather than set to `null`. Clients should ignore response fields they do not recognize so a newer daemon can add fields safely. JSON key order is not part of the contract for requests, responses, or payloads.

**`log` array entries:** When a `get` request specifies a `log` level, each entry in `log` is an object of the form `{"level", "msg", "origin", "count", "path", "key"}`:

- `origin` identifies the emitter, such as `source(<name>)`.
- `count` is included only when greater than `1` and counts repeated occurrences of the same line (duplicates are collapsed into one entry).
- `path` is the directory of the Source instance that raised the line (omitted for the global entry).
- `key` is the leaf key for client-side render logs (omitted for daemon-side Source logs).
- Each message is truncated at 512 bytes. Beyond 16 lines, the remaining lines are replaced by a single `… more lines` entry carrying the highest severity level among them.

## Keys

A key consists of a **head** and an optional **address** below it. The head is either a **provider** (a named namespace such as `git`) or a **facet** address (`<provider>:<facet>`, selecting a specific storage tier or metadata view on that provider), running up to the first `.` or `[`.

The address is a sequence of segments below the head. Segments use Jinja's syntax so keys read the same on the wire and in templates:

- `.seg` — an unquoted segment containing any characters except `.`, `[`, and `]`, such as `git.branch`, `mise.cargo:cargo-nextest`, or `mise.npm:@scope/pkg`.
- `[n]` — an array index, equivalent to `.n` (for example, `p.list[0]` is `p.list.0`). Negative indices count from the end (`p.list[-1]`, `p.list.-1`).
- `['…']` or `["…"]` — a quoted segment where backslashes escape only the matching quote and the backslash itself, such as `mise['go:golang.org/x/tools/gopls']`.

**Facet syntax and validation:**

- Only a colon in the head names a facet. Below the head, a colon is an ordinary character, so `git.branch:age` is simply a miss.
- Facets form a closed hierarchical set:
  - Base facets: `:final`, `:eval`, `:comb`, `:template`, `:macro`, `:memo`, `:memo:persist`, `:put`, `:persist`, `:source`, `:source:persist`, `:history`, `:cache`, and `:stats`.
  - Chained layer addresses: `:final:put`, `:final:put:persist` (`:final:persist`), `:eval:memo`, `:eval:memo:persist`, `:eval:live`, `:template:put`, `:template:put:persist` (`:template:persist`), `:template:config`, `:comb:put`, `:comb:put:persist` (`:comb:persist`), `:comb:source`, and `:comb:source:persist`.
  - Read-only per-layer suffixes: `:cache` and `:history` (plus `:stats` on the three heads documented in [The `:stats` facet](#the-stats-facet)).
- Any unknown facet name or empty provider before the colon returns `invalid facet key: <head> (…)` on every operation.
- Any other malformed key returns `invalid key: <key>`. This includes an empty head or segment (`p..a`, a trailing `.`), a head starting with `/` or `~`, a stray `]`, an unterminated bracket or quote, or a non-canonical decimal index such as `[01]`.

Every address printed by the daemon or a client uses **canonical form** so it can be sent back verbatim as a key: bare segments are joined by `.`, and any segment that is empty or contains `.`, `[`, or `]` is written as `['…']`.

### Layers and facets

Every facet mirrors the provider's tree shape: `get git` returns that provider's data tree, and `get git:cache` returns the corresponding cache metadata tree. Querying an unknown provider or a facet with no written data returns a miss.

A field's value resolves from the first layer that defines it: the effective template (rendered by the client), then `put`, then the provider's **Source** (a daemon-managed collector that computes fields). Each layer is also readable directly:

- `<p>:template` — template expressions rendered by the client. The daemon never evaluates templates, but a `put` rejects any leaf that is not a string or does not compile (naming the failing leaf).
- `<p>:macro` — macro libraries for `<p>`, where each `<p>:macro.<name>` contains `{% macro %}` definitions. Reads behave like `:template` without a template half, and the nearest directory's library wins. A `put` accepts a string at `<p>:macro.<name>` or a table of strings at `<p>:macro`, and validates that each library compiles and prints nothing outside its macros.
- `<p>:memo` — cached values stored by `| cache()` for `<p>`'s template leaves (a **memo**), addressed at each leaf's path (see [Memo half](#memo-half)). Reads behave like `:template` (for example, `get kubecontext:memo.context`); `age_ms` reflects the memo's age, and a memo of absence holds no value here. Only the `memo` operation can write to `:memo`; a `put` fails with `<p>:memo is written by cache(); edit <p>:template.<f>, or refresh <p>`.
- `<p>:put` — values stored by `put` and `config:<file>` seeds.
- `<p>:source` — values produced by the provider's Sources. A `put` does not shadow values when reading this facet.
- `<p>:memo:persist` (`:eval:memo:persist`) — the latest persisted memo record in SQLite, loaded on demand. Writing `null` tombstones the SQLite record without evicting RAM; non-null writes are refused as read-only.
- `<p>:source:persist` (`:comb:source:persist`) — the latest persisted Source record from SQLite, loaded on demand on a cold miss and type-uniform with `:source`. Read-only.
- `<p>:history` (or `<p>:<layer>:history`) — newest-first `[{"at": <unix_ms>, "value": <v>}, ...]` series loaded on demand from SQLite (default 50 entries). Read-only.
- `<p>:cache` — daemon metadata about `<p>`, described in [The `:cache` facet](#the-cache-facet).
- `<p>:stats` — execution timing for `<p>`'s Source runs (`:comb:source:stats`) or memo renders (`:eval:memo:stats`), described in [The `:stats` facet](#the-stats-facet). Read-only.

`<p>:put` and `<p>:source` are read-only: a `put` to either returns `<p>:put and <p>:source are read-only; write <p>.<node>`, and reading them never warms a Source or starts a lifecycle. `null` means absent, never `""`: a Source or `put` with no value for a field simply has no node for it.

### The `:cache` facet

`<p>:cache.<field>` holds the daemon's metadata for `<p>.<field>` at the same path and for the exact record that a read of `<p>.<field>` resolves to, so a value is never paired with another record's metadata. It mirrors `<p>.<path>` for any node: a leaf (terminal value) returns a metadata object, and an object node returns a tree of its leaves' metadata objects.

```json
{"age_ms": 1200, "source": "source(head)", "executing": false,
 "watch": [".git"], "hash": "9c6001d328a94690", "decay": 4}
```

- `age_ms` and `source` are derived on read. `source` is `put`, `template`, `memo`, `config(<file>)` for a configuration seed, `computed(result)` or `computed(return)` for a leaf computed by a provider line, or `source(<name>)` for a Source. A value served by a template with no memo reports only `source: "template"`. A template leaf with a memo answers for the memo: `source: "memo"`, the memo's `age_ms`, and its stored keys.
- `executing` is derived for a Source record and is `true` while a run of that instance is in flight, regardless of what started it (a read that stopped waiting, a poll, a file event, or a refresh). Templates can read it (for example, `comb['git:cache'].branch.executing` to render a spinner).
- `poll` (`{interval, count}`), `watch` (an array of path patterns), and `decay` are stored when a Source registers or when a `put` carries a `ttl`.
- `persist` is `true` while the daemon keeps a `put` created with `persist` (recorded at each top-level key for a root `put`), and omitted otherwise.
- `hash` is stored for a Source record with stat inputs: a 16-character lowercase hex FNV-1a 64-bit validity hash over each input's path and stamp (`libbeachcomber::validity`). A read validates the record by stamping those inputs again. A polling-only Source has no `hash`. A memo's `hash` is the one supplied by its `memo` operation until invalidation drops it, and its `watch` lists the absolute paths that operation named.
- `decay` is the number of decay steps before an idle entry is evicted. A Source inherits `decay` from the nearest `_` prototype by checking each directory from the requested one up to `$HOME` for `<p>:cache._.decay` and then `*:cache._.decay` (every provider), defaulting to `4`; a memo without a `ttl` does the same. `_.watch.ttl` (seconds, default `720` / `12m`) sets the Active window for watch-only Sources and memos without a `ttl`, and `_.memo.lru` (`0`–`64`, default `7`) sets the per-leaf alternate memo LRU cap; both inherit along the same cascade. Write a prototype like any value (`put git:cache._.decay 6`, `put '*:cache._.decay' 3`, with an optional `path`) and read it back with `get git:cache._.decay`. A lifecycle fixes its decay depth and watch TTL when it registers.
- **Write, refresh, and watch rules:** The only `:cache` keys a `put` may write are the prototype settings `_.decay` (integer `1`–`16`), `_.watch.ttl` (positive integer seconds), and `_.memo.lru` (integer `0`–`64`). Writing a derived key returns `<key> is derived and cannot be written`; writing any other key returns `<key> is written by the daemon`. A `:cache` key cannot be refreshed, and watching one wakes whenever data is written to its namespace.

### The `:stats` facet

`<p>:stats.<field>` reports timing for whichever layer answers a read of `<p>.<field>`, just as bare `:cache` does. You can also target a specific layer: `<p>:comb:source:stats.<field>` times the Source instance answering for the read's directory, and `<p>:eval:memo:stats.<field>` times client renders of a memoized leaf.

Like `:cache`, `:stats` mirrors `<p>.<path>`: a leaf returns a stats object, and an object node returns a tree of its leaves' stats objects. `:stats` is accepted only in those three heads, as the final suffix before an optional `:history` (`<p>:comb:source:stats:history.<field>`, returning stored samples in the `history` shape); any other placement, including `:persist:stats`, is rejected as an unknown facet.

```json
{"run_ms": 41, "max_ms": 6120, "p50_ms": 38, "p95_ms": 2210,
 "runs": 412, "slow": 3, "failed": 1, "window": 32, "slow_ms": 1000}
```

- `run_ms` is the wall-clock duration of the last run from start to result (failures count; runs superseded before finishing do not). `max_ms`, `p50_ms`, and `p95_ms` are nearest-rank percentiles over the last `window` runs (up to 32). All values are whole milliseconds saturating at `u32::MAX`; durations under 1 ms are reported as `0`.
- `runs`, `slow`, and `failed` count executions since the daemon started or since the instance returned from eviction. A run is slow when it takes strictly longer than `slow_ms`: `slow` counts against the threshold in force when each run finished, while `slow_ms` reports the threshold currently in force. A memo's stats omit `failed`, because a failed render writes no memo.
- Every field of a single Source shares its stats. A Source that has only failed still answers with `failed` counted, even though it has no cached record. A `put`, a `config` seed, a template with no `cache()`, and a persisted seed have no stats and return a miss.
- A `watch` on a `:stats` key wakes whenever a run finishes, including failed runs and runs whose value did not change. `:stats` keys cannot be written or refreshed.
- `:stats:history` is empty when `history = false`. Individual stats fields are not projected across samples, so `.run_ms` is not addressable under `:stats:history`.

## Operations

### `hello`

Version negotiation. Clients should send `hello` as the first operation on every new connection.

```json
{"op":"hello"}
```

Response:

```json
{"ok":true,"data":{"daemon_version":"0.13.0","protocol_version":"2.2"},"age_ms":0}
```

- `protocol_version` follows two-part semver (`MAJOR.MINOR`) and is independent of `daemon_version` (the daemon binary's build version). See [Protocol version history](#protocol-version-history) for what each minor version added.
- A client refuses a daemon whose major version differs from its own; minor version differences remain compatible.
- `libbeachcomber` (and through it `comb`, the C ABI, and every SDK) sends `hello` before a connection's first request (once per client, once per session). On a major mismatch, every subsequent operation fails with error kind `protocol_mismatch` naming both versions: `the daemon speaks protocol 1.0 and this client 2.2, which cannot talk: restart the daemon (comb kill; the next query starts this release's)` for an older daemon, or `upgrade this client to one that speaks it` for a newer daemon.
- `hello` itself always answers. A different `daemon_version` with a matching major protocol version is treated as version skew: it is reported, not refused.

### `get`

Read a value.

```json
{"op": "get", "key": "git.branch", "path": "/absolute/path", "force": false, "wait": "50ms"}
```

- `key` (required) — provider name or address below it; see [Keys](#keys).
- `path` (optional) — the directory the read addresses. Static records (`put` or `config:<file>`) are collected from `path`, each ancestor up to `$HOME` (or `/` for a path outside `$HOME`), and then the global entry, with the nearest winning. Source records live at the instances of that Source and resolve [instance by instance](#template-half).
- `force` (optional, default `false`) — re-executes every Source the key demands at every instance the read reaches, whether or not it is stale and past failback backoff. Nothing is evicted beforehand, so a failed run leaves the last good value for the read to return. On a forced read, clients also render cached templates past their memo, so a namespace with a template half and no Source still succeeds. Forcing a static namespace (including a facet) with no template half fails with `cannot --force static namespace '<name>': no source to re-execute from`.
- `wait` (optional) — how long to wait for a needed Source run: a duration (`"0"`, `"50ms"`, `"2s"`, `"1m30s"`; a bare number means seconds) or `"forever"`. When omitted or `null`, the read waits its **budget**. Any other value, including a boolean, is rejected with ``invalid wait `soon`: …``.
- `log` (optional) — minimum severity of log lines to attach: `"debug"`, `"info"`, `"warn"`, `"error"`, or `"fatal"`. Omitting it attaches no logs at zero cost (`comb get -v` sends `warn`, `-vv` sends `info`, `-vvv` sends `debug`). When set, the response's `log` array collects entries from every Source instance the read reaches and any instance its provider's lines call:
  - Lines raised by the instance's latest stored run (`_.log.debug`, `_.log.info`, `_.log.warn`).
  - While the instance is failing, an `error` line with its last failure (the read still receives the last good value), or a `fatal` line when `_.log.fatal` stopped it.
  - A run always retains `info` and `warn` lines. It retains `debug` lines while a read with `log: "debug"` has queried that provider within the last 12 minutes (an instance's default Active window), so the next run after that read captures them.
  - Evicting an instance discards its logs along with its record. A failed run leaves the previous stored run's log lines intact.
- `physical` (optional, default `false`, protocol `2.1`) — hints that `path` is already a canonical physical path (for example, from `getcwd`), allowing the daemon to skip `realpath` canonicalization on warm reads.
- `fresh` (optional, default `false`, protocol `2.1`) — synchronously validates recorded input files, walked root directories (`kept_root`), and tree-watch barriers (`Barrier`) before answering. By default (`false`), warm cache entries are served directly from memory and rely on background file watchers and poll timers for invalidation.

A record is valid while it is within its lifetime and its stat inputs (the files its Source declares, stat'd on the read) match what its run observed. Valid records and instances in failback backoff are served immediately. Otherwise, the daemon runs the instance's Source (or joins an in-flight run that sees the current inputs) and waits:

| What the read finds | Wait without `wait` | Wait with `wait` |
|---|---|---|
| Stale record or changed inputs | The Source's budget (`budget(...)`, else `[daemon] budget`, default `50ms`) | The specified duration (`"forever"` waits until completion) |
| Nothing stored | Until the run ends (bounded by the Source's `timeout`) | The specified duration (`"forever"` waits until completion) |
| Anything, with `force: true` | Until the run ends | The specified duration (`"forever"` waits until completion) |

Each wait is measured from the start of the read. If the run finishes in time, the read returns the fresh value. If the wait expires first, the read returns whatever is stored (or a miss if nothing is stored), `:cache.<field>.executing` remains `true` while the run continues, and the finished run records its result for the next read and any `watch` subscribers.

A namespace read starts every Source run it needs before waiting for any of them. A client's read of the response may take its own timeout plus `wait`; `"forever"` has no deadline.

```json
{"ok": true, "data": {"branch": "main", "dirty": false}, "age_ms": 42}
{"ok": true}
```

A response with `ok: true` and no `data` is a miss: nothing answers that address (for example, a rooted provider queried outside a matching directory, an unknown provider, or a sub-path into an object with no matching key or past a scalar). There is no `unknown field` error.

#### Freshness

`age_ms` describes the *record* that answered, not the cache entry it lives in:

- A leaf reports how many milliseconds have elapsed since its record's Source last refreshed.
- An object assembled from several records reports the largest `age_ms` among them.
- A static record (`put` or `config:<file>`) reports the time since it was written.
- A rendered template value is a lookup rather than a stored record, so its age is `0`.
- A response with no `data` omits `age_ms`.

The same number, along with the record's source and lifecycle state, is readable through [the `:cache` facet](#the-cache-facet).

#### Template half

A `get` on a key whose head names no facet performs two lookups: the data at the addressed node, and the same node in the merged tree of the namespace's `template` facet (`<provider>:template`). Whichever exists is returned, so a response may carry `template` with no `data` at all: a namespace holding only templates is still a hit.

The two halves resolve from different starting points:

- **Data half:** Source records live at the instances of the Source that owns the key. A Source defines `root(dir)` — the directory whose instance serves `dir`, or none for the global instance at `~` — and a read queries the nearest instance first (`R1 = root(dir)`).
- **Cascade vs. `nearest`:** By default, a Source uses **cascade** resolution: if `R1` lacks the key, the read moves to `root(parent(R1))` and asks again, stopping at `~` and never walking above it. A namespace read merges every instance along that chain, with nearer instances winning per leaf. A Source marked `nearest` consults `R1` alone: a missing key is absent, and no matching root produces no value (`git` works this way so a nested repository never shows its superproject's values).
- **Template half:** Templates are static records, so the template half starts at the requested directory itself and resolves up the directory chain. For example, `get git.branch` with `path` `<repo>/sub` reads git's Source records at `<repo>` and its templates starting from `<repo>/sub`.

`template` is a JSON tree whose string leaves are value expressions rendered by the **client** and whose objects are groups; the daemon never renders templates. `libbeachcomber::resolve` handles client-side rendering, so `comb get`, `bc_get`, and every SDK's `get` return the rendered value rather than this two-halved response. A caller that wants an unrendered template reads the `<provider>:template.<field>` facet instead.

Walking the key through the template tree produces one of three outcomes:

- Landing on an object or a string with the key fully consumed returns that node as `template`.
- Landing on a string with segments left over returns that string as `template` and the remainder (rejoined in canonical form) as `rest`. The client walks `rest` into the rendered result; if the render holds nothing there, the client falls back to the `data` half so a template at `p.a` never hides a `put` or Source at `p.a.b`.
- Missing, or hitting a non-string scalar along the way or at the address, attaches neither `template` nor `rest`.

A `get` on a facet key (`<provider>:<facet>…`) is already inside a facet and never carries a template half; it returns the facet's own records directly as `data`.

```json
{"ok": true, "template": "{{ {'cpu': 40, 'mem': 12} }}", "rest": "cpu"}
```

#### Memo half

A template leaf whose expression pipes through `| cache()` has its rendered value stored by the client via the [`memo`](#memo) operation. That cached value — its **memo** — lives at the leaf's address in `<p>:memo`, with its metadata in `<p>:cache`. When a `get` attaches a template half and at least one leaf has a memo, the response attaches `memo` beside `template`: a single memo object for a string template, or a tree shaped like `template` with a memo object at each memoized leaf.

```json
{"ok": true, "template": "{{ 'kubectl config current-context' | cache() | exec() }}",
 "memo": {"hash": "9c6001d328a94690", "stale": false, "age_ms": 5200, "data": "prod"}}
```

- `hash` — 16-character lowercase hex hash computed by the client when it stored the memo. Omitted once an invalidation clears it; a memo with no `hash` is a miss for every reader.
- `stale` — whether the memo is past its `ttl`.
- `age_ms` — milliseconds since the memo was stored.
- `data` — the leaf's value. Omitted for a **memo of absence** (a leaf that rendered nothing is remembered as having rendered nothing; `null` is never stored).
- `untrusted` — the project file (`.comb.toml`) that set this leaf when that file is not trusted. The client renders the leaf with `_.exec()` and `_.execa()` refused (`exec() is off: <file> is not trusted`) and falls back to the memo's `data` (when present) with a warning. A leaf from an untrusted file carries this object even when it has no memo (containing only `untrusted`, which is not a memo). Omitted otherwise.
- `log` — log lines raised by the render that stored the memo (in the same format as `get`'s [`log`](#response-format) array), sent only when the `get` request asked for a `log` and omitted when empty. A client that accepts the memo replays them as the read's own with `origin` set to `memo`.
- `lru` (optional, protocol `2.2`; previously `alts` in `2.1`, which clients still accept) — bounded LRU of alternate `{hash, stale, age_ms, data?, log?}` memo records stored under different input hashes for the same leaf (for example, shells alternating `$KUBECONFIG` or `$AWS_PROFILE`). Capped by `cache._.memo.lru` (default `7`). The client checks the primary `hash` first and then `lru`.

A memo resolves like a static record: walking up the directory chain from the requested path, nearest first, so a memo stored at a directory serves the directories below it. Memos are read only through their template; without a template at an address, no memo half is attached. The daemon does not decide memo hits — the client compares the memo's `hash` with its own and accepts the memo only when they match and `stale` is `false`.

The daemon drops a memo's `hash` and notifies the namespace's watchers at the memo's directory whenever the field is invalidated by:

- a `put` or configuration reload of the template at or above the leaf;
- a data write at or under the leaf (a `put` to `<p>`, its removal or expiry, a configuration seed, or a Source run storing the field);
- a `refresh` of the key;
- the memo's `ttl` expiring; or
- a change to one of its `watch` paths while the memo is Active.

#### Var half

A provider's `var.<name>` bindings ([configuration](./configuration-reference.md#vars)) are seeded at `<p>:template.var.<name>`. They are not regular fields: the template half of a read never includes the `var` node (a read of `<p>.var…` returns data alone), while `<p>:template` exposes it as configuration. Any response carrying a template half for a provider that defines vars includes them alongside `template` so the client can render leaves without an extra round-trip:

```json
{"ok": true, "template": "{{ listed.exit_code != 2 }}",
 "var": {"listed": "{{ 'ssh-add -l' | ttl('30s') | cache(env.SSH_AUTH_SOCK) | execa(ok=[0, 1, 2]) }}"},
 "var_memo": {"listed": {"hash": "9c6001d328a94690", "stale": false, "age_ms": 5200, "data": {"exit_code": 0, "stdout": "…"}}}}
```

- `var` — every var of the provider, keyed by name, each holding a value expression (with `[client.providers._]` prototype vars already merged beneath the provider's own). Omitted when the provider has no vars or when the response has no template half.
- `var_memo` — each cached var's memo, keyed by name and shaped like a leaf's [memo half](#memo-half). A var memoizes at `<p>:memo.var.<name>` and is written via the `memo` operation with key `<p>.var.<name>`. Omitted when no var has a memo.

Both fields are additive: a client that does not recognize them ignores them and renders any template referencing a var as if that var were absent.

### `refresh`

Re-execute the Sources that `key` demands out-of-band: every Source of the namespace for a bare `provider`, or only the Source owning the field for `provider.field`. Each Source runs at the instance answering for the requested directory (the root returned by its `root` function, or the single instance at `~` for a rootless Source). `refresh` does not return the new value; it answers `{"ok": true}` once acknowledged, and subsequent `get` calls return the updated value once the run finishes.

```json
{"op": "refresh", "key": "git", "path": "/some/path"}
```

A `refresh` also drops the `hash` of every memo at or under `key` across all directories so the next read of a cached template re-renders it. A key that names no Source but holds memos still succeeds with `{"ok": true}`.

Errors:

- A key naming no Source and no memo (a static namespace, a `:template`/`:macro`/`:memo` key, an unknown name, or a field no Source owns): `nothing to refresh: <key> has no sources`.
- A `nearest` Source with no instance at the path: `nothing to refresh: <key> has no instance at <path>`.
- A disabled provider: `nothing to refresh: <p> is disabled`.
- A `:put`, `:source`, or `:cache` key: `cannot refresh <key>: a layer facet is read-only`.

Reloading configuration is not a refresh; the config watcher handles configuration reloads automatically.

### `put`

Write static data at any node. `key` is `namespace` or `namespace.node…` (the same syntax `get` accepts), and `namespace` may be a facet address. Among facets, `put` writes only `template`, `macro`, and `cache` `_.decay` (`memo` is written by the `memo` operation). `data` is required; omitting it returns ``invalid request: missing field `data` ``.

```json
{"op":"put","key":"myapp","data":{"status":"healthy","version":"1.2.3"}}
{"op":"put","key":"myapp.deploy.count","data":3}
{"op":"put","key":"myapp","data":{"status":"ok"},"ttl":"30s","path":"/project"}
{"op":"put","key":"myapp","data":{"status":"ok"},"persist":true}
{"op":"put","key":"deploy.latency","data":42,"persist":true,"store":"history"}
{"op":"put","key":"myapp","data":null}
```

Response: `{"ok":true}`. When the write displaces existing puts below `key` at that directory, the response includes a `log` of `warn` lines (with `origin: "put"`): `<key>: replaced, so these went: <keys>`. When a write without `persist` stops retaining previously persisted puts, it warns `<key>: not --persist, so no longer kept across a restart: <keys>`.

- **Replaces:** A `put` replaces the addressed node completely with no implicit merging. For example, `put my {"b":2}` sets all of `my` at that directory, whereas `put my.b 2` replaces only `my.b`.
- **Equal is a renewal:** If `data` equals what the `put` layer already holds at that exact key and directory (compared as JSON after dropping `null` leaves, never against a merged read or underlying Source) and the `ttl` is unchanged, the `put` acts as a renewal. Its expiry moves forward and the reply is unchanged, but watchers are not notified, memos over it are kept, and a `persist` put avoids rewriting the SQLite store (`persist.db`) unnecessarily (a persisted `ttl` put writes only to update its `expires` timestamp). A Source storing an unchanged result under the same schedule likewise notifies no watchers. A different value, a different `ttl`, or a `put` where nothing was stored behaves as a normal write.
- **Absent:** Setting `"data": null` removes the `put` layer at that node and every `put` address below it, letting underlying layers show through. A `null` inside `data` represents an absent leaf, never `""`.
- **Shape:** `data` at a namespace root must be a JSON object; below the root, any JSON value is allowed. An object key may contain `.` as a single key name and is read back as the quoted segment `['a.b']`. The node portion of `key` is limited to 10 segments.
- **Arrays:** Arrays are stored and returned as arrays and behave as leaves: putting an array replaces whatever was there whole, and a nearer layer's array replaces a farther layer's whole. Any `null` element is treated as absent and removed (`[1, null, 3]` becomes `[1, 3]`). Writing to an index inside the `put` layer's own array (`my.list.0` or `my.list[0]`) replaces that element, writing one past the end appends, and writing `null` removes it. Writing to any other index, or into an array owned by another layer, writes the address as an object instead.
- **Layering:** The `put` layer sits above Sources and configuration seeds, shadowing them at its node. The Source continues refreshing its own layer underneath, and removing the `put` reveals that layer immediately.
- **`path`:** Selects the directory entry written to. Omitting `path` or setting it to `$HOME` writes the global entry, which terminates every directory chain.
- **`ttl`:** A duration such as `"30s"` or `"5m"` (at least `1s`) gives the `put` its own lifecycle: live for the `ttl`, then stale (still served) for as long again, then evicted at roughly twice the `ttl`. Reads do not renew it; only another `put` does. Each `(key, path)` address has an independent lifecycle (so `build.status` and `build.eta` expire separately), and a subsequent `put` without `ttl` removes the expiry. `status` lists such entries as lifecycle rows with source `put`, and `<p>:cache.<node>` reports their `poll` and `decay`.
- **`persist: true`:** Retains the `put` across daemon restarts in the SQLite store configured under `[daemon.persist]` (defaulting to `[daemon.persist] default_store`, which is `default` at `~/.cache/beachcomber/persist.db`). On startup, before serving requests, the daemon replays live `:persist` entries from all configured stores and drops any whose `expires` timestamp passed while the daemon was down.
- **`store`** (optional, protocol `2.1`): Targets a named store from `[daemon.persist.stores.*]` (for example, `"history"`). Valid only when `persist: true` or when tombstoning with `data: null` on a `:persist` tier; rejected otherwise.

Errors:

- An invalid facet returns `invalid facet key: <head> (…)`; a syntactically invalid key returns `invalid key: <key>`.
- Writing to a read-only layer facet returns `<p>:put and <p>:source are read-only; write <p>.<node>`.
- Writing to `<p>:memo` returns `<p>:memo is written by cache(); edit <p>:template.<f>, or refresh <p>`.
- A field named `_` in `key` or anywhere in `data` (outside `:cache`, where `_.decay` is the prototype) returns `invalid field in <key>: '_' is reserved: …`.
- Writing to `<p>:template.var`, or writing a `<p>:template` tree containing `var`, returns `<key>: var is the vars' node, set in [client.providers.<p>] var.<name>; a put does not write a var`.
- Writing to `<p>:cache` other than `_.decay`, or setting `_.decay` to a non-positive integer: see [The `:cache` facet](#the-cache-facet).
- Writing a non-string leaf or an uncompilable template to `:template` returns an error naming the leaf.
- Invalid `ttl` values: `0s` returns `ttl: must be at least 1s`; sub-second durations return `ttl: must be a whole number of seconds`; unparseable durations return ``ttl: invalid duration `<ttl>`: <the grammar>``; pairing `ttl` with `data: null` returns `a ttl on an absent value has no meaning`.
- Non-object `data` at a namespace root returns `put data at the root must be an object`.
- More than 10 node segments returns `put key is nested too deeply (limit 10 segments)`.

### `memo`

Store the result computed by a template leaf's `| cache()`. The client's resolver sends this operation after a render that missed, once the value has been returned to the caller; no SDK exposes it directly.

```json
{"op":"memo","key":"kubecontext.context","path":"/project","hash":"9c6001d328a94690","data":"prod","watch":["/home/me/.kube/config"],"ttl":"10m"}
```

- `key` (required) — the template leaf address (`provider.field`).
- `path` (optional) — the reader's directory; omitted (or `$HOME`) targets the global entry. A memo stored at `path` serves `path` and its subdirectories.
- `hash` (required) — the client's hash of the leaf's inputs, 16 lowercase hex digits.
- `data` (optional) — the leaf's value. Omitting it (or sending `null`) stores a memo of absence.
- `watch` (optional) — absolute file or directory paths whose changes invalidate the memo.
- `ttl` (optional) — how long the memo remains valid, in whole seconds and at least `1s` (same rules as `put`).
- `log` (optional) — log lines raised during the leaf's render (in the same format as `get`'s `log` lines): `info` and above, plus `debug` when the read requested it. Bounded to 16 lines of 512 bytes and returned in the memo half when a `get` requests `log`; not exposed in `<p>:cache.<field>`.
- `persist_store` (optional, protocol `2.1`) — named SQLite store to persist the memo to (set when the template uses `| persist(...)`).
- `max_rows` (optional, protocol `2.1`) — per-leaf row cap override (`0` means unlimited).
- `max_age_ms` / `max_age_unlimited` (optional, protocol `2.1`) — per-leaf age retention override (`max_age_ms` in milliseconds, or `max_age_unlimited: true` for `"unlimited"`).
- `dedupe` (optional, protocol `2.1`) — per-leaf deduplication override (default `true`).
- `render_ms` (optional, protocol `2.2`) — wall-clock time the client spent rendering the leaf (from binding its dependencies to producing its value, including lazy daemon reads such as `comb[...]` and `_.history`), in whole milliseconds. The daemon records it in `<p>:eval:memo:stats`; writes without `render_ms` and memos of absence record nothing. Because requests reject unknown fields, clients should send `render_ms` only when `hello` reports protocol `2.2` or later.

A `memo` write replaces any existing memo at that address and directory (updating its value, stored metadata keys, and age together), clears any memos above or below it at that directory, and notifies namespace watchers at `path`. A memo's `hash`, `watch`, `poll`, and `decay` are readable through `<p>:cache.<field>`, and its value is readable through `<p>:memo.<field>` and the memo half. Response: `{"ok": true}`.

**Lifecycle:**

- Writing a memo starts (or resets) its lifecycle at that address. Reads never renew a memo's lifecycle.
- **With a `ttl`:** The memo stays live for the `ttl` duration, after which its `hash` is dropped (marking it stale). It remains stale for roughly another `ttl` before eviction removes both its value and record (at about twice the `ttl`).
- **Without a `ttl`:** The memo stays Active for the default window (12 minutes), then steps through its provider's `_.decay` ladder (default 4 steps) and is evicted at the end of that ladder, roughly six hours after it was written.
- **Watch paths:** Paths listed in `watch` are monitored while the memo is Active; any path that does not yet exist is watched through its nearest existing ancestor directory. A change to any watched path drops the memo's `hash`, and entering decay releases the watches.
- `introspect demand`, `lifecycle`, and `timers` list memos with `"source": "memo"` and `"node": "<field>"`.

Errors:

- A facet key returns `memo takes a provider.field key, not a facet: <key>`; a bare provider returns `memo takes a provider.field key: <key> names no field`.
- A `hash` that is not 16 lowercase hex digits returns `invalid memo hash: <hash> (sixteen lowercase hex digits)`.
- A relative watch path returns `a memo's watch paths are absolute: <path>`.
- Invalid `ttl` values: `0s` returns `ttl: must be at least 1s`; sub-second durations return `ttl: must be a whole number of seconds`; unparseable durations return ``ttl: invalid duration `<ttl>`: <the grammar>``.
- More than 10 node segments, invalid keys, or invalid provider names return the same errors as `put`.

### `history`

Query persisted historical samples from SQLite on demand (protocol `2.1`).

```json
{"op":"history","key":"battery.percent","path":"/path/to/repo","layer":"comb:source","store":"history","limit":100,"since_ms":1733606400000,"until_ms":null}
```

- `key` (required) — canonical field or subtree key (`provider.field` or `provider`).
- `path` (optional) — absolute directory to walk up from (the nearest ancestor with matching rows wins; omitting `path` or setting it to `$HOME` queries the global entry).
- `layer` (optional) — filter to a specific layer (`comb:source`, `comb:source:persist`, `comb:put:persist` / `comb:persist`, `eval:memo`, `eval:memo:persist`, `final:put:persist` / `final:persist`, or `template:put:persist` / `template:persist`).
- `store` (optional) — named store from `[daemon.persist.stores.*]`.
- `limit` (optional, default `50`) — maximum number of rows returned, clamped to `[daemon.limits] max_history_rows` (default `10000`).
- `since_ms` / `until_ms` (optional) — inclusive Unix-epoch-millisecond time bounds.

Response (newest-first, excluding tombstoned `deleted = 1` rows):

```json
{"ok":true,"data":[{"at":1733610000000,"value":87},{"at":1733609700000,"value":88}],"age_ms":0}
```

### `status`

Returns the warm cache as an array of row objects, one per `(provider, path, source, field)`. This is the data `comb s` renders as a table. For daemon health (PID, uptime, and similar metrics), use `{"op":"introspect","subject":"daemon"}`.

```json
{"op":"status"}
```

Response:

```json
{"ok":true,"data":[
  {"provider":"git","path":"/project","source":"source(head)","field":"branch","value":"main","age_ms":234,
   "kind":{"kind":"lifecycle","decay":0,"depth":4,"watches_files":true}},
  {"provider":"myapp","path":null,"source":"put","field":"status","value":"ok","age_ms":4200,"kind":{"kind":"static"}}
],"age_ms":0}
```

- Rows are sorted by `provider`, then `path` (global entry first), then `source` as formatted, then `field`.
- `path` is the directory where the row is stored, or `null` for the global entry.
- `source` is always present and uses the same format as `:cache`: `source(<name>)` for a provider Source, `put`, `config(<file>)`, `computed(<line>)`, or `memo` for a `<p>:memo` row (one row per memo holding a value, aged by that memo).
- `kind` is always present and is tagged by its own `kind` field: `{"kind": "lifecycle", "decay": N, "depth": D, "watches_files": bool}` for a lifecycle entry (`decay: 0` means Active), or `{"kind": "once"}`, `{"kind": "static"}`, or `{"kind": "transient"}`.
- Optional fields (omitted when absent): `age_ms`, `poll_interval_secs`, `poll_count`, `polls_elapsed`, `next_poll_in_secs`, `failure` (`{consecutive_failures, suppressed_until_unix_ms, last_error}`, where `last_error` is the latest failure's full message), and `warn` (the latest `warn` or higher log line raised by a Source's stored run via `_.log.warn`).
- Run times (protocol `2.2`), present on rows whose source is a provider Source and omitted otherwise: `run_ms` (the instance's last run), `p95_ms` (over its last 32 runs), and `slow` (`true` when the last run was slow; omitted otherwise). A Source that has only failed includes these fields on its absent row.

### `watch`

Stream changes to a key's value. The connection switches to streaming mode: the daemon emits one frame with the current value, then one frame on each change until the client disconnects. A watch may address any key, including one with no value yet (the first frame is a miss, and a later write wakes it). Watching a layer facet or `:cache` key never warms a Source.

```json
{"op":"watch","key":"git.branch","path":"/project"}
```

```json
{"ok":true,"data":"main","age_ms":0}
{"ok":true,"data":"feature/foo","age_ms":0}
```

- Every frame is the same chain-resolved read that `get` returns, including all halves (`data`, `template`, `memo`) and the same `age_ms` calculation.
- The watch fires on a change to any entry along either chain: a `put` at an ancestor directory or at the global entry wakes a watch opened at a project path. Any write to a namespace or one of its facets wakes that namespace's watchers, so editing a template delivers a frame with the updated `template` and no new `data`.
- A frame is emitted only when `data`, `template`, or `memo` changes. Ages are not compared, so a memo whose `hash` was dropped triggers a frame, whereas one that merely grew older does not.
- The connection becomes single-purpose: after sending `watch`, the client must not write anything else. Any further bytes (such as a pipelined request or a stray newline) terminate the watch just like closing the socket. The daemon drops the subscription as soon as the client disconnects.

*Resolved* watching — re-resolving a value across every key its evaluation reads and emitting only when the final value changes — is implemented client-side. `libbeachcomber::watch` (`ResolvedWatch`) opens multiple `watch` subscriptions and re-resolves on incoming frames, powering `comb watch`, `bc_watch_open`, and every SDK's `watch`. The wire operation itself watches exactly one address.

### `introspect`

Diagnostic queries into daemon internals. `subject` selects what to inspect: `daemon`, `providers`, `config`, `cache`, `lifecycle`, `watches`, `timers`, `demand`, or `procs`. Any other value returns `unknown introspect subject: <name>`.

`procs` accepts an optional `duration_secs` integer for profiling, and its response may take that much longer. Every subject's `data` includes `verdicts`, an array of `{level, message}` objects where `level` is `PASS`, `WARN`, or `FAIL`.

```json
{"op":"introspect","subject":"daemon"}
```

**`daemon`:**

```json
{"ok":true,"data":{
  "pid": 12345, "version": "0.13.0", "uptime_secs": 3600,
  "socket_path": "/tmp/beachcomber-501/sock",
  "config_path": "/home/me/.config/beachcomber/config.toml",
  "requests_total": 10293, "in_flight": 0, "stats_dropped": 0, "active_watchers": 3, "cache_entries": 42,
  "watch_backend": "native",
  "reaper": {"armed": true, "visibility": "system-wide", "sweeps": 12, "reaped": 0, "kill_denied": 0},
  "verdicts": [{"level": "PASS", "message": "daemon responsive"}]
},"age_ms":0}
```

- `config_path` is omitted when no configuration file was loaded, and `reaper` is omitted on an embedded server without one.
- `watch_backend` is `native`, `polling`, `disabled`, or `unknown`. `reaper.visibility` is `system-wide` or `confined`.
- `in_flight` counts Source instance runs currently executing, regardless of what started them.
- `stats_dropped` (protocol `2.2`) counts run samples dropped before reaching the stats store due to a full queue or a failed batch write.
- `active_watchers` counts open `watch` connections, not distinct keys or clients (a resolved `comb watch` opens one connection per dependency read during resolution).
- A watch whose registration failed adds a `WARN` verdict.

**`watches`:** `data.watches` lists every path watched for a Source along with its registration state:

```json
{"watches": [
  {"path": "/home/me/ws/project", "state": "active", "asked_secs_ago": 310},
  {"path": "/home/me/.config/tool/state.json", "state": "active", "via": "/home/me/.config", "asked_secs_ago": 310},
  {"path": "/home/me/ws/big", "state": "pending", "asked_secs_ago": 2},
  {"path": "/srv/locked/state.json", "state": "failed", "error": "Permission denied (os error 13)", "asked_secs_ago": 40}
 ],
 "verdicts": [{"level": "PASS", "message": "watching 4 paths"}]}
```

- Watches exist only while an instance is Active. When no instance is Active, `watches` is empty and `verdicts` reports `PASS` with `idle: no instance is Active, so no path is watched`.
- `asked_secs_ago` is the whole number of seconds since the path was last requested.
- Because registration runs off the scheduler's loop, a path starts in `pending` until registration completes; file changes are not observed while it is `pending`.
- `active` means the watch is registered on the path and everything below it, or — when `via` is present because the path does not yet exist — on the entries of its nearest existing ancestor directory.
- `failed` carries the OS error, adds a `WARN` verdict (as does a path still `pending` after 30 seconds), and is retried on the next read of a Source that watches it.

**`providers`:** `data.providers` contains one object per provider, sorted by name:

```json
{"name": "git", "source": "source",
 "sources": [{"name": "head", "fields": [{"name": "branch"}], "invalidation": "watch .git/HEAD"}],
 "invalidation": "watch .git/HEAD", "in_backoff": null, "disabled": false, "failing": null}
```

- `source` is `static` (a namespace with no Sources), `source`, or `unknown`. Providers do not carry a `scope`; whether a Source has a root is evaluated per directory.
- `disabled` is `true` when the provider is switched off via `[daemon.providers.<p>] enabled = false`, in which case its `invalidation` (and each Source's) reads `disabled`.
- `failing` is `null`, or `{sources, consecutive_failures}` listing the Sources whose last runs failed and the longest failure streak (each also produces a `WARN` verdict).
- `data.verdicts` begins with the total provider count.

**`config`:** `data` is `{path, parsed, errors, config_source_count, verdicts}`:

- `path` is the loaded `config.toml` path, or `null` when the file does not exist.
- `errors` has one line per configuration error, each ending with its effect: `(excised: <unit>)`, or `(kept: <unit>, its last good definition)` after a reload.
- `config_source_count` counts `[daemon.providers.<p>.sources.<s>]` tables that declare a config Source (excluding prototypes).

**`demand`, `lifecycle`, `timers`:** Lists the scheduler's entries (Active entries, decaying entries, and entries with an active poll) keyed by `provider`, `path`, and `source` (the Source name, or `put` or `memo` for a static address, which also includes `node`, as in `{"provider":"kubecontext","path":"/project","source":"memo","node":"context",...}`).

The shapes of `cache` and `procs` are diagnostic and not yet part of this contract; `src/server/introspect.rs` defines them.

### `layers`

Inspect the stack of layers a read of `key` from `path` consults, per leaf. This backs `comb status --tree` and is CLI-only (no SDK or C ABI function binds it).

```json
{"op": "layers", "key": "aws.region", "path": "/home/me/ws/project"}
```

`key` must be a provider or field (`p`, `p.f`, `p.group.f`); passing a facet key returns `layers takes a provider or field key, not a facet: <key>`. Like a `:cache` read, `layers` finds the instances a read would reach without warming any of them or signalling demand: a Source with nothing stored adds no layer, and a namespace with nothing stored anywhere returns a miss.

`data` is a tree shaped like the value, with an ordered array at each leaf (a leaf key returns its array directly):

```json
[{"label": "config(/home/me/.config/beachcomber/defaults/aws.toml)",
  "facet": "template", "path": null,
  "value": "{{ env.AWS_REGION or … }}", "age_ms": 72000,
  "answered": true},
 {"label": "put", "path": "/home/me/ws/project", "value": "eu-west-1",
  "age_ms": 3000}]
```

Layers are ordered in read precedence:

1. **Memo records** for a template leaf (`<p>:memo` walking up from `path`, nearest first): `label: "memo"`, `facet: "memo"`, and `value` set to the memo's value (`null` for a memo of absence).
2. **Template records** for the leaf (nearest first): `facet: "template"` and `value` set to the raw template expression.
3. **Computed leaves** produced by the provider's `result` or `return` line: `label: "computed(<line>)"`.
4. **Per-directory data layers** (walking up the directory chain, nearest first): `put`, `config(<file>)` seeds (every file setting the leaf, last in composition order first), and each Source instance reached there (`source(<name>)`, following cascade or `nearest` as in `get`).

A leaf's array also includes any scalar record on an ancestor node that shadows the leaf in that layer. `label` uses the same format as `:cache`'s `source`, and `path` is the directory where the record is stored (`null` for the global entry).

`answered: true` marks the winning layer: for a template leaf, that is the nearest live memo (has a `hash` and is not stale) or else the first template record; otherwise, it is the record the merged read resolves to.

## Text and Shell Rendering

The wire protocol is JSON-only — there is no `format` field, and any request that sets one is refused. Text (`-f text`, the default) and shell (`-f sh`, shorthand `.s`) rendering are performed client-side by the CLI and SDKs after receiving the JSON response. Because errors are carried in `ok: false` and values are escaped JSON strings, a value that looks like an error or contains blank lines cannot be mistaken for protocol framing.

## Versioning

`protocol_version` uses two-part semver (`MAJOR.MINOR`):

| Change | Bump |
|---|---|
| New op | Minor |
| New optional request field (default preserves prior behaviour) | Minor |
| New optional response field | Minor |
| Remove or rename an op | Major |
| Remove a response field | Major |
| Change an existing field's type or semantics | Major |
| Change wire encoding | Major |

### Protocol version history

- **`2.0`** — Baseline version 2 wire protocol.
- **`2.1` (comb `0.12`, additive over `2.0`):**
  - Optional `physical` and `fresh` flags on `get`.
  - Optional `alts` array on memo records.
  - Chained facet keys, including `<layer>:persist` and `:history`.
  - `history` operation.
  - `store` field on `put`.
  - Persistence fields (`persist_store`, `max_rows`, `max_age_ms`, `max_age_unlimited`, `dedupe`) on `memo`.
- **`2.2` (comb `0.13`, additive over `2.1`):**
  - The `:stats` facet.
  - `render_ms` field on `memo`.
  - `run_ms`, `p95_ms`, and `slow` fields on `status` rows.
  - `stats_dropped` field on `introspect`'s `daemon` subject.
  - Memo alternate list field renamed from `alts` to `lru` (clients still read `alts` for compatibility with `2.1` daemons).

A test pins `PROTOCOL_VERSION` to the wire types: `libbeachcomber/tests/wire_shape.json` records the shape of every request and response struct at the version it names, and the test suite fails if the shape changes without a version bump. Update the version according to the table above, then refresh the snapshot with `UPDATE_WIRE_SHAPE=1 cargo nextest run -p libbeachcomber -E 'test(wire_shape)'`.

The [versioning policy](../about/versioning-policy.md) covers the rest of the public surface. The `hello` handshake exists so clients can detect incompatibility at connection time rather than waiting for the first operation to fail.
