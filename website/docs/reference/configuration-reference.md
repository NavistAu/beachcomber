---
sidebar_position: 3
title: Configuration Reference
---

# Configuration Reference

Every configuration key, table by table. comb needs no configuration to run. [Configuration](../concepts/configuration.md)
explains how the pieces fit; [Custom Providers](../custom-providers/overview.md) shows how to use them.

Every duration below takes the one grammar in [CLI Commands: Durations](./cli-commands.md#durations) (`250ms`, `30s`,
`1m30s`, a bare number of seconds; in TOML an integer is seconds too). Every error names its file and table, in the form
`config(<file>): …`.

## Files and composition

| File | Written by | Layer |
|---|---|---|
| `~/.config/beachcomber/defaults/*.toml` | the daemon: the shipped providers, headed `# Managed by comb <version>` | lowest, in lexical order |
| `~/.config/beachcomber/config.toml` | you; optional | over `defaults/` |
| `~/.config/beachcomber/conf.d/*.toml` | you | over `config.toml`, in lexical order |
| `~/.config/beachcomber/env` | you | not TOML: the [env file](#daemon) |
| `.comb.toml` in a directory, and what it includes | a project | over all of the above, for its directory and below: [project files](#project-files-comb-toml) |

`~/.config/beachcomber` is `$XDG_CONFIG_HOME/beachcomber`; `$XDG_CONFIG_DIRS` is not read.

- Each file is deep-merged onto the ones before it: tables merge key by key, and a scalar or array from a later file
  replaces the earlier one whole.
- A file that is not valid TOML is an error, never skipped silently: the daemon runs without that file
  ([Errors](#errors)) and `comb check config` fails.
- The daemon rewrites a `defaults/` file when its version changes; set the key in your own file rather than editing it.
  A file in `defaults/` that comb did not write is a warning in `comb check config`. A `defaults/` directory the daemon
  cannot write is a refusal to start.
- `comb check config --origins [KEY]` shows each key in force, the file that set it, and each file it overrode
  (`shadowed`).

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

A configuration error costs what it breaks. Each error names a unit, and the daemon starts, or reloads, without that
unit and with the rest:

| An error in | Takes out |
|---|---|
| a file that cannot be read, is not TOML, or cannot be migrated | that file |
| a Source, `[daemon.providers.<p>.sources.<s>]`, anything in it | that Source (its `_` prototype is a Source too: the Sources that inherit from it lose what it gave them) |
| a client template leaf, `[client.providers.<p>] template.<leaf>` | that leaf; its siblings are seeded |
| a macro library, a var, a provider's `template`, `result` or `return` line, its `enabled` or `cache` | that one |
| a bare `[daemon]` key | that key: its default applies (`watchdog_interval` and `watchdog_threshold` go together: the watchdog is off) |
| any other key or table an error names | that key or table, in the file the error names |
| a file, naming nothing smaller in it | that file (on a reload, the file keeps its last content) |

What reads an excised unit is not excised with it: a template reading `comb.<p>` of an excised Source reads it absent, a
`sources.<s>()` call of one fails where it is made, and an import of an excised library fails at render, as each would
for something never configured.

- The daemon logs each error with what it cost, `… (excised: the template scanline.cache_hit)`.
- `comb check config` fails (exit 2), naming every error and what it costs.
- `comb get -v` of a key an error took out says so beside the read (`[error] config: … (excised: …)`), and of one a
  reload kept, that its file no longer says it (`[warn] config: … (kept: …)`); a plain `get` is the miss it would be
  anyway.
- `comb status` warns when the running configuration has errors, and how many units it runs without.
- A `put` of a template or library is checked as configuration is and refused: a put is one command, answered.
- Two errors stop the daemon starting: one that names no file, which cannot be excised, and a `[daemon] socket_path`
  it cannot use. Clients read the socket from the files
  themselves, so a daemon on the default socket in its place would serve where they do not look, or take another
  daemon's socket.

### Reloading

The daemon watches every file above except `env`. An edit takes effect at once, less what its errors name: a unit that
breaks keeps the definition it had (from the same file, at the same place), a file that stops parsing keeps the content
it had, and a unit with none to keep (new, or already broken) is excised. A fixed unit comes back on the edit that fixes
it. An edit to a `socket_path` the daemon could not use is ignored, logged, and the previous configuration keeps
serving.

| An edit to | Takes effect by |
|---|---|
| anything under `[daemon.providers]` or `[client.providers]` | reloading in place, within seconds; puts are untouched |
| `[daemon.stats]` `slow_ms` and `history`, and a Source's `stats` `slow_ms` and `history` | reloading in place, as `[daemon.providers]` |
| a bare `[daemon]` key, `[daemon.http]`, `[daemon.plugin]`, `[daemon.persist]`, `[daemon.secrets]`, or `[daemon.stats]` `store` and retention keys | the daemon exiting; the next read starts one on the new settings. Ephemeral puts and the cache are lost; `:persist` entries reload from `[daemon.persist]` |
| the env file | `comb kill`; the next read starts a daemon that loads it |

On an in-place reload, a Source whose `root`, `data` or `result` changed is evicted and runs on its next read; one whose
schedule changed keeps its records and takes the new schedule; every other Source is untouched. Plugin libraries stay
loaded.

### Schema and migration

A file says which config format it is written in with a `schema` table, as dotted keys before its first table header:

```toml
schema.version = 2
schema.migrate = false

[daemon]
```

| Key | Default | Meaning |
|---|---|---|
| `schema.version` | `1` | the config format the file is written in: an integer counting format changes, not comb's version |
| `schema.migrate` | `true` | whether comb migrates the file when it is behind. Set in `config.toml`, the default for every `conf.d/` file; a file's own wins |

`schema` is about its file: it does not compose and is not a root.

- When the daemon loads a file whose `schema.version` is behind its own and migration is on for it,
  it migrates it: under a lock in `$XDG_STATE_HOME/beachcomber/`, rewritten in place with comments and formatting kept,
  `schema.version` stamped, the original kept as `<file>.bak`, and a line in the daemon log. A symlink is written
  through to its target. A client (`comb get`, `put`, `status`, ...) never writes config: it reads a file behind as if it
  were migrated, and leaves it for the daemon (which migrates on start and when it reloads a changed file) or
  `comb migrate`.
- A file behind with migration off, or that cannot be written, is left as it is and is a load error naming its schema,
  comb's and `comb migrate`.
- A file found behind again after comb migrated it (a dotfiles manager restored it) is migrated again with a warning:
  update its source.
- A `schema.version` newer than comb's is a load error: the file was written for a newer comb.
- `comb migrate [FILE…] [--dry-run]` migrates by hand and prints a diff of each file.
- `defaults/` files are comb's own and are not migrated.

| schema | comb | what changed |
|---|---|---|
| 1 | before 0.11.0 | — |
| 2 | 0.11.0 | comb's functions are called through `_`: each call in a template string is rewritten (`lup(...)` to `_.lup(...)`, `log.warn(...)` to `_.log.warn(...)`), filters and everything else in the file left as they are. Stored `:template` and `:macro` puts are rewritten when the daemon reads them back |

## Roots

A file has two top-level tables (and its [`schema`](#schema-and-migration)). Anything else at the top level is an error.

| Table | Holds |
|---|---|
| `[daemon]` | the daemon's settings, `[daemon.plugin]` and `[daemon.providers]` |
| `[client]` | `[client.providers]`: what clients render (templates, macros) |

`[providers]`, `[lifecycle]`, `[failback]` and `[tree]` are errors that say where their contents moved.

## `[daemon]`

| Key | Type | Default | Meaning |
|---|---|---|---|
| `socket_path` | path | `$BEACHCOMBER_SOCKET`, else `/tmp/beachcomber-<uid>/sock` | The Unix socket. The CLI's `--socket` beats it |
| `log_level` | `off` `error` `warn` `info` `debug` `trace` | `info` | Log level. Logs go to `$XDG_STATE_HOME/beachcomber/daemon.log` |
| `timeout` | duration, ≥ 1ms | `10s` | How long one run of a Source may take, for every Source whose `return` has no `timeout(...)` |
| `budget` | duration, ≥ 1ms | `50ms` | How long a read of an out-of-date record waits for its Source's run before answering with what is stored, for every Source whose `return` has no `budget(...)` |
| `env_file` | path | `env` beside `config.toml` | `KEY=VALUE` lines loaded into the daemon's environment at startup; blanks and `#` comments skipped, one pair of quotes stripped |
| `idle_shutdown` | duration, whole seconds, ≥ 1s | unset: stay resident | How long with no client before the daemon exits; the next client starts a new one |
| `watchdog_interval` | duration, whole seconds, ≥ 1s | unset: no watchdog | How often the watchdog checks the scheduler's heartbeat |
| `watchdog_threshold` | duration, whole seconds | 3 × `watchdog_interval` | How stale the heartbeat may get before the daemon exits for its supervisor to restart. Needs an interval and may not be below it |

A path may start `~/` (`~user` is an error) and may not be empty. Any other key is an error. Removed keys name their
replacement: `provider_timeout_secs` is `timeout`, `idle_shutdown_secs` is `idle_shutdown`, the `[daemon.budget]` table
is `budget`.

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
| `rate` | rate string (`"2/s"`, `"30/m"`, `"60/h"`) or duration (`"250ms"`, `"1s"`) | unset (`0s`: no pacing) | Minimum interval between requests to the same `host[:port]`. Rates accept a positive finite number per `/s`, `/m`, or `/h` |
| `jitter` | duration string (`"100ms"`, `"1s"`) | unset (`0s`: no jitter) | Maximum random jitter (`0..=jitter`) added to each scheduled per-host request slot |

```toml
[daemon.http]
rate = "2/s"
jitter = "100ms"
```

- Individual `_.url(..., rate=..., jitter=...)` calls override these defaults when set (passing `rate='0s'` or `jitter='0ms'` disables the corresponding default for that call).
- Pacing is tracked per lowercased `host[:port]`, so requests to different hosts do not block each other.
- Project files: a `.comb.toml` cannot set `[daemon.http]` (ignored with a warning).

## `[daemon.persist]` and `[daemon.persist.stores.<name>]`

Persistence is backed exclusively by **bundled SQLite** (`rusqlite`, WAL mode, zero external runtime dependencies). On first startup, any legacy `~/.cache/beachcomber/puts.json` (or early-0.12 `persisted_puts` table) is automatically migrated into the `records` table of `persist.db`.

Top-level `[daemon.persist]` sets optional defaults inherited by `default` and custom stores (the built-in `history` store has its own independent defaults below and does not inherit top-level `[daemon.persist]`):

| Key | Type | Default | Meaning |
|---|---|---|---|
| `path` | path (`~/` expanded) | `$XDG_CACHE_HOME/beachcomber/persist.db` | Optional path override for the `default` store |
| `default_store` | string | `"default"` | Store targeted by `comb persist` and `\| persist()` when no store name is given |
| `max_rows` | integer (`0` = unlimited) | unset (`default`/custom stores default to `1`) | Optional per-`(key, path, layer)` row cap override for `default` and custom stores |
| `max_age` | duration (`ms`/`s`/`m`/`h`/`d`/`w`/`y`) or `"unlimited"` | unset (`default`/custom stores default to `"unlimited"`) | Optional age retention override for `default` and custom stores |
| `dedupe` | bool | unset (`default`/custom stores default to `false`) | Optional deduplication override for `default` and custom stores |

Named stores live under `[daemon.persist.stores.<name>]` and each accept `path`, `max_rows`, `max_age`, and `dedupe`. Three built-in stores are always defined unless overridden:

- **`default`** (`<cache_dir>/persist.db`, `max_rows = 1`, `max_age = "unlimited"`, `dedupe = false`): single-value KV store backing `comb persist` (unless `--store` is set) and warm-start `\| persist()`.
- **`history`** (`<cache_dir>/history.db`, `max_rows = 1000`, `max_age = "7d"`, `dedupe = true`): rolling append store with its own independent defaults, used by shipped history-enabled Sources (such as `battery`) and available to any Source, memoised template, or `comb persist --store history`.

- **`stats`** (`<cache_dir>/stats.db`, `max_rows = 2000`, `max_age = "7d"`, `dedupe = false`): the run times [`[daemon.stats]`](#daemonstats) keeps as history. It has its own file, so these writes do not contend with `history`; naming another store in `[daemon.stats] store` shares that store's database, by choice.

Retention enforces both `max_rows` (when `> 0`) and `max_age` (when not `"unlimited"`), while **always preserving the single latest non-deleted row** per `(layer, key, path, source_name)` past `max_age` (unless expired by an explicit `--ttl`), so `:comb:source:persist` is never wiped for infrequently changing Sources.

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

Sources opt into persistence either per-field with `\| persist(store?, max_rows?, max_age?, dedupe?)` on `result.<field>`, or at the Source level via `persist = true | "<store>"` (or a `[daemon.providers.<p>.sources.<s>.persist]` table supporting `store`, `max_rows`, `max_age`, `dedupe`, `fields`, and `exclude`). Setting `persist = false` disables inherited persistence from `sources._`. Untrusted `.comb.toml` files cannot write to persist stores or call `_.sql("store:<name>", ...)`.

## `[daemon.stats]`

Run statistics: every Source run is timed into the [`:stats` facet](../concepts/facets.md#how-long-it-took-stats), a run longer than `slow_ms` logs one `WARN`, and, with `history` on, each run's time is kept as history.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `slow_ms` | duration string (`"500ms"`, `"1s"`) | `"1s"` | A run strictly longer than this counts as slow. A bare integer is refused; `"0s"` makes every run slow |
| `history` | bool | `false` | Keep every run's time as history (`:comb:source:stats:history`). Off by default: the writer thread's SQLite work measurably slows a saturated run loop |
| `store` | store name | `"stats"` | The [persist store](#daemonpersist-and-daemonpersiststoresname) the history is written to |
| `max_rows`, `max_age`, `dedupe` | as a store's | the store's | Retention for stats samples, over the store's own |

```toml
[daemon.stats]
slow_ms = "1s"
history = true      # off by default
store = "stats"
max_age = "3d"

[daemon.providers.heavy.sources.main.stats]
slow_ms = "5s"      # this Source is known to be slow
max_rows = 50000    # and is being watched, so keep more of it
max_age = "30d"
```

- A Source overrides any key with a `stats` table of its own. Each key resolves on its own (unlike `persist`, whose nearest table wins whole): the Source's `stats`, over its provider's `sources._`, over `[daemon.providers._.sources._]`, over `[daemon.stats]`, over the store's defaults. A memo has no Source and uses `[daemon.stats]` alone.
- `slow_ms` and `history` apply on a reload; `store` and the retention keys need a restart, as the stores they name do. A reload that changes `slow_ms` does not recount `slow`.
- A slow run writes one `WARN` at the Source's origin, `Source 'p.s' took 6.1s (slow_ms 1s)`, through the repeating log: a Source that is always slow logs once and then counts (`(repeated 40 times)`).
- Nothing on the run or read path touches SQLite. Samples queue in memory (up to 4096) and a writer thread flushes them every 5 s or 256 samples, in one transaction per store, and once more at shutdown. A full queue drops its oldest samples; drops and failed writes count in `stats_dropped` (`comb check daemon`).
- Project files: a `.comb.toml` cannot set `[daemon.stats]` (ignored with a warning). A project Source's `stats` table takes `slow_ms` and `history` only (`store` and retention keys are refused with a warning), and its history is written only once the file is trusted.

## `[daemon.secrets]`

Scoped secrets resolution for `_.secret(name)` in daemon Sources. Secrets are scoped to `(provider, source)` with fallback to provider-wide `(provider, *)`, cached in memory only, refused from leaking into Source outputs, and redacted (`[REDACTED]`) from errors and logs.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `env_prefix` | string | `"COMB_SECRET_"` | Prefix for `env` (harvested & scrubbed from `std::env` at daemon startup) and `file` backends |
| `file` | path (`~/` expanded) | unset | Path to a `0600`-checked `KEY=VALUE` secrets file (refused if group/world-readable) |
| `shuhi_sets` | table (`provider` or `provider.source` → set) | `{}` | Map providers or Sources to named `shuhi` sets |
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
| `path` | list of directories, each absolute or `~/` | `["<config dir>/plugins"]` | Where `_.plugin(name, …)` looks for `lib<name>.dylib` or `lib<name>.so`, in order. A later file's list replaces the earlier one |

```toml
[daemon.plugin]
path = ["~/.local/lib/beachcomber", "/opt/beachcomber/plugins"]
```

See [Shared-library plugins](../custom-providers/plugins.md). A library loads only when its exact content is trusted
(`comb trust <library>`), wherever it is found: see [Project files and trust](../concepts/trust.md#plugin-libraries).

## Project files: `.comb.toml`

A `.comb.toml` is configuration from a project, for its directory and below. The daemon finds every one from the
directory a read asks about up to `$HOME` (`_.lup('.comb.toml', all=true)`, files only), outer first, each a layer at
its own directory: a read takes a leaf from the nearest layer that sets it, then the user's files above. See [Project
files and trust](../concepts/trust.md).

| Key | Applies | |
|---|---|---|
| `include` | top level of `.comb.toml` only | a list of paths or globs, relative to its directory, `~` expanded; each match read after it in name order, a later one winning. Each is part of what `comb trust` approves |
| `[client.providers.<p>]` | yes | templates, vars and macros, as in your own config |
| `[daemon.providers.<p>] template` | yes | the provider's `template` line, rendered over the file's own `[client]` tree |
| `[daemon.providers.<p>.sources.<s>]` | yes, at its directory and below | a Source, or a change to one of yours, as in your own config (a Source's `enabled` excepted). Rooted at the file's directory or below it: no `root` line is one instance there, a `root` above it is the file's directory |
| any other key of `[daemon.providers.<p>]` (`result`, `return`, `enabled`, `cache`) | no, with a warning | they shape every read of the provider: set them in your own config |
| any other `[daemon]` key, `[daemon.plugin]`, anything else | no, with a warning | what changes comb everywhere is yours to set |

- **Trust.** A file and its includes are approved together, by SHA-256, with `comb trust`. Until then, and after any
  edit, its read-only parts apply and its acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, a `listening` probe
  of another host) fail with `exec() is off: <file> is not trusted`, in a template and in a
  Source alike; a cached leaf, and a Source's last good value, stand.
- **Kept current.** The directories of a file and its includes are watched: an edit reloads the layer and a removed
  file drops it, so a `comb watch` stream sees either. Each read beneath a file also checks it (one `stat` per file it
  is made of), because a watch's event can land after the read that follows an edit. A new file is found by the next
  read beneath it, from the stamps the read's own path resolution takes. A Source the file changes runs again at its
  instances beneath the file (keeping its value until it does); one only the file defined goes with it. A file no
  read has reached for 30 minutes is let go, its records and its watch with it.
- **Warnings** (an ignored key, an include matching nothing, a template that does not compile, the file untrusted)
  are lines of `comb get -v` at any directory beneath it, and lines of the daemon's log.

## `[daemon.providers.<p>]`

One table per provider. `<p>` names a provider, or is `_`, the **abstract provider** whose lines every provider without
its own takes.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `sources.<s>` | table | none | A Source ([below](#daemonproviderspsourcess)) |
| `enabled` | bool, or a table of `template` and `poll` | `true` | `false` switches the provider off; `enabled.template` switches it by a polled check ([below](#enabled)). Not on `_` |
| `enabled.poll` | duration, whole seconds, ≥ 1s | `30s` (from `_`) | How often `enabled.template` is rendered. On `_`, every provider's |
| `template` | jinja line | from `_` | Builds the provider's `:template` facet from `[client]` |
| `result` | jinja line | from `_` | What the provider holds at a directory, from its Sources |
| `return` | jinja line | from `_` | What a read of the provider answers |
| `cache._.decay` | integer, 1 to 16 | 4 (from `_`) | Backoff steps an unread entry takes before eviction. Seeded as `<p>:cache._.decay`; on `_`, every provider's |

Any other key is an error. A provider exists once either root names it, even with no Sources.

```toml
[daemon.providers.kv]
return = "{{ result | merge({'label': 'kv'}) | super }}"

[daemon.providers.kv.cache._]
decay = 2
```

### Provider lines

The shipped abstract provider, in `defaults/00-comb.toml`:

```toml
[daemon.providers._]
template = "{{ client.providers[_.name].template }}"
result   = "{{ _.merge(sources) }}"
return   = "{{ result | facet('template', template) }}"
```

| Line | Runs | Sees | Gives |
|---|---|---|---|
| `template` | when facets are seeded, once per file | `client` (that file's `[client]` tree), `_` | a table of template leaves: the `:template` facet |
| `result` | on a read, at each directory it reaches | `sources`, `daemon`, `_` | the provider's data there. `_.merge(sources)` merges every Source's record; `sources.<s>()` is one Source's |
| `return` | once per read | `result`, `template`, `daemon`, `_` | the answer. `\| facet('template', template)` attaches the template half |

- `_.name` is the provider the line applies to.
- An absent line is `_`'s, whole. `| super` on `return` pipes into `_`'s `return`; on `template` or `result` it is an
  error.
- The lines run on every read and do no IO: `exec`, `read`, `lup`, `url`, `plugin` and the schedule decorators are load
  errors in them.
- Under any `result` or `return` other than the shipped ones, a field read runs every Source of the provider.
- With the default `result`, two Sources of one provider may not declare the same field. A `result` that names them,
  `_.merge(sources.a(), sources.b())`, chooses the order, and the last wins.
- A line that fails to render makes the read a miss, logged once.
- `facet(name, value)` takes `template`, `macro`, `memo`, `put`, `source` or `cache`; only `template` is read off a
  `return`.

### `enabled`

```toml
[daemon.providers.battery]
enabled = false
```

| Effect | |
|---|---|
| reads | a miss: no data and no template half. `<p>:template` is still readable by name, and puts under `<p>` still read |
| Sources | none is run, polled, watched or kept warm, built-in ones included |
| `comb refresh <p>` | error `nothing to refresh: <p> is disabled` |
| `comb get --force <p>` | error |
| a call of one of its Sources from another line | `none`; not a load error |
| `comb check providers` | `disabled` |
| `result`, `return` on the same provider | not used (still checked at load) |

It is a bool, and a later file may set `true` again. A table holding only `enabled` for a name no provider has is an
error (`no provider is named 'gti'`).

#### `enabled.template`

```toml
[daemon.providers.docker]
enabled.template = "{{ '/var/run/docker.sock' | stat }}"
enabled.poll = "10s"

[daemon.providers._]
enabled.poll = "1m"   # every provider's check without its own
```

A check that switches the provider: a jinja line that renders to a truthiness. `none`, `false`, `0` and an empty string,
list or table are off, and the provider is disabled exactly as `enabled = false` disables it (the table above);
anything else is on.

- It is rendered at load, at each reload, and every `enabled.poll` (the provider's own, else `_`'s, else `30s`).
- It sees `env` (the daemon's environment) and `_`, and may call what reads files and the clock: `exec`, `execa`,
  `url` and `plugin` are load errors naming the line.
- It runs at the lowest priority, on the blocking pool, holding no lock: a slow check delays only itself.
- A switch touches only that provider (its Sources' instances and records go when it goes off, and the Sources
  that call them): the daemon is not restarted, and every other provider keeps what it holds.
- A check that fails leaves the provider as it was, and is logged once until its error changes.
- `comb check providers` says `disabled (enabled.template rendered false)`, or, when the check failed,
  `disabled (enabled.template failed: <error>)` and a `WARN` verdict naming the error.
- On `_`, only `enabled.poll`: `enabled` and `enabled.template` there are errors. A later file's `enabled = true` or
  `false` replaces the table.

#### A Source's `enabled`

```toml
[daemon.providers.brew.sources.refresh]
enabled = true                       # shipped false

[daemon.providers.docker.sources.compose]
enabled.template = "{{ 'docker-compose' | which }}"
```

A Source takes `enabled` in the same shape, and switches only itself: its siblings run, poll and answer as before.

| Effect | |
|---|---|
| its fields | a miss; the provider's other fields read as usual |
| the Source | not run, polled, watched or kept warm; its records go when it is switched off |
| `comb refresh` / `comb get --force` of a key only it serves | error `nothing to refresh: <p>.<s> is disabled` / `cannot --force disabled source <p>.<s>` |
| `comb refresh <p>` | refreshes the Sources that are on |
| a call of it from another line | `none`; not a load error |
| `comb check providers` | its row in `sources` has `"disabled": true` and the reason as its `invalidation` |

- `enabled.template` is a check as above, rendered, polled and refused alike; in it `_.name` is the Source's name.
- `enabled.poll` is the Source's own, else its prototypes' (`<p>.sources._`, then `_.sources._`), else
  `[daemon.providers._] enabled.poll`, else `30s`.
- On a prototype (`sources._`), only `enabled.poll`: `enabled` and `enabled.template` there are errors.
- A provider whose every Source is off is a provider with no Source answering: a read is a miss, and `comb refresh <p>`
  is an error naming them.

## `[daemon.providers.<p>.sources.<s>]`

A Source. `<s>` is a name, or `_` for a **prototype**: `[daemon.providers.<p>.sources._]` gives defaults to every Source
of `<p>`, and `[daemon.providers._.sources._]` to every Source of every provider. A prototype is never a Source itself.

| Line | Type | Required | Sees | Meaning |
|---|---|---|---|---|
| `root` | jinja line | no | `env`, `_` | The directory an instance answers for, usually `{{ _.lup('<marker>') \| dirname }}`. Empty or none: one instance at `~`. Under `nearest`, none means no instance. `exec`, `url` and `plugin` are allowed here, but comb warns: the line runs again for each new directory resolved, so prefer `_.lup()` |
| `data` | jinja line | yes | `env`, `comb`, `sources`, `daemon`, `_`, and any provider by name | The body, run in the daemon with the root as working directory. Can call every engine function, `exec`, `url` and `plugin` included (so can `root` and `result`; put the work here so it runs once and every `result` shares it) |
| `result` | jinja line, or a table of them | yes | `data`, `_` | `result = "{{ data }}"` makes the whole value the provider's node; `result.<field> = "…"` declares fields one by one |
| `return` | jinja line | no | `result`, `_` | The schedule: `result` piped through [decorators](#return-decorators) |
| `enabled` | bool, or a table of `template` and `poll` | no (`true`) | `env`, `_` | `false` switches the Source off; `enabled.template` switches it by a polled check ([A Source's `enabled`](#a-sources-enabled)). On `_` only `enabled.poll` |
| `stats` | table | no | | `slow_ms`, `history`, `store` and retention for this Source's run times, over [`[daemon.stats]`](#daemonstats) key by key |

- Every line of a Source can call the engine's functions whatever its Sees column lists; that column is the names it
  reads. In a Source's lines `_.name` is the Source's name.
- `env` is the daemon's environment, env file included. `comb.<p>` reads another provider as a `get` would.
  `sources.<s>()` calls a sibling Source, `daemon.providers.<p>.sources.<s>()` any provider's; a Source cannot call
  itself.
- In `data`, a provider is also read by its plain name, `{{ git.branch }}`, and means the same as `comb.git.branch`:
  the value the daemon stores. The line's own words (`env`, `comb`, `sources`, `daemon`, `_`) win over a provider of
  the same name; `comb.<p>` still reads it.
- A name in `data` that no provider has, or that only a client template gives (the daemon never renders one), is a
  load **warning**, since a `put` may yet supply it. In the other lines, a name the line does not see is a load error,
  not a silent `none`.
- An absent line is the nearest prototype's. `| super` on `return` pipes into the next prototype's `return`; a
  decorator the nearer line sets wins.
- The shipped default is `[daemon.providers._.sources._] return = "{{ result | poll('60s', 12) | failback('1s', 3) }}"`.
- Any other key is an error.

The functions and filters `data` and `result` can call are in the [Template Library](./template-library.md); `_.url()`'s
arguments are in [From an HTTP API](../custom-providers/from-an-http-api.md#url-arguments). `cache()`, and `watch()` and
`ttl()` as filters, are client-template items and a load error here.

```toml
[daemon.providers.pkg.sources.main]
root = "{{ _.lup('package.json') | dirname }}"
data = "{{ 'package.json' | read | fromjson }}"
result.name = "{{ data.name }}"
result.version = "{{ data.version }}"
return = "{{ result | watch('package.json') | poll('5m') | nearest }}"
```

### `return` decorators

A `return` line must decorate `result`. Arguments are constants; a decorator takes no keyword arguments. A later call of
one decorator in a line replaces an earlier one.

| Decorator | Arguments | Default | Meaning |
|---|---|---|---|
| `poll(interval, count)` | interval: whole seconds, 1s to 1 year; count: 1 to 10000 | count 12 | Re-run every `interval` while read; after `count` runs unread, start decaying |
| `watch(path, …)` | one or more non-empty paths | | Re-run when a path changes. Relative to the root; `/`, `~` or `$` start an absolute path; `'.'` is the whole root; `'!dir'` leaves `dir` out of `'.'` (needs `'.'`); `~` and `/` are watched on their entries only, not their trees |
| `ttl(interval)` | as `poll`'s interval | | The value is live for `interval`, then stale (served, nothing run in the background) for as long again; a read while stale runs the Source, unread it is evicted at about twice `interval`. Never runs on its own. Not with `poll` |
| `failback(interval, count)` | interval first, as a string (`'1s'`); count 1 to 10000 | `'1s', 3` | After `count` failures in a row, retry from `interval`, doubling |
| `budget(d)` | duration ≥ 1ms; a number is whole seconds | `[daemon] budget` | How long a read waits for this Source's run |
| `timeout(d)` | duration ≥ 1ms | `[daemon] timeout` | How long one run may take |
| `nearest` | none | off | The nearest instance answers alone; no fallback up the directory chain |
| `super` | none | | Continue with the next prototype's `return` |

`watch` and `poll` together re-run on either. A Source with neither runs on its first read and keeps that value until
`comb refresh` or eviction. A decorator on a provider's own line is a load error.

```toml
return = '''{{ result
  | watch('.', '!.git')
  | poll('30s', 4)
  | failback('60s', 3)
  | budget('100ms')
  | nearest }}'''
```

## `[client.providers.<p>]`

What clients render. The daemon stores these and never evaluates them.

| Key | Type | Meaning |
|---|---|---|
| `template.<leaf>` | string, or a table of them | A template, seeded as `<p>:template.<leaf>`. Nested tables are groups |
| `macro.<name>` | string | A [macro library](./macros.md), seeded as `<p>:macro.<name>` |
| `var.<name>` | string | A value the provider's templates share, read bare (`{{ name.field }}`); seeded as `<p>:template.var.<name>` |

Any other key in `[client]` or `[client.providers.<p>]` is an error. `[client.providers._]`, the prototype, holds only
`var`: its vars reach every provider a `[client.providers]` table names.

```toml
[client.providers.prompt.template]
project = "{{ pkg.name ~ '@' ~ pkg.version if pkg.version else none }}"

[client.providers.prompt.template.widgets]
mode = "{{ env.THEME_MODE or 'dark' }}"
```

### Template leaves

| Written as | Evaluates to |
|---|---|
| exactly one `{{ expr }}` | the expression's own type; `none` or undefined is absent |
| statements, then one `{{ expr }}`, only whitespace between | the expression's own type |
| text and/or more than one tag | a string |
| no tags | its literal text |

- A leaf that is not a string or a table is an error. A leaf that does not compile is an error, and nothing of that
  file's tree for `<p>` is seeded.
- A leaf that reads a name nothing supplies is a warning, not an error: a `put` may create that provider later.
- A template at the same path as a cached field wins on read.
- A later file replaces one leaf, or one macro library, and keeps its siblings.

The language is in [Templates](../concepts/templates.md) and the [Template Library](./template-library.md).

### Vars

```toml
[client.providers.ssh]
var.listed = "{{ 'ssh-add -l' | ttl('30s') | cache(env.SSH_AUTH_SOCK) | execa(ok=[0, 1, 2]) }}"

[client.providers.ssh.template]
agent = "{{ listed.exit_code != 2 }}"
keys = "{{ (listed.stdout | trim | split('\\n') | length) if listed.exit_code == 0 }}"
```

- A var is a value expression, written as a template leaf is, and its value any value one renders: a map from
  `_.execa()`, a list, a string. A template of the same provider reads it by its bare name, and its fields by
  attribute.
- It is computed at most once per read, however many leaves read it, and only when a leaf the read renders names it.
  A var absent (`none`, undefined) binds nothing, as a missing ref does.
- A var reads what a template reads: `env`, providers (`comb.*` and bare names), and the provider's other vars. Vars
  that read each other in a ring are a load error naming them (`var cycle: a -> b -> a`).
- A var's name is a jinja identifier, not `_`, `comb`, `env`, `loop` or a word of the engine's own (`none`, `if`, …).
  Within the provider it hides a provider of the same name.
- `[client.providers._] var.<name>` reaches every provider; a provider's own var of that name wins, whichever file
  either is in. Among one kind a later file replaces a var and keeps its siblings.
- A var piped through `cache()` is memoised as a cached leaf is, at `<p>:memo.var.<name>` ([Caching a
  template](./template-library.md#caching-a-template)).
- A var is no field: `comb get <p>` leaves it out and a read of `<p>.var` answers only data. `comb get <p>:template`
  shows the vars under `var`, beside the leaves; `template.var` is reserved for them. A `put` does not write a var.
- The daemon sends a provider's vars beside the template it sends for a read ([var
  half](./protocol-reference.md#var-half)): a read costs no request more, with vars or without.

## Names

A provider name, a Source name, a template leaf and a macro name follow one rule (a var name is a jinja identifier,
[above](#vars)):

- no `:`, `.`, `[`, `]` or `*`, and not starting with `/`, `~` or `<`;
- not empty; a quoted key holding a `.` (`"a.b" = …`) is one name, read as `t['a.b']`;
- not `env`, `comb`, `_` or `*` as a provider name.

A dotted key (`template.glyph = …` under `[client.providers.p]`) cannot add to a table a
`[client.providers.p.template.…]` header already created; TOML forbids it. Write such keys under the
`[client.providers.p.template]` header instead.

## Errors

The daemon at startup, a reload and `comb check config` check the same rules and report every mistake at once, each
naming its file and table:

```
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon.providers.p.sources.s] return: failback(): takes the interval first, as a string like '1s', then the count: failback('1s', 3)
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon.providers.q.sources.s] result.x: cache(): a client template's filter; a Source's records are the daemon's
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): unknown key 'other' in [client.providers.r]
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): unknown key 'bogus' in [daemon]
  [FAIL] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [daemon] budget: must be at least 1ms
  [WARN] local    config(~/.config/beachcomber/conf.d/96-bad.toml): [client.providers.r] template.ok: unknown name 'gti' (this line sees env, comb, input, …)
```

A `FAIL` stops the daemon starting, or a reload applying. A `WARN` loads.
