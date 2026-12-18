---
sidebar_position: 6
title: Your own provider
---

# Your own provider

## Writing a daemon Source

A client template evaluates on every query, so it needs to stay fast. Reading and parsing files, running external commands, or querying an API belongs in a daemon Source, which the daemon runs once in the background and keeps fresh automatically.

Every Source table is a small pipeline of up to four fixed keys, each evaluated as a Jinja template inside the daemon:

| Key | Purpose | Required |
|---|---|---|
| `root` | Finds the path where this Source applies. If `root` returns empty, the Source does not fire; omit it for a global Source. | No |
| `data` | Fetches and parses the raw input once. | Yes |
| `result.<name>` | Picks individual fields out of `data` (`result.version` becomes `<provider>.version`). | Yes |
| `return` | Controls how the daemon keeps the Source fresh. Defaults to polling every minute while queried. | No |

Splitting `data` from `result` means expensive work runs once and produces as many fields as you need — for example, `git`'s `status` Source runs `git status` once and extracts `staged`, `unstaged`, `untracked`, and more. It also lets a later config layer override a single `result` field without duplicating `data`.

Suppose you want a custom provider `pkg` that exposes a project's name and version from its `package.json`:

```json title="~/code/shop/package.json"
{"name": "shop", "version": "1.4.0"}
```

To locate the project root, use comb's built-in helper namespace `_.` and its `_.lup()` ("look up", powered by [`liblup`](https://crates.io/crates/liblup)) function, which walks upward from your current path looking for a file or directory. If no `package.json` exists in any parent path, `_.lup('package.json')` returns empty and the Source does not run.

Add the Source under `[daemon.providers.pkg.sources.main]` in your configuration:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[daemon.providers.pkg.sources.main]
# _.lup() returns the file path; | dirname strips it to the containing project path
root = "{{ _.lup('package.json') | dirname }}"

# read loads the raw file text (relative to root); fromjson parses it into an object
data = "{{ 'package.json' | read | fromjson }}"

# Each result.<name> picks one field off data to expose as pkg.<name>
result.name = "{{ data.name }}"
result.version = "{{ data.version }}"

# watch() makes this a file-watched Source (re-runs on file change) instead of polled
return = "{{ result | watch('package.json') }}"
```

Save the file and query the new custom namespace from anywhere inside that project:

```shell-session
$ cd ~/code/shop/web
$ comb get pkg
name     shop
version  1.4.0
```

Edit `version` in `package.json` and run `comb get pkg` again — the daemon sees the watched file change and updates the cached value automatically.

:::info
We cover all refresh options (`watch`, `poll`, `ttl`, and failure backoff) in [Keeping a Source current](./keeping-a-source-current.md).
:::

## Projects inside projects: `nearest`

A monorepo can contain nested packages, each with its own `package.json`. Each one becomes its own `root`, and [the cascade](./cascade.md) merges them — so a field missing from the inner package falls up to the outer one:

```json title="~/code/mono/package.json"
{"name": "mono", "version": "2.0.0"}
```

```json title="~/code/mono/packages/ui/package.json"
{"name": "ui"}
```

```shell-session
$ cd ~/code/mono/packages/ui
$ comb get pkg
name     ui
version  2.0.0
```

Here `ui` has no `version`, so `pkg.version` cascaded down from `mono`. When you want the nearest root to answer alone — with nothing cascading from roots above it — pipe `return` through `| nearest`:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[daemon.providers.pkg.sources.main]
return = "{{ result | watch('package.json') | nearest }}"
```

```shell-session
$ cd ~/code/mono/packages/ui
$ comb get pkg
name  ui
```

All of `git`'s Sources use `| nearest` so a submodule never inherits the outer repository's branch.

## Reading other values in a Source

A Source's `data` line can read other keys by name, just like a client template:

```toml
data = "{{ git.branch }}"
```

Because Sources run inside the daemon, they only see stored daemon state (Sources, persists, and puts) — not client templates. Inside a Source, `git.branch` and `comb.git.branch` mean the same thing, and `comb check config` warns if a Source references a template-only key such as `aws.profile`.

## Multiple Sources and provider templates

A single provider can own several Sources (`[daemon.providers.<p>.sources.a]`, `[daemon.providers.<p>.sources.b]`), and by default the daemon merges their fields into one namespace. `git` splits its fields across multiple Sources so switching branches does not force a slow diff recount.

In addition to Sources, a daemon provider itself has provider-level `result` and `return` templates on `[daemon.providers.<p>]`. Most providers never touch them — they inherit defaults from the built-in prototype (`[daemon.providers._]`) that merge all Sources and attach any `[client.providers.<p>]` templates.

When you want the daemon itself to compute an extra field from the merged Sources (or control merge order across Sources), override `return` on `[daemon.providers.<p>]` and pipe through `| super` to keep the default plumbing:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[daemon.providers.pkg]
return = "{{ result | merge({'label': result.name ~ '@' ~ result.version}) | super }}"
```

```shell-session
$ cd ~/code/shop/web
$ comb get pkg.label
shop@1.4.0
```

## What a Source can fetch

Beyond reading files with `read`, a Source's `data` line can run commands (`_.exec()`), query HTTP APIs (`_.url()`), and call compiled plugins (`_.plugin()`).

:::info[Custom provider guides]
For runnable recipes covering files, commands, HTTP APIs, and plugins, see the [Custom Providers](../custom-providers/overview.md) guides and the [Configuration reference](../reference/configuration-reference.md#daemonprovidersp).
:::

**Next:** [A value's life](./a-values-life.md)
