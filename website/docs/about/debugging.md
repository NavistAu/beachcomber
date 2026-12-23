---
sidebar_position: 3
title: Debugging
---

# Debugging

## Log file

The daemon writes structured JSON Lines (JSONL) logs to `~/.local/state/beachcomber/daemon.log` (XDG state home). Both the foreground and background (socket-activated) daemon use this file. Logs are appended across restarts, with one JSON object per line (`timestamp`, `level`, `target`, `fields`).

```sh
# Pretty-print and follow daemon logs and state events with comb tail
comb tail -f

# Or inspect raw JSONL lines directly
tail -f ~/.local/state/beachcomber/daemon.log
```

## Tailing logs and live events with `comb tail`

`comb tail` merges historical and live `daemon.log` entries with live daemon state, lifecycle, and stats events into a single chronological timeline. It ships as an official ditty (`comb/tail`): running `comb tail` for the first time prompts to install it automatically (or install explicitly with `comb ditty add comb/tail`).

```sh
comb tail                         # last 100 matching entries (exits like tail)
comb tail -f                      # stream live logs and state changes
comb tail --ui                    # fullscreen interactive TUI (implies --follow)
comb tail git                     # filter to the git provider
comb tail git@~/ws/my-repo        # scope by provider and path
comb tail --logs --level warn     # daemon logs only, warn and error
comb tail --events --since 5m     # state/lifecycle events from the last 5 minutes
comb tail --json -f               # normalized NDJSON stream for scripting
comb tail -a                      # include hidden noise (provider=_ and kind=stats)
```

In `--ui` mode, use `/` to edit the live filter, `1`/`2`/`3`/`4` to toggle Logs/Writes/Lifecycle/Stats, `a` to toggle all kinds plus `_`, `Space`/`G` to pause/resume live updates, `g` to jump to top, `Enter`/`d` to toggle the detail drawer, `J`/`K` (or `Shift+Down`/`Shift+Up`) to scroll detail, `l` to cycle the minimum log level, `c` to clear, `?` for help, and `q` to quit.

Defaults can be configured passively under `[ditty.tail]` (surfaced at runtime as `_.ditty.tail`, without auto-starting the daemon) or via `COMB_TAIL_*` environment variables (`COMB_TAIL_LINES`, `COMB_TAIL_LEVEL`, `COMB_TAIL_MAX_SCAN_BYTES`, `COMB_TAIL_MAX_TUI_ENTRIES`, `COMB_TAIL_GLOBAL_LOGS`).

## Changing the log level

The default log level is `info`. To enable debug logging, set `log_level` in your config:

```toml
# ~/.config/beachcomber/config.toml
[daemon]
log_level = "debug"
```

Valid levels: `trace`, `debug`, `info`, `warn`, `error`.

You can also override it at runtime using the `RUST_LOG` environment variable when running the daemon in the foreground (see below).

## Running the daemon in the foreground

The easiest way to watch what the daemon is doing is to run it interactively. Stop any running background instance first, then start it yourself:

```sh
# Stop the background daemon
comb kill

# Run in foreground with debug logging
RUST_LOG=debug comb d

# Or use a custom socket to avoid interfering with your running setup
comb d --socket /tmp/beachcomber-debug.sock
```

Logs print directly to your terminal. Press Ctrl+C to shut down.

## Checking active state with `comb s` and `comb check`

`comb s` shows warm cache entries as a table — one row per provider field. The `TTL` column shows each entry's lifecycle position and how close it is to eviction:

```sh
$ comb s
  PROVIDER  FIELD    SOURCE          VALUE    PATH     AGE   RUN   POLL  TTL
  battery   percent  source(state)   87       ~       2s×0   4ms    27s  ★  30s×04 (2m)
  git       branch   source(head)    main     ~/repo    2s   1ms      -  ★               ∙
  git       dirty    source(status)  true     ~/repo  2s×0  18ms    57s  ★  60s×02 (2m)  ∙
  hostname  short    source(host)    artemis  ~       2s×0   1ms  9m57s  ★ 600s×06 (1h)

# Filter to entries currently in decay
comb s --filter=lifecycle=decay1
comb s --filter=lifecycle=decay2

# Run as a live diagnostic view — keeps colour even under watch(1)
watch -c comb status
```

`★` means Active (healthy, polling at base rate). `3`/`2`/`1`/`0` are the decay countdown — `0` is the last decay step: the entry is evicted when that step's window (interval × 2^depth × count) ends. `∙` means the entry watches its files while it is Active (a decaying one has dropped its watches, and a read checks its files instead). `⚠` replaces `★` when the provider is in failure-suppress.

For daemon internals, use `comb check` subjects:

```sh
comb check daemon     # pid, version, uptime, request counts, active watchers
comb check watches    # paths watched for changes: registering, active (or through a parent until the path exists), or failed
comb check lifecycle  # keys in the decay/eviction sequence
comb check timers     # active poll timers and when they last ran
comb check demand     # demand-tracked keys and last-query times
comb check providers  # provider health and failure-suppress state
```

## Finding a slow Source

comb times every Source run, so a slow prompt can be traced to the Source behind it.

```sh
comb s                                   # the RUN column: last run, and p95 beside it when more than double
comb get git:comb:source:stats.branch    # run_ms, p50_ms, p95_ms, max_ms, runs, slow, failed, slow_ms
comb history git:comb:source:stats.branch --since 1d   # every run in the last day
```

- `RUN` is in the warning colour when the last run was slow. `comb inspect` shows the same column.
- `<p>:comb:source:stats.<f>` answers for the Source that owns `<f>`, even one that has only ever failed.
- A run longer than `slow_ms` (default `1s`) logs a `WARN` in the daemon log, `Source 'git.status' took 6.1s (slow_ms 1s)`; a Source that is always slow logs once, then counts repeats. Raise `slow_ms` for a Source that is meant to be slow, with a [`stats` table](../reference/configuration-reference.mdx#daemonstats).
- The history is what finds the run that was slow at 3am. It is off by default: set `[daemon.stats] history = true` (or `history = true` in one Source's `stats` table) to keep run times. Samples are stored in the daemon's local stats history database (`stats`, retaining 7 days / 2000 rows per Source by default); `comb check daemon` shows `stats_dropped` when samples were lost.
- A Source that `comb get` evaluates in-process (a pure-file one) never reaches the daemon and has no stats.

## Killing and restarting the daemon

The daemon will restart automatically the next time any client queries it (socket activation). To force a restart, use the built-in `kill` command:

```sh
comb kill                # graceful SIGTERM, waits up to 5s for shutdown
comb kill --timeout 30   # wait up to 30s instead

# The daemon restarts automatically on next query
# comb g returns plain text by default. g = get, no suffix needed.
comb g hostname.short
```

`comb kill` asks the daemon for its pid over the socket, so it works even if the pid file is stale or missing.

## Common issues

**Daemon never starts / connection refused**

The daemon socket lives at `/tmp/beachcomber-<uid>/sock` (unless overridden via config or `BEACHCOMBER_SOCKET`). Check that the socket exists:

```sh
ls -la /tmp/beachcomber-$(id -u)/
```

If the socket is missing, run `comb d` in the foreground to see why it failed to start.

**Watch-driven entries never refresh on file changes**

At startup the daemon self-tests whether kernel filesystem events (FSEvents / inotify) actually deliver. When they don't, provider file-watching falls back to a 1s polling scan — correct, just slower. Check which backend is live:

```sh
comb check daemon     # PASS "watch backend: native fs events", or WARN "polling"
```

`comb s` also prints a stderr warning when the backend is degraded. A polling fallback usually means the environment suppresses kernel events (some sandboxes and containers) or `fseventsd` is unhealthy on the host.

**Multiple `comb daemon` processes**

At most one daemon per user is intended. The daemon on the default socket reaps orphaned daemons (reparented to PID 1, on sockets no client resolves) at startup and hourly, so strays remove themselves within the hour. Persistent strays usually mean a long-lived old client — a `comb watch` in a tmux status bar or prompt from before an upgrade — is respawning a daemon on an old socket path; restart that client. Deliberate side daemons are exempt while attended (foreground under a shell) or when started with `--no-reap`.

**Provider always returns stale/empty data**

Check whether the provider is in failure-suppress (failure backoff):

```sh
comb check lifecycle
# Look for the provider in the decay/failure list; also check the daemon log for "suppressed due to failure backoff"
```

Run the provider directly to check for errors:

```sh
# For git, run from inside a repo
comb g git .
tail -20 ~/.local/state/beachcomber/daemon.log
```

**High CPU or unexpected provider executions**

Enable debug logging and watch the log file. Look for repeated `Executed provider` lines:

```sh
RUST_LOG=debug comb d 2>&1 | grep 'Executed provider'
```

If a provider is executing too frequently, check whether a filesystem watcher is triggering on a high-churn path (e.g., a build output directory). Run `comb check watches` to see which paths are being watched.

**Log file grows too large**

Logs are appended indefinitely. Rotate manually or add a logrotate rule:

```sh
# Truncate manually
: > ~/.local/state/beachcomber/daemon.log

# Or set a higher log level to reduce volume
# In ~/.config/beachcomber/config.toml:
# [daemon]
# log_level = "warn"
```
