---
sidebar_position: 5
title: Configuration
---

# Configuration

## Where configuration lives

Beachcomber works with no configuration at all. You add configuration when you want values of your own that go beyond a `comb put` or `comb persist` — such as a named client template or a custom Source.

Configuration is loaded in four layers, from lowest to highest precedence, so later files override earlier ones:

1. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/defaults/`** — built-in providers shipped with comb (such as `git`, `battery`, and `terraform`). Read them to see how any built-in provider is written.
2. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml`** — your main configuration file. Create it when you first need it; comb watches it and reloads automatically on save.
3. **`${XDG_CONFIG_HOME:-~/.config}/beachcomber/conf.d/*.toml`** — optional split files loaded in filename order after `config.toml` (for example `50-work.toml`).
4. **`.comb.toml`** — optional project configuration placed in any path, applying to that path and its subdirectories.

:::warning
Do not edit files in `defaults/` directly — comb rewrites them on upgrade. To customize a built-in provider, override its keys in `config.toml` or `conf.d/` instead (see [Change a built-in provider](../custom-providers/change-a-shipped-provider.md)).
:::

### Project-scoped configuration

When a repository needs its own providers or overrides without affecting the rest of your machine, add a `.comb.toml` file at the project root. Any rule in `.comb.toml` that runs commands, makes network requests, or loads plugins stays disabled until you explicitly approve it.

:::info
See [Project files and trust](./trust.md) for how `.comb.toml` scoping and approval work.
:::

## Defining a named client template

When you want a client template from [Templates](./templates.md) to be readable by every tool — your shell prompt, tmux, editor, or scripts — give it a name in `config.toml`.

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

Every tool that reads `prompt.where` now shares one definition, updated in one place.

## Client tables vs. daemon tables

Notice the table header above starts with `client`. Every provider table in TOML starts with either `client` or `daemon`, matching where the work runs:

- **`[client.providers.<p>]`** holds client templates, evaluated locally by the CLI or SDK on every query.
- **`[daemon.providers.<p>]`** holds daemon Sources and daemon settings, computed once in the background and shared across all callers.

## Checking your configuration

If you save a configuration file with a syntax error, the daemon keeps running with the last valid configuration instead of crashing. Run `comb check config` to see what failed and where:

```shell-session
$ comb check config
  [FAIL] local    config(~/.config/beachcomber/config.toml): [client.providers.prompt] template.where:
                  syntax error: unexpected end of input, expected end of variable block
```

Every available setting is listed in the [configuration reference](../reference/configuration-reference.md).

**Next:** [Your own provider](./your-own-provider.md)
