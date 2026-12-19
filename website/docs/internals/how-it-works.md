---
sidebar_position: 4
---

# How It Works

beachcomber is a single async daemon that:

1. Serves queries from consumers (prompts, status bars, editors) over a Unix socket.
2. Watches filesystem directories using native FSEvents (macOS) or inotify (Linux).
3. Executes providers when files change or poll timers fire, rather than on every query.
4. Caches results in a shared in-memory map (157 ns reads).
5. Returns cached data immediately to any number of concurrent readers.

The daemon is socket-activated: it starts automatically when a client connects and stays resident by default. If `[daemon] idle_shutdown` is set, the daemon exits after that duration with no demand. Records seeded from configuration do not keep the daemon alive, whereas data written by a client with `comb put` does.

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

**Providers are never re-executed on every query.** A git status is computed once when `.git` changes, then served from cache to every reader — whether that is one prompt or a hundred tmux panes. The filesystem watcher is registered once for all concurrent readers.

**The current directory is the default.** Running `comb get git.branch` without an explicit path queries your current working directory. An SDK session can also set its directory once and reuse it on every request, keeping prompt integration simple.

**Provider/Source/Field model.** Each provider (for example, `git`) declares one or more **Sources** (for example, `refs`, `diff`, `status`), each with its own refresh schedule and lifecycle. Every field belongs to exactly one Source. Lifecycle state is tracked per Source instance at `(provider, path, source)`, so sibling Sources decay independently.

**Demand-driven lifecycle.** The daemon watches nothing until a client queries it:

- **Demand tracking:** Every `get` request signals demand on the Source that owns the queried field, keeping it warm automatically so resource usage scales with actual queries.
- **Active window:** There is no fixed grace period. Each Source stays `Active` for its poll interval multiplied by its poll count after the last read (a watch-only Source uses the default `60s × 12`, or 12 minutes).
- **Exponential decay and eviction:** When queries stop, the Source instance steps through an exponential-backoff decay sequence (`Active` → `Decay` over four steps by default → `Evicted`), doubling the interval at each stage. A query during any decay stage immediately reinstates the instance to `Active` and re-registers its watches.
- **Zero idle watches and `--fresh` checks:** A Source watches its files only while `Active`, so an idle daemon holds no kernel watches. Warm reads serve directly from memory by default, while `--fresh` (`-F`) synchronously checks the record's input files with `stat` before answering.
- **Configurable decay depth:** The number of decay steps is stored as cache data. Inspect it with `comb get git:cache.branch` or change it with `comb put '*:cache._.decay' 3`.
