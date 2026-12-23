<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
  <img src="docs/assets/hero-light.svg" alt="beachcomber: faster prompts, less load. On the left, without comb, every prompt, status bar, editor and agent runs git, battery, network, kube and load commands itself, many copies at once. On the right, comb runs each command once and every tool reads the cached answer from it. Counters under each side tally answers, processes spawned and time spent waiting." width="100%">
</picture>

<p align="center">
  <a href="https://github.com/NavistAu/beachcomber/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/NavistAu/beachcomber/ci.yml?branch=main&amp;label=CI"></a>
  <a href="https://github.com/NavistAu/beachcomber/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/NavistAu/beachcomber"></a>
  <a href="https://crates.io/crates/beachcomber"><img alt="crates.io" src="https://img.shields.io/crates/v/beachcomber"></a>
  <a href="https://beachcomber.sh/docs"><img alt="Docs" src="https://img.shields.io/badge/docs-beachcomber.sh-06d6f0"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/NavistAu/beachcomber"></a>
</p>

<p align="center">
  <a href="https://beachcomber.sh"><strong>Website</strong></a> ·
  <a href="https://beachcomber.sh/docs"><strong>Documentation</strong></a> ·
  <a href="#quick-start"><strong>Quick Start</strong></a> ·
  <a href="#use-with-an-ai-agent"><strong>Agent Skill</strong></a> ·
  <a href="https://github.com/NavistAu/beachcomber/discussions"><strong>Discussions</strong></a>
</p>

**beachcomber** (`comb`) is a single local daemon that watches, polls, and caches state — git status, Kubernetes context, battery, tool versions, HTTP APIs, SQL queries, or anything you define — and serves it over a Unix socket in **~36 µs** (SDKs) or **~0.2 ms** (shell).

It started as a way to stop prompts, [tmux](https://github.com/tmux/tmux) status bars, and editors from independently forking hundreds of processes for the same facts, and grew into a **local reactive KV and state engine**: filesystem watchers, exponential decay, bundled SQLite persistence with time-series history, Jinja templates, and 6 language SDKs. Built for **shells, TUIs, and apps** — macOS and Linux.

<img src="docs/assets/demo.gif" alt="Terminal: comb g reads git.branch, then several git fields at once; comb e renders a prompt segment from git and battery; hyperfine times that segment against running git status and pmset, with comments on what the timings include." width="100%">

<sub>Recorded with <a href="https://github.com/charmbracelet/vhs">vhs</a> from <a href="docs/assets/demo.tape"><code>docs/assets/demo.tape</code></a>.</sub>

---

## Why beachcomber?

Every terminal tab, tmux pane, editor plugin, and local script asks the same questions about the same machine with zero coordination. Thirty shells running per-shell git daemons can spawn hundreds of threads and duplicate FSEvents/inotify watchers; a busy tmux bar forks hundreds of shells every 10 seconds.

`comb` runs **one watcher and one computation per change**, and serves every consumer from one shared cache:

- **Prompts, status bars, and editors:** Sub-millisecond reads for zsh, bash, fish, tmux, Starship, powerlevel10k, Oh My Posh, sketchybar, waybar, and Neovim.
- **Stateful backend for TUIs & apps:** Push ephemeral values (`comb put --ttl`), persist durable state and time-series to bundled SQLite (`comb persist`, `comb history`), watch live updates (`comb watch`), and query from Python, Node.js, Go, Ruby, Lua, C, or Rust without writing your own polling/caching layer.
- **Declarative Sources & templates:** 36 built-in providers (`git`, `kubecontext`, `aws`, `docker`, `battery`, `tools`, `direnv`, …) plus custom TOML Sources with file watchers, HTTP (`_.url`), read-only SQL (`_.sql`), scoped secrets (`_.secret`), and Jinja transforms.

> **Does this replace Starship / powerlevel10k / Oh My Posh / direnv?**
> No. beachcomber is the shared data layer *underneath* them — your prompt framework or status bar stays; it just reads pre-cached state instead of recomputing it per shell. See [Alternatives & Prior Art](https://beachcomber.sh/docs/about/alternatives).

### The Numbers

| Read path | Latency |
|---|---|
| Rust / C / Python SDK (persistent `Session` over Unix socket) | **36–39 µs** |
| Shell after `comb init zsh` / `bash` / `fish` (no process spawn) | **0.19–0.5 ms** |
| `comb get git.branch` CLI subprocess | **4.4 ms** |
| 100-pane tmux status bar (10s refresh) | **~17 ms** vs ~2.5s CPU (**333× fewer forks**) |

<sub>Measured on Apple M2 Max (12 cores, 32 GB) against a warm daemon. Full methodology and benchmarks in [Performance](https://beachcomber.sh/docs/internals/performance).</sub>

---

## Quick Start

### 1. Install

```sh
# Homebrew (macOS)
brew install navistau/tap/beachcomber

# npm / pip (downloads the prebuilt binary for your platform)
npm install -g beachcomber
pip install beachcomber          # or: uv tool install beachcomber

# Cargo (from source)
cargo install beachcomber

# Nix
nix run github:NavistAu/beachcomber
```

`.deb`, `.rpm`, AUR (`beachcomber` / `beachcomber-bin`), and static Linux tarballs are on [GitHub Releases](https://github.com/NavistAu/beachcomber/releases/latest) — see the [Installation Guide](https://beachcomber.sh/docs/getting-started/installation).

### 2. Query, push, and inspect

The daemon starts automatically on first use — no setup required:

```sh
# Read built-in providers (g = get, .j = JSON, .s = shell eval)
comb g git.branch .
comb g.j git .
comb g battery.percent

# Render multiple providers in one call
comb e '{{ git.branch }}{% if git.dirty %}*{% endif %} ({{ battery.percent }}%)'

# Use as a local KV & history store
comb put deploy.status '"passing"' --ttl 5m
comb persist app.latency '42' --store history
comb history app.latency --since 24h

# Inspect what's warm in the shared cache (or launch the live `comb-ui` / `combtop` TUI)
comb s
comb-ui
```

### 3. Wire into your shell (~0.2 ms reads, no fork)

```sh
# Add to ~/.zshrc (or init.bash / init.fish)
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh" 2>/dev/null

# Fast zero-fork read into a shell variable
comb let branch g git.branch .
```

See the integration guides for [Shell](https://beachcomber.sh/docs/integrations/shell), [Starship](https://beachcomber.sh/docs/integrations/starship), [tmux](https://beachcomber.sh/docs/integrations/tmux), [Neovim](https://beachcomber.sh/docs/integrations/neovim), and [Recipes](https://beachcomber.sh/docs/recipes).

---

## Use with an AI Agent

If you configure your shell, custom Sources, or app integrations with a coding agent, this repo ships a token-efficient **`comb` skill** ([`skills/comb/SKILL.md`](skills/comb/SKILL.md)) and multi-harness plugin under [`plugin/`](plugin/) (Claude Code, Codex, Cursor, Antigravity, Gemini CLI).

Agents can also index the full docs via [`https://beachcomber.sh/llms.txt`](https://beachcomber.sh/llms.txt).

---

## Client SDKs

<!-- LuaRocks: the module is meant to live under navist; move this badge once it is published there -->
<p>
  <a href="https://www.npmjs.com/package/libbeachcomber"><img alt="npm" src="https://img.shields.io/npm/v/libbeachcomber?label=npm"></a>
  <a href="https://pypi.org/project/libbeachcomber/"><img alt="PyPI" src="https://img.shields.io/pypi/v/libbeachcomber"></a>
  <a href="https://rubygems.org/gems/libbeachcomber"><img alt="RubyGems" src="https://img.shields.io/gem/v/libbeachcomber"></a>
  <a href="https://luarocks.org/modules/navistau/libbeachcomber"><img alt="LuaRocks" src="https://img.shields.io/luarocks/v/navistau/libbeachcomber"></a>
  <a href="https://pkg.go.dev/github.com/NavistAu/beachcomber/sdks/go"><img alt="Go Reference" src="https://pkg.go.dev/badge/github.com/NavistAu/beachcomber/sdks/go.svg"></a>
</p>

Every SDK binds the shared `libbeachcomber` C ABI (`libbeachcomber-ffi`) for ~36 µs session reads:

- **Rust** ([`libbeachcomber/`](libbeachcomber/)) · **C** ([`sdks/c/`](sdks/c/)) · **Python** ([`sdks/python/`](sdks/python/)) · **Node.js / TS** ([`sdks/node/`](sdks/node/)) · **Go** ([`sdks/go/`](sdks/go/)) · **Ruby** ([`sdks/ruby/`](sdks/ruby/)) · **Lua / Neovim** ([`sdks/lua/`](sdks/lua/))

Or talk newline-delimited JSON directly over the Unix socket with zero dependencies — see the [SDK Overview](https://beachcomber.sh/docs/ecosystem/overview) and [Protocol Reference](https://beachcomber.sh/docs/reference/protocol-reference).

---

## Documentation

Full documentation lives at **[beachcomber.sh](https://beachcomber.sh/docs)**:

- **[Getting Started](https://beachcomber.sh/docs/getting-started/set-up)** — installation, setup, and first queries
- **[CLI Reference](https://beachcomber.sh/docs/reference/cli-commands)** — commands, format suffixes, `put`/`persist`/`history`/`watch`/`inspect`
- **[`comb-ui` (`combtop`)](https://beachcomber.sh/docs/reference/comb-ui)** — live interactive TUI (`docs/assets/comb-ui.tape` for recording a demo)
- **[Configuration & Custom Sources](https://beachcomber.sh/docs/reference/configuration-reference)** — facets, decay, SQLite stores, `_.exec`/`_.url`/`_.sql`/`_.secret`, `.comb.toml`
- **[Built-in Providers](https://beachcomber.sh/docs/providers/built-in-providers)** — all 36 shipped providers
- **[Integrations](https://beachcomber.sh/docs/integrations/shell)** — zsh/bash/fish, Starship, p10k, tmux, sketchybar, waybar, Neovim
- **[Architecture & Performance](https://beachcomber.sh/docs/internals/architecture)** — internals, lifecycle, benchmarks

---

## Contributing & License

Contributions, bug reports, custom providers, and integrations are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

MIT licensed — see [LICENSE](LICENSE).

*beachcomber is pre-1.0 software. See [docs/versioning.md](docs/versioning.md) for the versioning policy and [docs/roadmap.md](docs/roadmap.md) for open work.*
