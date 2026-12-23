---
sidebar_position: 11
title: Tuning for speed
---

# Tuning for speed

`comb` is fast out of the box, but a few small habits separate a **4–5 ms** integration from a **0.18 ms** shell prompt or a **36 µs** TUI/app read.

| Read path | Typical latency | What dominates |
|---|---|---|
| Rust / C / Python SDK (persistent `Session`) | **36–39 µs** | Unix socket round-trip |
| zsh / bash `comb let x g …` | **0.18–0.24 ms** | Pipe round-trip to shared resolver |
| fish `set x (comb g …)` | **0.50 ms** | Per-call FIFO open to resolver |
| zsh / bash `x=$(comb g …)` (with `init.zsh`/`init.bash` sourced) | **0.92–1.17 ms** | Subshell `fork()` for `$(…)` |
| `x=$(command comb g …)` (binary spawn) | **4.4–5.0 ms** | Process `fork()` + `exec()` |

Full benchmarks and methodology: [Performance](../internals/performance.md).

---

## Shells

### Use `comb let` instead of `$(comb …)`

After sourcing `init.zsh` (or `init.bash`), calling `x=$(comb g git.branch .)` still forks a subshell for `$(…)`, adding ~0.74 ms — four times more than the read itself. `comb let` runs in-process with zero forks:

```zsh
# ~0.92 ms (forks a subshell)
branch=$(comb g git.branch .)

# ~0.18 ms (in-process, zero forks)
comb let branch g git.branch .
```

*(fish doesn't need `comb let` — `set x (comb g …)` already runs functions in-process. `comb_into` remains as an alias.)*

### Source the daemon-managed `init` file

The daemon writes and updates `$XDG_CACHE_HOME/beachcomber/init.{zsh,bash,fish}` automatically on startup and after upgrades. Source it directly in your rc file for zero startup forks (unlike `eval "$(comb init zsh)"`, which spawns `comb` once per new shell):

```zsh
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh" 2>/dev/null
```

*(Silent no-op on machines without `comb`; zsh plugin-manager users can load `NavistAu/beachcomber` directly. See [Faster shell calls](../integrations/shell/fast-shell.md).)*

### Batch reads — or move formatting into `conf.d/`

One call beats N calls, and a single templated key in `~/.config/beachcomber/conf.d/` eliminates shell parsing altogether:

```toml
# ~/.config/beachcomber/conf.d/prompt.toml
[client.providers.prompt]
template.git = "{{ (git.branch ~ ('*' if git.dirty else '')) | cache() if git.branch }}"
```

```zsh
# Bad: 3 round-trips
comb let branch g git.branch .
comb let dirty  g git.dirty .
comb let ahead  g git.ahead .

# Good: 1 round-trip with brace expansion
comb let out g.s 'git.{branch, dirty, ahead}' .

# Fastest: 1 round-trip, zero shell parsing, memoised via `| cache()`
comb let seg g prompt.git .
```

### Request only the fields you display

`comb` lazy-loads Sources per field and decays idle ones automatically. Querying bare `comb g git .` on every prompt keeps **all 6** `git` Sources active (including `diff`, `branches`, and `lineage`), even if you only display `branch` and `dirty`. Ask for `'git.{branch, dirty}'` (or use a `conf.d/` template) so unused Sources are never started or cached.

### Keep `--fresh` and `--force` off prompt hot paths

- **Default warm reads** serve straight from memory and rely on FSEvents/inotify watchers and pollers.
- **`--fresh`** synchronously `stat`s input files, roots, and watch barriers on every read — save it for scripts that just wrote a file and need read-your-writes consistency.
- **`--force`** re-executes the Source inline on every call, bypassing the cache.

---

## TUIs and editors

### Don't shell out to `comb` on every redraw

Spawning the `comb` binary from Neovim, a status bar, or a TUI costs ~4.4 ms per call. Instead:

- **Neovim / LuaJIT:** bind `libbeachcomber` directly via [`sdks/lua`](../ecosystem/lua-sdk.md) (~36–100 µs via `ffi`), or keep a persistent Unix socket with `vim.uv.new_pipe()`.
- **Rust / Go / Python / Node / Ruby / C TUIs:** open **one** `Session` via [`libbeachcomber`](../ecosystem/overview.md) and reuse it across frames (~36–39 µs per read, zero reconnect overhead).
- **Status bars (tmux, sketchybar, waybar):** prefer a single `comb watch` subscriber pushing updates on change rather than polling `#(comb …)` every few seconds.

---

## Apps

### Reuse a `Session` and push/watch state

For local services, background helpers, and dashboards using `comb` as a reactive KV/state backend:

- **Keep one `Session` open** per worker/client — opening a new Unix socket per request throws away most of the 36 µs speed advantage.
- **Batch keys in one request** (`session.get(["a.x", "a.y", "b.z"], path)`) rather than issuing sequential single-key reads.
- **Subscribe with `watch`** instead of polling in a loop — the daemon pushes only when a key actually changes.
- **Persist history selectively:** `comb persist --store history` writes to bundled SQLite (WAL mode) cleanly, and [`_.history()`](../reference/template-library.mdx#historical-queries-and-series-filters) reads SQLite on demand — gate expensive rollups behind `| cache()` with a TTL so warm reads never hit SQLite (see the `github/stars` ditty via `comb ditty add github/stars`).

---

## Custom Sources

- **Prefer `read`, `_.lup()`, and `stat` over `_.exec()`:** every `_.exec()` spawns a subprocess (2–6 ms minimum). Pure-file Sources refresh in microseconds and also qualify for the **client-local fast path** — evaluated directly inside the client process with no daemon round-trip when no `put` or `persist` override exists.
- **Use `watch(...)` over tight `poll(...)`:** let FSEvents/inotify wake the Source on actual file changes instead of burning CPU on short poll timers.
