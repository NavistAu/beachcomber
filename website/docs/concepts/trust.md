---
sidebar_position: 11
title: Project files and trust
---

# Project files and trust

Your own configuration belongs to you, so comb runs every line of it automatically. A repository, however, can ship its
own `.comb.toml`, and a native plugin library can come from anywhere. Because someone else may have written those
files, comb asks you to review and approve them before running any commands, network requests, or native code.

## Project configuration with `.comb.toml` \{#a-projects-combtoml\}

A `.comb.toml` file configures comb for its directory and everything below it. It uses the same TOML syntax as
`config.toml` and can define three things:

1. **`[client.providers.<p>]`** — client-side templates, macros, and vars.
2. **`[daemon.providers.<p>] template`** — provider-level formatting templates.
3. **`[daemon.providers.<p>.sources.<s>]`** — daemon Sources scoped to that directory and below.

For example, if your personal prompt lists every active `mise` tool, a project can override `prompt.tools` to show only
the two tools that matter in that repository:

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

How `.comb.toml` behaves:

- **Scope and precedence:** comb discovers every `.comb.toml` from the queried directory up to `$HOME`. Each file
  creates a layer at its own directory: nearer files override farther ones, and any project file overrides your global
  config. Outside the project, nothing changes.
- **Project-scoped Sources:** A `[daemon.providers.<p>.sources.<s>]` table in `.comb.toml` defines or redefines that
  Source for the file's directory and below. If the Source has no `root` line, it runs as a single instance rooted at
  the file's directory; if its `root` resolves above the file's directory, it is clamped to the file's directory.
  Outside the project, your own definition (if any) runs as usual.
- **Live reloads:** comb watches `.comb.toml` just like `config.toml`. Editing a file reloads it (and notifies active
  `comb watch` streams), deleting it drops its layer, and adding a new one is picked up on the next read beneath it.
  Sources changed by an edit re-run against the new definition while keeping their previous values until ready. A
  project file with no reads for 30 minutes is unloaded, just like an idle value.
- **Restricted settings:** Global daemon settings (`[daemon] socket_path`, `log_level`, `budget`, `[daemon.plugin]`)
  are ignored with a warning. Provider-wide `result`, `return`, `enabled`, and `cache` settings, as well as a Source's
  `enabled` flag, are also ignored because they affect every read of the provider globally.
- **Including extra files:** `include = [".comb/*.toml"]` loads additional files in order, with later files taking
  precedence. Paths are relative to the `.comb.toml` directory, may use `~`, and may point anywhere.

Warnings about project files appear on `comb get -v` rather than cluttering your prompt:

```shell-session
$ comb get -v prompt.tools
⬢ 22.22.1  🐍 3.12.4
FIELD         SOURCE    VALUE               PATH        AGE
prompt.tools  rendered  ▸ ⬢ 22.22.1  🐍 …   ~/ws/shop     -
  ┆           [warn] project: not trusted, its acting calls are off: comb trust ~/ws/shop/.comb.toml
```

## Untrusted files can read, but not act \{#an-untrusted-file-may-read-but-not-act\}

An unapproved `.comb.toml` still takes effect immediately for read-only expressions. Anything that executes a program,
contacts the network, or loads native code is disabled until you trust the file:

| Acts (requires trust) | Reads (works untrusted) |
|---|---|
| `_.exec()`, `_.execa()`: run a program | Providers, `env`, `_.read`, `_.lup`, `_.glob`, `which`, `pgrep` |
| `_.url()`: send a network request | `'5432' \| listening` (local port check) |
| `_.plugin()`: run native library code | Everything else in the template library |
| `'host:port' \| listening` to a remote host | |

Calling an acting helper in an untrusted file fails with instructions on how to review it:

```shell-session
$ comb get prompt.cmd
error: prompt.cmd: exec() is off: ~/ws/shop/.comb.toml is not trusted
  comb trust ~/ws/shop/.comb.toml    review and approve it
  comb get prompt.cmd -v             see how this value was read
```

If a cached template field (`| cache()`) ran previously, it keeps returning its last cached value and logs a warning on
`-v`.

## Reviewing and approving with `comb trust` \{#comb-trust\}

`comb trust <file>` lists everything the file defines in a tree layout (similar to `comb status --tree`): acting lines
are flagged with `!` and named, followed by any ignored settings. It prompts interactively on a terminal (`y` approves,
anything else declines) and refuses to run non-interactively so scripts cannot approve files on your behalf.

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

- **Edits require re-approval:** After an edit, read-only parts still apply immediately, while acting calls are disabled
  until you re-approve. Running `comb trust` shows a diff against the last approved version (`+` added, `-` removed,
  `~` changed with the prior approved line shown below).
- **Moves and copies are treated as new:** Approvals are keyed by the file's resolved path, so moving or copying a file
  requires approving the new path.
- **Git worktrees share approvals:** A git worktree shares its main checkout's approvals. An unedited copy of an
  approved file is already trusted, and a file approved in a worktree stays trusted once merged into the main checkout.
- **Managing approvals:** Run `comb trust --list` to see every approval and whether the file still matches, or
  `comb untrust <file>` to revoke one.

Approvals are stored in `$XDG_STATE_HOME/beachcomber/trust.json` (or `~/.local/state/beachcomber/trust.json`), readable
only by your user, alongside an append-only audit log recording every approval.

## Plugin libraries

A native plugin (`.so` or `.dylib`) runs inside the daemon process as your user. Because of that, a plugin only loads
after you explicitly trust its exact binary — even if it lives in your own `plugins/` directory. Rebuilding or updating
a library changes its hash, so you must approve it again before the daemon loads the new version.

```shell-session
$ comb trust ~/.config/beachcomber/plugins/libdemo.dylib
plugin  ~/.config/beachcomber/plugins/libdemo.dylib   511 KiB   sha256 91c0572c…ae3819a

FUNCTION        USED BY
! bc_echo_args  -
! bc_sum        lib.s  data

! 2 functions run inside the daemon as you. Trust only a library you built or whose source you trust.
```

Until a plugin is trusted, any Source calling it fails with `plugin(): not trusted: comb trust <path>` in
`comb get -v`, `comb check`, and the daemon log. When loading a trusted plugin, the daemon opens a private copy of the
exact bytes it verified so the file cannot be swapped on disk after the check.

## Live config reloads and `comb put`

The same trust boundary protects you from unexpected changes while the daemon is already running:

- **Your own `config.toml` and `conf.d/`:** Loaded at startup without prompting, and read-only live edits (formatting,
  intervals, non-acting templates) reload immediately. If a live reload adds or edits an acting call (`_.exec`,
  `_.execa`, `_.url`, `_.plugin`, or remote `listening`) in a file not yet approved at its current hash, comb keeps
  running the prior trusted definition so your prompt never breaks, and prints a warning pointing to
  `comb trust <file>`. Approving the file applies the edit right away.
- **Runtime `comb put`:** Read-only puts (plain data, or read-only `:template` and `:macro` overrides) apply
  immediately. If a `put` introduces an acting `:template` or `:macro`, or overrides data read by an acting template,
  comb falls back to the prior trusted template or underlying `:source` value and warns on stderr (or refuses the
  acting call if no prior trusted version exists).
- **Untrusted `.comb.toml` `var` and `macro`:** `var.<name>` and `macro.<name>` definitions in an untrusted
  `.comb.toml` follow the same rule as templates — read-only definitions apply immediately, while acting calls inside
  them (or imported from them) stay off until `comb trust <file>`, falling back to the last cached value with a stderr
  warning when one exists.
- **Shipped `defaults/`:** Always trusted without prompting.

## Where next

You've covered all of comb's core concepts: one tree of named values, resolved by walking up directories and down
`:final` → `:eval` → `:comb`, with caching, facets, and project trust built in.

- [Custom Providers](../custom-providers/overview.md): recipes for building your own sources and templates.
- [Built-in Providers](../providers/built-in-providers.md): every provider that ships out of the box.
- [Template library](../reference/template-library.md): every filter and helper function.
- [Command reference](../reference/cli-commands.md): every CLI command and flag.
