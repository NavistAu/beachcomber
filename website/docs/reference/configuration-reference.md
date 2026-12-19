---
sidebar_position: 3
title: Configuration Reference
---

# Configuration Reference

Complete reference for Beachcomber's TOML configuration files. Beachcomber works out of the box with no configuration; see [Configuration](../concepts/configuration.md) for a conceptual overview and [Custom Providers](../custom-providers/overview.md) for practical examples.

**Conventions:**
- **Durations** use the grammar in [CLI Commands: Durations](./cli-commands.md#durations) (`"250ms"`, `"30s"`, `"1m30s"`, or an integer number of seconds).
- **Paths** must be non-empty. A leading `~/` expands to `$HOME`; `~user` is rejected.
- **Strict schemas:** unknown keys or tables are reported as errors formatted as `config(<file>): ...`.

## Files and composition

| File | Managed by | Layer precedence |
|---|---|---|
| `~/.config/beachcomber/defaults/*.toml` | Daemon (shipped providers, headed `# Managed by comb <version>`) | Lowest (lexical order) |
| `~/.config/beachcomber/config.toml` | You (optional) | Overrides `defaults/` |
| `~/.config/beachcomber/conf.d/*.toml` | You (optional) | Overrides `config.toml` (lexical order) |
| `~/.config/beachcomber/env` | You (optional) | Plain `KEY=VALUE` [env file](#daemon) (not TOML) |
| `.comb.toml` (and its `include` files) | Project directory | Overrides all of the above for its directory and subdirectories ([Project files](#project-files-combtoml)) |

`~/.config/beachcomber` resolves to `$XDG_CONFIG_HOME/beachcomber` (`$XDG_CONFIG_DIRS` is not read).

- **Deep merge:** each file merges onto earlier files key by key. Scalars and arrays from a later file replace earlier values completely.
- **Invalid TOML is never silently skipped:** the daemon logs an error, skips that file ([Errors](#errors)), and `comb check config` exits non-zero.
- **Do not edit `defaults/`:** the daemon overwrites `defaults/` whenever its version changes. Override values in `config.toml` or `conf.d/` instead. Unmanaged files in `defaults/` produce a warning in `comb check config`; an unwritable `defaults/` directory prevents the daemon from starting.
- **Inspecting precedence:** run `comb check config --origins [KEY]` to see which file sets each key and which files it shadowed.

```
~/.config/beachcomber/
├── defaults/          # git.toml, battery.toml, aws.toml, 00-comb.toml, ...
├── config.toml
├── conf.d/
│   ├── 10-mine.toml
│   └── 20-overrides.toml
├── plugins/           # default [daemon.plugin] path
└── env
```

### Errors

Configuration errors are isolated to the smallest broken unit. The daemon starts or reloads without the broken unit while keeping everything else running:

| Error location | Isolated unit |
|---|---|
| Unreadable file, invalid TOML, or failed migration | That file |
| Any error in `[daemon.providers.<p>.sources.<s>]` | That Source (if `sources._` fails, Sources inheriting from it lose those defaults) |
| A client template leaf (`[client.providers.<p>] template.<leaf>`) | That leaf (sibling leaves still load) |
| A macro library, `var`, provider `template`/`result`/`return` line, `enabled`, or `cache` | That single item |
| A top-level `[daemon]` key | That key (falls back to its default; `watchdog_interval` and `watchdog_threshold` disable the watchdog together) |
| Any other named key or table | That key or table in the offending file |
| File-level error with no smaller unit | That file (during a reload, the file's previous valid content is retained) |

Consumers of an excised unit are not excised with it: a template reading `comb.<p>` sees an absent value, a `sources.<s>()` call fails at render time, and importing an excised macro library fails at render time.

- **Diagnostics:** the daemon logs each error with what was excised (`... (excised: the template prompt.git)`). `comb status` shows a warning count, `comb get -v` annotates affected reads (`[error] config: ...`), and `comb check config` exits `2` listing every `FAIL` and `WARN`.
- **Puts:** `comb put` validates templates and macro libraries using the same rules and rejects invalid input immediately.
- **Fatal startup errors:** only two errors prevent startup — an error with no associated file (cannot be excised) and an unusable `[daemon] socket_path` (since clients read `socket_path` from config, falling back to a different socket would leave clients and daemon disconnected).

Example `comb check config` output (`WARN` items still load; `FAIL` items excise or retain their previous unit):

```
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon.providers.p.sources.s] return: failback(): takes the interval first, as a string like '1s', then the count: failback('1s', 3)
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon.providers.q.sources.s] result.x: cache(): a client template's filter; a Source's records are the daemon's
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): unknown key 'other' in [client.providers.r]
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): unknown key 'bogus' in [daemon]
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon] budget: must be at least 1ms
  [WARN] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [client.providers.r] template.ok: unknown name 'gti' (this line sees env, comb, input, …)
```

### Reloading

The daemon watches all TOML config files (everything except `env`) and applies edits automatically:

- If an edit breaks an existing unit or file, the previous valid definition stays active until you fix it.
- If a new unit is broken, it is excised until fixed.
- An invalid `socket_path` edit is logged and ignored while the existing daemon keeps serving.

| Edited section | How it takes effect |
|---|---|
| `[daemon.providers.*]` or `[client.providers.*]` | Hot-reloaded in place within seconds; existing `put` values stay intact |
| `[daemon.stats]` `slow_ms`/`history` (or Source `stats`) | Hot-reloaded in place |
| Top-level `[daemon]` keys, `[daemon.http]`, `[daemon.plugin]`, `[daemon.persist]`, `[daemon.secrets]`, or `[daemon.stats]` `store`/retention | Daemon exits cleanly; the next read socket-activates a new daemon with the updated settings (ephemeral puts and RAM cache reset; `:persist` entries reload from SQLite) |
| `env` file | Run `comb kill`; the next read starts a new daemon that loads the updated `env` file |

During a hot reload, any Source whose `root`, `data`, or `result` changed is evicted and re-runs on the next read; a Source whose schedule changed keeps its cached values and adopts the new schedule; untouched Sources and loaded plugin libraries stay as-is.

### Schema and migration

Each TOML file can declare its config schema version using dotted keys before the first table header:

```toml
schema.version = 2
schema.migrate = false

[daemon]
```

| Key | Default | Meaning |
|---|---|---|
| `schema.version` | `1` | Config format version (integer tracking syntax migrations, independent of Beachcomber's release version) |
| `schema.migrate` | `true` | Automatically migrate outdated files in place. Setting this in `config.toml` sets the default for `conf.d/` files; a file's own setting overrides it |

`schema` applies only to its own file and does not merge across files.

- **Automatic migration:** when the daemon loads an older schema with `schema.migrate = true`, it rewrites the file in place (preserving comments/formatting, backing up the original to `<file>.bak`, and following symlinks) under a lock in `$XDG_STATE_HOME/beachcomber/`. Clients (`comb get`, `put`, `status`) never modify config files — they interpret older files in memory and leave migration to the daemon or `comb migrate`.
- **Manual migration:** run `comb migrate [FILE...] [--dry-run]` to preview and apply migrations explicitly.
- **Errors & warnings:** an older file with `schema.migrate = false` (or unwritable) fails to load; a file with a `schema.version` newer than the installed `comb` fails to load; if a dotfiles manager reverts a migrated file back to an older schema, the daemon migrates it again with a warning. `defaults/` files are managed by the daemon and never migrated.

| Schema | Beachcomber version | Change |
|---|---|---|
| `1` | `< 0.11.0` | Initial format |
| `2` | `0.11.0` | Beachcomber template functions moved under `_` (`lup(...)` → `_.lup(...)`, `log.warn(...)` → `_.log.warn(...)`). Stored `:template` and `:macro` puts are migrated automatically on load |

## Roots

Top-level TOML files support two root tables (plus optional `schema.*` keys):

| Table | Purpose |
|---|---|
| `[daemon]` | Daemon settings, `[daemon.limits]`, `[daemon.http]`, `[daemon.persist]`, `[daemon.stats]`, `[daemon.secrets]`, `[daemon.plugin]`, and `[daemon.providers]` |
| `[client]` | `[client.providers]` — client-rendered templates, `var` expressions, and macro libraries |

Any other top-level table is a config error.

## `[daemon]`

| Key | Type | Default | Meaning |
|---|---|---|---|
| `socket_path` | path | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | Unix socket path (overridden by CLI `--socket`) |
| `log_level` | `off` `error` `warn` `info` `debug` `trace` | `info` | Daemon log level (writes to `$XDG_STATE_HOME/beachcomber/daemon.log`) |
| `timeout` | duration, ≥ 1ms | `10s` | Default execution timeout for Sources without a `timeout(...)` decorator |
| `budget` | duration, ≥ 1ms | `50ms` | Default wait budget when reading a stale record before returning the cached value |
| `env_file` | path | `env` beside `config.toml` | `KEY=VALUE` file loaded into the daemon's environment at startup (ignores blanks/`#` comments; strips one pair of quotes) |
| `idle_shutdown` | duration, whole seconds, ≥ 1s | unset (stay resident) | Idle duration with no client activity before the daemon exits |
| `watchdog_interval` | duration, whole seconds, ≥ 1s | unset (disabled) | How often the watchdog checks the scheduler's heartbeat |
| `watchdog_threshold` | duration, whole seconds | `3 × watchdog_interval` | Maximum heartbeat staleness before the daemon exits for restart (requires `watchdog_interval` and must be ≥ it) |

```toml
[daemon]
log_level = "debug"
timeout = "30s"
idle_shutdown = "30m"
env_file = "~/.secrets/comb.env"
```

## `[daemon.limits]`

Resource and safety caps applied by the daemon and template engine:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `max_read_bytes` | integer (bytes, ≥ 1024) | `4194304` (4 MiB) | Maximum bytes read by the `read` filter (regular files only) |
| `max_request_bytes` | integer (bytes, ≥ 1024) | `16777216` (16 MiB) | Maximum NDJSON request line length accepted on the socket |
| `max_connections` | integer (≥ 1) | `256` | Maximum concurrent client socket connections |
| `max_glob_entries` | integer (≥ 1) | `10000` | Maximum paths returned by a single `glob` call |
| `template_fuel` | integer (≥ 1000) | `500000` | MiniJinja execution fuel cap per template render |
| `max_http_bytes` | integer (bytes, ≥ 1024) | `10485760` (10 MiB) | Maximum HTTP response body size for `_.url()` |
| `max_history_rows` | integer (≥ 1) | `10000` | Hard row limit for `comb history`, `:history`, and `_.history()` queries |

```toml
[daemon.limits]
max_read_bytes = 8388608
template_fuel = 1000000
```

## `[daemon.http]`

Default per-host pacing applied to outbound `_.url()` requests so Sources looping over multiple API calls do not burst an upstream service:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `rate` | rate string (`"2/s"`, `"30/m"`, `"60/h"`) or duration (`"250ms"`, `"1s"`) | unset (`0s`: no pacing) | Minimum interval between requests to the same `host[:port]` |
| `jitter` | duration (`"100ms"`, `"1s"`) | unset (`0s`: no jitter) | Maximum random jitter (`0..=jitter`) added to each scheduled request slot |

```toml
[daemon.http]
rate = "2/s"
jitter = "100ms"
```

- Individual `_.url(..., rate=..., jitter=...)` calls override these defaults (`rate='0s'` or `jitter='0ms'` disables pacing/jitter for that call).
- Pacing is tracked per lowercased `host[:port]`, so requests to different hosts do not block each other.
- Project `.comb.toml` files cannot set `[daemon.http]` (ignored with a warning).

## `[daemon.persist]` and `[daemon.persist.stores.<name>]`

Persistence uses **bundled SQLite** (`rusqlite`, WAL mode, no external runtime dependencies).

Top-level `[daemon.persist]` sets optional defaults inherited by `default` and custom stores (the built-in `history` store has its own independent defaults):

| Key | Type | Default | Meaning |
|---|---|---|---|
| `path` | path | `$XDG_CACHE_HOME/beachcomber/persist.db` | Optional path override for the `default` store |
| `default_store` | string | `"default"` | Store used by `comb persist` and `\| persist()` when no store name is given |
| `max_rows` | integer (`0` = unlimited) | unset (`default`/custom stores default to `1`) | Optional per-`(key, path, layer)` row cap |
| `max_age` | duration (`ms`/`s`/`m`/`h`/`d`/`w`/`y`) or `"unlimited"` | unset (`default`/custom stores default to `"unlimited"`) | Optional age retention cap |
| `dedupe` | bool | unset (`default`/custom stores default to `false`) | Skip writing consecutive identical values |

Named stores live under `[daemon.persist.stores.<name>]` and accept `path`, `max_rows`, `max_age`, and `dedupe`. Three built-in stores are defined automatically:

- **`default`** (`<cache_dir>/persist.db`, `max_rows = 1`, `max_age = "unlimited"`, `dedupe = false`): single-value KV store backing `comb persist` and warm-start `| persist()`.
- **`history`** (`<cache_dir>/history.db`, `max_rows = 1000`, `max_age = "7d"`, `dedupe = true`): rolling append store used by history-enabled Sources (such as `battery`) and `comb persist --store history`.
- **`stats`** (`<cache_dir>/stats.db`, `max_rows = 2000`, `max_age = "7d"`, `dedupe = false`): separate database for [`[daemon.stats]`](#daemonstats) run timings so stats writes do not contend with `history`.

Retention enforces both `max_rows` (`> 0`) and `max_age` (when not `"unlimited"`), while **always preserving the latest non-deleted row** per `(layer, key, path, source_name)` past `max_age` (unless expired by an explicit `--ttl`), so `:comb:source:persist` is never wiped for infrequently changing Sources.

```toml
[daemon.persist]
default_store = "default"

[daemon.persist.stores.default]
path = "~/.cache/beachcomber/persist.db"
max_rows = 1

[daemon.persist.stores.history]
path = "~/.cache/beachcomber/history.db"
max_rows = 1000
max_age = "7d"
dedupe = true
```

Sources opt into persistence either per-field with `| persist(store?, max_rows?, max_age?, dedupe?)` on `result.<field>`, or at the Source level via `persist = true | "<store>"` (or a `[daemon.providers.<p>.sources.<s>.persist]` table accepting `store`, `max_rows`, `max_age`, `dedupe`, `fields`, and `exclude`). Setting `persist = false` disables persistence inherited from `sources._`. Untrusted `.comb.toml` files cannot write to persist stores or call `_.sql("store:<name>", ...)`.

## `[daemon.stats]`

Every Source run is timed into the [`:stats` facet](../concepts/facets.md#how-long-it-took-stats). Runs exceeding `slow_ms` log a `WARN`, and when `history = true`, timings are recorded as time-series history.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `slow_ms` | duration string (`"500ms"`, `"1s"`) | `"1s"` | Runs strictly longer than this count as slow (bare integers are refused; `"0s"` flags every run) |
| `history` | bool | `false` | Record every run's duration to `:comb:source:stats:history` (off by default to avoid SQLite overhead on saturated loops) |
| `store` | store name | `"stats"` | Target [persist store](#daemonpersist-and-daemonpersiststoresname) for stats history |
| `max_rows`, `max_age`, `dedupe` | same as store | store's defaults | Retention overrides for stats samples |

```toml
[daemon.stats]
slow_ms = "1s"
history = true
store = "stats"
max_age = "3d"

[daemon.providers.heavy.sources.main.stats]
slow_ms = "5s"
max_rows = 50000
max_age = "30d"
```

- **Inheritance:** each key in a Source's `stats` table resolves independently (`Source` → `<p>.sources._` → `_.sources._` → `[daemon.stats]` → store defaults). Client memos use `[daemon.stats]` directly.
- **Reloading:** `slow_ms` and `history` hot-reload (changing `slow_ms` does not retroactively recount past runs); `store` and retention keys require a daemon restart.
- **Logging:** slow runs log once per Source (`Source 'p.s' took 6.1s (slow_ms 1s)`) and deduplicate repeated slow runs (`(repeated 40 times)`).
- **Async flushing:** nothing on the read or run path touches SQLite. Samples buffer in memory (up to 4096) and flush every 5 s or 256 samples (plus on shutdown). Overflows and write errors increment `stats_dropped` (`comb check daemon`).
- **Project files:** `.comb.toml` cannot set `[daemon.stats]`. A project Source's `stats` table accepts `slow_ms` and `history` only (other keys warn), and writes history only when the file is trusted.

## `[daemon.secrets]`

Scoped secret resolution for `_.secret(name)` in daemon Sources. Secrets are scoped to `(provider, source)` with fallback to `(provider, *)`, cached in memory only, prevented from leaking into Source outputs, and redacted as `[REDACTED]` in errors and logs.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `env_prefix` | string | `"COMB_SECRET_"` | Prefix for `env` (harvested and scrubbed from `std::env` at startup) and `file` backends |
| `file` | path | unset | Path to a `0600`-permissioned `KEY=VALUE` secrets file (refused if group/world-readable) |
| `shuhi_sets` | table (`provider` or `provider.source` → set) | `{}` | Maps providers or Sources to named `shuhi` secret sets |
| `cmd` | list of strings (argv) | unset | Escape-hatch command invoked with provider/source/name; reads secret from stdout |
| `ttl_secs` | integer (seconds) | `300` | In-memory secret cache TTL |

```toml
[daemon.secrets]
env_prefix = "COMB_SECRET_"
file = "~/.config/beachcomber/secrets"
ttl_secs = 300
shuhi_sets = { mydb = "mydb" }
```

## `[daemon.plugin]`

| Key | Type | Default | Meaning |
|---|---|---|---|
| `path` | list of directories (absolute or `~/`) | `["<config dir>/plugins"]` | Search order for `lib<name>.dylib` / `lib<name>.so` when calling `_.plugin(name, ...)`. A later config file replaces the entire list |

```toml
[daemon.plugin]
path = ["~/.local/lib/beachcomber", "/opt/beachcomber/plugins"]
```

See [Shared-library plugins](../custom-providers/plugins.md). Every plugin library must be approved by SHA-256 with `comb trust <library>` before it can load ([Plugin libraries](../concepts/trust.md#plugin-libraries)).

## Project files: `.comb.toml`

A `.comb.toml` file configures Beachcomber for its directory and subdirectories. On each read, the daemon walks upward to `$HOME` (`_.lup('.comb.toml', all=true)`, files only) and layers them outer-to-inner; the nearest layer that defines a leaf wins over outer project files and your global config. See [Project files and trust](../concepts/trust.md).

| Key / Table | Allowed in `.comb.toml`? | Behaviour |
|---|---|---|
| `include` | Top level only | List of relative paths or globs (`~/` expanded) loaded after `.comb.toml` in lexical order (later wins). Included files are covered by `comb trust` |
| `[client.providers.<p>]` | Yes | Templates, `var` expressions, and macro libraries |
| `[daemon.providers.<p>] template` | Yes | Provider `template` line rendered over the file's `[client]` tree |
| `[daemon.providers.<p>.sources.<s>]` | Yes (scoped to directory and below) | Defines or overrides a Source (except `enabled`). If `root` is omitted or resolves above `.comb.toml`, it is clamped to the `.comb.toml` directory |
| Other `[daemon.providers.<p>]` keys (`result`, `return`, `enabled`, `cache`) | Ignored (warning) | Global provider shaping must be set in your own config |
| `[daemon]`, `[daemon.plugin]`, `[daemon.http]`, `[daemon.stats]`, etc. | Ignored (warning) | Global daemon settings must be set in your own config |

- **Trust:** `.comb.toml` and its `include` files are approved together by SHA-256 via `comb trust`. Until approved (or after any edit), read-only expressions still work, while side-effecting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, remote `listening`) fail with `exec() is off: <file> is not trusted` (existing cached values stay intact).
- **Live updates:** the daemon watches `.comb.toml` directories and re-stats on reads so edits and deletions take effect immediately (including in `comb watch`). Sources modified by `.comb.toml` re-run for subdirectories beneath it. Unused project layers are unloaded after 30 minutes without reads.
- **Warnings:** ignored keys, unmatched `include` globs, compile errors, and untrusted status appear in `comb get -v` and the daemon log.

## Prototypes (`_`)

Whenever you want to set a default that applies across multiple providers or Sources, use `_` as the name. Prototype tables never create a runnable provider or Source of their own — they only supply defaults to real entries that omit a key:

| Prototype table | Applies defaults to |
|---|---|
| `[daemon.providers._]` | Every daemon provider (`enabled.poll`, `template`, `data`, `result`, `return`, `cache._.*`) |
| `[daemon.providers.<p>.sources._]` | Every Source inside provider `<p>` |
| `[daemon.providers._.sources._]` | Every Source in every provider |
| `[client.providers._]` | Every client provider (`var.*` only) |

```toml
# Apply a 1-minute default poll interval to all enabled.template checks
[daemon.providers._]
enabled.poll = "1m"

# Share a default return schedule across all Sources of "myapi"
[daemon.providers.myapi.sources._]
return = "{{ result | poll('5m') | failback('30s', 3) }}"
```

## `[daemon.providers.<p>]`

One table per provider. A provider exists as soon as either `[daemon.providers.<p>]` or `[client.providers.<p>]` names it, even if it has no Sources.

| Key | Type | Default | What it does |
|---|---|---|---|
| `sources.<s>` | table | none | Defines a background [Source](#daemonproviderspsourcess) that fetches and caches data |
| `enabled` | bool, or table (`template`, `poll`) | `true` | Turns the provider off (`false`) or toggles it dynamically via a polled check ([`enabled`](#enabled)) |
| `enabled.poll` | duration, whole seconds, ≥ 1s | `30s` | How often `enabled.template` re-runs |
| `template` | Jinja expression | from `_` | Selects which client templates attach to this provider (advanced; see [Provider lines](#provider-lines)) |
| `data` | Jinja expression | from `_` | Merges this provider's Sources into one `data` object on read (default `{{ _.merge(sources) }}`) |
| `result` / `result.<f>` | Jinja expression or table of expressions | from `_` | Adds/overrides fields on `data` (`result.<f>`) or replaces the whole merged object (`result = "..."`) |
| `return` | Jinja expression | from `_` | Final step that attaches `:template` to `result` before returning to the caller |

### Cache lifecycle \{#cache-decay\}

Per-provider cache tuning lives under `[daemon.providers.<p>.cache._]` (or `[daemon.providers._.cache._]` for every provider):

| Key | Type | Default | What it does |
|---|---|---|---|
| `decay` | integer (`1`–`16`) | `4` | Number of exponential backoff steps before an idle entry is evicted |
| `watch.ttl` | duration, whole seconds, ≥ 1s | `"12m"` | Active window for watch-only Sources and memos without a `ttl()` before entering decay (which drops filesystem watches until the next read) |
| `memo.lru` | integer (`0`–`64`) | `7` | Alternate memo slots kept per template leaf for varying `cache(…)` inputs (for example, shells alternating `$KUBECONFIG`). `0` keeps only the primary memo |

```toml
[daemon.providers.kv.cache._]
decay = 2
watch.ttl = "30m"
memo.lru = 16
```

### Provider lines

Most providers never need to override `template`, `data`, or `return` — they inherit the shipped defaults from `defaults/00-comb.toml`:

```toml
[daemon.providers._]
template = "{{ client.providers[_.name].template }}"
data     = "{{ _.merge(sources) }}"
result   = "{{ _.merge(data, result) }}"
return   = "{{ result | facet('template', template) }}"
```

Each line handles one step of turning raw Sources and client templates into the value `comb get <p>` returns:

| Line | When it runs | Variables in scope | What it does |
|---|---|---|---|
| `template` | Once on config load | `client` (that file's `[client]` block), `_` | Maps `[client.providers.<p>.template]` onto this provider's `:template` facet. |
| `data` | On every read | `sources`, `daemon`, `_` | Combines this provider's cached Source outputs into one `data` object (default: merges all Sources). Override to control merge order, e.g. `_.merge(sources.a(), sources.b())`. |
| `result` / `result.<f>` | On every read | `data`, `result`, `sources`, `daemon`, `_` | Per-field `result.<f>` lines compute extra fields from `data` and merge automatically onto `data`. Setting `result` as a single string replaces the whole merged object. |
| `return` | On every read | `result`, `template`, `daemon`, `_` | Attaches the `:template` facet to `result` before returning to the caller. |

```toml
[daemon.providers.kv]
result.label = "{{ 'kv' }}"
```

- `_.name` is the current provider's name.
- `| super` is for Source `return` lines, not provider lines.
- **Pure only:** `data`, `result` / `result.<f>`, and `return` run synchronously on every read, so IO, `exec`, `url`, `plugin`, and schedule decorators are load errors here.
- **Multi-Source merging:** with the default `data`, two Sources in the same provider cannot output the same field name; override `data` with an explicit `_.merge(sources.a(), sources.b())` to pick a winner (last wins). Overriding `data`, `result`, or `return` causes a read to evaluate all Sources of that provider.
- If a provider line errors at runtime, the read returns a miss and logs the error once.

### `enabled`

```toml
[daemon.providers.battery]
enabled = false
```

| Surface | Behaviour when `enabled = false` |
|---|---|
| Reads (`comb get <p>`) | Miss (no data or template half; `<p>:template` and `put` values remain readable by explicit address) |
| Sources | Never run, polled, watched, or kept warm |
| `comb refresh <p>` / `comb get -FF <p>` | Error (`nothing to refresh: <p> is disabled`) |
| Cross-provider `sources.<s>()` calls | Returns `none` (not a load error) |
| `comb check providers` | Reports `disabled` |
| `result` / `return` lines | Validated at load, never executed |

A later config file can re-enable a provider with `enabled = true`. Defining a table containing only `enabled` for an unknown provider name is a config error (`no provider is named 'gti'`).

#### `enabled.template`

```toml
[daemon.providers.docker]
enabled.template = "{{ '/var/run/docker.sock' | stat }}"
enabled.poll = "10s"

[daemon.providers._]
enabled.poll = "1m"   # default poll interval for all providers
```

Dynamically enables or disables a provider based on a Jinja expression's truthiness (`none`, `false`, `0`, or an empty string/list/table disables it; any other value enables it).

- Evaluated at load, on config reload, and every `enabled.poll` (provider's own → `_`'s → `30s`).
- Sees `env` (daemon environment) and `_`; allows pure, clock, and file-IO filters (`exec`, `execa`, `url`, and `plugin` are load errors).
- Runs at lowest priority on the blocking pool without holding locks, so a slow check never blocks reads.
- Toggling off evicts only that provider's Sources and cached records (no daemon restart). If the check errors, the provider keeps its current state and logs the error once until it changes.
- `comb check providers` reports `disabled (enabled.template rendered false)` or `disabled (enabled.template failed: <error>)` with a `WARN`.
- On `_`, only `enabled.poll` is valid. A later file setting `enabled = true` or `false` replaces an `enabled.template` table.

#### A Source's `enabled`

```toml
[daemon.providers.brew.sources.refresh]
enabled = true                       # shipped disabled

[daemon.providers.docker.sources.compose]
enabled.template = "{{ 'docker-compose' | which }}"
```

Individual Sources support `enabled` and `enabled.template` with the same semantics, affecting only that Source while sibling Sources continue running normally:

| Surface | Behaviour when Source is disabled |
|---|---|
| Source's fields | Miss (sibling fields read normally) |
| Execution | Never run, polled, watched, or kept warm; cached records are evicted |
| `comb refresh` / `comb get -FF` on a key only this Source serves | Error naming the disabled Source (`comb refresh <p>` refreshes enabled siblings) |
| Cross-Source calls | Returns `none` (not a load error) |
| `comb check providers` | Marks `"disabled": true` with the reason in `invalidation` |

In a Source's `enabled.template`, `_.name` is the Source's name. `enabled.poll` inherits from `Source` → `<p>.sources._` → `_.sources._` → `[daemon.providers._]` → `30s`. Prototypes (`sources._`) accept only `enabled.poll`.

## `[daemon.providers.<p>.sources.<s>]`

Defines a background Source. Use `_` as `<s>` to define a **prototype** (`<p>.sources._` applies to all Sources of `<p>`; `_.sources._` applies to all Sources of all providers). Prototypes never run on their own.

| Key | Type | Required | Variables in scope | Meaning |
|---|---|---|---|---|
| `root` | Jinja line | No | `env`, `_` | Working directory for an instance, usually `{{ _.lup('<marker>') \| dirname }}`. Empty/`none` creates one global instance at `~` (or no instance under `nearest`). Prefer `_.lup()` over `exec`/`url`/`plugin` (which trigger a warning since `root` runs on directory resolution) |
| `data` | Jinja line | Yes | `env`, `comb`, `sources`, `daemon`, `_`, and provider names | Main body run in the daemon with `root` as cwd. Supports all engine functions including `_.exec`, `_.url`, `_.sql`, `_.secret`, and `_.plugin` |
| `result` | Jinja line or table | Yes | `data`, `comb`, `_` | `result = "{{ data }}"` sets the provider node directly; `result.<field> = "..."` declares individual fields (may read other providers via `comb.<p>`) |
| `return` | Jinja line | No | `result`, `_` | Schedule and lifecycle: `result` piped through [`return` decorators](#return-decorators) |
| `enabled` | bool or table | No (`true`) | `env`, `_` | Disables the Source or toggles it via `enabled.template` ([A Source's `enabled`](#a-sources-enabled)) |
| `stats` | table | No | — | Per-Source `slow_ms`, `history`, `store`, and retention overrides over [`[daemon.stats]`](#daemonstats) |

- In Source lines, `_.name` is the Source's name.
- `env` is the daemon's environment (including `env_file`). `comb.<p>` reads another provider; `sources.<s>()` calls a sibling Source; `daemon.providers.<p>.sources.<s>()` calls any provider's Source (a Source cannot call itself).
- In `data`, providers can also be read bare (`{{ git.branch }}`, equivalent to `comb.git.branch`). Reserved names (`env`, `comb`, `sources`, `daemon`, `_`) take precedence over a provider of the same name (use `comb.<p>` to disambiguate).
- Referencing an unknown provider in `data` logs a load **warning** (since a `put` may supply it later). Unknown names in other Source lines are load errors.
- Omitted lines inherit from the nearest prototype. Use `| super` on `return` to chain into the prototype's `return` (nearer decorators override prototype decorators).
- Shipped default: `[daemon.providers._.sources._] return = "{{ result | poll('60s', 12) | failback('1s', 3) }}"`.

Available filters and functions are documented in the [Template Library](./template-library.md); `_.url()` options are covered in [From an HTTP API](../custom-providers/from-an-http-api.md#_url-arguments). Client memo filters (`cache()`, `watch()`, `ttl()`) are load errors in Sources.

```toml
[daemon.providers.pkg.sources.main]
root = "{{ _.lup('package.json') | dirname }}"
data = "{{ 'package.json' | read | fromjson }}"
result.name = "{{ data.name }}"
result.version = "{{ data.version }}"
return = "{{ result | watch('package.json') | poll('5m') | nearest }}"
```

### `return` decorators

A `return` line must start with `result` and pipe it through one or more decorators. Decorator arguments must be positional constants (no keyword arguments); repeating a decorator replaces the earlier call.

| Decorator | Arguments | Default | Meaning |
|---|---|---|---|
| `poll(interval, count)` | `interval`: whole seconds (`1s`–`1y`); `count`: `1`–`10000` | `count = 12` | Re-run every `interval` while read; after `count` unread runs, begin exponential decay |
| `watch(path, ...)` | One or more non-empty paths | — | Re-run on filesystem changes. Relative to `root`; `/`, `~`, or `$` start an absolute path; `'.'` watches the whole root; `'!dir'` excludes `dir` from `'.'`; `~` and `/` watch top-level entries only |
| `ttl(interval)` | Whole seconds (`1s`–`1y`) | — | Live for `interval`, then stale (served without background runs) for another `interval` before eviction at ~`2 × interval`. Never runs on a timer; cannot be combined with `poll` |
| `failback(interval, count)` | `interval` string (`'1s'`); `count`: `1`–`10000` | `'1s', 3` | After `count` consecutive failures, back off starting at `interval`, doubling each failure |
| `budget(d)` | Duration ≥ 1ms | `[daemon] budget` | Maximum time a read waits for this Source's run |
| `timeout(d)` | Duration ≥ 1ms | `[daemon] timeout` | Maximum execution time for one run |
| `nearest` | None | off | Answer only from the nearest instance; do not fall back up the directory chain |
| `super` | None | — | Chain into the next prototype's `return` |

Combining `watch` and `poll` re-runs on either trigger. A Source with neither runs once on first read and holds its value until `comb refresh` or eviction. Using a schedule decorator on a provider-level line is a load error.

```toml
return = '''{{ result
  | watch('.', '!.git')
  | poll('30s', 4)
  | failback('60s', 3)
  | budget('100ms')
  | nearest }}'''
```

## `[client.providers.<p>]`

Client-side templates, shared variables, and macro libraries. The daemon stores and serves these to clients without evaluating them.

| Key | Type | Meaning |
|---|---|---|
| `template.<leaf>` | string or nested table | Template leaf seeded as `<p>:template.<leaf>` (nested tables create groups) |
| `macro.<name>` | string | [Macro library](./macros.md) seeded as `<p>:macro.<name>` |
| `var.<name>` | string | Shared expression evaluated at most once per read for this provider's templates (`<p>:template.var.<name>`) |

`[client.providers._]` (the client prototype) accepts only `var`, making those vars available to every provider declared under `[client.providers]`.

```toml
[client.providers.prompt.template]
project = "{{ pkg.name ~ '@' ~ pkg.version if pkg.version else none }}"

[client.providers.prompt.template.widgets]
mode = "{{ env.THEME_MODE or 'dark' }}"
```

### Template leaves

| Leaf syntax | Return type |
|---|---|
| Single `{{ expr }}` | Preserves `expr`'s native type (`none` / undefined = absent) |
| Statements (`{% ... %}`) followed by one `{{ expr }}` (whitespace only between) | Preserves `expr`'s native type |
| Literal text and/or multiple `{{ ... }}` tags | String |
| No Jinja tags | Literal string |

- A leaf must be a string or a nested table. Compile errors excise that leaf (siblings still load).
- Referencing an unknown provider name logs a warning rather than an error, since `comb put` can create providers dynamically.
- When a template leaf and a cached data field share the same path, the template wins on read.
- Later config files override individual leaves or macro libraries without disturbing siblings.

See [Templates](../concepts/templates.md) and the [Template Library](./template-library.md).

### Vars

```toml
[client.providers.ssh]
var.listed = "{{ 'ssh-add -l' | ttl('30s') | cache(env.SSH_AUTH_SOCK) | execa(ok=[0, 1, 2]) }}"

[client.providers.ssh.template]
agent = "{{ listed.exit_code != 2 }}"
keys = "{{ (listed.stdout | trim | split('\\n') | length) if listed.exit_code == 0 }}"
```

- **Lazy and shared:** a `var` is evaluated at most once per read, only if a rendered leaf references it. Any template in the same provider accesses it by bare name (e.g. `listed.exit_code`). Absent results (`none`/undefined) bind nothing.
- **Scope:** vars can read `env`, providers (`comb.*` or bare names), and other vars in the same provider. Circular var dependencies are load errors (`var cycle: a -> b -> a`).
- **Naming:** must be a valid Jinja identifier and not `_`, `comb`, `env`, `loop`, or a Jinja keyword (`none`, `if`, ...). A var shadows any provider of the same name within its provider.
- **Prototype vars:** `[client.providers._] var.<name>` applies to all client providers; a provider's own var of the same name overrides it.
- **Memoisation:** piping a `var` through `cache()` stores its memo at `<p>:memo.var.<name>` ([Caching and memoisation](./template-library.md#caching-a-template)).
- **Not an exposed field:** `comb get <p>` omits vars, and `comb put` cannot write them. `comb get <p>:template` displays them under `var` (`template.var` is reserved).
- **Zero extra round trips:** the daemon sends a provider's vars alongside its template in the [var half](./protocol-reference.md#var-half).

## Names

Provider names, Source names, template leaves, and macro names share one naming rule (vars must also be valid Jinja identifiers; see [Vars](#vars)):

- Cannot be empty.
- Cannot contain `:`, `.`, `[`, `]`, or `*`, and cannot start with `/`, `~`, or `<`.
- A quoted TOML key containing `.` (`"a.b" = ...`) is treated as a single name, accessed as `t['a.b']`.
- Provider names cannot be `env`, `comb`, `_`, or `*`.

**TOML table note:** a dotted key (such as `template.glyph = ...` under `[client.providers.p]`) cannot add keys to a table already opened by a `[client.providers.p.template.*]` header. Place those keys under `[client.providers.p.template]` instead.

## Renamed and removed keys

If an older config still uses removed tables or keys, Beachcomber reports an error pointing to the current spelling:

| Removed | Replacement |
|---|---|
| `[providers]`, `[lifecycle]`, `[failback]`, `[tree]` | Moved under `[daemon]` / `[daemon.providers]` / `[client.providers]` |
| `[daemon] provider_timeout_secs` | `[daemon] timeout` |
| `[daemon] idle_shutdown_secs` | `[daemon] idle_shutdown` |
| `[daemon.budget]` table | `[daemon] budget` |
