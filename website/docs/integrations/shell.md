---
sidebar_position: 1
---

# Shell

Shell prompts run on every keypress that produces a new prompt line. If your prompt calls `git status`, `kubectl config current-context`, or similar tools, you are forking a process — often several — dozens of times per minute. On a busy workstation with many terminal windows open, this adds up quickly and causes visible prompt lag.

Beachcomber solves this by keeping those values in a shared cache updated by a background daemon. Your prompt calls `comb g`, which reads from that cache over a Unix socket, so no tool runs on the call. The underlying tool (git, kubectl, etc.) runs on a timer in the background, not on your prompt's critical path.

Each `comb g` still starts a process, about 5 ms. To skip that, add `eval "$(comb init zsh)"` (or `bash`, or
`comb init fish | source`) to your rc file, or run `comb init --install`: see [Faster shell calls](./fast-shell.md).

## Prerequisites

Before adding shell integration, make sure `comb` is installed and on your `PATH`. Run `comb --version` to confirm.

The daemon is socket-activated — it starts automatically the first time your prompt runs `comb g`, and it stays resident unless `[daemon] idle_shutdown` is set (then it exits after that long with no demand). You do not need to launch it manually. At any point, run `comb s` to confirm the daemon is reachable and see cache statistics.

## zsh

### Where to put it

Add the `precmd` function to your `~/.zshrc`. The `precmd` hook runs after each command completes, just before zsh draws the next prompt — making it the right place to refresh prompt variables.

### Setup

```zsh
# ~/.zshrc
# One variadic `comb g.s` call fetches all fields in a single socket round trip.
# `.s` (`-f sh`) prints shell-quoted `name='value'` lines keyed by each field's
# last segment, with blank lines for misses.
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

Passing multiple keys to `comb g.s git.branch git.dirty git.untracked .` reads all three fields in one process and one socket request instead of spawning `comb` three times. The trailing `.` names the current directory (also the default when omitted). Rooted providers like `git` answer from the nearest repository root above that directory.

### How to reload

```zsh
source ~/.zshrc
```

### Expected result

Open a new terminal in a git repository. Your prompt should show the current branch name. Move into a directory with uncommitted changes and the `*` indicator should appear. In a directory outside any repository the git portion of the prompt will be absent.

## bash

### Where to put it

Add the function and `PROMPT_COMMAND` assignment to your `~/.bashrc`. bash evaluates `PROMPT_COMMAND` before drawing each prompt, equivalent to zsh's `precmd`.

### Setup

```bash
# ~/.bashrc
# One variadic `comb g.s` call fetches git + kubernetes fields together.
# `.s` (`-f sh`) prints shell-quoted `name='value'` lines keyed by each field's last segment.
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

The bash example queries both `git` and `kubecontext` in a single variadic `comb g.s` call, which returns only the requested fields as shell-quoted `name='value'` lines (blank on a miss). Declaring `local branch="" dirty="" context=""` first keeps them scoped to the function without spawning `sed` or a second `comb` process. Global providers like `kubecontext` ignore the trailing `.` directory path automatically.

### How to reload

```bash
source ~/.bashrc
```

### Expected result

Open a new terminal. In a git repository the prompt shows `(branch) ~/path/to/repo $`. If your kubeconfig has a current context set, it appears as `[context-name]` before the git section. Outside a repository the git section is omitted entirely.

## fish

### Where to put it

Create or replace `~/.config/fish/functions/fish_prompt.fish`. fish auto-loads this file and calls `fish_prompt` before each prompt. If you already have a custom prompt, merge the beachcomber calls into your existing function.

### Setup

```fish
# ~/.config/fish/functions/fish_prompt.fish
function fish_prompt
    # One variadic `comb g` call returns one line per key (empty line on miss).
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

A single variadic `comb g git.branch git.dirty battery.percent .` call returns one line per key (preserving empty lines for misses), so fish indexes `$vals[1..3]` in one process and one socket round trip. Global providers like `battery` ignore the trailing `.` path automatically.

### How to reload

```fish
source ~/.config/fish/functions/fish_prompt.fish
```

Or open a new terminal. fish reloads function files automatically at startup.

### Expected result

Your prompt shows the current directory in blue, the git branch if present, a `*` if the working tree is dirty, and the battery percentage if the `battery` provider is enabled in your config.

## Testing your integration

Before restarting your shell, verify that the daemon is returning data:

```sh
# Confirm the daemon is reachable
comb s

# Query a rooted provider from within a git repo
comb g git.branch .

# Query a value that does not depend on the directory
comb g kubecontext.context
```

If both commands return values, reload your shell config or open a new terminal. Your prompt should immediately reflect live data without any noticeable delay.

To confirm data freshness, make a change in a repository (stage a file) and press Enter at the prompt. The dirty indicator should appear within one polling cycle (default: a few seconds).

## Performance

Each `comb g` call is one process that reads a cached value over a Unix socket. Most of its cost is starting the process: the read itself is about 36 µs. Compare that to the tools beachcomber replaces:

| Source | Typical cost |
|---|---|
| `comb g git.branch` (cached), measured | ~4.4 ms, of which `comb --version` alone is 3.5 ms |
| The same after `comb init zsh`, measured | ~0.19 ms (bash 0.25, fish 0.5) |
| `kubectl config current-context` | 50–150 ms |

The measured rows come from an Apple M2 Max MacBook Pro (12 cores, 32 GB, arm64), timed with `hyperfine` in one harness ([how](../internals/performance.md#a-read-from-a-shell-without-a-process)). The cost of `comb g` stays fixed while the tool it replaces gets slower with the repository or the tool. A prompt that reads several values pays for one start per `comb g`, unless `comb init` has given it the function. A shell or editor integration that keeps a session open through an SDK pays about 36 µs a read and no process at all.

The daemon handles the expensive work on its own schedule, independent of your prompt.

## Provided Scripts

The repository ships two curl-able integration scripts in `scripts/`:

- **`scripts/polyfill.sh`** — Defines a `comb()` shell function that stands in for the real binary. If comb is installed, the script does nothing. If comb is not installed, it handles `comb g <key>` calls by falling back to native tools (git, hostname, uptime, etc.) for known keys. This lets integrations write `comb g git.branch .` and have it work everywhere — with or without beachcomber. See the [Polyfill](../integrating/polyfill.md) guide for the full key list.

- **`scripts/chpwd.sh`** — A directory-change hook that pokes rooted providers (`git`, `mise`, `terraform`, `python`, `direnv`, `asdf`) in the background whenever the working directory changes. Warms the cache before your first prompt renders in a new directory. Supports zsh (`chpwd`), bash (`PROMPT_COMMAND`), and fish (separate config file). No-op if comb is not installed.

```sh
# Install via curl (bash/zsh)
source <(curl -fsSL https://beachcomber.sh/scripts/polyfill.sh)
source <(curl -fsSL https://beachcomber.sh/scripts/chpwd.sh)

# Or download and source from a local path
curl -fsSL https://beachcomber.sh/scripts/polyfill.sh -o ~/.local/share/beachcomber/polyfill.sh
source ~/.local/share/beachcomber/polyfill.sh
```

## Troubleshooting

- **Prompt shows no dynamic data:** the `2>/dev/null` in the examples silences errors, so if the daemon is not running you get an empty prompt with no error message. Remove `2>/dev/null` temporarily to see what `comb g` reports.
- **Wrong branch after switching:** the cache updates on its next poll cycle. Run `comb g --force git .` to force an immediate recomputation.

See the [Troubleshooting](../getting-started/troubleshooting.md) guide for general diagnostics.
