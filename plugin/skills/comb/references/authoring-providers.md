# Authoring Providers, Sources, Templates & `.comb.toml`

## Daemon Sources vs. Client Templates

- **Daemon Sources** (`[daemon.providers.<p>.sources.<s>]`): run in the daemon, cache results in `:comb:source`, and are shared across all shells/clients. Put slow work here (commands, HTTP, SQL, file parsing).
- **Client Templates** (`[client.providers.<p>]`): render on the client in `:eval` over `comb.*` and `env.*`. Keep them fast (formatting, combining fields, reading caller env vars).

## Anatomy of a Daemon Source

A Source table has four fixed keys (any other key is an error):

```toml
# ~/.config/beachcomber/conf.d/pkg.toml
[daemon.providers.pkg.sources.main]
root = "{{ _.lup('package.json') | dirname }}"
data = "{{ 'package.json' | read | fromjson }}"
result.name = "{{ data.name }}"
result.version = "{{ data.version }}"
return = "{{ result | watch('package.json') | nearest }}"
```

| Key | Required | Purpose |
|---|---|---|
| `root` | no | Directory the values belong to (e.g. `_.lup(...) \| dirname`). Omit for global (`~`). Avoid slow calls in `root` — it runs per new directory. |
| `data` | yes | Runs once per refresh; holds `_.exec()`, `_.url()`, `_.sql()`, or file reads. |
| `result` / `result.<field>` | yes | Extracts fields from `data` (can also read daemon state via `comb.<p>`). `result = "{{ data }}"` exposes all keys of a JSON object; `result.<k>` picks individual fields. |
| `return` | no | Freshness, decay, resilience, and cascade policy. Defaults to `poll('60s')` while read. |

Sources can read other daemon values via `comb.<p>.<k>` (or `<p>.<k>`). They cannot read client-only templates (such as `aws.profile`); `comb check config` warns if a Source references a template-only key.

### Provider-Level Composition (`data` & `result.<field>`)

To combine multiple Sources on a provider (replacing the removed provider-level `| super`), set provider-level `data` and per-field `result.<field>` lines on `[daemon.providers.<p>]` — `result.<field>` merges automatically onto `data`:

```toml
[daemon.providers.myprov]
data = "{{ _.merge(sources) }}"
result.summary = "{{ data.a }}/{{ data.b }}"
```
*(Source-level `return` still supports `| super`.)*

## Freshness, Decay & Resilience Filters (`return`)

Combine filters in any order on `return`:

| Filter | Meaning |
|---|---|
| `watch('path', '!ignore')` | Re-run when file/dir changes. Relative paths are relative to `root`. |
| `poll('30s', 4)` | Re-run every `30s`; after `4` unread runs, double the interval (decay) until evicted. Any read resets the interval. |
| `ttl('5s')` | On-demand expiry (no background polling): live for `5s`, stale (still served while refreshing in background) for another `5s`, then evicted. Do not combine with `poll()`. |
| `failback('1m', 3)` | After `3` consecutive failures, wait `1m` (doubling each failure) while keeping the last good answer. |
| `timeout('5s')` | Abort a run after `5s` and count it as a failure (default `10s`). |
| `budget('100ms')` | Max time a stale read waits for a refresh before returning the held value (default `50ms`). |
| `nearest` | Stop upward directory cascade at the nearest matching `root`. |

## Daemon-Only Functions (`_.exec`, `_.url`, `_.sql`, `_.secret`)

### Commands: `_.exec(...)` & `_.execa(...)`

```toml
[daemon.providers.docker_ctx.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/docker-context.sh') | fromjson }}"
result = "{{ data }}"
return = "{{ result | poll('30s') }}"
```
Parse stdout with `| fromjson` (use `fromjson(strict=false)` to treat bad JSON as absent with a warning), `| fromini`, `| fromtoml`, `| fromyaml`, or `| trim`. Use `_.execa(...)` when you need `{stdout, stderr, exit_code, signal}` without failing on non-zero exit.

### HTTP APIs: `_.url(address, method='GET', headers={}, body=none, timeout='10s', rate=, jitter=, strict=true)`

```toml
[daemon.providers.github.sources.notifications]
data = '''{{ _.url('https://api.github.com/notifications',
  headers={'Authorization': 'Bearer ' ~ _.secret('token')},
  rate='1/s', jitter='200ms', strict=false) | fromjson }}'''
result.count = "{{ data | length }}"
return = "{{ result | poll('60s') | failback('1m', 3) }}"
```
- `[daemon.http]` sets process-wide `rate` and `jitter` defaults; per-call `rate=` (`N/s`, `N/m`, `N/h`, or duration) and `jitter=` pace requests per host.
- `strict=false` returns `undefined` on network errors or non-2xx responses instead of aborting the Source render.

### Read-Only SQL: `_.sql(dsn, query, params=[], opts={})`

Compiled-in drivers for `sqlite://`, `postgres://`, and `mysql://` (MySQL/MariaDB). Strictly read-only at the driver/transaction level; returns a JSON list of row objects. Always use `?` placeholders with `params` (rewritten to `$1, $2` for Postgres):

```toml
[daemon.providers.jobs.sources.queue]
data = "{{ _.sql(_.secret('dsn'), 'SELECT state, count(*) AS n FROM jobs WHERE env = ? GROUP BY state', ['prod']) }}"
result.rows = "{{ data }}"
return = "{{ result | poll('30s') }}"
```
For local SQLite databases, pair `_.sql('sqlite:///path/to/db.sqlite', ...)` with `watch('/path/to/db.sqlite')` (and `-wal`) instead of polling. `opts` accepts `timeout` (default `3s`) and `max_rows` (default `500`). To query a named persist store directly (read-only), pass `"store:<name>"` as the DSN (e.g. `_.sql('store:history', ...)`).

### Persisting Sources, Memos & Historical Queries (`| persist(...)`, `_.history(...)`)

- **Source persistence:** Pipe individual `result.<field>` expressions through `| persist(store?, max_rows?, max_age?, dedupe?)` (e.g. `result.percent = "{{ data.percent | persist('history', max_age='10y', max_rows=0) }}"`), or set `persist = true | "<store>"` / `[daemon.providers.<p>.sources.<s>.persist]` (`store`, `max_rows`, `max_age`, `dedupe`, `fields`, `exclude`).
- **Memo persistence & composable pseudo-rollups:** Combine `| cache(...) | persist(...)` on client templates (`persist()` requires `cache()`). Place a stable gate before `_.history(...)` so warm reads never touch SQLite:
  ```toml
  template.stars_delta_1d = "{%- set _gate = 'github.stars_delta_1d' | ttl('24h') | cache() | persist('history', max_rows=365, max_age='1y', dedupe=false) -%}{{ _.history('github.stars', since='24h') | delta }}"
  ```
- **Querying & aggregating history:** `_.history(key, limit=50, since=none, until=none, store=none, layer=none)` returns newest-first `[{at, value}, ...]`. Pipe into series filters `values` (feeds `_.spark()`), `avg`, `delta`, or `rate(per='1h')`.

### Formatting, Randomness & Rounding Helpers

- **`fmt` filter:** `v | fmt(template)` formats `v` only when truthy (replacing `{}` with `v`, or returning `template` as-is if it has no `{}` — e.g. `git.dirty | fmt('*')`); absent/falsy gives undefined.
- **`truncate(width, middle=true)`:** truncates from the middle when `middle=true` (keeping both ends of long paths/branches visible).
- **`_.rand()`, `choice`, `floor`, `ceil`:** `_.rand()` is a float in `[0, 1)`; `_.rand(lo, hi)` with two ints is inclusive (`_.rand(1, 6)`), with floats `[lo, hi)`. `seq | choice` picks one item. Both are clock-tier (client templates, Source lines, `enabled` checks; never provider lines) — memoise with `| ttl('1h') | cache()` to hold a draw. `n | floor` and `n | ceil` round floats to 64-bit ints.
- **`_.exit(code)` / `<cond> | exit(code=0)`:** valid **only** inside `comb watch --until` templates; fails with a clear error everywhere else.

### Scoped Secrets: `_.secret('<name>')`

Never hardcode credentials in TOML or rely on `[daemon] env_file` for secrets. `_.secret(name)` resolves credentials scoped strictly to `(provider, source, name)` then `(provider, *, name)`:
- Never stored in `:comb`/`:eval` caches or disk persistence (`persist.db`/`history.db`).
- Never placed in `std::env` or inherited by `_.exec()` subprocesses.
- Automatically redacted from daemon logs, error messages, and `comb get -vv`.
- Configured under `[daemon.secrets]` using one of four backends:
  - `env`: harvests `COMB_SECRET_<PROVIDER>[_<SOURCE>]_<NAME>` at startup and scrubs them from `std::env`.
  - `file`: `0600`-enforced `KEY=VALUE` file (reloaded automatically on config reload without restarting the daemon).
  - `shuhi`: delegates vault/password-manager resolution (`op://`, Vault, SOPS) to a named `shuhi` set.
  - `cmd`: invokes an external command for `(provider, source, name)` and reads stdout into memory.

## Client Templates & Macros

```toml
[client.providers.prompt]
template.git = "{{ git.branch }}{{ git.dirty | fmt('*') }}"
```
- Single-tag templates (`{{ git.ahead + git.behind }}`) preserve their JSON type.
- Multi-tag templates render to strings; if the rendered output is blank, the key is treated as absent and falls through to `:comb`.
- Macros live under `:template._.macro.*` (provider-scoped `tools:template._.macro.show` or global `*:template._.macro.format`).

## Project-Local `.comb.toml` & Trust

A `.comb.toml` in any directory configures `[client.providers.*]` and `[daemon.providers.<p>.sources.<s>]` for that directory and below (nearest file wins; watched automatically).
- **Safe reads work untrusted:** providers, `env`, `_.read`, `_.lup`, `_.glob`, `which`, `pgrep`, local `'port' | listening`.
- **Acting calls require explicit user trust:** `_.exec()`, `_.execa()`, `_.url()`, `_.plugin()`, `_.secret()`, `_.sql()`, writing to persist stores, and remote `'host:port' | listening` fail until the user runs `comb trust <path>` (or `comb trust --all`).
- Always validate edits with `comb check config` (the daemon watches config files and reloads automatically).
