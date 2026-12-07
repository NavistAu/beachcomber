<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
  <img src="docs/assets/hero-light.svg" alt="beachcomber: faster prompts, less load. On the left, without comb, every prompt, status bar, editor and agent runs git, battery, network, kube and load commands itself, many copies at once. On the right, comb runs each command once and every tool reads the cached answer from it. Counters under each side tally answers, processes spawned and time spent waiting." width="100%">
</picture>

<!-- LuaRocks: the module is meant to live under navist; move this badge once it is published there -->
<p align="center">
  <a href="https://github.com/NavistAu/beachcomber/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/NavistAu/beachcomber/ci.yml?branch=develop&amp;label=CI"></a>
  <a href="https://github.com/NavistAu/beachcomber/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/NavistAu/beachcomber"></a>
  <a href="https://crates.io/crates/beachcomber"><img alt="crates.io" src="https://img.shields.io/crates/v/beachcomber"></a>
  <a href="https://github.com/NavistAu/homebrew-tap"><img alt="Homebrew" src="https://img.shields.io/badge/homebrew-navistau%2Ftap-blue"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/NavistAu/beachcomber"></a>
  <br>
  <a href="https://www.npmjs.com/package/libbeachcomber"><img alt="npm" src="https://img.shields.io/npm/v/libbeachcomber?label=npm"></a>
  <a href="https://pypi.org/project/libbeachcomber/"><img alt="PyPI" src="https://img.shields.io/pypi/v/libbeachcomber"></a>
  <a href="https://rubygems.org/gems/libbeachcomber"><img alt="RubyGems" src="https://img.shields.io/gem/v/libbeachcomber"></a>
  <a href="https://luarocks.org/modules/jhogendorn/libbeachcomber"><img alt="LuaRocks" src="https://img.shields.io/luarocks/v/jhogendorn/libbeachcomber"></a>
  <a href="https://pkg.go.dev/github.com/NavistAu/beachcomber/sdks/go"><img alt="Go Reference" src="https://pkg.go.dev/badge/github.com/NavistAu/beachcomber/sdks/go.svg"></a>
</p>

beachcomber is a daemon, `comb`, that works out your shell's state (git status, battery, network, kube context,
tool versions, and anything you define) and keeps it cached. It runs a command again when a file it depends on
changes or its poll timer fires. Prompts, [tmux](https://github.com/tmux/tmux) status bars, editors and scripts read from that cache over
a Unix socket instead of each running the same commands for themselves: one watcher and one run per change, however
many shells are open. macOS and Linux.

How you read it, and what a read costs:

- **Rust client** (`libbeachcomber`) on a persistent session: about 36 µs.
- **SDKs for C, Go, Lua, Node.js, Python and Ruby**, sessions over the same client through its C ABI: about 36 µs
  from C, 39 µs from Python.
- **`comb` CLI**, for shell scripts and prompts: about 4.4 ms, most of it starting the process.
- **`comb` from your shell after `comb init zsh`** (or `bash`, `fish`): about 0.2 ms from zsh, 0.25 ms from bash and
  0.5 ms from fish, with no process ([Faster shell calls](website/docs/integrations/fast-shell.md)).

Measured on an Apple M2 Max MacBook Pro (12 cores, 32 GB, arm64): the median of three rounds of 5,000 reads of `git.branch` in a repository on one kept-open
connection to a warm daemon, at a 1-minute load of 3.6–4.1
([how](website/docs/internals/performance.md#round-5-the-warm-read)). The CLI and shell figures: 20 runs of 500 calls,
at a load of 4.5–6 ([how](website/docs/internals/performance.md#a-read-from-a-shell-without-a-process)).

<img src="docs/assets/demo.gif" alt="Terminal: comb g reads git.branch, then several git fields at once; comb e renders a prompt segment from git and battery; hyperfine times that segment against running git status and pmset, with comments on what the timings include." width="100%">

<sub>Recorded with <a href="https://github.com/charmbracelet/vhs">vhs</a> from <a href="docs/assets/demo.tape"><code>docs/assets/demo.tape</code></a>.</sub>

---

## The Problem

Picture your typical development machine. You have 30 terminal shells open — [tmux](https://github.com/tmux/tmux), [iTerm](https://iterm2.com) tabs, nested sessions. Each one is running [powerlevel10k](https://github.com/romkatv/powerlevel10k) with [gitstatus](https://github.com/romkatv/gitstatus) enabled.

**That's 30 gitstatusd daemons.** Each one spawns a thread pool of up to `min(32, 2 × NUM_CPUS)` threads. On a 16-core machine, that's 960 threads — all independently watching overlapping filesystem trees, all independently computing the same answer to "what branch am I on?"

Now look at your tmux status bar. If you're using a common config like [gpakosz/.tmux](https://github.com/gpakosz/.tmux), it forks a shell process for every pane to collect battery, hostname, and git data. Every 10 seconds. 50 panes × 10 data points = **500 shell forks every 10 seconds.** Your laptop is burning CPU to spawn processes that each run for 5ms and return the same answer they returned 10 seconds ago.

Meanwhile, `fseventsd` is pegging a CPU core dispatching the same filesystem change event to 30 independent FSEvents registrations — one per gitstatusd instance — all watching the same `.git` directory.

Every shell, every editor plugin, every status bar, every prompt framework is independently asking the same questions about the same files with no coordination whatsoever.

**beachcomber** is a single daemon that watches directories, computes shell state, and caches it. Every consumer — prompts, tmux, editors, scripts — reads from the same cache via a Unix socket. One watcher. One computation. Infinite readers.

---

## The Numbers

| Operation | Latency |
|---|---|
| Cache read (global key) | **157 ns** |
| Raw socket `get`, kept-open connection: global key / `git.branch` at a path | **12 µs** / 34 µs |
| Rust `Session` read of `git.branch` at a path | **36 µs** |
| The same read through the C ABI / the Python SDK | 36 µs / 39 µs |
| `comb get git.branch` as a process (`comb --version` alone: 3.5 ms) | 4.4 ms |
| `comb get git.branch` from zsh after `comb init zsh` | **0.19 ms** |
| A full `git` refresh on this repository: 10 `git` processes, nothing else | **about 150 ms** |
| Throughput (10 concurrent clients) | **45,000 req/sec** |

The rows from the raw socket to `comb init` are measured on the Apple M2 Max MacBook Pro (12 cores, 32 GB, arm64) (method above). The cache read, the refresh and the throughput are older figures from `cargo bench` and have not been re-measured on it.

**Real-world impact:**

| Scenario | Without beachcomber | With beachcomber | Improvement |
|---|---|---|---|
| [zsh](https://www.zsh.org) prompt (3 reads) | a `git` process each | **about 0.55 ms** (3 `comb_into` reads of 0.18 ms, after `comb init zsh`) | no processes |
| [tmux](https://github.com/tmux/tmux) status (100 panes, 10s refresh) | ~2.5s CPU (500 shell forks) | **about 17 ms** (500 raw socket reads of 34 µs) | 333x fewer forks |
| fseventsd dispatch load | N watchers × N events | 1 watcher, shared | Linear reduction |

---

## Quick Look

```
$ comb g git.branch .          # g = get, text is the default format
main

$ comb g hostname.short
Project2501

$ comb g battery.percent
85

$ comb g.s git .                # .s = shell format: key='value' lines, quoted for eval
ahead='0'
behind='0'
branch='main'
branch_default='main'
branch_parent='main'
commit='36b2704'
commit_summary='init'
conflicted='0'
detached='false'
dirty='true'
…                               # one line per field, sorted — 30 in all

$ comb g git .                   # default: text — an aligned tree, unquoted (nesting hangs under its key)
ahead           0
behind          0
branch          main
branch_default  main
branch_parent   main
commit          36b2704
commit_summary  init
conflicted      0
detached        false
dirty           true
…

$ comb g.j git .                 # .j = JSON: the bare value, no envelope (age is in git:cache.branch)
{
  "ahead": 0,
  "behind": 0,
  "branch": "main",
  "branch_default": "main",
  "branch_parent": "main",
  "commit": "36b2704",
  "commit_summary": "init",
  "conflicted": 0,
  "detached": false,
  "dirty": true,
  …
}

$ comb s                         # status: one row per warm cache entry
  PROVIDER  FIELD    SOURCE          VALUE    PATH     AGE   POLL  TTL
  battery   percent  source(state)   87       ~       2s×0    27s  ★  30s×04 (2m)
  git       branch   source(head)    main     ~/repo    2s      -  ★               ∙
  git       dirty    source(status)  true     ~/repo  2s×0    57s  ★  60s×02 (2m)  ∙
  hostname  short    source(host)    artemis  ~       2s×0  9m57s  ★ 600s×06 (1h)
```

All commands use single-letter shorthands (`g` get, `s` status, `w` watch, `p` put, `r` refresh, `e` eval, `i` init, `c` check, `d` daemon, `k` kill). Format suffixes (`.s` shell, `.t` tsv, `.T` TSV+header, `.f` template, `.c` csv, `.C` CSV+header, `.j` json) replace the `-f` flag. Text is the default — `comb g` and `comb g git.branch .` both return plain text. Long forms always work too: `comb get git.branch . -f text` is the same as `comb g git.branch .`

---

## Table of Contents

- [Quick Start](#quick-start)
- [How It Works](#how-it-works)
- [CLI Reference](#cli-reference)
- [Configuration Reference](#configuration-reference)
- [Shipped Providers Reference](#shipped-providers-reference)
- [Consumer Integration](#consumer-integration)
- [Shell Fallback & Integration Scripts](#shell-fallback--integration-scripts)
- [Client SDKs](#client-sdks)
- [Custom Providers Guide](#custom-providers-guide)
- [Debugging](#debugging)
- [Protocol Reference](#protocol-reference)
- [Alternatives and Prior Art](#alternatives-and-prior-art)
- [FAQ](#faq)
- [Contributing](#contributing)

---

## Quick Start

### Install

```sh
# Homebrew (macOS)
brew install navistau/tap/beachcomber

# npm
npm install -g beachcomber

# pip
pip install beachcomber

# Cargo (Rust toolchain required)
cargo install beachcomber
```

The npm and pip packages download the correct pre-built binary for your platform from GitHub Releases. You can also use `npx beachcomber`, `uvx beachcomber`, or `uv tool install beachcomber`.

#### Debian/Ubuntu

Download the `.deb` from the [latest release](https://github.com/NavistAu/beachcomber/releases/latest):

```sh
curl -LO https://github.com/NavistAu/beachcomber/releases/latest/download/beachcomber_0.11.0-1_amd64.deb
sudo dpkg -i beachcomber_0.11.0-1_amd64.deb
```

```sh
# ARM64
curl -LO https://github.com/NavistAu/beachcomber/releases/latest/download/beachcomber_0.11.0-1_arm64.deb
sudo dpkg -i beachcomber_0.11.0-1_arm64.deb
```

#### Fedora/RHEL

Download the `.rpm` from the [latest release](https://github.com/NavistAu/beachcomber/releases/latest):

```sh
curl -LO https://github.com/NavistAu/beachcomber/releases/latest/download/beachcomber-0.11.0-1.x86_64.rpm
sudo dnf install ./beachcomber-0.11.0-1.x86_64.rpm
```

```sh
# ARM64
curl -LO https://github.com/NavistAu/beachcomber/releases/latest/download/beachcomber-0.11.0-1.aarch64.rpm
sudo dnf install ./beachcomber-0.11.0-1.aarch64.rpm
```

#### Arch Linux (AUR)

```sh
# From source
yay -S beachcomber

# Prebuilt binary
yay -S beachcomber-bin
```

#### Nix

```sh
nix run github:NavistAu/beachcomber
```

#### Pre-built binaries

Pre-built binaries are available on the [GitHub Releases](https://github.com/NavistAu/beachcomber/releases) page for the following targets:

- `aarch64-apple-darwin` (macOS, Apple Silicon)
- `x86_64-apple-darwin` (macOS, Intel)
- `x86_64-unknown-linux-gnu` (Linux, glibc)
- `x86_64-unknown-linux-musl` (Linux, musl/static)
- `aarch64-unknown-linux-gnu` (Linux ARM64, glibc)

### Verify

The daemon starts automatically on first use — no setup required.

```sh
# Query your current git branch (run from inside a git repo)
comb g git.branch .

# Query battery
comb g battery.percent

# Check daemon status
comb s
```

That's it. The daemon started in the background when you ran that first query.

### Try it in your prompt

```sh
# Add to ~/.zshrc
precmd() {
    PS1="%F{blue}$(comb g git.branch . 2>/dev/null)%f %# "
}
```

Source your `.zshrc` and open a few more shells. Then run `comb s` — you'll see the cache entry being shared across all shells, with a single filesystem watcher covering all of them.

---

---

## How It Works

beachcomber is a single async daemon that:

1. Serves queries from consumers (prompts, status bars, editors) via a Unix socket
2. Watches filesystem directories using native FSEvents (macOS) or inotify (Linux)
3. Executes providers when files change or poll timers fire — not on every query
4. Caches results in a shared in-memory map (157ns reads)
5. Returns cached data instantly to any number of concurrent readers

The daemon is socket-activated: it starts automatically when any client connects, and stays resident unless `[daemon] idle_shutdown` is set; when it is, the daemon exits after that long with no demand.

```mermaid
graph TB
    FS["Filesystem changes"] -->|"FSEvents / inotify"| Sched

    subgraph daemon["beachcomber daemon"]
        Sched["Scheduler"] --> Prov["Providers<br/>git · battery · network<br/>hostname · scripts · (your own)"]
        Prov --> Cache["Cache · 157ns reads"]
        Cache --> USS["Unix Socket Server"]
    end

    USS --> Prompts["zsh / bash / fish prompt<br/>starship"]
    USS --> Status["tmux status<br/>polybar/waybar · sketchybar<br/>oh-my-posh"]
    USS --> Editors["neovim · lualine<br/>scripts · CI/automation"]
```

**Providers are never re-executed on every query.** A git status is computed once when `.git` changes, then served from cache to every reader — whether that's one prompt or a hundred [tmux](https://github.com/tmux/tmux) panes. The filesystem watcher is registered once for all concurrent readers.

**The directory you are standing in is the default.** `comb g git.branch` with no path addresses the current working directory; `comb g --global git.branch` addresses the global entry, which is `$HOME`. An SDK session can set its directory once (`set_context`) and leave the path off every request after that; the session sends it with each request.

**Demand-driven lifecycle:** the daemon watches nothing until queried. Each `get` request signals demand, keeping the provider warm automatically. Resource usage scales with actual query patterns. Entries enter a decay sequence after queries stop — staying Active for the poll interval × count after the last read (`poll('60s', 12)` by default: 12 minutes) in case a new shell opens, then progressively slowing and eventually evicting.

**Put and streaming:** external processes can also write data into the cache via `comb p`, exposing arbitrary state to prompt and statusline consumers without writing a Source. Long-lived connections can stream changes via `comb w`, receiving an NDJSON line each time a cache value is updated.

---

## CLI Reference

All commands are subcommands of `comb`. The daemon is socket-activated — you never need to start it manually. If the running daemon is an older release than `comb` (a package upgrade left it running), a query command (`get`, `put`, `eval`, `refresh`, `watch`) stops it gracefully, as `comb kill` does, and starts the new one, printing `comb: restarted daemon <old> -> <new>` on stderr; a newer daemon is left alone. `comb status` only warns about an older daemon. All commands have single-letter shorthands and format suffixes — see the Quick Look above for the pattern.

### `comb g` (get) `<key> [path]`

Query a value. Returns cached data immediately. On a cold cache (first query for a key), executes the provider inline and blocks briefly while it runs — subsequent queries return the cached value with no delay. Any node of the tree is addressable at any depth, and a key backed by a template (the managed `defaults/`, a `[client.providers.<p>] template.*` table, or a `comb p <p>:template.<f>`) is rendered here with this shell's environment — `comb g` resolves through `libbeachcomber::resolve`, the same function every SDK's `get` calls, and always needs the daemon.

```sh
# Format suffixes on the command control output format
comb g git.branch .            # text: raw value → main (default)
comb g.s git .                  # shell: key=value lines, every value quoted → branch='main'\ndirty='false'\n...
comb g.j git .                   # json: the bare value, nested (metadata is in the :cache facet)
comb g.c git .                   # csv: comma-separated values
comb g.C git .                   # CSV: with header row
comb g.t git .                   # tsv: tab-separated values
comb g.T git .                   # TSV: with header row
comb g.f '{{ branch }} ({{ dirty }})' git .  # template: → main (false)

# Long form always works too (default format is text, so -f is usually unnecessary)
comb get git.branch .            # same as comb g git.branch .

# Multiple keys in one connection (variadic)
comb g git.branch git.dirty battery.percent .

# Force immediate recomputation before returning
comb g --force git .

# Wait for the fresh value however long its run takes (useful after a trigger)
comb g --wait forever git.branch .

# Answer at once with what is stored, however stale; the run goes on
comb g --wait 0 git.branch .

# Providers with no root (no path needed)
comb g battery.percent
comb g hostname.short

# Template-backed keys render here, with this shell's environment (_.exec() enabled)
comb g python.version .        # defaults/python.toml's cascade over $PYENV_VERSION, mise, asdf, the venv
comb g kubecontext.context     # kubectl config current-context, through exec()
comb g python:template.version # the raw template text, unrendered

# The global entry ($HOME) alone, ignoring the current directory
comb g --global myapp.status

# Field metadata — the :cache facet mirrors the tree
comb g.j git:cache.branch .    # → {"age_ms": 1240, "source": "source(head)", ...}

# Provenance and logs on stderr (stdout is unchanged)
comb g -v git.branch .         # answering layer + warn/error/fatal lines
comb g -vv git.branch .        # full layer chain, Source config origins, info lines
comb g -vvv git.branch .       # full :cache metadata + debug lines

# Force synchronous input/root/barrier validation (warm reads serve from memory by default)
comb g --fresh git.branch .

# Put stdin and read in one connection (same as `comb io`)
echo '{"session_id":"s1","pct":42}' | comb g mybar.line --stdin 'sess.{session_id}' --ttl 5m
```

Pure-file Sources (such as `git.sources.head` reading `.git/HEAD`) and pure client templates with no `comb.*` references, acting calls, or active daemon overlays evaluate directly in-process via the client-local fast path with zero Unix-socket I/O.

Global flags on every client command include `--socket <path>`, `--no-autostart` (fail instead of auto-spawning a daemon when the socket is not serving), `--color=auto|always|never`, and `--ascii`.

**Exit codes:**
- `0` — success, a miss included in every format: `text` prints nothing, `json` prints `null`, and a miss among several keys holds its place
- `1` — a miss under `--strict` (or `BEACHCOMBER_STRICT=1`)
- `2` — error (daemon unreachable, invalid key, a template that does not compile or cycles — named in the message)

### `comb s` (status)

Show all warm cache entries as a table — one row per provider field, with SOURCE naming what produced each value: a Source of the provider (`source(head)`), `put`, `config(<file>)`, `computed(return)`, or `rendered` for a row rendered here. The `TTL` column shows each entry's lifecycle position (`★` active, `3`/`2`/`1`/`0` decay countdown), effective poll interval, Active-window poll count, and whether the entry watches its files while it is Active (`∙`).

`watch -c comb status` is the recommended live view — it keeps colour and the human preset active even when stdout is a pipe, so you can watch entries pulse through their lifecycle in real time. Each refresh re-renders the caller's template leaves, `_.exec()` included, so a tight interval multiplies whatever the templates spawn.

```sh
$ comb s
  PROVIDER  FIELD    SOURCE          VALUE    PATH     AGE   POLL  TTL
  battery   percent  source(state)   87       ~       2s×0    27s  ★  30s×04 (2m)
  git       branch   source(head)    main     ~/repo    2s      -  ★               ∙
  git       dirty    source(status)  true     ~/repo  2s×0    57s  ★  60s×02 (2m)  ∙
  hostname  short    source(host)    artemis  ~       2s×0  9m57s  ★ 600s×06 (1h)

# Filter to entries in a specific lifecycle state
comb s --filter=lifecycle=active
comb s --filter=lifecycle=decay1

# Sort options
comb s --sort age             # youngest first (rows with no age first)
comb s --sort lifecycle       # most-decayed first

# Script-friendly formats (bypass the human preset)
comb s -f tsv
comb s -f json
```

**Flags:** `--format <preset>` (one of: `human`, `tsv`, `json`, `csv`, `table`, `sh`), `--filter <KEY=VALUE>`, `--filter=lifecycle=active|decay<N>|once|static|rendered`, `--sort <default|provider|path|field|value|age|poll_interval|lifecycle>`, `--no-trunc`, `--max-width=auto|N` (default auto: the terminal width, 120 when not a terminal; a bad value is refused), and the global `--color=auto|always|never` (wins over `NO_COLOR`) and `--ascii`.

A namespace holding a `[client.providers.<p>]` template renders one extra row per leaf visible from the caller's directory — resolved with this shell's environment and `_.exec()` enabled, exactly as `comb get` would render it — beside the raw template row and any cached value at that address; a field that's both cached and templated shows both rows. A rendered row's SOURCE is `rendered`, its VALUE is marked (cyan, or a `▸ `/`> ` lead-in without colour), and `--filter=lifecycle=rendered` selects just those rows.

Use `comb check daemon` for daemon health (pid, uptime, version, active watchers, request counts).

### `comb inspect [path]`

Shorthand for `comb status --tree` scoped to `[path]`'s ancestor chain (defaulting to the current directory): shows every rendered template and warm provider visible at that path in one shot, with full `-f` and format-suffix support (`comb inspect.j`).

```sh
comb inspect                   # tree of all warm providers & rendered templates at cwd
comb inspect ~/proj            # scoped to ~/proj and its ancestors
comb inspect.j                 # JSON output
```

### `comb d` (daemon) `[--socket <path>]`

Run the daemon in the foreground. You almost never need this — the daemon is socket-activated automatically. Use it for debugging or for running under a process supervisor.

```sh
RUST_LOG=beachcomber=debug comb d                     # debug logging (or log_level = "debug")
comb d --socket /tmp/beachcomber-debug.sock            # override socket path
```

The daemon exits on SIGINT (Ctrl+C) with a graceful shutdown sequence.

**Socket path resolution** — the daemon (and all client commands) resolve the socket path in this order:
1. `daemon.socket_path` in config, if set
2. `BEACHCOMBER_SOCKET` environment variable, if set
3. `/tmp/beachcomber-<uid>/sock` — stable per-user default; no session-scoped environment (`$TMPDIR`, `$XDG_RUNTIME_DIR`) is consulted, so every shell, sandbox, and container of one user reaches the same single daemon

### `comb p` (put), `comb persist`, and `comb rm`

Write ephemeral (`:put`) or durable (`:persist`) data at any node of the tree, or remove overlays with `comb rm`. Every writable stage (`:final`, `:template`, `:comb`) has non-destructive `:put > :persist` tiers: an ephemeral `comb put` shadows `comb persist` without deleting it, and removing or expiring `:put` exposes `:persist` again.

```sh
comb p myapp '{"status":"healthy","version":"1.2.3"}'
comb p myapp.deploy.count 3                                # any node, any JSON below the root
comb p myapp '{"status":"healthy"}' --ttl 30s              # live 30s, stale 30s more, gone at about 60s
comb p myapp '{"status":"building"}' --path ~/project      # a directory instead of the cwd
comb p myapp '{"status":"ok"}' --global                    # the global entry ($HOME)
comb persist myapp '{"status":"ok"}' --global              # survive daemon restarts (default store)
comb persist deploy.latency '42' --store history           # append to named history store
echo '{"status":"ok"}' | comb p myapp -                    # read JSON from stdin (1 MB / 1s bound)
comb p myapp:final.status '"maintenance"'                  # hard override bypassing :eval and :comb
comb p myapp:template.greeting '"hello {{ env.USER }}"'    # a template — comb g myapp.greeting renders it
comb rm myapp                                              # remove both :put and :persist at cwd
comb rm myapp:put                                          # remove only ephemeral :put (reveals :persist)
comb rm deploy.latency --store history                     # remove/tombstone in a specific persist store
comb rm myapp:eval:memo.greeting                           # evict cached template memo
```

### `comb history <key> [path]`

Query persisted historical samples for a key from SQLite (newest-first, default 50, up to `[daemon.limits] max_history_rows`). Supports all `-f` formats and format suffixes (`comb history.j`).

```sh
comb history battery.percent                               # recent persisted samples
comb history battery.percent --since 24h --limit 200       # windowed query
comb history.j deploy.latency --store history              # JSON array of {at, value}
comb history github.stars_delta_1d --layer eval:memo       # target a specific layer
```

> Acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, `_.secret`, `_.sql`, remote `listening`) written via `comb put`/`comb persist` to `:template`/`:macro`, or data `put`s read by acting templates, are untrusted: a prior trusted template/value continues running with a stderr warning (or fails if none exists).

### `comb io <put-key> <get-key>`

Put a JSON object from stdin at `<put-key>` and read `<get-key>` over the same connection — built for hosts (like statuslines) that pipe fresh JSON on every call. The parsed JSON object is bound in templates as `input` (`{{ input.session_id }}`), and `{field}` placeholders in either key are filled from top-level string/number fields of the input.

```sh
echo '{"session_id":"s1","cost":0.12}' | comb io 'claude.{session_id}' claude.statusline --ttl 10m
```

Accepts `put`'s `--ttl`, `--persist`, and `--path` (global by default) plus `get`'s `-f`, `--wait`, `--force`, `--strict`, and `-v`. Also available as `comb get <get-key> --stdin <put-key>`, `bc_io` / `bc_session_io` in the C ABI, and `io(...)` in every SDK.

A write **replaces** whatever a put left at that node: `comb p myapp '{"b":2}'` states all of `myapp`, and `comb p myapp.b 2` replaces only `myapp.b`. `comb p myapp null` removes the node and writes nothing; `data` is required, so a put without it is a usage error. A `put` never removes a record a provider's Source produces; it layers over it and hides it at that directory until the put is removed. `data` at a namespace root must be a JSON object; below the root, any JSON. A `:template` leaf must be a string: `comb p myapp:template.a 5` is refused.

Like `comb g`, a `put` defaults to the current working directory; `--global` addresses `$HOME` instead and cannot be combined with `--path`.

Read back with `comb g`:

```sh
comb g myapp.status        # → healthy
comb g myapp                 # → full JSON
```

A put sits above the Source in the layer order, so it hides Source and seed values at that directory — `comb p git '{"note":1}'` makes `comb g git` answer just `note` there, until the put is removed. The Source keeps refreshing its own layer beneath it (`comb g git:source`).

`--ttl` (at least `1s`, not with `null`) makes the put a lifecycle entry of its own: live for that long, then stale (still served) for as long again, and evicted about twice the ttl after the put. Reads do not renew it; the next put does. Each put address has its own lifecycle, so `comb p --ttl 300 build.status '"passing"'` and `comb p --ttl 60 build.eta '"4m"'` expire independently, and a re-put without `--ttl` drops the expiry.

### `comb r` (refresh) `<key> [path] [--path <path>] [--global]`

Re-execute the Sources a key demands, each at the instance that answers for the directory, reading nothing back. A bare `provider` re-runs every Source of the namespace; `provider.field` re-runs only the Source that owns the field.

```sh
comb r git                  # every git Source, for the current directory
comb r git.commit .         # the one Source owning `commit` — `diff` is left alone
comb r hostname --global    # at the global entry ($HOME)
```

Prints nothing on success; exits 2 with `nothing to refresh: <key> has no sources` for a key with no Source behind it (a `put`-created namespace, an unknown name, an unowned field). `comb g --force` is the read-and-refresh form — the same Sources, then the value; `comb r` is the re-execution alone.

### `comb w` (watch) `<key> [path] [--path <path>] [--global] [-f format]`

Stream a key's *resolved* value — the value `comb get` would print — printing a new line each time it changes. A change is detected by re-resolving the key over every reference the resolution reads; a write to a namespace or any of its facets wakes its watchers, so an edited template fires the watch just as a changed cache record does.

```sh
comb w git.branch --path ~/project        # stream plain text values (default)
comb w.j git.branch --path ~/project      # bare JSON value per line, one per frame
comb w.s git --path ~/project             # stream key=value pairs
```

The path defaults to the current working directory, as `get`/`put`/`refresh` do, and a relative path is the caller's. `--global` cannot be combined with a path.

The first line is the value as it is when the watch opens; each later line is one resolved change. A miss prints nothing at all — there's no value to print — and the watch stays open for a later `put` to answer. `comb watch env.X` is an error, `env keys cannot be watched`, since an environment value never changes for the life of the process. A facet key (`p:template`) streams the daemon's raw entry, unrendered, as before. Press Ctrl-C to stop.

### `comb e` (eval) `<template> [path]`

Evaluate a value expression against cached provider data, resolving all referenced keys in a single connection. Two forms: a **single `{{ expr }}` tag**, which keeps the expression's natural type, as does one after statements (`{% set x = 1 %}{{ x }}` is the number 1); or **literal text and/or several tags**, always string-valued. A source with no tags at all is its own literal text — `comb e hello` prints `hello`; write `{{ }}` to evaluate an expression.

```sh
comb e "{{ git.branch }} | {{ battery.percent }}%" .     # → main | 82%
PS1="$(comb e '{{ git.branch }} \$ ' . 2>/dev/null)"

# Single tag — keeps its bool type
comb e '{{ git.dirty }}' .

# Conditionals and filters
comb e '{% if git.dirty %}*{{ git.branch }}{% else %}{{ git.branch }}{% endif %}' .
comb e '{{ git.branch | truncate(20) }}' .
```

### `comb i` (init) `[bash|zsh|fish]`

With a shell name, prints shell integration that routes `comb get` and `comb eval` through a per-user shared resolver (~0.2–0.5 ms per call, no process fork per read), plus `comb_into VAR ARGS…` in bash and zsh. Pass `--install` to add the line to your shell's rc file. Without a shell name, detects configured tools and prints integration snippets.

```sh
eval "$(comb init zsh)"        # fast shell resolver (~0.2 ms reads; also bash, `comb init fish | source`)
comb init zsh --install        # append to ~/.zshrc automatically
comb i                         # detect starship, p10k, tmux, neovim, polybar, waybar, sketchybar, oh-my-zsh
```

See [Faster shell calls](website/docs/integrations/fast-shell.md) for details.

### `comb trust` / `comb untrust` `<path>`

Review and approve (or revoke) untrusted `.comb.toml` project configs, plugin libraries (`.so`/`.dylib`), or live-reloaded acting edits to `config.toml` / `conf.d/`. Untrusted files may still read data, but acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, remote `listening`) will not run until approved.

```sh
comb trust .comb.toml          # inspect acting lines and approve exact content + includes
comb trust --list              # list all trusted files and plugins
comb untrust .comb.toml        # revoke approval
```

Approvals are stored in `$XDG_STATE_HOME/beachcomber/trust.json` (mode `0600`). See [Trust](website/docs/concepts/trust.md).

### `comb k` (kill)

Stop the running daemon. The daemon will socket-activate again on the next client query.

```sh
comb k                           # stop the daemon (waits up to 5s for exit)
comb kill --timeout 10           # wait up to 10s for exit
comb kill --socket /tmp/other.sock  # target a specific socket (--socket is global)
```

### `comb c` (check) `[subcommand]`

Run health checks and introspect daemon internals. Without a subcommand, runs top-level aggregation.

```sh
comb c                   # aggregate across all subjects
comb c daemon            # daemon health: pid, version, uptime, request counts, watchers
comb c providers         # provider health and backoff state
comb c config            # validate config file syntax
comb c cache             # cache entries, hit/miss summary
comb c lifecycle         # keys in the decay sequence
comb c watches           # active filesystem watch registrations
comb c timers            # poll timers and last-run times
comb c demand            # demand-tracked keys and last-query times
comb c procs             # 1-minute process snapshot, categorize against providers
```

Each check prints `[PASS]`, `[WARN]`, or `[FAIL]` with a short explanation. `comb c config` validates the composed configuration locally as well as relaying the daemon's view, and reports the managed `defaults/` directory (file count, version, anything in it `comb` did not write, whether the daemon can write it) without writing any defaults — only a `.comb-probe.<pid>` write probe is created and removed.

> Use `comb check daemon` to see what `comb s` used to show (pid, uptime, request counts, watcher count).

---

## Format Suffix Syntax

`get`, `watch` and `status` take a suffix on the command as the short spelling of `-f`, saving characters in prompts and scripts. **Plain text is the default** — no suffix needed.

| Suffix | Equivalent | Format |
|---|---|---|
| _(none)_ | `get -f text` | Raw value — the default |
| `g.j` | `get -f json` | The bare value as JSON, nested at any depth (no envelope — metadata is in the `:cache` facet) |
| `g.s` | `get -f sh` | a shell assignment per leaf, `name='value'`, safe to `eval` |
| `g.c` | `get -f csv` | Comma-separated values |
| `g.C` | `get -f CSV` | CSV with header row |
| `g.t` | `get -f tsv` | Tab-separated values |
| `g.T` | `get -f TSV` | TSV with header row |
| `g.f TEMPLATE` | `get -f TEMPLATE` | a template — any `-f` value holding `{{` or `{%` |

```sh
# These are all equivalent:
comb g git.branch .              # default text
comb get git.branch . -f text    # long form with flag
```

The suffix is appended to the command (`g`, `w`, `s`) with a dot separator. It applies only to a command that has `-f` and that format, and a `-f` value is a template only when it holds `{{` or `{%`: anything else must name a format the command has.

---

## Layers and Field Metadata

A bare key `foo.bar` resolves `foo:final.bar` through a hierarchical facet cascade:

```text
:final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )
```

Nothing merges implicitly across stages: a layer's value replaces the one below it at its node, and `null` means absent, never `""`. Value facets (`:final`, `:eval*`, `:comb*`) always return values; code facets (`:template*`, `:macro`) always return template source text. Removing a layer exposes the one below at once. Each stage or tier is addressable via chained `:` facets:

| Key | Reads |
|---|---|
| `git.branch` / `git:final.branch` | the resolved value (`:final:put > :final:put:persist > :eval > :comb`) |
| `git:eval.branch` / `git:eval:live.branch` | the rendered template value (`:eval` uses `:memo` when fresh; `:eval:live` skips memo) |
| `kubecontext:memo.context` (`:eval:memo`) | the cached value a template leaf's `\| cache()` stored (multi-hash LRU of up to 8 hashes; evict with `comb rm`) |
| `kubecontext:memo:persist.context` (`:eval:memo:persist`) | the latest persisted memo record in SQLite (`comb rm` tombstones SQLite without evicting RAM) |
| `git:template.branch` (`:template:put`, `:template:put:persist`, `:template:config`) | the template text, unrendered |
| `scanline:macro.rate` (`:template._.macro.*`) | a macro library's text, imported by client templates (`[client.providers.<p>] macro.<name>`) |
| `git:comb.branch` | the daemon data stage (`:put > :put:persist > :source > :source:persist`) |
| `git:put.branch` / `git:persist.branch` (`:comb:put:persist`) | what `comb put` / `comb persist` stored under `:comb` |
| `git:source.branch` | what the Source computed, even where a `put` or `persist` hides it (read-only) |
| `battery:source:persist.percent` (`:comb:source:persist`) | the latest persisted record from SQLite on cold start / eviction, type-uniform with `:source` (read-only) |
| `battery:history.percent` (or `<layer>:history`) | newest-first `[{at, value}, ...]` series pulled on demand from SQLite (default 50, read-only) |
| `git:cache.branch` (or `<layer>:cache`) | the daemon's metadata about `git.branch` (or a specific layer) |

`git:cache` mirrors `git`: a leaf answers with an object, a whole node answers with the tree of its leaves' answers.

| `:cache` key | Meaning |
|---|---|
| `age_ms` | Milliseconds since the value was last computed (0 for a rendered template) |
| `source` | What answered: `put`, `persist`, `template`, `memo` (a template leaf's stored value), `config(<file>)`, `computed(<line>)`, or `source(<name>)`, e.g. `source(head)` |
| `poll`, `watch`, `decay` | The lifecycle the entry registered with: poll `{interval, count}`, watched paths, decay steps before eviction |
| `hash` | What the record's validity is checked against: a Source's inputs as its run stamped them, or the hash a memo was stored under, until an invalidation drops it |

```sh
comb g.j git:cache.branch .   # → {"age_ms": 1240, "source": "source(head)", ...}
comb g.j git:source .         # the Source's whole answer, ignoring any put/persist over it
```

`age_ms` and `source` are derived at the read, as is `executing` on a Source's record (`true` while a run of its instance is in flight), and none of them can be written. The one `:cache` key you can put is a decay prototype: `comb put '*:cache._.decay' 3` sets the decay depth (default 4) for every provider, `comb put 'git:cache._.decay' 6` for one, and `--path` scopes either to a directory and below.

Only a colon in the provider's own segment names a facet (`git:cache.branch`, `git:template:put.branch`); an unknown facet name is `invalid facet key` on every command, `comb put` included. Below the provider's segment a colon is an ordinary character (`mise.cargo:cargo-nextest`), so `git.branch:age` is a miss. Keys take jinja's subscripts too: `p.list[0]`, and `'mise["go:golang.org/x/tools/gopls"]'` for a name holding a `.`.

---

## Configuration Reference

beachcomber runs with sensible defaults and requires no configuration. The optional config file lives at `~/.config/beachcomber/config.toml`.

The file has two roots. `[daemon]` is the daemon's: its settings (`socket_path`, `log_level`, `plugin.path`, `timeout`, `budget`, ...) and `providers`, where a provider's Sources, its `template`/`result`/`return` lines, its `cache` (decay) and `enabled` live. `[client]` is what clients render: `providers.<p>.template`, and `providers.<p>.macro`, its macro libraries, which a template imports (`{% from "p:macro.name" import m %}`). A provider exists if either root names it. Configuration is read only from `$XDG_CONFIG_HOME/beachcomber` (`defaults/`, `config.toml`, `conf.d/`, `env`); `$XDG_CONFIG_DIRS` is not consulted.

A provider is a namespace made of **Sources**, and a Source is a jinja function: `root` says which directory an instance answers for (empty is the one instance at `~`), `data` is the body, `result` shapes it into fields, and `return` says when it runs again (`poll`, `watch`, `ttl`, `failback`, `budget`, `nearest`). A table named `_` is a prototype: a Source's own line wins whole, an absent line takes the nearest `_`'s, and `| super` extends it. The abstract provider and Source ship in `defaults/00-comb.toml`.

```toml
# ~/.config/beachcomber/config.toml

# ─── Daemon ────────────────────────────────────────────────────────────────────

[daemon]

# Override the Unix socket path.
# Default: /tmp/beachcomber-<uid>/sock
# socket_path = "/path/to/socket.sock"

# Log level for daemon output.
# Options: "off", "error", "warn", "info", "debug", "trace"
# Default: "info"
# Logs go to: $XDG_STATE_HOME/beachcomber/daemon.log
log_level = "info"

# How long one run of a Source may take before it is cut off, for every
# Source whose `return` does not say `timeout(...)`. The run fails and the last
# good cached value is retained. Any duration of at least 1ms.
# Default: "10s"
timeout = "10s"

# Path to an environment file loaded at daemon startup.
# Each line is KEY=VALUE (or KEY="VALUE"). Blank lines and #comments are ignored.
# These vars reach a Source's lines as `env.VAR` (an unset one renders empty) and
# the commands its _.exec() runs.
# Default: ~/.config/beachcomber/env (loaded automatically if present)
# env_file = "~/.config/beachcomber/env"

# How often the watchdog checks the scheduler heartbeat.
# If the heartbeat hasn't advanced within the threshold, the daemon shuts down
# for the process supervisor (launchd, systemd) to restart.
# Default: disabled (no watchdog)
# watchdog_interval = "30s"

# How long the heartbeat can be stale before the watchdog triggers shutdown.
# Default: 3x watchdog_interval
# watchdog_threshold = "90s"

# How long the daemon waits with no active connections before shutting
# itself down. The next client connection will socket-activate a fresh
# instance. Whole seconds, at least 1s.
# Default: unset (daemon stays resident)
# idle_shutdown = "5m"

# How long a read waits for a Source before answering with what it has, for
# every Source whose own `return` does not say `budget(...)`. Any duration of
# at least 1ms. A read of a record past its lifetime, or one whose watched
# files changed, runs its Source and waits this long for the run, then answers
# with what is stored.
# Default: "50ms"
# budget = "50ms"

# [daemon.limits]
# max_read_bytes = 4194304       # read filter cap in bytes (≥ 1024; regular files only)
# max_request_bytes = 16777216   # NDJSON socket request line cap in bytes (≥ 1024)
# max_connections = 256          # concurrent client socket connections (≥ 1)
# max_glob_entries = 10000       # paths returned by a single glob call (≥ 1)
# template_fuel = 500000         # MiniJinja execution fuel cap per render (≥ 1000)
# max_http_bytes = 10485760      # HTTP response body cap for _.url() in bytes (≥ 1024)
# max_history_rows = 10000       # hard row cap for history queries (≥ 1)

# [daemon.persist]               # bundled SQLite (WAL mode); legacy puts.json auto-migrated
# default_store = "default"      # top-level max_rows/max_age/dedupe are optional overrides for default/custom stores
#
# [daemon.persist.stores.default]
# path = "~/.cache/beachcomber/persist.db"
# max_rows = 1                   # single-value KV defaults: max_rows=1, max_age="unlimited", dedupe=false
#
# [daemon.persist.stores.history]
# path = "~/.cache/beachcomber/history.db"
# max_rows = 1000                # built-in history defaults (independent of top-level [daemon.persist])
# max_age = "7d"                 # duration (ms/s/m/h/d/w/y) or "unlimited"
# dedupe = true                  # insert only when value changes

# [daemon.secrets]
# env_prefix = "COMB_SECRET_"    # harvested & scrubbed from std::env at startup
# file = "~/.config/beachcomber/secrets"   # 0600-enforced KEY=VALUE file
# ttl_secs = 300                 # in-memory secret cache TTL
# shuhi_sets = { mydb = "mydb" } # provider or provider.source -> shuhi set
# cmd = ["my-secret-helper"]     # escape-hatch argv invoked with provider/source/name


# ─── Retuning a shipped Source ─────────────────────────────────────────────────
# A shipped Source is a config Source: any line of it can be set in a later
# layer, and the rest keep theirs. `return` replaces its schedule whole: here
# git's diff polls every 15 seconds, eight times, then decays. The line replaces
# everything it declares, `nearest` included: git, direnv, python and terraform
# Sources are nearest, so a retune of one says `| nearest` again.

[daemon.providers.git.sources.diff]
return = "{{ result | poll('15s', 8) | failback('2s', 5) | nearest }}"


# ─── Config Sources ────────────────────────────────────────────────────────────
# Define your own providers as Sources: `data` runs a command, `result` shapes
# its output into fields, `return` says when it runs again.

# Minimal: a provider with no root that polls every 30 seconds
[daemon.providers.docker_context.sources.main]
data = "{{ _.exec('docker context show') | trim }}"
result.value = "{{ data }}"            # one field, `docker_context.value`
return = "{{ result | poll('30s') }}"

# A rooted provider that watches files and has a poll fallback
[daemon.providers.node_version.sources.main]
root = "{{ _.lup('package.json') | dirname }}"   # the directory an instance answers for
data = "{{ _.exec('node --version') | trim }}"
result.value = "{{ data }}"
return = "{{ result | watch('.node-version', '.nvmrc', 'package.json') | poll('60s') }}"

# A Source with structured JSON output: `result = "{{ data }}"` owns the whole node
[daemon.providers.cargo_meta.sources.main]
root = "{{ _.lup('Cargo.toml') | dirname }}"
data = "{{ _.exec('cargo metadata --format-version=1 --no-deps --quiet') | fromjson }}"
result = "{{ data }}"
return = "{{ result | watch('Cargo.toml', 'Cargo.lock') | poll('120s') }}"


# ─── HTTP ─────────────────────────────────────────────────────────────────────
# Fetch data from REST APIs with _.url() in a Source's data line — no curl fork,
# no shell spawning. A non-2xx response fails the Source (its failback applies).

# Basic: poll a status API
[daemon.providers.service_status.sources.main]
data = "{{ _.url('https://status.anthropic.com/api/v2/summary.json') | fromjson }}"
result.indicator = "{{ data.status.indicator }}"   # response.status.indicator → field "indicator"
return = "{{ result | poll('60s') }}"

# With auth headers (the daemon's environment is `env`)
[daemon.providers.github_rate.sources.main]
data = "{{ _.url('https://api.github.com/rate_limit', headers={'Authorization': 'Bearer ' ~ env.GITHUB_TOKEN}) | fromjson }}"
result = "{{ data.rate }}"                          # { "limit": 5000, "remaining": 4999, ... }
return = "{{ result | poll('30s') }}"

# Infrequent poll (daily)
[daemon.providers.exchange_rate.sources.main]
data = "{{ _.url('https://api.exchangerate-api.com/v4/latest/USD') | fromjson }}"
result.value = "{{ data.rates.AUD }}"               # a single nested value
return = "{{ result | poll('86400s') }}"
```

### Config field summary

**`[daemon]` section:**

| Field | Type | Default | Description |
|---|---|---|---|
| `socket_path` | string | `/tmp/beachcomber-<uid>/sock` | Unix socket path |
| `log_level` | string | `"info"` | Tracing log level |
| `timeout` | duration, at least `1ms` | `"10s"` | How long one run of a Source may take before it is cut off, for every Source whose `return` does not name `timeout(...)` |
| `env_file` | string | `~/.config/beachcomber/env` | Path to env file loaded at startup |
| `watchdog_interval` | duration or null | `null` (disabled) | How often the watchdog checks scheduler liveness |
| `watchdog_threshold` | duration or null | 3x `watchdog_interval` | Stale heartbeat duration before triggering shutdown |
| `idle_shutdown` | duration (whole seconds) or null | `null` (disabled) | How long with no client before the daemon shuts down; unset keeps it resident |
| `budget` | duration, at least `1ms` | `"50ms"` | How long a read waits for a Source before answering with what it has, for every Source whose `return` does not name `budget(...)`. A read of a record past its lifetime, or one whose watched files changed, runs the Source and waits this long for the run before answering with what is stored. |

> Values are checked when the configuration loads, and an error names the file: `log_level` is one of `off`, `error`, `warn`, `info`, `debug`, `trace`; `timeout` and `budget` are durations of at least `1ms`, and `idle_shutdown` whole seconds of at least `1s`; `socket_path` and `env_file` are not empty; `watchdog_interval` and `watchdog_threshold` are whole seconds of at least `1s` (`"30s"`, `"5m"`, `"1h"`), a threshold needs an interval, and a threshold below the interval is an error. `[daemon]` takes no other keys. A file that is not valid TOML is an error too: it is never skipped.

> A Source's schedule is its `return` line (`poll`, `watch`, `ttl`). The `[providers]` root, `[lifecycle]`, `[failback]` and `[tree]` tables, and the `scope`, `marker`, `poll_*`, `fsevent_*`, `failback_*`, `budget_*` keys are config errors, and so is `enabled` anywhere but `[daemon.providers.<name>]`.

**`[daemon.limits]` section:**

| Field | Type | Default | Description |
|---|---|---|---|
| `max_read_bytes` | integer (≥ 1024) | `4194304` (4 MiB) | Maximum bytes read by the `read` filter (regular files only) |
| `max_request_bytes` | integer (≥ 1024) | `16777216` (16 MiB) | Maximum NDJSON request line length accepted on the socket |
| `max_connections` | integer (≥ 1) | `256` | Maximum concurrent client socket connections |
| `max_glob_entries` | integer (≥ 1) | `10000` | Maximum paths returned by a single `glob` call |
| `template_fuel` | integer (≥ 1000) | `500000` | MiniJinja execution fuel cap per template render |
| `max_http_bytes` | integer (≥ 1024) | `10485760` (10 MiB) | Maximum HTTP response body size for `_.url()` |
| `max_history_rows` | integer (≥ 1) | `10000` | Hard row limit for `comb history`, `:history`, and `_.history()` queries |

**`[daemon.providers.<name>] enabled`** switches a provider (or an individual Source under `[daemon.providers.<name>.sources.<source>]`) on or off. Set `enabled = false` to disable statically, or use a polled check table (`enabled.template = "{{ 'docker' | which }}"`, `enabled.poll = "30s"`) that renders `none`/`false`/`0`/empty to disable without restarting the daemon. When disabled, a `get` is a miss, Sources are not run, polled, watched, or refreshed (`comb refresh <name>` returns `nothing to refresh: <name> is disabled`), and a later layer may override it back to `enabled = true`.

**Shared template bindings (`var.<name>`):** Under `[client.providers.<p>]` (or `[client.providers._]` for all providers), `var.<name> = "{{ ... }}"` computes a value once per read and only when a rendered leaf references `<name>`. Cached vars memoise at `<p>:memo.var.<name>`.

**Project-local config (`.comb.toml`) and trust:** Drop a `.comb.toml` (optionally with `include = [".comb/*.toml"]`) in any directory to overlay `[client.providers.*]` templates, `[daemon.providers.<p>] template`, or project-rooted Sources for that directory and below. Project files, plugin libraries, live-reloaded acting edits to `config.toml`/`conf.d/`, and acting `comb put`s require approval (`comb trust <path>`) before running `_.exec`, `_.execa`, `_.url`, `_.plugin`, or remote `listening`; when a prior trusted definition or value exists, it continues running with a warning on stderr until approved.

**`[daemon.providers.<name>.sources.<source>]` section (config Sources):**

| Field | Type | Required | Description |
|---|---|---|---|
| `data` | string | yes | The body: a jinja line that runs on the daemon, usually `_.exec('command')`. Sees `env` (the daemon's own), `comb.<provider>`, `sources.<source>()` (a sibling Source), `daemon.providers.<provider>.sources.<source>()` (any provider's Source) and `_`. |
| `result` | string, or table of strings | yes | `result = "{{ data }}"` owns the whole provider node; `result.<field> = "{{ … }}"` lines declare fields, each over `data`. |
| `root` | string | no | The directory an instance answers for, e.g. `{{ _.lup('.git') \| dirname }}`. Empty (the default) is the one instance at `~`; on a `\| nearest` Source, a `root` that renders none means no instance. |
| `return` | string | no | What the Source hands out, decorated: `poll(interval, count)`, `watch(path, …)`, `ttl(interval)`, `failback(interval, count)`, `budget(interval)`, `nearest` (the nearest instance answers alone instead of cascading up to `~`; see Rooted Sources). Absent, it takes the nearest `_` Source's (`defaults/00-comb.toml` ships `poll('60s', 12) \| failback('1s', 3)`). `\| super` extends that line instead of replacing it. |

A `data` line, and a provider's `result` and `return` lines, may call a Source (`daemon.providers.<provider>.sources.<source>()`; a Source also calls a sibling, `sources.<source>()`), as in `return = "{{ result | merge(daemon.providers.gitstats.sources.repo()) | facet('template', template) }}"`. A call gives the called Source's stored record as a read from the same directory would find it. A Source with nothing stored is run inline, once, by the read or refresh that needs it, and is kept warm while it is called; its own failure is the caller's miss. Sources that call each other in a ring are a load error; were one run anyway, it fails the read with `sources: <p>.<s> calls itself`.

**The engine.** A Source's lines can call `exec` (a string under `sh -c`, or a list as argv), `execa`, `url`, `plugin` (on `[daemon.plugin] path`), `secret` (scoped per provider/source via `[daemon.secrets]`), `sql` (read-only SQLite, Postgres, and MySQL/MariaDB with `?` placeholders, plus `"store:<name>"` for named persist stores), `history` (`_.history(key, limit=50, since=none, until=none, store=none, layer=none)` with series filters `values`, `avg`, `delta`, `rate(per='1h')`), `persist` (`| persist(store?, max_rows?, max_age?, dedupe?)` on Source `result.<field>` or memoised client templates with `| cache(...)`), `read`, `stat`, `lup`, `fromjson` (including `fromjson(strict=false)`), `fromini`, `merge`, `map` over objects, `pluck`, `dirname`, `tojson`, and native read-only checks `_.os`, `_.net`, `which`, `pgrep`, and `listening`; the full table is in the [configuration reference](https://beachcomber.sh/docs/reference/configuration-reference#the-engine--what-a-sources-lines-can-call). **Decay is data**: `[daemon.providers._.cache._] decay = 4` ships in `defaults/00-comb.toml`, and `[daemon.providers.<p>.cache._] decay = N` or `comb put '<p>:cache._.decay' N` sets it for one provider (1 to 16). **An edit under `providers` reloads in place**; only the bare `[daemon]`/`[client]` keys (including `[daemon.limits]`) restart the daemon.

A table named `_` (`[daemon.providers.<name>.sources._]`, `[daemon.providers._.sources._]`) is a prototype: the defaults for every Source below it, never a Source itself. Prototypes apply to config Sources, and to a built-in Source's `return` only through `| super`: a built-in with no `return` of its own keeps its Rust schedule.

**`[daemon.plugin]` section:**

| Field | Type | Default | Description |
|---|---|---|---|
| `path` | array of strings | `["<config dir>/plugins"]` | Directories `_.plugin(name, symbol, args...)` searches, in order, for `lib<name>.dylib` (macOS) or `lib<name>.so` (Linux). Each is absolute or starts `~/`. A later file's list replaces an earlier one's. |

---

## Shipped Providers Reference

beachcomber ships 16 providers organized by category, plus template-backed namespaces. Each is a file in the managed `defaults/` directory, written the way a user writes a Source; override any line of one in `config.toml` or `conf.d/`.

### System

| Provider | Root | Fields | Invalidation | Typical Latency |
|---|---|---|---|---|
| `hostname` | none | `name` (string), `short` (string) | poll 10m | 400 ns |
| `user` | none | `name` (string), `uid` (int) | poll 10m | 395 ns |
| `load` | none | `one` (float), `five` (float), `fifteen` (float) | poll 10s | 550 ns |
| `uptime` | none | `seconds` (int), `days` (int), `hours` (int), `minutes` (int) | poll 60s | 660 ns |
| `battery` | none | `percent` (int), `charging` (bool), `time_remaining_secs` (int), `status` (string), `status_raw` (string, Linux), `trend` (string), `rate_per_hour` (float), `estimated_remaining_secs` (int) | poll 30s (`percent`/`charging`/`status` persisted 10y to `history`) | 6 ms |
| `network` | none | `interface` (string), `ip` (string), `ipv6` (string), `vpn_active` (bool), `vpn_name` (string), `ssid` (string), `online` (bool) | poll 10s | 2 ms |
| `sudo` | none | `active` (bool) | poll 30s | < 1 µs |
| `uname` | none | `sysname` (string), `release` (string), `version` (string), `machine` (string) | poll 1h | < 1 µs |

`hostname`, `user`, `uname`, `load`, `uptime`, `battery` and `network` are shipped files (`defaults/<name>.toml`), each one Source whose `data` line calls the compiled-in `sys` plugin, `git` is `defaults/git.toml`, whose Sources call the compiled-in `git` plugin, and `terraform`, `python`, `direnv`, `asdf`, `aws_profiles`, `gcloud_configs` and `sudo` are shipped files whose Sources read their files; any of their lines can be overridden in `config.toml` or `conf.d/`.

`sudo.active` is whether the user's sudo timestamp (`/var/run/sudo/ts/$USER`, else `/run/sudo/ts/$USER`) is under five minutes old. It is absent, not `false`, where a daemon running as the user cannot read that timestamp: on macOS, where sudo keeps it under `/var/db/sudo`, root's alone, and on Linux wherever `/run/sudo/ts` is root's alone (sudo makes it mode 0700).

**Example output:**

```json
// comb g.j battery      (-f json prints the bare value; ask for age with battery:cache.percent)
{
  "percent": 78,
  "charging": false,
  "time_remaining_secs": 7200,
  "status": "discharging"
}
```

> **Platform note:** `time_remaining_secs` is absent when there is no estimate — a full battery, or the platform giving none (macOS `pmset`; on Linux the driver's own estimate, else the energy or charge over the rate in sysfs). The `status` field reports the battery state: `"charging"`, `"discharging"`, `"charged"`, `"calculating"` or `"unknown"`; on Linux `status_raw` is the kernel's own word. Core fields (`percent`, `charging`, `status`) persist to the `history` store for 10 years, powering the client template fields `trend` (`"charging"`/`"discharging"`/`"holding"`), `rate_per_hour`, and `estimated_remaining_secs` (falling back to the historical rate when the OS gives no estimate). A machine with no battery has no `battery` fields. An opt-in `github` provider (`defaults/github.toml`, `enabled = false` by default) also ships as a composable pseudo-rollup example: polling `github.stars` hourly (retained 7d) and persisting 24h-memoised `stars_delta_1d`, `stars_delta_7d`, and `stars_delta_30d` snapshots for 1 year.

```json
// comb g.j network
{
  "interface": "en0",
  "ip": "192.168.1.42",
  "vpn_active": true,
  "vpn_name": "utun2",
  "ssid": "OfficeNet",
  "online": true
}

// comb g.j load
{ "one": 2.34, "five": 1.87, "fifteen": 1.42 }
```

### Git

| Provider | Root | Fields | Invalidation | Typical Latency |
|---|---|---|---|---|
| `git` | project | 31 fields (see table below) | watch `.git` and the working tree + fallback poll | `head` no process; the rest about 150 ms, 10 `git` processes, on this repository |

**Fields:**

| Field | Type | Description |
|---|---|---|
| `branch` | string | Current branch name; absent on a detached HEAD |
| `commit` | string | Short SHA of HEAD; absent before the first commit |
| `detached` | bool | Whether HEAD is detached |
| `upstream` | string | Upstream tracking branch (e.g., "origin/main"); absent when none |
| `tag` | string | Nearest tag; absent when none |
| `dirty` | bool | Whether working tree has changes |
| `staged` | int | Number of staged files |
| `unstaged` | int | Number of unstaged modified files |
| `untracked` | int | Number of untracked files |
| `conflicted` | int | Number of conflicted files |
| `ahead` | int | Commits ahead of upstream; absent without one |
| `behind` | int | Commits behind upstream; absent without one |
| `stash` | int | Number of stash entries |
| `lines_added` | int | Lines added in working tree (unstaged) |
| `lines_removed` | int | Lines removed in working tree (unstaged) |
| `lines_staged_added` | int | Lines added in index (staged) |
| `lines_staged_removed` | int | Lines removed in index (staged) |
| `state` | string | Repo state: "clean", "merge", "rebase", "cherry-pick", "bisect", "revert" |
| `state_step` | int | Current step of a rebase in progress; absent otherwise |
| `state_total` | int | Total steps of a rebase in progress; absent otherwise |
| `last_commit_timestamp` | int | Time of the last commit, Unix seconds |
| `last_commit_age_secs` | int | Seconds since the last commit, worked out client-side from `last_commit_timestamp` at read time |
| `commit_summary` | string | First line of HEAD commit message |
| `push_ahead` | int | Commits ahead of the push remote |
| `push_behind` | int | Commits behind the push remote |
| `branch_parent` | string | Branch this branch was forked from, per its reflog; the default branch when the reflog names none |
| `lines_added_parent` | int | Lines added on this branch since it forked from `branch_parent` |
| `lines_removed_parent` | int | Lines removed on this branch since it forked from `branch_parent` |
| `branch_default` | string | Default branch, from `origin/HEAD` or a local `main`/`master` |
| `lines_added_default` | int | Lines added on this branch since it diverged from `branch_default` |
| `lines_removed_default` | int | Lines removed on this branch since it diverged from `branch_default` |

**Example output:**

```json
// comb g.j git .
{
  "ahead": 2,
  "behind": 0,
  "branch": "feature/fast-cache",
  "commit": "a1b2c3d",
  "conflicted": 0,
  "detached": false,
  "dirty": true,
  "last_commit_age_secs": 3420,
  "last_commit_timestamp": 1767225600,
  "lines_added": 47,
  "lines_removed": 12,
  "lines_staged_added": 23,
  "lines_staged_removed": 5,
  "staged": 3,
  "stash": 1,
  "state": "clean",
  "tag": "v0.4.0",
  "unstaged": 1,
  "untracked": 0,
  "upstream": "origin/main"
}

// comb g git.branch .
feature/fast-cache
```

### Cloud and DevOps

| Provider | Root | Fields | Invalidation | Typical Latency |
|---|---|---|---|---|
| `gcloud_configs` | none | `active_config` (string), plus one object per [gcloud](https://cloud.google.com/sdk/gcloud) configuration: `{ project, account }` | poll 60s | 1.08 µs |
| `aws_profiles` | none | one object per profile in `~/.aws/config`: `{ region }` | watch `~/.aws/config` + poll 60s | < 1 µs |
| `terraform` | project | `workspace` (string) | watch `.terraform/environment` | < 1 µs |

`gcloud_configs` reads `~/.config/gcloud/configurations/` directly — no Python CLI subprocess. Both are **data providers**: they cache every profile or configuration, blind to the shell's selector, and the user-facing `aws.*` and `gcloud.*` fields are templates (below) that index them by `$AWS_PROFILE` / `$CLOUDSDK_ACTIVE_CONFIG_NAME`.

**Example output:**

```json
// comb g.j aws_profiles
{ "default": { "region": "us-east-1" }, "work-prod": { "region": "eu-west-1" } }

// AWS_PROFILE=work-prod comb g aws.region      (a template over aws_profiles)
eu-west-1
```

### Template-backed namespaces

A `comb g` namespace need not have a Source behind it: a provider named only in `[client.providers]` has templates and no Sources. The managed `defaults/` files the daemon writes to `~/.config/beachcomber/defaults/` declare templates under `[client.providers.<namespace>] template.*`; the daemon serves them as data and the client renders them with the caller's environment. Override one field by setting the same key in `config.toml` or `conf.d/`.

| Namespace | Default file | Fields | Renders from |
|---|---|---|---|
| `aws` | `defaults/aws.toml` | `profile`, `region`, `expiration` | `$AWS_PROFILE`/`$AWS_VAULT`/`$AWS_DEFAULT_PROFILE`, `$AWS_REGION`, `$AWS_CREDENTIAL_EXPIRATION`, falling back to `comb.aws_profiles[<profile>].region` |
| `gcloud` | `defaults/gcloud.toml` | `project`, `account` | `$CLOUDSDK_CORE_PROJECT`, `$CLOUDSDK_ACTIVE_CONFIG_NAME`, falling back to `comb.gcloud_configs[<active>]` |
| `python` | `defaults/python.toml` | `version`, `venv_name` | `$PYENV_VERSION`/`$MISE_PYTHON_VERSION`, `comb.mise.python`, `comb.asdf.python`, `comb.python.venv_version`; `comb.python.local_venv_name`, `$VIRTUAL_ENV` |
| `terraform` | `defaults/terraform.toml` | `workspace` | `$TF_WORKSPACE`, falling back to the cached `comb.terraform.workspace` — a template at a cached field's path wins on read |
| `conda` | `defaults/conda.toml` | `env` | `$CONDA_DEFAULT_ENV` |
| `op` | `defaults/op.toml` | `service_account` (bool) | whether `$OP_SERVICE_ACCOUNT_TOKEN` is set — never the token itself |
| `kubecontext` | `defaults/kubecontext.toml` | `context`, `namespace` | `_.exec('kubectl config …')` |
| `talos` | `defaults/talos.toml` | `context` | `_.exec(['talosctl', 'config', 'info', …])` |
| `tools` | `defaults/tools.toml` | `langs`, `list`, `versions`, `prompt`, `style.*` | Project markers (`Cargo.toml`, `package.json`, `go.mod`, `pyproject.toml`, …) + `mise` or tool version commands on `PATH` |
| `ssh` | `defaults/ssh.toml` | `agent`, `keys`, `identities`, `forwarded` | `ssh-add -l` on `$SSH_AUTH_SOCK` (30s memo) |
| `gpg` | `defaults/gpg.toml` | `agent`, `keys`, `cached` | `gpg-connect-agent --no-autostart` on `$GNUPGHOME` (30s memo) |
| `kerberos` | `defaults/kerberos.toml` | `ticket`, `principal` | `klist` on `$KRB5CCNAME` (30s memo) |
| `docker` | `defaults/docker.toml` | `context`, `running`, `count`, `compose.*` | `docker` CLI on `$DOCKER_CONTEXT` / `$DOCKER_HOST` + nearest compose file |
| `podman` | `defaults/podman.toml` | `context`, `running`, `count`, `compose.*` | `podman` CLI on `$CONTAINER_CONNECTION` + nearest compose file |
| `containers` | `defaults/containers.toml` | `engine`, `running`, `count`, `compose.*` | Aggregates `podman` (preferred) and `docker` |

Only `python` and `terraform` have a daemon provider of the same name, so only there does `comb g <namespace>` return cached fields deep-merged with rendered ones. `aws` and `gcloud` are templates only: their data lives in the differently named `aws_profiles` and `gcloud_configs` namespaces, which the templates reach through `comb.*` refs, and `comb g aws` is just the rendered template tree. `conda`, `op`, `kubecontext` and `talos` are templates only too, over the environment or a command. `kubecontext` and `talos` call the tool the shell would run — `kubectl config current-context`, `talosctl config info` — so they honour the shell's own `$KUBECONFIG`/`$TALOSCONFIG`, and the field names are unchanged: `comb g kubecontext.context` still prints the active context. Because they spawn a process, they render only where `_.exec()` is enabled — `comb get`/`eval`, or an SDK client constructed with `exec` on; anywhere else the field is the error `exec() is disabled in this context`.

### Development Tools

| Provider | Root | Fields | Invalidation | Typical Latency |
|---|---|---|---|---|
| `python` | project | `venv` (bool), `local_venv_name` (string), `venv_version` (string) — plus the `venv_name` and `version` templates above | watch `.venv/`, `pyproject.toml` | < 1 µs |
| `mise` | project | one string field per tool name (e.g. `node`, `rust`) — one `tools` source (`defaults/mise.toml`): what [mise](https://mise.jdx.dev) resolves at the project, global tools included; outside a project, at `~` | watch `.mise.toml`, `mise.toml` | varies |
| `asdf` | project | one string field per tool name (e.g. `nodejs`, `ruby`) — the project's `.tool-versions`, then the global one's at `~` | watch `.tool-versions` | < 1 µs |
| `direnv` | project | `status` (string), `allowed` (bool) | watch `.envrc` | varies |

**Example output:**

```json
// comb g.j mise .           (project tools for the current directory, merged over the global set)
{ "node": "20.11.0", "python": "3.12.1", "rust": "1.75.0" }

// comb g.j --global mise    (global tools only)
{ "rust": "1.75.0" }

// comb g.j python .         (cached fields plus the two rendered templates)
{ "venv": true, "local_venv_name": ".venv", "venv_version": "3.12.1", "venv_name": ".venv", "version": "3.12.1" }
```

### Package Managers

| Provider | Root | Fields | Invalidation |
|---|---|---|---|
| `brew`, `apt`, `dnf`, `pacman`, `apk` | none | `count` (int), `packages` (list), `checked` (timestamp); `at` when opt-in `refresh` is enabled | hourly poll + package list file watches (brew, apt, apk); auto-disabled when the tool is not on `PATH` |

Outdated-package counts are read from each manager's local state with no network and no `sudo`. For `brew`, `dnf`, and `pacman`, an opt-in daily `refresh` Source is shipped disabled (`[daemon.providers.brew.sources.refresh] enabled = true`).

---

## Consumer Integration

### zsh prompt (precmd hook)

The most common use case. Use `precmd` with a single variadic `comb g.s` call to fetch all prompt fields in one process and one socket round trip (pair with `eval "$(comb init zsh)"` for ~0.2 ms reads).

```zsh
# ~/.zshrc
precmd() {
    local branch="" dirty="" untracked=""
    eval "$(comb g.s git.branch git.dirty git.untracked . 2>/dev/null)"

    local git_part=""
    if [[ -n "$branch" ]]; then
        git_part="%F{blue}${branch}%f"
        [[ "$dirty" == "true" ]] && git_part+="*"
        [[ "${untracked:-0}" -gt 0 ]] && git_part+="?"
        git_part+=" "
    fi

    PS1="${git_part}%F{green}%~%f %# "
}
```

### tmux status bar (format string replacement)

[tmux](https://github.com/tmux/tmux) evaluates `#(command)` format strings to populate the status bar. Combine multiple fields into one `comb e` call (or a `[client.providers.tmux]` template) so tmux spawns a single subprocess per side:

```tmux
# ~/.tmux.conf

# Right: battery and git branch in one `comb e` call (1 subprocess, not 2)
set -g status-right '#(comb e "{{ [(battery.percent ~ \"% bat\") if battery.percent, git.branch] | select | join(\" | \") }}" -p "#{pane_current_path}")'

# Left: session name + kubernetes context
set -g status-left '[#S] #(comb g kubecontext.context)'

# Refresh interval — lower is fine because queries cost almost nothing
set -g status-interval 5
```

**Why this is different from the problem described above:** each `#()` invocation still forks a shell, but `comb` reads a pre-cached value instead of running git or a battery subprocess, whose own cost grows with the repository and the tool. The total time savings across a 50-pane tmux session is substantial.

The simple `#()` approach shown above is already a major improvement over shelling out to git or battery commands directly. Each `comb g` also signals demand to the daemon, keeping the provider warm automatically.

### bash prompt (PROMPT_COMMAND)

[bash](https://www.gnu.org/software/bash/) runs `PROMPT_COMMAND` before each prompt. Fetch every field you need in a single variadic `comb g.s` call and `eval` its shell-quoted `name='value'` output into pre-declared locals:

```bash
# ~/.bashrc
__beachcomber_prompt() {
    local branch="" dirty="" context=""
    eval "$(comb g.s git.branch git.dirty kubecontext.context . 2>/dev/null)"

    local git_part=""
    if [[ -n "$branch" ]]; then
        git_part="(${branch}"
        [[ "$dirty" == true ]] && git_part+="*"
        git_part+=") "
    fi

    local kube_part=""
    [[ -n "$context" ]] && kube_part="[${context}] "

    PS1="${kube_part}${git_part}\w \$ "
}

PROMPT_COMMAND=__beachcomber_prompt
```

### fish prompt function

[fish](https://fishshell.com)'s `fish_prompt` function is called before each prompt. A single variadic `comb g` call returns one line per key (preserving empty lines on a miss):

```fish
# ~/.config/fish/functions/fish_prompt.fish
function fish_prompt
    set -l vals (comb g git.branch git.dirty battery.percent . 2>/dev/null)
    set -l branch "$vals[1]"
    set -l dirty "$vals[2]"
    set -l battery "$vals[3]"

    set -l git_info ""
    if test -n "$branch"
        set git_info " $branch"
        test "$dirty" = "true"; and set git_info "$git_info*"
    end

    set -l bat_info ""
    if test -n "$battery"
        set bat_info " $battery%"
    end

    echo -n (set_color blue)(prompt_pwd)(set_color normal)$git_info$bat_info" > "
end
```

### neovim statusline (Lua SDK)

The `beachcomber` Lua SDK auto-detects [LuaJIT](https://luajit.org) (which [neovim](https://neovim.io) always ships) and binds the shared `libbeachcomber` C ABI directly via `ffi` for zero-dependency, sub-millisecond access:

```lua
-- In your statusline plugin or init.lua
local comb = require('beachcomber')
local client = comb.connect()

local function git_branch()
    local branch = client:get('git.branch', { cwd = vim.fn.getcwd() })
    if branch then
        return ' ' .. branch
    end
    return ''
end
```

Outside LuaJIT — on PUC Lua 5.1–5.4, which has no `ffi` — the SDK falls back to shelling out to `comb` as a subprocess.

### starship custom module

[starship](https://starship.rs)'s `[custom.*]` modules run a shell command and display its output. Using beachcomber as the backend replaces starship's per-prompt git computation with a cache read.

```toml
# ~/.config/starship.toml

# Replace starship's built-in git modules with one beachcomber-backed module
[git_branch]
disabled = true

[git_status]
disabled = true

[custom.git]
command = '''comb e '{{ git.branch }}{{ "*" if git.dirty }}' -p .'''
when = "comb g git.branch ."
format = "[$output]($style) "
style = "bold blue"
description = "Git branch and dirty state via beachcomber"

[custom.kube]
command = "comb g kubecontext.context"
when = "comb g kubecontext.context"
format = "[$output]($style) "
style = "bold cyan"
symbol = "☸ "
```

### polybar / waybar / sketchybar custom module

Status bars on Linux ([polybar](https://github.com/polybar/polybar), [waybar](https://github.com/Alexays/Waybar)) and macOS ([sketchybar](https://github.com/FelixKratz/SketchyBar)) poll external commands for dynamic content. beachcomber makes the polling interval irrelevant — each query costs microseconds.

**polybar:**
```ini
[module/git]
type = custom/script
exec = comb g git.branch .
interval = 5
format = <label>
label = %output%

[module/battery]
type = custom/script
exec = comb g battery.percent
interval = 30
format = <label>
label = BAT: %output%%%

[module/network]
type = custom/script
exec = comb g network.ssid
interval = 10
```

**waybar (JSON module):**
```json
"custom/git": {
    "exec": "comb g git.branch .",
    "interval": 5,
    "format": " {}",
    "tooltip": false
},
"custom/battery": {
    "exec": "comb g battery.percent",
    "interval": 30,
    "format": " {}%"
}
```

**sketchybar:**
```sh
# In your sketchybarrc
sketchybar --add item git_branch right \
           --set git_branch update_freq=5 \
                            script="sketchybar --set git_branch label=\"$(comb g git.branch .)\""
```

### Python script

The `libbeachcomber` Python SDK is stdlib-only (no pip dependencies required):

```python
from libbeachcomber import Client

client = Client()

# Single field: what `comb get git.branch` prints there, None on a miss
branch = client.get("git.branch", cwd="/path/to/repo")
if branch is not None:
    print(f"Branch: {branch}")

# Full provider: a dict
git = client.get("git", cwd="/path/to/repo")
if git is not None:
    print(f"Branch: {git['branch']}, dirty: {git['dirty']}")

# Persistent session for multiple queries
with client.session() as s:
    s.set_context("/path/to/repo")
    branch = s.get("git.branch")
    battery = s.get("battery.percent")
```

Or connect directly with no SDK — the protocol is newline-delimited JSON over a Unix socket (see [Protocol Reference](#protocol-reference)).

### Shell one-liner for scripts and CI

For scripts that want to annotate output with git context but don't require beachcomber to be installed:

```sh
# Returns branch name — uses beachcomber if available, falls back to git
BRANCH=$(comb g git.branch . 2>/dev/null || git rev-parse --abbrev-ref HEAD 2>/dev/null || echo "unknown")

# In CI, log the current branch alongside build output
echo "Building branch: $(comb g git.branch . 2>/dev/null || git rev-parse --abbrev-ref HEAD)"

# Check if repo is dirty before deploying
if [ "$(comb g git.dirty . 2>/dev/null)" = "true" ]; then
    echo "Warning: uncommitted changes"
fi
```

### Rust SDK (`libbeachcomber`)

For Rust consumers, the `libbeachcomber` crate provides a typed, synchronous API with no [tokio](https://tokio.rs) dependency:

```toml
[dependencies]
libbeachcomber = "0.8"
```

```rust
use libbeachcomber::Client;

let client = Client::new(); // auto-discovers socket, starts daemon if needed

// What `comb get git.branch` prints in that directory; `None` is a miss
match client.get("git.branch", Some("/path/to/repo"))? {
    Some(branch) => println!("branch: {branch}"),
    None => println!("nothing there"),
}

// A provider is its whole object
if let Some(git) = client.get("git", Some("/path/to/repo"))? {
    println!("dirty: {}", git["dirty"]);
}

// The unrendered stored value is a facet address
let stored = client.get("git:cache.branch", Some("/path/to/repo"))?;

// Persistent session for multiple queries (one connection, multiple requests)
let mut session = client.session()?;
session.set_context("/path/to/repo")?;
let branch = session.get("git.branch", None)?;
let battery = session.get("battery.percent", None)?;
```

Features:
- **Synchronous** — no async runtime needed
- **Socket activation** — starts the daemon automatically if not running
- **The value `comb get` prints** — templates rendered, `serde_json::Value` out
- **Persistent sessions** — reuse one connection for multiple queries (about 36 µs a read)
- **Configurable timeouts** — default 250ms, adjustable via `ClientConfig`

---

## Shell Fallback & Integration Scripts

### The polyfill (recommended)

`scripts/polyfill.sh` defines a `comb()` shell function that stands in for the real binary. If comb is already installed, the script does nothing. If comb is not installed, the function handles `comb g <key>` calls by falling back to native tools for known keys (git, hostname, uptime, battery, and more).

This lets integrations write `comb g git.branch .` and have it work everywhere — with or without beachcomber installed. Users with beachcomber get the cached path. Users without get the native tool.

```sh
# Install — add to your shell rc
source <(curl -fsSL https://beachcomber.sh/scripts/polyfill.sh)
```

Covered keys: `git.branch`, `git.dirty`, `git.ahead`, `git.behind`, `git.stash`, `git.commit_summary`, `hostname.name`, `hostname.short`, `user.name`, `load.one/five/fifteen`, `battery.percent`, `battery.charging`.

### The chpwd hook

`scripts/chpwd.sh` warms the caches of rooted providers on directory change. When you `cd`, it refreshes `git`, `mise`, `terraform`, `python`, `direnv`, and `asdf` in the background so the cache is warm before your first prompt renders.

```sh
# Install — add to your shell rc (zsh, bash; fish requires a separate config file)
source <(curl -fsSL https://beachcomber.sh/scripts/chpwd.sh)
```

No-op if comb is not installed. All refreshes run in the background (`&`) so there's no prompt delay.

### Alternative: inline `||` fallback

For one-off uses in scripts, skip the polyfill and use `||` chains:

```sh
branch=$(comb g git.branch . 2>/dev/null || git rev-parse --abbrev-ref HEAD 2>/dev/null)
```

`comb` exits non-zero when not installed, so the fallback runs transparently.

---

## Client SDKs

Every SDK provides typed APIs, socket discovery, timeouts, and error handling by binding the shared `libbeachcomber` C ABI (via `libbeachcomber-ffi`). Python, Ruby, and C are stdlib-only (`ctypes`, `fiddle`, and the generated header, respectively). Go vendors `purego` to call the ABI without cgo. Node.js binds it through `koffi`, an optional peer dependency, and falls back to a `comb` subprocess when `koffi` isn't installed. Lua uses [LuaJIT](https://luajit.org)'s `ffi` when available (including inside [Neovim](https://neovim.io)) and falls back to a `comb` subprocess under PUC Lua 5.1–5.4, which has no `ffi`.

| SDK | Location | Notes |
|---|---|---|
| **Rust** (`libbeachcomber`) | `libbeachcomber/` | Sync, no [tokio](https://tokio.rs) dependency |
| **C** (`libbeachcomber`) | `sdks/c/` | Shared + static lib, generated header, no embedded JSON parser |
| **Python** (`libbeachcomber`) | `sdks/python/` | Dataclasses, sync client + session, ctypes over the C ABI |
| **Node.js** (`libbeachcomber`) | `sdks/node/` | TypeScript, async API, [koffi](https://koffi.dev) (optional peer dep) with subprocess fallback |
| **Go** (`beachcomber`) | `sdks/go/` | Idiomatic error returns, vendored [purego](https://github.com/ebitengine/purego) over the C ABI |
| **Lua** (`beachcomber`) | `sdks/lua/` | LuaJIT ffi, with PUC Lua subprocess fallback |
| **Ruby** (`libbeachcomber`) | `sdks/ruby/` | Block-based sessions, fiddle over the C ABI |
| **Shell** (POSIX function) | In README | Copy-paste fallback pattern |

You don't need an SDK to talk to beachcomber — the protocol is newline-delimited JSON over a Unix socket. See [Protocol Reference](#protocol-reference).

---

## Custom Providers Guide

A custom provider is a **Source**: a function with a body (`data`), the fields it returns (`result`), and a schedule (`return`). `data` runs on the daemon, on the Source's schedule; the results are cached and served to all consumers.

```toml
[daemon.providers.demo.sources.s]
data = "{{ _.exec('cat ' ~ env.HOME ~ '/demo.json') | fromjson }}"
result = "{{ data }}"
```

`_.exec('…')` runs a string under `sh -c` with the daemon's environment; `_.exec(['cmd', 'arg'])` runs one argument per element, with no shell. `$BAR` inside the string is expanded by the shell, which the engine cannot see (a future `cache()` hash would miss it): prefer `_.exec('cmd ' ~ env.bar)`. Without a `return` line, the Source takes the abstract Source's schedule: polled every 60 seconds while queried, backed off after repeated failures.

### Output Formats

The shape of the output is the filter after `exec`.

**JSON:** Stdout is a JSON object; `| fromjson` parses it. `result = "{{ data }}"` makes its top-level keys the provider's fields, or `result.<field>` lines pick them.

```toml
[daemon.providers.docker_ctx.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/docker-context.sh') | fromjson }}"
result = "{{ data }}"
```

**Key-value:** Stdout is `key=value` lines. `| fromini` reads them (keys before any `[section]` land under `''`).

```toml
[daemon.providers.docker_ctx.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/docker-context.sh') | fromini }}"
result.context = "{{ data[''].context }}"
```

**Text:** Stdout is a single value. `| trim` drops the trailing newline.

```toml
[daemon.providers.node_version.sources.main]
data = "{{ _.exec('node --version | tr -d v') | trim }}"
result.value = "{{ data }}"
```

Then query with `comb g node_version.value`.

### Schedules

The decorators on `return` say when `data` runs again.

**Poll only:** Re-run every N seconds. Use for data that changes independently of filesystem events.

```toml
[daemon.providers.vpn_status.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/vpn-check.sh') | fromini }}"
result.active = "{{ data[''].active }}"
return = "{{ result | poll('10s') }}"
```

**Watch only:** Re-run when specific files change. Use for data that's determined entirely by file content. Relative paths are relative to `root`; a path starting with `/` or `~` is absolute.

```toml
[daemon.providers.ruby_version.sources.main]
root = "{{ _.lup('.ruby-version') | dirname }}"
data = "{{ _.exec('rbenv version-name') | trim }}"
result.value = "{{ data }}"
return = "{{ result | watch('.ruby-version', 'Gemfile', '.tool-versions') }}"
```

**Watch with poll fallback (recommended):** FSEvents and inotify can occasionally drop events under heavy load. A poll fallback ensures eventual consistency even if an event is missed.

```toml
[daemon.providers.cargo_meta.sources.main]
root = "{{ _.lup('Cargo.toml') | dirname }}"
data = "{{ _.exec('cargo metadata --format-version=1 --no-deps --quiet') | fromjson }}"
result = "{{ data }}"
return = "{{ result | watch('Cargo.toml', 'Cargo.lock') | poll('120s') }}"
```

### Real-World Examples

**Docker context provider:**
```sh
#!/bin/sh
# ~/.config/beachcomber/providers/docker-context.sh
# Outputs the active Docker context and whether it's remote.

context=$(docker context show 2>/dev/null || echo "default")
endpoint=$(docker context inspect "$context" --format '{{.Endpoints.docker.Host}}' 2>/dev/null || echo "")

is_remote="false"
case "$endpoint" in
    tcp://*|ssh://*) is_remote="true" ;;
esac

printf '{"context":"%s","remote":%s}\n' "$context" "$is_remote"
```

```toml
[daemon.providers.docker_context.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/docker-context.sh') | fromjson }}"
result = "{{ data }}"
return = "{{ result | poll('30s') }}"
```

Query: `comb g docker_context.context`

**Node.js version provider (rooted):**
```sh
#!/bin/sh
# ~/.config/beachcomber/providers/node-version.sh
# Reports the Node.js version in effect for the current directory.
# Respects .nvmrc, .node-version, and volta/mise if installed.

if command -v mise >/dev/null 2>&1; then
    version=$(mise current node 2>/dev/null)
elif command -v node >/dev/null 2>&1; then
    version=$(node --version 2>/dev/null | tr -d v)
fi

echo "version=${version:-unknown}"
```

```toml
[daemon.providers.node_version.sources.main]
root = "{{ _.lup('package.json') | dirname }}"
data = "{{ _.exec('~/.config/beachcomber/providers/node-version.sh') | fromini }}"
result.version = "{{ data[''].version }}"
return = "{{ result | watch('.node-version', '.nvmrc', 'package.json', '.mise.toml') | poll('60s') }}"
```

`data` runs with the instance's `root` as its working directory.

**Ruby version via rbenv:**
```toml
[daemon.providers.ruby_version.sources.main]
root = "{{ _.lup('.ruby-version') | dirname }}"
data = '''{{ _.exec("rbenv version-name 2>/dev/null || ruby --version | cut -d' ' -f2") | trim }}'''
result.value = "{{ data }}"
return = "{{ result | watch('.ruby-version', 'Gemfile', '.tool-versions') | poll('120s') }}"
```

Query: `comb g ruby_version.value`

**VPN connected check:**
```sh
#!/bin/sh
# ~/.config/beachcomber/providers/vpn-status.sh
# Checks whether a VPN tunnel is active.

# Look for any utun interface with an IP (macOS)
if ifconfig 2>/dev/null | grep -q '^utun.*flags'; then
    # Check if a utun has an inet address (not just link-local)
    if ifconfig 2>/dev/null | awk '/^utun/{iface=$1} /inet / && iface{print; iface=""}' | grep -q inet; then
        echo "active=true"
        # Try to get VPN name from pf/scutil
        name=$(scutil --nc list 2>/dev/null | grep Connected | head -1 | sed 's/.*"\(.*\)".*/\1/')
        echo "name=${name:-vpn}"
        exit 0
    fi
fi

echo "active=false"
echo "name="
```

```toml
[daemon.providers.vpn.sources.main]
data = "{{ _.exec('~/.config/beachcomber/providers/vpn-status.sh') | fromini }}"
result.active = "{{ data[''].active }}"
result.name = "{{ data[''].name }}"
return = "{{ result | poll('10s') }}"
```

Query: `comb g vpn.active`

### HTTP

A Source fetches over HTTP by calling `_.url()` in its `data` line. The request is made in the daemon process — no `curl` fork, no shell spawning, with proper timeout handling. `_.url(address, method='GET', headers={}, body=none, timeout='10s')` returns the response body as text; pipe it through `fromjson` to get a value `result` can read. `method` is `GET`, `POST`, `PUT` or `PATCH`. A non-2xx status fails the render, so the Source's execute fails and its `failback` applies.

> **Note:** `_.exec('curl …')` also works for a quick query, but for anything polling regularly `_.url()` avoids the 2-6ms process spawn per request.

**Basic API status check:**

```toml
[daemon.providers.claude_status.sources.summary]
data = "{{ _.url('https://status.anthropic.com/api/v2/summary.json') | fromjson }}"
result.indicator = "{{ data.status.indicator }}"
return = "{{ result | poll('60s') }}"
```

Query: `comb g claude_status.indicator` returns `"none"`, `"minor"`, `"major"`, etc.

`result.<field>` lines pick fields out of the parsed response; `result = "{{ data.status }}"` instead makes the whole `status` object the provider's node.

**Authenticated API with headers:**

```toml
[daemon.providers.github_rate.sources.main]
data = "{{ _.url('https://api.github.com/rate_limit', headers={'Authorization': 'Bearer ' ~ env.GITHUB_TOKEN, 'Accept': 'application/json'}) | fromjson }}"
result = "{{ data.rate }}"
return = "{{ result | poll('30s') }}"
```

Query: `comb g github_rate.remaining`

Secrets stay in the daemon's environment (`env.GITHUB_TOKEN`), not in config files.

**Service health endpoint:**

```toml
[daemon.providers.api_health.sources.main]
data = "{{ _.url('https://internal.example.com/health') | fromjson }}"
result = "{{ data }}"
return = "{{ result | poll('10s') }}"
```

If the endpoint returns JSON, its top-level keys become fields. For a non-JSON body, leave out `fromjson` and set `result.body = "{{ data }}"`.

**Exchange rate (infrequent poll):**

```toml
[daemon.providers.exchange.sources.main]
data = "{{ _.url('https://api.exchangerate-api.com/v4/latest/USD') | fromjson }}"
result.value = "{{ data.rates.AUD }}"
return = "{{ result | poll('86400s') }}"
```

Query: `comb g exchange.value` — returns the AUD rate, refreshed daily.

### Failure handling and timeouts

A Source that calls `_.url()` has the same lifecycle as any config Source:

- **`timeout`** (default `"10s"`, set under `[daemon]`, or per Source with `| timeout('30s')` on its `return`) — the maximum time a single execute may take; `_.url()` also takes its own `timeout=` (default `'10s'`). A request that exceeds the limit fails and the last good cached value is retained.
- **`failback(interval, count)`** on the `return` line (the shipped default is `failback('1s', 3)`) — after `count` consecutive failures the Source backs off exponentially, the first step being `interval` and the cap 8× `interval` (8 s with the shipped default). Attempts before the count are not delayed. The interval comes first, as in `poll`, and is a duration string: a number there (`failback(3, '1s')`, the count-first order) is a load error that says the order. A non-2xx response, a connection error and a timeout all count.

A transient 5xx or network error will not remove the last cached value — consumers keep the last value, and `comb status` shows the failure on its row.

### Secrets and Environment Variables

A Source's `data` line sees the daemon's environment as `env` (and a shell command run by `exec` inherits it), pulling values from the daemon's environment. But the daemon's environment depends on how it starts — socket activation inherits the env of whatever triggered it, which is unpredictable.

The solution: **env files.** The daemon loads `~/.config/beachcomber/env` at startup before any providers execute, guaranteeing a consistent environment regardless of how the daemon was started.

```sh
# ~/.config/beachcomber/env
# This file is loaded by the daemon at startup.
# Format: KEY=VALUE (one per line). Blank lines and #comments are ignored.
# Values can be quoted: KEY="value with spaces" or KEY='single quoted'

GITHUB_TOKEN=ghp_xxxxxxxxxxxxxxxxxxxx
ANTHROPIC_API_KEY=sk-ant-xxxxxxxxxxxx
ANTHROPIC_ADMIN_KEY=sk-admin-xxxxxxxxxxxx
EXCHANGE_API_KEY=abc123
```

**Protect this file:**
```sh
chmod 600 ~/.config/beachcomber/env
```

Then reference these in a Source's `data` line:

```toml
[daemon.providers.github_rate.sources.main]
data = "{{ _.url('https://api.github.com/rate_limit', headers={'Authorization': 'Bearer ' ~ env.GITHUB_TOKEN}) | fromjson }}"
result = "{{ data.rate }}"
return = "{{ result | poll('30s') }}"
```

`env.GITHUB_TOKEN` comes from the daemon's environment as it stood when the daemon started, after the env file loaded. An unset variable renders empty, so `'Bearer ' ~ env.GITHUB_TOKEN` sends `Bearer ` and the API refuses it.

**Custom env file path:** If you keep secrets elsewhere:

```toml
[daemon]
env_file = "~/.secrets/beachcomber.env"
```

**Integration with secret managers:** Generate the env file from your secret manager of choice:

```sh
# 1Password
op read "op://Vault/beachcomber/env" > ~/.config/beachcomber/env

# pass
pass show beachcomber/env > ~/.config/beachcomber/env

# macOS Keychain
security find-generic-password -s beachcomber -w > ~/.config/beachcomber/env

# Vault
vault kv get -field=env secret/beachcomber > ~/.config/beachcomber/env
```

Then `chmod 600` and restart the daemon (`pkill -f 'comb daemon'` — it socket-activates on next query).

### Source Tips

- **Exit codes:** A non-zero exit from `exec` fails the refresh. The last cached value is retained. After repeated failures (the `failback(interval, count)` decorator; the abstract Source ships `failback('1s', 3)`), the Source enters exponential backoff from the interval (default 1s, 4 doubling levels).
- **Stderr:** A command that succeeds has its stderr dropped. One that fails (a non-zero exit, a timeout) has the tail of its stderr in the error message the daemon logs for the refresh.
- **Timeouts:** `exec` kills a command after `timeout` (default `'10s'`): `_.exec('slow-tool', timeout='30s')`. A timeout fails the refresh, and the next trigger retries it.
- **Shell:** A string is executed via `sh -c`; a list (`_.exec(['cmd', 'arg'])`) is one argument per element with no shell. Use absolute paths for reliability, or ensure your PATH is set correctly in the daemon's environment.
- **Rooted Sources:** `data` runs with the instance's `root` as its working directory. A Source with no `root` is the one instance at `~`. A read from a directory takes each value from the instance at its nearest root, then the next root up, ending at `~`: a **cascade**, the default, which suits layered settings ([mise](https://mise.jdx.dev), [asdf](https://asdf-vm.com)'s `.tool-versions`) where a project sets some keys and `~` the rest. Add `| nearest` to `return` and the nearest instance answers alone: a key it lacks is absent, and a directory whose `root` renders none has no instance and no value (it does not fall back to `~`). That suits "the one you are in" (git, [direnv](https://direnv.net), a Python venv, a [terraform](https://developer.hashicorp.com/terraform) root): `return = "{{ result | watch('.git/HEAD') | nearest }}"`. Put `nearest` on a `_` prototype and reach it with `| super` to make a provider's Sources nearest together.
- **Performance:** Every process spawn costs 2-6ms minimum. For Sources that poll frequently (< 30s), prefer `read` and `lup` over spawning CLI tools. See the design principles in [Performance](https://beachcomber.sh/docs/internals/performance#design-principles).

---

## Debugging

### Log file

The daemon writes logs to `~/.local/state/beachcomber/daemon.log` (XDG state home). Both the foreground and background (socket-activated) daemon use this file. Logs are appended across restarts.

```sh
# Watch live daemon logs
tail -f ~/.local/state/beachcomber/daemon.log
```

### Changing the log level

The default log level is `info`. To enable debug logging, set `log_level` in your config:

```toml
# ~/.config/beachcomber/config.toml
[daemon]
log_level = "debug"
```

Valid levels: `trace`, `debug`, `info`, `warn`, `error`.

You can also override it at runtime using the `RUST_LOG` environment variable when running the daemon in the foreground (see below).

### Running the daemon in the foreground

The easiest way to watch what the daemon is doing is to run it interactively. Stop any running background instance first, then start it yourself:

```sh
# Kill the background daemon
pkill -f 'comb daemon'

# Run in foreground with debug logging
RUST_LOG=debug comb d

# Or use a custom socket to avoid interfering with your running setup
comb d --socket /tmp/beachcomber-debug.sock
```

Logs print directly to your terminal. Press Ctrl+C to shut down.

### Checking active state

`comb s` shows warm cache entries as a table — one row per provider field:

```sh
$ comb s
  PROVIDER  FIELD    SOURCE          VALUE    PATH     AGE   POLL  TTL
  battery   percent  source(state)   87       ~       2s×0    27s  ★  30s×04 (2m)
  git       branch   source(head)    main     ~/repo    2s      -  ★               ∙
  git       dirty    source(status)  true     ~/repo  2s×0    57s  ★  60s×02 (2m)  ∙
  hostname  short    source(host)    artemis  ~       2s×0  9m57s  ★ 600s×06 (1h)

# Filter to a specific provider
comb s --filter provider=git
```

For daemon internals (pid, uptime, watchers, request counts, lifecycle state, poll timers), use `comb check`:

```sh
comb check daemon     # pid, version, uptime, request counts, active watchers
comb check watches    # active filesystem watch registrations, paths being watched
comb check lifecycle  # keys in the decay/eviction sequence after demand expired
comb check timers     # active poll timers and when they last ran
comb check demand     # demand-tracked keys and last-query times
```

### Killing and restarting the daemon

The daemon will restart automatically the next time any client queries it (socket activation). To force a restart:

```sh
# Preferred: use the kill command
comb kill

# Or by process name
pkill -f 'comb daemon'

# The daemon restarts automatically on next query
comb g hostname.short
```

### Common issues

**Daemon never starts / connection refused**

The daemon socket lives at `/tmp/beachcomber-<uid>/sock` (unless overridden via config or `BEACHCOMBER_SOCKET`). Check that the socket exists:

```sh
ls -la /tmp/beachcomber-$(id -u)/
```

If the socket is missing, run `comb d` in the foreground to see why it failed to start.

**Provider always returns stale/empty data**

Check whether the provider is in a failure backoff loop:

```sh
comb check lifecycle
# Also check the daemon log for "suppressed due to failure backoff"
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

---

## Protocol Reference

beachcomber uses a simple newline-delimited JSON protocol over a Unix socket. Any language that can open a Unix socket and read/write JSON can be a client — no client library required. The full wire contract is the [Protocol Reference](https://beachcomber.sh/docs/reference/protocol-reference).

### Connection

Socket path resolution order:
1. `daemon.socket_path` in config, if set
2. `BEACHCOMBER_SOCKET` environment variable, if set
3. `/tmp/beachcomber-<uid>/sock`

Connect with `SOCK_STREAM`. Each message is a JSON object followed by `\n`. Each response is a JSON object followed by `\n`.

### Request Format

```json
{"op": "hello"}
{"op": "get", "key": "git.branch", "path": "/home/user/project"}
{"op": "get", "key": "git", "path": "/home/user/project"}
{"op": "get", "key": "battery"}
{"op": "get", "key": "git", "path": "/home/user/project", "force": true}
{"op": "get", "key": "git.branch", "path": "/home/user/project", "wait": "2s"}
{"op": "refresh", "key": "git", "path": "/home/user/project"}
{"op": "put", "key": "myapp", "data": {"status": "healthy"}}
{"op": "put", "key": "myapp", "data": {"status": "ok"}, "ttl": "30s", "path": "/project"}
{"op": "put", "key": "myapp", "data": null}
{"op": "watch", "key": "git.branch", "path": "/home/user/project"}
{"op": "status"}
{"op": "introspect", "subject": "daemon"}
{"op": "introspect", "subject": "providers"}
{"op": "introspect", "subject": "config"}
{"op": "introspect", "subject": "cache"}
{"op": "introspect", "subject": "lifecycle"}
{"op": "introspect", "subject": "watches"}
{"op": "introspect", "subject": "timers"}
{"op": "introspect", "subject": "demand"}
{"op": "introspect", "subject": "procs"}
```

**Fields:**

| Field | Type | Description |
|---|---|---|
| `op` | string | Operation: `hello`, `get`, `refresh`, `put`, `memo`, `watch`, `status`, `introspect`, `layers` |
| `key` | string | Provider name (`git`) or field path (`git.branch`) |
| `path` | string | Absolute directory the request addresses; omitted, the global entry. A path that is not absolute is refused. |
| `force` | bool | (`get` only) Trigger immediate recomputation before returning. |
| `wait` | string | (`get` only) How long to wait for a run the read needs before answering what is stored: a duration (`"0"`, `"50ms"`, `"2s"`) or `"forever"`. Omitted, a stored record waits its Source's budget and a cold read waits for its run. |
| `log` | string | (`get` only, optional) Minimum log level (`"warn"`, `"info"`, `"debug"`) to include in the additive `log` response array (used by `comb get -v/-vv/-vvv`). |

### Response Format

```json
{"ok": true, "data": {"branch": "main", "dirty": true}, "age_ms": 1240}
{"ok": true, "data": "main", "age_ms": 1240}
{"ok": true}
{"ok": false, "error": "invalid facet key: a:b:c (a facet is template, macro, memo, put, source or cache)"}
```

**Fields:**

| Field | Type | Description |
|---|---|---|
| `ok` | bool | Whether the operation succeeded |
| `data` | any | Result: object (full provider) or scalar (single field); omitted on a miss |
| `age_ms` | int | Milliseconds since the cached value was last computed |
| `error` | string | Error message when `ok` is false |
| `log` | array | Optional additive array of `{level, msg, origin, count?, path?, key?}` lines when requested on `get` or emitted as warnings on `put` |
| `var` / `var_memo` / `untrusted` | object / string | Optional additive fields attached alongside template halves for shared `var.<name>` bindings, their memos, and untrusted-origin metadata |

### Operations

**`hello`:** Version negotiation. Clients should send this as the first op on any new connection. Returns `{"ok":true,"data":{"daemon_version":"0.11.0","protocol_version":"2.1"},"age_ms":0}` (JSON key order is not part of the contract). `protocol_version` follows semver (major.minor) and is independent of the daemon binary version.

**`get`:** Read a cached value. If the key has never been computed, the daemon executes the provider synchronously before returning. Successive calls are served from cache until the value's refresh interval elapses. `ok: true` with no `data` key is a miss: the provider exists but returned no value (e.g., a git provider queried outside a repository).

**`refresh`:** Re-execute Sources out-of-band; does not return the new value. The key selects which Sources run, exactly as it selects which a `get` warms: `refresh git` re-executes every Source of `git`, `refresh git.branch` only the Source that owns `branch`. Each runs at the instance that answers for the requested directory — the root its `root` names for it, or the one instance at `~` for a Source with no root — so `path` is optional and is only consulted by Sources that have a root. A key that names no Source has nothing to re-execute and is an error — a static namespace, an unknown name, or a field no Source owns (a layer facet or `:cache` key is `cannot refresh <key>: a layer facet is read-only`): `{"ok": false, "error": "nothing to refresh: <key> has no sources"}`. Reading configuration afresh is not a refresh; the config watcher does that.

**`put`:** Write static data at any node. The `key` is `namespace` or `namespace.node…`, the same dotted address `get` takes, and the write replaces whatever a put left at that node; `"data": null` removes it. A put replaces the node at that directory, hiding Source and seed values; removing it shows them again. `data` at a namespace root must be a JSON object (`put data at the root must be an object`); below the root, any JSON. An optional `ttl` duration (e.g., `"30s"`, at least `1s`) makes the put its own lifecycle entry: live for that long, then stale (still served) for as long again, then evicted at about twice the ttl. Reads do not renew it; the next put does. An optional `path` scopes the entry to a directory. Returns `{"ok": true}` on success.

```json
{"op":"put","key":"myapp","data":{"status":"healthy"}}
{"op":"put","key":"myapp.deploy.count","data":3}
{"op":"put","key":"myapp","data":{"status":"ok"},"ttl":"30s","path":"/project"}
```

**`memo`:** Store what a template leaf's `| cache()` computed — the client's resolver sends it after a render that missed, and no SDK binds it. `key` is the leaf (`provider.field`, never a facet), `path` the reader's directory, `hash` the client's sixteen lowercase hex digits over the leaf's inputs, `data` the leaf's value (absent for a leaf that rendered nothing), `watch` the absolute paths whose change invalidates it, `ttl` its lifetime. A `get` that attaches a template half then carries the memo beside it as `memo` (`{hash, stale, age_ms, data}`, a tree of them for a group), found up the chain from the requested directory; `<p>:cache.<field>` answers `source: memo` with its stored keys. A template or data write at the leaf, a `refresh` of the key, the `ttl` running out and a change to a `watch` path drop the memo's `hash`. The write starts the memo's lifecycle and nothing else renews it: its watch paths are watched while it is Active, and it is live for its `ttl`, stale for as long again, and evicted at about twice the ttl, or with no `ttl` at the end of its provider's decay ladder. Returns `{"ok": true}`.

```json
{"op":"memo","key":"kubecontext.context","path":"/project","hash":"9c6001d328a94690","data":"prod","watch":["/home/me/.kube/config"],"ttl":"10m"}
```

**`watch`:** Open a long-lived subscription. The server emits one NDJSON response immediately with the current value, then emits additional lines each time the watched key changes. The connection stays open until the client closes it.

```json
{"op":"watch","key":"git.branch","path":"/project"}
```

Server streams responses:

```json
{"ok":true,"data":"main","age_ms":0}
{"ok":true,"data":"feature/foo","age_ms":0}
```

Field-level filtering applies: watching `git.branch` only emits when the branch value changes, not on every git provider update.

**`status`:** Returns cache rows — one entry per warm cache key. Each row includes provider, field, value and age. For daemon health information (uptime, scheduler state, active watchers), use `{"op":"introspect","subject":"daemon"}` instead. See the [Protocol Reference](https://beachcomber.sh/docs/reference/protocol-reference) for the full wire contract.

### Wire Format

The wire protocol is JSON-only: every response is the JSON envelope with `ok`, `data`, `age_ms` shown above. There is no request-level `format` field — rendering into other output shapes happens client-side.

### CLI-only Output Formats

The `comb` CLI renders the JSON response into additional output formats on the client side (these are not part of the wire protocol):

**`text`:** The bare value, no trailing newline, so it embeds in a prompt string verbatim. For a whole namespace or any object value: an aligned tree — a level's leaves are rows of the key, two spaces and the value, a nested object or array hangs under its key with `├─`/`└─` (`|-`/`` `- `` under `--ascii`), absent values are not printed, keys sorted alphabetically. Scripts should read `-f sh` or `-f json`.

**`sh`:** The same lines as `text` with every value POSIX-single-quoted (`branch='main'`), so the output is safe to `eval`; keys stay bare dotted names.

**`csv` / `tsv`:** Comma- or tab-separated values. For single-field queries: one value per line. For full-provider queries: field values in alphabetical key order, one row.

**`CSV` / `TSV`:** Same as `csv`/`tsv` but prefixed with a header row of field names.

**`fmt`:** A [minijinja](https://github.com/mitsuhiko/minijinja) template rendered over the value — `comb g.f '{{ branch }} ({{ dirty }})' git .` → `main (true)`.

Use format suffixes on the CLI (`.s` sh, `.c` csv, `.C` CSV, `.t` tsv, `.T` TSV, `.f` fmt) or the `-f` flag.

---

## Alternatives and Prior Art

beachcomber did not emerge from a vacuum. Several excellent tools have explored parts of this problem space. Here is an honest account of each and how beachcomber relates.

### gitstatusd (romkatv/gitstatus)

[gitstatusd](https://github.com/romkatv/gitstatus) is the engine behind [powerlevel10k](https://github.com/romkatv/powerlevel10k) and one of the fastest git status implementations in existence. On the [Chromium](https://www.chromium.org) repository (413k files), it returns results in 30ms — raw `git status` takes 295ms on the same repo.

gitstatusd's key insight was correct: a persistent daemon that maintains an in-memory cache of directory mtimes amortizes the cost of repeated git status queries. That insight is the foundation beachcomber builds on.

The limitation is architectural: gitstatusd spawns one daemon per interactive shell. On a machine with 20 shells open, that's 20 daemons, up to 640 threads, 20 independent FSEvents registrations all watching the same directories. The maintainer declined a shared-daemon proposal on security grounds, and powerlevel10k is now on maintenance-only status ("NO NEW FEATURES ARE IN THE WORKS. MOST BUGS WILL GO UNFIXED").

**beachcomber vs gitstatusd:** beachcomber is what gitstatusd would be if the daemon were shared across all consumers. One daemon, one cache, one watcher — for git and everything else. gitstatusd handles only git; beachcomber handles 16 providers plus extensibility. If you are a powerlevel10k user looking for a maintained, general-purpose replacement, beachcomber is the intended answer.

See `docs/competitive-landscape.md` for detailed numbers.

### Watchman (Meta/Facebook)

[Watchman](https://facebook.github.io/watchman/) is a general-purpose filesystem watching daemon used by [Jest](https://jestjs.io), [Buck](https://buck.build), and [Bazel](https://bazel.build). It is excellent at what it does: tracking file changes, maintaining an in-memory database of file metadata, and pushing events to subscribers via a rich expression language.

Watchman knows *that* files changed. It does not know *what a git branch is*, what battery percentage means, or how to assemble prompt data. It is plumbing, not porcelain.

beachcomber operates at a higher abstraction layer. The daemon talks to FSEvents directly on macOS and inotify (via `notify`) on Linux rather than depending on Watchman, keeping the dependency footprint small. A 88MB C++ daemon is a steep dependency for a prompt tool.

**beachcomber vs Watchman:** Complementary, not competitive. Watchman is infrastructure for build systems. beachcomber is a caching layer for shell state.

### powerline-daemon (powerline/powerline)

[powerline-daemon](https://github.com/powerline/powerline) is the conceptual ancestor of beachcomber. It was the original "cache prompt data in a daemon" approach — one daemon per user, Unix socket, serving shell prompts, [tmux](https://github.com/tmux/tmux), and [vim](https://www.vim.org).

The architectural mistake: powerline-daemon cached the *rendering engine*, not the *data*. The daemon avoided re-parsing Python config files and re-importing modules on every prompt, but still invoked fresh subprocesses for git status, battery, and every other data source on every render. The 20-50ms per render that users experienced was entirely the subprocess overhead that the daemon failed to amortize.

powerline-daemon was also single-threaded, meaning one slow git segment on a monorepo would block all consumers. The last PyPI release was 2018.

**beachcomber vs powerline:** beachcomber is a direct correction of powerline's architectural decision. Cache the *data*, not the renderer. Compute once, serve many.

### Starship

[Starship](https://starship.rs) is the most popular cross-shell prompt with 55k stars. It is fast for typical repositories, with parallel module computation via [rayon](https://github.com/rayon-rs/rayon). It has no daemon, no caching, and no persistent state — each prompt invocation is a fresh process that computes everything from scratch.

On typical repositories starship completes in 1-5ms. On large monorepos it degrades significantly. Async git status — where the prompt renders immediately and git data fills in when ready — has been the most-requested feature since 2019 and has not shipped. The design space for a daemon has been explored (a detailed proposal exists from 2020) but has not been implemented.

beachcomber is the missing piece for starship. Using the `[custom.*]` module, starship can read pre-cached state from beachcomber instead of computing git/battery/hostname on every prompt. A cache-warm read is one `comb` process with no `git` behind it.

**beachcomber vs Starship:** Not competitors — beachcomber is infrastructure that starship (and [oh-my-posh](https://ohmyposh.dev), and p10k, and any other prompt framework) can use as a backend. The integration is already possible today via `comb g` in custom modules.

### Oh My Posh

Oh My Posh is a Go-based cross-shell prompt with TTL-based disk caching per segment. It is the closest existing approach to beachcomber's model within prompt tools: results can be cached to disk and reused within a TTL window.

The differences: disk-based (not memory), no daemon, no multi-consumer sharing, and TTL-based invalidation rather than filesystem-event-driven. A git status cached for 30 seconds might be shown stale after a `git checkout`; beachcomber would have invalidated and refreshed the cache immediately when `.git/HEAD` changed.

**beachcomber vs Oh My Posh:** beachcomber would give oh-my-posh users event-driven invalidation and cross-consumer sharing. The `[custom.*]` module approach works here too.

### direnv

[direnv](https://direnv.net) hooks into the shell's pre-prompt to manage directory-scoped environment variables. It uses mtime-based change detection on `.envrc` files and re-evaluates them when they change.

beachcomber's `direnv` provider (`defaults/direnv.toml`) reads direnv's allow database to say whether the nearest `.envrc` is allowed, and caches that; it does not evaluate the `.envrc`. Multiple consumers (different shell sessions, tmux panes) can see the direnv state through beachcomber without each asking direnv. This is the integration, not the replacement — direnv's evaluation semantics are its own.

### The Gap

No single tool does all of this together:

| Capability | gitstatusd | Watchman | powerline | Starship | Oh My Posh | beachcomber |
|---|---|---|---|---|---|---|
| Shared daemon (one per user) | No | Yes | Yes | No | No | **Yes** |
| Caches interpreted state | Git only | No | No | No | TTL disk | **Yes (all)** |
| Multiple data types | No | No | Yes (recalc) | Yes (recalc) | Yes (recalc) | **Yes (cached)** |
| Multiple consumers | No | Yes | Yes | No | No | **Yes** |
| Event-driven invalidation | No | Yes | No | No | No | **Yes** |
| Extensible providers | No | N/A | Python only | TOML only | Go only | **Config + plugins** |

---

## FAQ

### Does beachcomber replace starship / powerlevel10k / oh-my-posh?

No. beachcomber is infrastructure — a data cache that prompt frameworks can consume. It does not render prompts, apply themes, or manage shell hooks. Think of it as a fast, shared data source that your existing prompt setup can optionally use instead of computing everything from scratch.

With beachcomber, [starship](https://starship.rs) reads git state from a cache instead of invoking [gitoxide](https://github.com/GitoxideLabs/gitoxide). With beachcomber, [powerlevel10k](https://github.com/romkatv/powerlevel10k) (if it gains socket support) could share one gitstatusd-equivalent across all shells. The prompt frameworks stay; they just get faster.

### Why not just use Watchman?

[Watchman](https://facebook.github.io/watchman/) tells you *which files changed*. beachcomber tells you *what the git status is*, *what the battery percentage is*, *which kubernetes context is active*. Watchman is a lower-level primitive — it produces events, not interpreted state.

Building on Watchman would mean beachcomber is also responsible for maintaining a Watchman installation, handling its failure modes, and adding 88MB+ to your system. Talking to FSEvents directly on macOS and inotify via `notify` on Linux achieves the same result without the dependency.

### How much memory does the daemon use?

Light. The cache holds one result object per `(provider, path)` combination. A typical developer session with 10 active providers across 3 directories is around 30 cache entries. Provider results are small — the git state object is a few dozen bytes.

Unlike Watchman, beachcomber does not maintain an in-memory database of every file's metadata. It knows that `.git/HEAD` changed; it does not index every file in your repository.

On a system with 20 shells and typical usage, expect the daemon to use 10-30MB of RSS. The [tokio](https://tokio.rs) thread pool is fixed-size; provider executions happen on `spawn_blocking` threads that are bounded by tokio's defaults.

### What happens when the daemon crashes?

The socket file is cleaned up on graceful exit. If the daemon crashes unexpectedly, the stale socket file may remain. The next client connection will attempt to connect, fail, detect the stale socket, remove it, start a fresh daemon instance, and retry. This is handled transparently — `comb g` will succeed with a slight delay on the restart.

You can verify the daemon is responsive at any time with `comb s`. If the daemon is unhealthy, `comb get --force <key>` on any key will trigger a restart if needed.

### Can I use this on Linux?

Yes. macOS and Linux are both fully supported. Pre-built packages ship for `.deb`, `.rpm`, `aarch64`, and `x86_64` targets. The filesystem watcher, battery reader, and network reader are all abstracted behind platform traits; Linux-specific paths (`/sys/class/power_supply/`, `/sys/class/net/`) are used on Linux just as IOKit/pmset are used on macOS.

### Can I run multiple daemons simultaneously?

The daemon is designed for one instance per user. Multiple daemon instances would each have independent caches and independent filesystem watchers, defeating the purpose of centralization. The socket activation logic prevents this by design: if a socket already exists and is responsive, the client uses it.

If you need per-project isolation (e.g., different config for work vs personal projects), use `daemon.socket_path` in a per-project config to run daemons on separate sockets.

### How do I add a provider for a tool beachcomber doesn't know about?

Write a Source. See the [Custom Providers Guide](#custom-providers-guide). If the provider would be useful to everyone (not just your specific setup), consider contributing it as a built-in — see [Contributing](#contributing).


## Contributing

beachcomber is in active development. See `CONTRIBUTING.md` for how to contribute, the PR process, and code standards.

For bugs, feature requests, and discussion, open an issue on GitHub.

If you are building an integration (a plugin for a prompt framework, an editor extension, a status bar module), the [Consumer Integration](#consumer-integration) and [Protocol Reference](#protocol-reference) sections have everything you need to get started. Integrations that live outside this repo are welcome — open an issue to get listed in the documentation.

---

*beachcomber is pre-1.0 software. The protocol wire format and config schema may change between minor versions before v1.0.0. See `docs/roadmap.md` for the stability timeline.*
