---
sidebar_position: 2
title: The cascade
---

# The cascade

## How comb resolves a query

When you query a key, comb starts at your current path and walks upward through each parent path until it finds a value. Values at each path act like stacked layers, with nearer paths sitting on top of parent paths.

At the bottom sits the global layer — the fallback above every path (including paths outside `$HOME`, such as `/tmp`; `comb` displays it as `~`), which answers when no nearer path has a value.

Put another way, resolving a tree is a deep merge from global down to your current path (`global → ~/code → ~/code/shop → ~/code/shop/web`), where each layer overrides only the fields it sets. comb calls this lookup the cascade, and every query follows it.

:::info
This page covers how comb resolves across paths. How comb resolves across facets is covered later in [Facets](./facets.md).
:::

## See it with a custom namespace

`comb put` stores a value in a custom namespace of your own (here, `team`). Start by storing a global default:

```shell-session
$ comb put team.name platform --global
```

Now override `team.name` for one specific path (omitting `--path` and `--global` defaults to your current path):

```shell-session
$ comb put team.name checkout --path ~/code/shop
```

Querying `team.name` from `~/code/shop/web` checks `~/code/shop/web`, walks up to `~/code/shop`, and returns `checkout`:

```shell-session
$ cd ~/code/shop/web
$ comb get team.name
checkout
```

Querying `team.name` from `~/notes` finds no nearer path layer, walks up to the global layer, and returns `platform`:

```shell-session
$ cd ~/notes
$ comb get team.name
platform
```

Remove the path override with `comb rm`:

```shell-session
$ comb rm team.name --path ~/code/shop
```

Querying from `~/code/shop/web` now falls through to the global layer again:

```shell-session
$ cd ~/code/shop/web
$ comb get team.name
platform
```

:::tip
Because the nearest layer wins, the global layer never overrides a path's own value — use it for defaults that individual projects can override.
:::

:::info
`comb put` writes to the `:put` facet (`team:put.name`). When you query `team.name`, comb resolves across facets at each path so manual puts can override computed values — covered in [The flow](./flow.md) and [Facets](./facets.md).
:::

## Each field resolves on its own

The cascade resolves one field at a time. Set `team.channel` on the global layer and `team.name` on `~/code/shop`:

```shell-session
$ comb put team.channel '#ops' --global
$ comb put team.name checkout --path ~/code/shop
```

Querying `team` from `~/code/shop` merges both layers into one tree:

```shell-session
$ cd ~/code/shop
$ comb get team
channel  #ops
name     checkout
```

:::warning
In some cases, deep merging across nested project roots does not make sense. Daemon Sources can opt into `| nearest` so the nearest project root answers alone instead of merging with parent roots — the built-in `git` Sources do this so a submodule does not inherit fields from an outer repository.
:::

**Next:** [The flow](./flow.md)
