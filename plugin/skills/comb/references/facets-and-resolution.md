# Facets, Resolution & Directory Cascade

## Hierarchical Facet Model

Every key resolves through a strict hierarchy separating **values** (`:final`, `:eval*`, `:comb*`) from **template code** (`:template*`):

```text
:final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config(:project > :user > :ditty > :default) ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )
```

Expanded tree:

```text
Value facets (always return values):
  <provider>.<path>                     ≡ <provider>:final.<path>
  ├── :final:put                        ephemeral hard override (bypasses :eval and :comb)
  ├── :final:put:persist                persisted hard override (shorthand :final:persist)
  ├── :eval                             client-evaluated value stage
  │   ├── :eval:memo                    cached render (short-circuits :eval:live if fresh)
  │   ├── :eval:memo:persist            latest persisted memo in SQLite (shorthand :memo:persist)
  │   └── :eval:live                    fresh evaluation of :template (bypasses memo)
  └── :comb                             daemon data stage (matches `comb.<p>` in templates)
      ├── :comb:put                     ephemeral value (daemon lifetime or TTL)
      ├── :comb:put:persist             persisted value (shorthands :comb:persist, :persist)
      ├── :comb:source                  daemon Source records
      └── :comb:source:persist          latest persisted Source record in SQLite (cold-start fallback)

Code facets (always return template source strings; feed :eval:live):
  :template                             winning template string (:put > :put:persist > :config)
  ├── :template:put                     ephemeral template override
  ├── :template:put:persist             persisted template override (shorthand :template:persist)
  ├── :template:config                  config-defined template (:project > :user > :ditty > :default)
  │   ├── :template:config:project      from nearest .comb.toml
  │   ├── :template:config:user         from ~/.config/beachcomber/config.toml & conf.d/
  │   ├── :template:config:ditty        from installed comb-ditty extensions
  │   └── :template:config:default      from shipped defaults/*.toml
  └── :template._.macro.<name>          supporting macro library (prototype metadata)

Read-only metadata & history suffixes:
  :cache                                per-layer cache metadata & lifecycle policy
  :stats                                per-layer run/render timing stats (run_ms, p50_ms, p95_ms, max_ms, runs, slow, failed)
  :history                              newest-first [{at, value}, ...] samples from SQLite
```

## Canonical Addresses and Shorthands

| Canonical Form | Shorthand | Returns | Meaning |
|---|---|---|---|
| `p:final.k` | `p.k` | value | Final resolved value (`:put > :put:persist > :eval > :comb`) |
| `p:final:put.k` | — | value | Ephemeral hard override (bypasses `:eval` and `:comb`) |
| `p:final:put:persist.k` | `p:final:persist.k` | value | Persisted hard override (bypasses `:eval` and `:comb`) |
| `p:eval.k` | *(already short)* | value | Client-evaluated value (`:memo > :memo:persist > :live`) |
| `p:eval:memo.k` | `p:memo.k` | value | Cached render of the active template |
| `p:eval:memo:persist.k` | `p:memo:persist.k` | value | Latest persisted memo record in SQLite (`comb rm` tombstones SQLite only) |
| `p:eval:live.k` | — | value | Fresh evaluation of `:template` (skips memo) |
| `p:comb.k` | *(already short)* | value | Merged daemon stage (`comb.p.k` in templates) |
| `p:comb:put.k` | `p:put.k` | value | Ephemeral user value |
| `p:comb:put:persist.k` | `p:comb:persist.k`, `p:persist.k` | value | Persisted user value |
| `p:comb:source.k` | `p:source.k` | value | Daemon Source output |
| `p:comb:source:persist.k` | `p:source:persist.k` | value | Latest persisted SQLite record on cold miss (read-only, type-uniform) |
| `p:template.k` | *(already short)* | code | Winning template string (`:put > :put:persist > :config`) |
| `p:template:put.k` | — | code | Ephemeral template override |
| `p:template:put:persist.k` | `p:template:persist.k` | code | Persisted template override |
| `p:template:config.k` | — | code | Config-defined template (`:project > :user > :ditty > :default`) |
| `p:<stage>:<layer>:history.k` | `p:history.k` | series | Newest-first `[{at, value}, ...]` pulled on demand from SQLite (default 50, read-only) |
| `p:<stage>:<layer>:stats.k` | `p:stats.k` | metadata | Run/render timing stats (`run_ms`, `max_ms`, `p50_ms`, `p95_ms`, `runs`, `slow`, `failed`, `window`, `slow_ms`) |
| `p:<stage>:<layer>:cache.k` | `p:cache.k` | metadata | Cache metadata/policy for that layer |

## Resolution Rules

1. **`:final`** checks `:final:put > :final:put:persist`. If neither is present, it evaluates `:eval`. If `:eval` produces no value (no template exists, a multi-tag template renders blank, or a rendered ancestor object lacks the requested leaf), resolution falls through to `:comb`.
2. **`:eval`** resolves `:eval:memo > :eval:memo:persist > :eval:live`. First `:template` picks the active template string (`:put > :put:persist > :config`). If `:eval:memo` is fresh and matches the active template text and input dependency hash, `:eval` returns it; otherwise `:eval:live` renders the template against `comb.*`, `env.*`, and macros.
3. **`:comb`** resolves `:comb:put > :comb:put:persist > :comb:source > :comb:source:persist`, applying any provider-level daemon `data` / `result.<field>` / `return` transform at the `:comb` boundary. `:comb:source:persist` is queried from SQLite only on a cold miss (restart, eviction, or failed initial run), keeping warm reads SQLite-free.
4. **Bare stage names** always return their own branch's resolved result (`p.k`, `p:eval.k`, `p:comb.k`, `p:template.k`).

### Forcing a Static Value Over a Templated Key

A bare `comb put foo.bar x` writes `foo:comb:put.bar`, which sits **below** `:eval` so templates can read and enrich it via `comb.foo.bar`. To bypass Jinja completely and force a static typed value:

```sh
comb put foo:final.bar 42          # ephemeral hard override (foo:final:put.bar)
comb persist foo:final.bar 42      # durable hard override (foo:final:put:persist.bar)
```

### Callee Invalidation

When a daemon Source reads another provider via `comb.<p>` (the `:comb` stage), writing or removing `:comb:put` or `:comb:put:persist` on that callee invalidates dependent callers on their next read.

## Per-Layer `:cache` Metadata & Lifecycle Tuning

`:cache` attaches as a suffix to any layer with a lifetime or cache policy:

- `p:comb:source:cache.k` — `age`, `poll`, `watch`, `decay`, Source root
- `p:comb:put:cache.k`, `p:final:put:cache.k`, `p:template:put:cache.k` — `ttl`, `written`, expiry
- `p:comb:put:persist:cache.k`, `p:final:put:persist:cache.k`, `p:template:put:persist:cache.k` — `ttl`, `written`, expiry, backing store
- `p:eval:memo:cache.k` — input dependency hash, `ttl`, cache key, `written`

Node-level metadata inheritance walks `_` up the tree (e.g. `git:comb:source:cache._.decay` → `*:comb:source:cache._.decay`, shorthand `git:cache._.decay` → `*:cache._.decay`). Configurable under `[daemon.providers.<p>.cache._]` (and writable at runtime via `comb put`):
- `watch.ttl` (default `"12m"`): Active window for watch-only Sources and memos without `ttl()`.
- `memo.lru` (default `7`, range `0`–`64`): caps per-leaf alternate memo slots (so shells alternating `$KUBECONFIG`/`$AWS_PROFILE` share memo hits).

## Run Statistics (`:stats` & `[daemon.stats]`)

Every Source run is timed automatically (last 32 runs in memory):
- `<p>:comb:source:stats.<f>` returns `{run_ms, max_ms, p50_ms, p95_ms, runs, slow, failed, window, slow_ms}` (even for a Source that has only failed).
- `<p>:stats` follows the answering layer; `<p>:eval:memo:stats` times memoised template renders.
- A `comb watch` on a `:stats` key wakes on every finished run.
- Runs slower than `slow_ms` (default `1s`) log a `WARN`. Setting `history = true` under `[daemon.stats]` (or per-Source `stats` table) persists run timings asynchronously into the `stats` store (`stats.db`), queryable via `comb history <p>:comb:source:stats.<f>` or `:stats:history`.

## Macros (`:template._.macro.*`)

Macros are supporting template code stored under `:template`'s `_` prototype namespace (not a top-level data facet):

- Provider-scoped: `tools:template._.macro.show`
- Global/shared: `*:template._.macro.format`
- Ephemeral override: `tools:template:put._.macro.show`

## Directory Cascade

Within each leaf layer (`put`, `persist`, `config`, `source`), **nearest directory wins**:
- Lookup starts at the target directory and walks upward to `~` (global).
- Globals act as defaults, never overriding a nearer directory's value.
- Cascade operates per leaf field: if `~/proj` sets `team.name` and `~` sets `team.channel`, reading `team` in `~/proj` merges both.
- Sources with `| nearest` in `return` stop upward fallback at the nearest matching `root` (used by `git` so nested repos never inherit an outer repo's branch).

## Named SQLite Persist Stores (`[daemon.persist]`)

Persistence is backed exclusively by bundled SQLite (`rusqlite`, WAL mode) under `[daemon.persist.stores.<name>]`:
- **`default`** (`~/.cache/beachcomber/persist.db`, `max_rows = 1`): single-value KV store backing `comb persist` and warm-start `| persist()`.
- **`history`** (`~/.cache/beachcomber/history.db`, `max_rows = 1000`, `max_age = "7d"`, `dedupe = true`): rolling append store for historical Sources (`battery`), memoised templates, and `comb persist --store history`.
- **`stats`** (`~/.cache/beachcomber/stats.db`, `max_rows = 2000`, `max_age = "7d"`): opt-in run-timing history store (`[daemon.stats] history = true`), written off the hot path by a dedicated batching thread.
- Unified retention: `max_rows` (`0` = unlimited), `max_age` (`ms`/`s`/`m`/`h`/`d`/`w`/`y` or `"unlimited"`), and `dedupe` (default `true`). Periodic pruning always keeps at least 1 latest non-deleted row past `max_age` (unless expired by explicit `--ttl`) so `:comb:source:persist` is never wiped.
- Point a store's `path` at `$XDG_RUNTIME_DIR` (Linux) or `/tmp`/`$TMPDIR` (macOS) for persistence across daemon restarts that clears on reboot.
