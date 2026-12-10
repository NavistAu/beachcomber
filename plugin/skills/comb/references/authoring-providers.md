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
| `result` / `result.<field>` | yes | Extracts fields from `data`. `result = "{{ data }}"` exposes all keys of a JSON object; `result.<k>` picks individual fields. |
| `return` | no | Freshness, decay, resilience, and cascade policy. Defaults to `poll('60s')` while read. |

Sources can read other daemon values via `comb.<p>.<k>` (or `<p>.<k>`). They cannot read client-only templates (such as `aws.profile`); `comb check config` warns if a Source references a template-only key.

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

### Commands: `_.exec(...)`

```toml
[daemon.providers.docker_ctx.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/docker-context.sh') | fromjson }}"
result = "{{ data }}"
return = "{{ result | poll('30s') }}"
```
Parse stdout with `| fromjson`, `| fromini`, or `| trim`.

### HTTP APIs: `_.url(address, method='GET', headers={}, body=none, timeout='10s')`

```toml
[daemon.providers.github.sources.notifications]
data = '''{{ _.url('https://api.github.com/notifications',
  headers={'Authorization': 'Bearer ' ~ _.secret('token')}) | fromjson }}'''
result.count = "{{ data | length }}"
return = "{{ result | poll('60s') | failback('1m', 3) }}"
```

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

### Randomness and rounding (`_.rand()`, `choice`, `floor`, `ceil`)

- `_.rand()` is a float in `[0, 1)`; `_.rand(lo, hi)` with two ints is an int in `[lo, hi]` inclusive (`_.rand(1, 6)` is a die), with a float bound a float in `[lo, hi)`. `seq | choice` picks one member of a list or one character of a string. Not cryptographic.
- `rand` and `choice` are clock-tier: client templates, Source lines and `enabled` checks, never a provider's lines. For a draw that holds, memoise it: `['yes', 'no', 'maybe'] | ttl('1h') | cache() | choice` keeps one answer for the hour, shared across terminals; `comb refresh <p>` draws again.
- `n | floor` / `n | ceil` round a float to an int (an int passes through); NaN, infinity or a value beyond 64 bits is an error.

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
template.git = "{{ git.branch }}{% if git.dirty %}*{% endif %}"
```
- Single-tag templates (`{{ git.ahead + git.behind }}`) preserve their JSON type.
- Multi-tag templates render to strings; if the rendered output is blank, the key is treated as absent and falls through to `:comb`.
- Macros live under `:template._.macro.*` (provider-scoped `tools:template._.macro.show` or global `*:template._.macro.format`).

## Project-Local `.comb.toml` & Trust

A `.comb.toml` in any directory configures `[client.providers.*]` and `[daemon.providers.<p>.sources.<s>]` for that directory and below (nearest file wins; watched automatically).
- **Safe reads work untrusted:** providers, `env`, `_.read`, `_.lup`, `_.glob`, `which`, `pgrep`, local `'port' | listening`.
- **Acting calls require explicit user trust:** `_.exec()`, `_.execa()`, `_.url()`, `_.plugin()`, `_.secret()`, `_.sql()`, writing to persist stores, and remote `'host:port' | listening` fail until the user runs `comb trust <path>`.
- Always validate edits with `comb check config` (the daemon watches config files and reloads automatically).
