---
sidebar_position: 11
title: Project files and trust
---

# Project files and trust

Your own configuration is yours: comb runs every line of it. A repository can bring configuration of its own, a
`.comb.toml`, and a plugin library can come from anywhere. Whoever wrote those wrote what they run, so comb asks you
first.

## A project's `.comb.toml`

A `.comb.toml` in a directory is configuration for that directory and everything below it. It is the same TOML as
`config.toml`, and it may set two things: `[client.providers.…]` (templates, macros, vars) and
`[daemon.providers.<p>] template`. Here a project shows only the two `mise` tools it is about, each behind a glyph,
where your own prompt shows every tool:

```toml title="~/.config/beachcomber/config.toml"
[client.providers.prompt]
template.tools = "{% for t, v in mise | items %}{{ t }} {{ v }}  {% endfor %}"
```

```toml title="~/ws/shop/.comb.toml"
[client.providers.prompt]
template.tools = "{% for t, g in [['node', '⬢'], ['python', '🐍']] %}{{ g }} {{ mise[t] }}  {% endfor %}"
```

```shell-session
$ cd ~/ws/other && comb get prompt.tools
go 1.23.12  node 22.22.1  python 3.12.4  rust 1.95.0  terraform 1.9.8
$ cd ~/ws/shop/src && comb get prompt.tools
⬢ 22.22.1  🐍 3.12.4
```

- **Where it applies.** comb finds every `.comb.toml` from the directory a read asks about up to `$HOME`. Each is a
  layer at its own directory: a nearer file's leaf beats a farther one's, and any of them beats your own config,
  which is the default for everywhere. Outside the project nothing changes.
- **Sources too.** A `[daemon.providers.<p>.sources.<s>]` in the file defines (or redefines) that Source for its
  directory and below: a Source with no `root` line has one instance, at the file's directory, and one whose `root`
  finds a directory above the file's is rooted at the file's. Elsewhere your own definition, if any, runs as before.
- **When it changes.** comb watches the file, as it watches its own config: an edit reloads it (a `comb watch`
  stream sees it), a removed file drops its layer, and a new one is found by the next read beneath it. The
  instances of a Source the edit changed run again against the new text, keeping their values until they do. A
  file no read has reached for 30 minutes is let go, as an idle value is.
- **What it may not set.** Settings that change comb everywhere (`[daemon] socket_path`, `log_level`, `budget`,
  `[daemon.plugin]`) are ignored, with a warning, and so are a provider's own `result`, `return`, `enabled` and
  `cache`, and a Source's `enabled`: they shape every read of the provider, so they are yours to set.
- **More than one file.** `include = [".comb/*.toml"]` reads more files after it, in order, a later one winning. A
  path is relative to the project file's directory, may use `~`, and may point anywhere.

The warnings, like every other note about a read, are on `comb get -v`, never in the prompt:

```shell-session
$ comb get -v prompt.tools
⬢ 22.22.1  🐍 3.12.4
FIELD         SOURCE    VALUE               PATH        AGE
prompt.tools  rendered  ▸ ⬢ 22.22.1  🐍 …   ~/ws/shop     -
  ┆           [warn] project: not trusted, its acting calls are off: comb trust ~/ws/shop/.comb.toml
```

## An untrusted file may read, but not act

A project file you have not approved still applies: everything in it that only reads works at once. What acts on
something else is off until you trust the file:

| Acts (needs trust) | Reads (works untrusted) |
|---|---|
| `_.exec()`, `_.execa()`: run a program | providers, `env`, `_.read`, `_.lup`, `_.glob`, `which`, `pgrep` |
| `_.url()`: a request carries data out | `'5432' \| listening`, a probe of this machine |
| `_.plugin()`: runs a library's code | everything else in the template library |
| `'host:port' \| listening` to another host | |

An acting call in an untrusted file fails, and says what to do:

```shell-session
$ comb get prompt.cmd
error: prompt.cmd: exec() is off: ~/ws/shop/.comb.toml is not trusted
  comb trust ~/ws/shop/.comb.toml    review and approve it
  comb get prompt.cmd -v             see how this value was read
```

A cached leaf (`| cache()`) that ran before keeps its last value, with a warning on `-v`.

## `comb trust`

`comb trust <file>` shows what the file would do, as `comb status --tree` lays out values: one row per leaf, acting
lines marked `!` and named, then what comb ignores. It asks on a terminal, one key (`y` approves, anything else
declines), and refuses without one, so nothing can approve on your behalf.

```shell-session
$ comb trust .comb.toml
project file  ~/ws/shop/.comb.toml

PROVIDER         FIELD    SOURCE   VALUE                                PATH
prompt:template    cmd    ! exec   {{ _.exec('make version') }}         ~/ws/shop
prompt:template    tools    reads  {% for t, g in [['node', '⬢'], … }}  ~/ws/shop

! 1 line(s) act: run a program, reach the network or load code. Untrusted, they are off and the rest applies.

~/ws/shop/.comb.toml: not trusted (never approved here)
Trust ~/ws/shop/.comb.toml? [y/N] y
Trusted. The daemon applies it in full from its next read.
```

Approval is of the exact content: the file and every file it includes, by their SHA-256.

- **An edit is untrusted until approved again.** The edited file's read-only parts apply at once; its acting calls
  are off. `comb trust` then shows only what changed against what you approved: `+` added, `-` removed, `~` changed
  with the approved text on a `was` line below.
- **A move or a copy is new.** The approval is keyed by the file's resolved path.
- **A git worktree** shares its main checkout's approvals: an unedited copy of an approved file is approved, and a
  file approved in a worktree is approved in the main checkout once the same content is merged there.
- `comb trust --list` lists every approval and whether the file still matches; `comb untrust <file>` withdraws one.

Approvals live in `$XDG_STATE_HOME/beachcomber/trust.json` (else `~/.local/state/beachcomber/`), readable only by
you, with an append-only log beside it of every approval: what, when and how.

## Plugin libraries

A plugin (`.so`, `.dylib`) is code the daemon runs inside itself. It loads only if you have trusted its exact
content, wherever it is, the config directory's `plugins/` included. A library that changes on disk, as an update
does, does not load until you approve it again.

```shell-session
$ comb trust ~/.config/beachcomber/plugins/libdemo.dylib
plugin  ~/.config/beachcomber/plugins/libdemo.dylib   511 KiB   sha256 91c0572c…ae3819a

FUNCTION        USED BY
! bc_echo_args  -
! bc_sum        lib.s  data

! 2 functions run inside the daemon as you. Trust only a library you built or whose source you trust.
```

Until then, a Source that calls it fails with `plugin(): not trusted: comb trust <path>`, in
`comb get -v`, `comb check` and the daemon's log. The daemon opens a private copy of exactly the bytes it checked,
so a library swapped after the check is not what runs.

## Live config reloads and `comb put`

- **Your own `config.toml` and `conf.d/`:** Loaded at startup without prompting, and read-only live edits (formatting, intervals, non-acting templates) reload immediately with no prompt. If a live reload adds or edits an **acting line** (`_.exec`, `_.execa`, `_.url`, `_.plugin`, remote `listening`) in a file not yet approved at its current content, comb keeps running the **prior trusted definition** (so your prompt never breaks) and prints a warning pointing to `comb trust <file>`. Approving the file applies the edit immediately.
- **Runtime `comb put`:** Read-only `put`s (data read by formatting templates, or read-only `:template`/`:macro` overrides) apply immediately. If a `put` introduces an acting `:template`/`:macro`, or overrides data read by an acting template, comb falls back to the **prior trusted template or underlying `:source` value** and warns on stderr (or refuses the acting call if no prior trusted version exists).
- **Untrusted `.comb.toml` `var` and `macro`:** `var.<name>` and `macro.<name>` definitions in an untrusted `.comb.toml` follow the same rule as templates — read-only parts apply immediately, while acting calls inside them (or imported from them) stay off until `comb trust <file>`, falling back to the last cached value with a stderr warning when one exists.
- **Shipped `defaults/`:** Always trusted without prompting.
