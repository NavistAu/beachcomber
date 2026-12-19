---
sidebar_position: 9
title: Keeping a Source current
---

# Keeping a Source current

## How `return` controls refresh

A Source's `return` line tells the daemon when to run it again by piping `result` through one or more schedule decorators: `poll()`, `watch()`, and `ttl()`.

To see each decorator in action, define a custom `clock` provider whose Source runs `date +%T` via `_.exec()` (which executes a shell command and returns its stdout):

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[daemon.providers.clock.sources.by_default]
data = "{{ _.exec('date +%T') | trim }}"
result.by_default = "{{ data }}"
```

Each example below adds another Source to this custom `clock` provider with the same `data` line and a different `return` line, named after what it demonstrates (for example `clock.every_2s` polls every 2 seconds).

## With no `return` line

```shell-session
$ comb get clock.by_default
05:30:10
$ comb get clock.by_default       # 3 seconds later
05:30:10
```

With no `return` line, a Source inherits the default prototype from `defaults/00-comb.toml` and refreshes every 60 seconds while queried.

## On a timer: `poll()`

Use `poll(interval, grace_runs)` when a value changes over time and should refresh on a timer:

```toml
return = "{{ result | poll('2s', 3) }}"
```

```shell-session
$ comb get clock.every_2s
05:30:13
$ comb get clock.every_2s         # 3 seconds later
05:30:15
```

The daemon re-ran the Source in the background every 2 seconds without making the query wait.

The second argument (`3`) is the unread grace window from [A value's life](./a-values-life.md): after 3 unread runs in a row, the 2-second timer decays to 4 seconds, then 8 seconds, and evicts after four decay steps. Any query resets it back to 2 seconds immediately. `comb status` shows the decay countdown:

```shell-session
$ comb status --filter provider=clock
  FIELD     VALUE     AGE   POLL  TTL
  every_2s  05:30:30  0s×0    3s  3  4s×03 (12s)
```

`3  4s×03` means 3 decay steps remain, currently polling every 4 seconds.

## When a file changes: `watch()`

Use `watch(path, ...)` when a value only changes when specific files change:

```toml
return = "{{ result | watch('~/flag') }}"
```

```shell-session
$ comb get clock.on_touch
05:30:16
$ touch ~/flag
$ comb get clock.on_touch
05:30:18
```

A relative path resolves against the Source's `root` — for example, `terraform` uses `watch('.terraform/environment')` so selecting a workspace refreshes the cached value immediately. Watching a directory such as `watch('~')` sees direct entries in that path rather than recursing through subdirectories.

## On-demand expiry: `ttl()`

When a Source is cheap to compute on demand and not worth polling in the background, use `ttl(duration)`. The daemon holds the cached value as live for `duration`, then stale for `duration` again with no background polling. Querying while stale starts a background refresh (waiting up to `budget` — 50 ms by default — before returning the held value), and after roughly twice `duration` with no queries, the entry is evicted:

```toml
return = "{{ result | ttl('5s') }}"
```

```shell-session
$ comb get clock.for_5s
05:30:18
$ comb get clock.for_5s           # 2 seconds later (live)
05:30:18
$ comb get clock.for_5s           # 12 seconds later (evicted, re-run)
05:30:30
```

## Combining `watch()` and `poll()`

`watch()` and `poll()` combine on the same `return` line: `watch('config.json') | poll('10m', 6)` refreshes immediately on file change and polls every 10 minutes as a backstop. (`ttl()` replaces `poll()`, so you use one or the other.)

Shipped providers follow the same patterns:

| Built-in key | `return` schedule | Why |
|---|---|---|
| `terraform.workspace` | `watch('.terraform/environment')` | Refreshes immediately when the workspace file changes |
| `battery.percent` | `poll('30s', 4)` | Changes gradually over time |
| `git.lines_added` | `watch('.', '!.git') \| poll('30s', 4)` | Watches working tree files (excluding `.git`) with a 30-second backstop |

A leading `!` in `watch()` excludes a path, so `watch('.', '!.git')` ignores internal git writes while watching project files.

## Handling failures, slow runs, and nested roots

Four additional decorators can be piped onto any `return` line in any order:

| Decorator | Effect | Default |
|---|---|---|
| `timeout('5s')` | Stops a run after 5 seconds and counts it as a failure | `10s` |
| `failback('1m', 3)` | After 3 consecutive failures, wait 1 minute before retrying, doubling each time (keeps the last good value) | `failback('1s', 3)` |
| `budget('100ms')` | A query hitting a stale entry waits up to 100 ms for the refresh before returning the previous value | `50ms` |
| `nearest` | Nearest root answers alone; nothing cascades from parent roots ([Projects inside projects](./your-own-provider.md#projects-inside-projects-nearest)) | off |

You can combine them freely on one `return` line:

```toml
return = '''{{ result
  | watch('~/flag')
  | poll('30s', 4)
  | timeout('5s')
  | failback('1m', 3)
  | budget('100ms') }}'''
```

### Stopping hung runs: `timeout()`

`timeout(duration)` cancels a run that takes too long and counts it as a failure:

```toml
[daemon.providers.clock.sources.slow]
data = "{{ _.exec('sleep 3; date +%T') | trim }}"
result.slow = "{{ data }}"
return = "{{ result | poll('2s', 30) | timeout('1s') }}"
```

```shell-session
$ comb status --filter provider=clock
  FIELD  VALUE               AGE  POLL  TTL
  slow   timed out after 1s    -    0s  ⚠ #05
```

### Backing off on errors: `failback()` \{#when-a-run-fails-failback\}

When a Source fails — either because a command exits non-zero or because it hits `timeout()` — the daemon keeps the last good value and retries on the next tick. `failback(wait, count)` backs off exponentially after `count` consecutive failures:

Unlike normal poll decay (which slows down an idle Source that nobody is querying), `failback()` slows down retries on an actively queried Source that keeps failing, so a broken command or unreachable API does not hammer the system.

```toml
[daemon.providers.clock.sources.flaky]
data = "{{ _.exec('test -e ~/broken && exit 1; date +%T') | trim }}"
result.flaky = "{{ data }}"
return = "{{ result | poll('2s', 30) | failback('10s', 2) }}"
```

```shell-session
$ comb get clock.flaky
06:05:59
$ touch ~/broken
$ comb get clock.flaky            # 7 seconds later
06:05:59
$ comb status --filter provider=clock
  FIELD  VALUE     AGE   POLL  TTL
  flaky  06:05:59  9s×0    5s  ⚠ #02
```

`⚠ #02` indicates two consecutive failures, while `POLL` counts down to the next retry 10 seconds after the second failure.

### Controlling query wait time: `budget()`

When a query hits a stale entry, the daemon starts a refresh and waits up to `budget` for it to finish. If it finishes in time, the query gets the fresh value; otherwise it returns the previous value immediately while the refresh finishes in the background:

```toml
[daemon.providers.clock.sources.hasty]
data = "{{ _.exec('sleep 0.5; date +%T') | trim }}"
result.hasty = "{{ data }}"
return = "{{ result | ttl('4s') }}"

[daemon.providers.clock.sources.patient]
data = "{{ _.exec('sleep 0.5; date +%T') | trim }}"
result.patient = "{{ data }}"
return = "{{ result | ttl('4s') | budget('1s') }}"
```

Query both, wait 5 seconds so both expire, and query again:

```shell-session
$ comb get clock.hasty            # at 06:08:15 (50 ms default budget)
06:08:10
$ comb get clock.patient          # at 06:08:21 (1 s budget)
06:08:21
```

Prompts want a short budget so they return immediately even if a value is a few seconds old.

:::tip
When overriding a single decorator on a shipped Source or prototype, pipe through `| super` (for example `return = "{{ result | poll('10s', 4) | super }}"`) to inherit the remaining decorators from the prototype's `return` line.
:::

**Next:** [Caching template products](./cache.md)
