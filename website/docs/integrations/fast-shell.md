---
sidebar_position: 1.5
title: Faster shell calls
---

# Faster shell calls

Every `comb get` from a prompt starts a process, and starting one costs most of a call: about 4.4 ms, where the
daemon answers in a few hundredths of that. `comb init <shell>` defines a `comb` shell function that sends `get` and
`eval` to a resolver already running, and answers in about 0.2 ms (zsh), 0.25 ms (bash) or 0.5 ms (fish). Its output,
stderr and exit status are the binary's, byte for byte.

## Set it up

```sh
comb init --install
```

adds the line for the shell `$SHELL` names to its rc file, once. Name another shell to install for it:
`comb init --install fish`. Or add the line yourself:

| Shell | File | Line |
|---|---|---|
| zsh | `~/.zshrc` (`$ZDOTDIR` if set) | `eval "$(comb init zsh)"` |
| bash 4.4 or later | `~/.bashrc` (`~/.bash_profile` on macOS) | `eval "$(comb init bash)"` |
| fish | `~/.config/fish/config.fish` | `comb init fish \| source` |

Open a new shell. Nothing else changes: `comb get`, `comb eval` and every other command take the same arguments.

## Capture without a subshell

`x=$(comb get git.branch)` forks a subshell, which in bash and zsh costs about as much as the call. In bash and zsh,

```sh
comb_into x get git.branch
```

assigns what `x=$(comb get git.branch)` would (trailing newlines dropped, the caller's `local x` if it has one), and
prints stderr and returns the status the same way, with no fork. fish needs no such thing: `set x (comb get …)` runs
the function in the shell itself.

## When the binary answers

The function runs `command comb` itself, which is slower but never different, for:

- every command other than `get` and `eval`, plus `get --stdin` (and `io`), and any `-v`;
- a usage error, so the binary prints it;
- the first call after the resolver went (an upgraded `comb`, the daemon stopped); the next prompt attaches again;
- in bash, a read that needs your whole environment while a function is exported (`export -f`): only bash can hand
  those on to a child.

## What runs

One resolver per user and daemon socket, with up to eight worker processes; not one per shell. It starts with the
first shell that attaches, and exits when its daemon stops, when the `comb` binary changes, or after ten minutes with
no shell attached. Each shell has a few files beside the daemon's socket (`/tmp/beachcomber-<uid>/` by default),
`0600`, removed when the shell exits.

A shell sends, with each call, only the environment variables that call read the last time (learned per command line
and shared between shells), plus the five comb itself reads. A call that turns out to need another, a command run by
`_.exec()`, or the whole `env` is sent again with everything. No value is ever answered from a partial environment,
and no memo is written from one.

## Limits

- Callers that are not your shell (starship's `custom` commands, tmux's `#()`, editors) still start the binary.
- Ctrl-C during a call (a long `--wait`) can leave the shell's lock taken: the next call runs the binary, and the
  next prompt puts it right.
- fish cannot keep a file open between commands, so it opens the resolver's pipes for each call, after checking the
  resolver's heartbeat. If the resolver dies in the two seconds before a call, that call can wait until Ctrl-C.
- Read from inside `$(…)`, `env.SHLVL` is one higher than the binary would see (bash and zsh lower it for the last
  command of a substitution, which a function never is).
