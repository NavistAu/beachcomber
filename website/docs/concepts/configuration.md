---
sidebar_position: 6
title: Configuration
---

# Configuration

## Default configuration and layers

Beachcomber ships with a full set of built-in configuration out of the box: on first run it generates its default providers into `${XDG_CONFIG_HOME:-~/.config}/beachcomber/defaults/` along with the shell init script. Most users do not need to write any configuration until they want to customize a built-in provider, name a client template, or add a Source of their own.

Configuration is composed from five layers in precedence order (`:config( :project > :user > :ditty > :default )`), so later layers override earlier ones:

1. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/defaults/`** (`:config:default`) — built-in providers shipped with comb (`git`, `battery`, `terraform`, and more). Read these files to see how any shipped provider is built.
2. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/ditties/`** (`:ditty` / `:config:ditty`) — optional [ditties](../ditties/overview.md) installed via `comb ditty add`, loaded in the order listed in `ditties.toml`. Later ditties override earlier ones cleanly without half-merging colliding Sources.
3. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml`** (`:config:user`) — your main configuration file. Create it when you first need it; comb watches it and reloads automatically on save.
4. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/conf.d/*.toml`** (`:config:user`) — optional split files loaded in filename order after `config.toml` (for example `50-work.toml`).
5. **`.comb.toml`** (`:config:project`) — optional project configuration placed in any path, applying to that path and its subdirectories.

:::warning
Do not edit files in `defaults/` directly — comb rewrites them on upgrade. To customize a built-in provider, override its keys in `config.toml` or `conf.d/` instead (see [Change a built-in provider](../custom-providers/change-a-shipped-provider.md)).
:::

### Trusting configuration

Because Beachcomber configuration can run shell commands, make HTTP requests, and load plugins, loading arbitrary config without review is a security risk — for example, cloning a repository that contains a `.comb.toml`, or having another process modify a live-reloaded file in `config.toml` or `conf.d/`.

To protect against silent code execution, comb separates safe edits from acting calls (commands, network requests, plugins, and remote listeners):

- Non-acting edits in `config.toml` and `conf.d/` (such as formatting templates or toggling `enabled`) reload immediately with no prompt.
- Any `.comb.toml` file — and any new or modified acting call during a live reload of `config.toml` or `conf.d/` — is held back until you review and approve it with `comb trust`. While an edit is untrusted, the daemon keeps serving the prior trusted definition.

## What lives in a config file

Every TOML configuration file is split into two halves matching where the work runs:

- **`[daemon]` and `[daemon.providers.<p>]`** — daemon-wide settings (limits, HTTP, persistence stores, secrets, stats) and background providers (toggling built-in providers, tuning cache decay, or defining Sources).
- **`[client.providers.<p>]`** — client templates evaluated locally by the CLI or SDK on every query.

### Customizing a built-in provider

When you do not want a shipped provider running — for example, `battery` on a desktop workstation — disable it in `config.toml`:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[daemon.providers.battery]
enabled = false
```

Because `config.toml` loads after `defaults/`, this overrides `defaults/battery.toml` without touching the shipped file.

### Defining a named client template

When you want a client template from [Templates](./templates.md) to be readable by every tool — your shell prompt, tmux, editor, or scripts — define it under `[client.providers.<p>]`.

The table below creates a custom namespace `prompt` with one field, `where`:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[client.providers.prompt]
template.where = "{{ git.branch ~ ' on ' if git.branch }}{{ hostname.short }}"
```

Save the file and query it right away — there is nothing to restart:

```shell-session
$ cd ~/code/shop
$ comb get prompt.where
main on laptop
```

### Splitting overrides with `conf.d/`

As your configuration grows — or when you want machine- or work-specific overrides in a separate file — drop TOML files into `${XDG_CONFIG_HOME:-~/.config}/beachcomber/conf.d/`. Files load in filename order after `config.toml`, so `50-work.toml` can override a single key without duplicating the rest of your setup:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/conf.d/50-work.toml"
[client.providers.prompt]
template.where = "{{ git.branch ~ ' · ' if git.branch }}{{ aws.profile }}"
```

## Checking your configuration

If you save a configuration file with a syntax error, the daemon keeps running with the last valid configuration instead of crashing. Run `comb check config` to pinpoint what failed and where:

```shell-session
$ comb check config
  [FAIL] local    config(~/.config/beachcomber/config.toml): [client.providers.prompt] template.where:
                  syntax error: unexpected end of input, expected end of variable block
```

When multiple layers set the same key, run `comb check config --origins` to see the effective value of every setting and which file (`defaults/`, `config.toml`, or `conf.d/`) supplied it.

:::info[Configuration reference]
This page introduces how configuration is organized. For every daemon setting, provider option, and schema key, see the full [Configuration reference](../reference/configuration-reference.mdx).
:::

**Next:** [Project files and trust](./trust.md)
