---
sidebar_position: 7
title: Project files and trust
---

# Project files and trust

## Project configuration with `.comb.toml` \{#a-projects-combtoml\}

A repository can ship its own `.comb.toml` file to configure comb for that path and everything below it. It uses the same TOML syntax as `config.toml` and can define:

1. **`[client.providers.<p>]`** — project-scoped client templates.
2. **`[daemon.providers.<p>.sources.<s>]`** — project-scoped daemon Sources.

For example, if your custom `prompt` namespace lists every active `mise` tool in your user config, a repository can override `prompt.tools` to show only the two tools that matter in that project:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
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

How `.comb.toml` behaves:

- **Scope and precedence:** comb walks upward from your current path to `$HOME` (via [`liblup`](https://crates.io/crates/liblup)) to discover every `.comb.toml`. Nearer files override farther ones, and any project file overrides your user config. Outside the project, nothing changes.
- **Project-scoped Sources:** A Source defined in `.comb.toml` only applies to that path and below; outside the project, your own definition (if any) runs as usual.
- **Live reloads:** comb watches `.comb.toml` just like `config.toml`. Editing reloads it, deleting drops its layer, and an idle project file with no queries for 30 minutes is unloaded.
- **Restricted settings:** Global daemon settings (`[daemon]` and `[daemon.plugin]`) and provider-wide flags (`enabled`, `cache`) are ignored with a warning because a single repository should not alter daemon-wide behaviour.
- **Including extra files:** `include = [".comb/*.toml"]` loads additional files in order, with later files taking precedence.

Warnings about project files appear on `comb get -v` rather than cluttering your prompt:

```shell-session
$ comb get -v prompt.tools
⬢ 22.22.1  🐍 3.12.4
FIELD         SOURCE    VALUE               PATH        AGE
prompt.tools  rendered  ▸ ⬢ 22.22.1  🐍 …   ~/ws/shop     -
  ┆           [warn] project: not trusted, its acting calls are off: comb trust ~/ws/shop/.comb.toml
```

## Untrusted files can read, but not act \{#an-untrusted-file-may-read-but-not-act\}

Because someone else may have written a `.comb.toml` in a repository you clone, comb splits template helpers into **reads** and **acting calls** (functions prefixed with `_.` are Beachcomber's built-in helper namespace, available in both client templates and daemon Sources). An unapproved `.comb.toml` takes effect immediately for read-only expressions, while anything that executes a program, reaches the network, or loads native code stays disabled until you approve it:

| Acts (requires trust) | Reads (works untrusted) |
|---|---|
| `_.exec()`, `_.execa()`: run a program | Keys, `env`, `read`, `_.lup()`, `glob`, `which`, `pgrep` |
| `_.url()`: send a network request | `'5432' \| listening` (local port check) |
| `_.plugin()`: run native library code | Everything else in the template library |
| `'host:port' \| listening` to a remote host | |

Querying a key whose expression uses an acting call in an untrusted file fails with instructions on how to review it:

```shell-session
$ comb get prompt.cmd
error: prompt.cmd: exec() is off: ~/ws/shop/.comb.toml is not trusted
  comb trust ~/ws/shop/.comb.toml    review and approve it
  comb get prompt.cmd -v             see how this value was read
```

## Reviewing and approving with `comb trust` \{#comb-trust\}

`comb trust <file>` lists everything the file defines in a tree layout: acting lines are flagged with `!` and named, followed by any ignored settings. It prompts interactively on a terminal (`y` approves, anything else declines) and refuses to run non-interactively so scripts cannot approve files on your behalf.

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

Approvals are bound to the exact SHA-256 hash of the file and every file it includes:

- **Edits require re-approval:** After an edit, read-only parts still apply immediately while acting calls stay disabled until you re-approve. Running `comb trust` shows a diff against the last approved version (`+` added, `-` removed, `~` changed).
- **Moves and copies are treated as new:** Approvals are keyed by resolved path, so moving or copying a file requires approving the new path.
- **Git worktrees share approvals:** A git worktree shares its main checkout's approvals, so an unedited approved file is already trusted across worktrees.
- **Managing approvals:** Run `comb trust --list` to see every approval and whether its file still matches, or `comb untrust <file>` to revoke one.

Approvals are stored in `${XDG_STATE_HOME:-~/.local/state}/beachcomber/trust.json`, readable only by your user, alongside an append-only audit log.

## Native plugin libraries \{#plugin-libraries\}

A native plugin (`.so` or `.dylib`) runs inside the daemon process as your user. Because of that, a plugin only loads after you explicitly trust its exact binary — even if it lives in your own `plugins/` directory. Rebuilding or updating a library changes its hash and requires re-approval.

```shell-session
$ comb trust ${XDG_CONFIG_HOME:-~/.config}/beachcomber/plugins/libdemo.dylib
plugin  ~/.config/beachcomber/plugins/libdemo.dylib   511 KiB   sha256 91c0572c…ae3819a

FUNCTION        USED BY
! bc_echo_args  -
! bc_sum        lib.s  data

! 2 functions run inside the daemon as you. Trust only a library you built or whose source you trust.
```

When loading a trusted plugin, the daemon opens a private copy of the exact bytes it verified so the file cannot be swapped on disk after the check.

## Live reloads and runtime `comb put`

The same trust boundary protects a running daemon from unexpected changes:

- **Your own `config.toml` and `conf.d/`:** Loaded at startup without prompting, and read-only live edits reload immediately. If a live reload adds or modifies an acting call in a file not yet approved at its current hash, comb keeps running the prior trusted definition and warns with the `comb trust <file>` command.
- **Runtime `comb put`:** Read-only puts (plain data or read-only `:template` overrides) apply immediately. If a put introduces an acting template or overrides data read by an acting template, comb falls back to the prior trusted definition and warns on stderr.
- **Shipped `defaults/`:** Always trusted without prompting.

**Next:** [Your own provider](./your-own-provider.md)
