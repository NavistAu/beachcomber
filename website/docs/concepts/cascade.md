---
sidebar_position: 2
title: The cascade
---

# The cascade

## How comb resolves a query

When you query a key, comb starts at your current path and walks upward through each parent path until it finds a value.

Above every path sits the global layer, which answers when no nearer path has a value.

The nearest path layer wins. Beachcomber calls this upward path lookup the **cascade**, and every query follows it.

:::note
This page covers how comb resolves across paths. How comb resolves across storage layers and facets is covered later in [Where did this value come from?](./facets.md).
:::

## See it with a custom namespace

`comb put` stores a value in a custom namespace of your own (here, `team`). Start by storing a global default:

```shell-session
$ comb put team.name '"platform"' --global
```

Now override `team.name` for one specific path:

```shell-session
$ comb put team.name '"checkout"' --path ~/code/shop
```

Reading `team.name` now depends on your current path:

```shell-session
$ cd ~/code/shop/web
$ comb get team.name
checkout
$ cd ~/notes
$ comb get team.name
platform
```

From `~/code/shop/web`, comb checks `web`, walks up to `~/code/shop`, and returns `checkout`. From `~/notes`, it walks all the way up to the global layer and returns `platform`.

Remove the override with `comb rm`, and the global layer shows through again:

```shell-session
$ comb rm team.name --path ~/code/shop
$ cd ~/code/shop/web
$ comb get team.name
platform
```

:::note
`comb put` expects JSON values, which is why strings are wrapped in both single and double quotes (`'"platform"'`).
:::

## Globals are defaults

Because the nearest layer wins, a global value never overrides a path's own value.

It only fills in when no nearer path sets that key, making the global layer ideal for defaults that individual projects can override.

## Each field resolves on its own

The cascade resolves one field at a time. Set `team.channel` on the global layer and `team.name` on `~/code/shop`:

```shell-session
$ comb put team.channel '"#ops"' --global
$ comb put team.name '"checkout"' --path ~/code/shop
```

Reading `team` from `~/code/shop` merges both layers into one tree:

```shell-session
$ cd ~/code/shop
$ comb get team
channel  #ops
name     checkout
```

## Built-in namespaces cascade too

Built-in namespaces like `git` follow the exact same rule. `git` stores its fields at the repository's root path, so reading `git.branch` from `~/code/shop/web/src` walks up to `~/code/shop` and returns the same branch.

**Next:** [Where values come from](./where-values-come-from.md)
