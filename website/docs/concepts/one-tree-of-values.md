---
sidebar_position: 1
title: One tree of values
---

# One tree of values

## State and the tree

Everything comb knows lives in its **state** — a JSON-like dataset of values. When you query comb, it presents that state as a single **tree**: top-level entries are **namespaces** (`git`, `battery`, `docker`), and under each namespace are **fields** made up of nested **nodes** (like `compose`) and **leaves** (single scalar values like `"main"` or `80`).

```json
{
  "git":     { "branch": "main", "dirty": false, "staged": 0, … },
  "battery": { "percent": 80, "charging": false, "status": "discharging" },
  "docker":  { "running": true, "compose": { "running": 3, "unhealthy": 0 } }
}
```

## Reading by key

You read from the tree by **key** — a leaf (`git.branch`, `docker.compose.running`), a nested node (`docker.compose`), or a whole namespace (`battery`):

```shell-session
$ comb get git.branch
main
$ comb get docker.compose.running
3
$ comb get docker.compose
running    3
unhealthy  0
$ comb get battery
charging  false
percent   80
status    discharging
```

A leaf prints as its value. A node or namespace prints as aligned `name  value` rows (nested nodes print as a tree). Add `-f json` to get the same key as JSON, or `-f sh` for shell assignments:

```shell-session
$ comb get battery -f json
{
  "charging": false,
  "percent": 80,
  "status": "discharging"
}
```

:::note
A key also has a fully qualified form, such as `comb get battery:final.percent`. Beachcomber calls the `:final` part a **facet**, and it always comes right after the namespace. Facets hold **state** **layers** and metadata — we'll cover them in [Where did this value come from?](./facets.md).
:::

## A missing key is empty

Ask for a key that isn't in the tree and `comb get` prints nothing and exits `0` (pass `-S` / `--strict` if a script needs exit code `1` on a miss):

```shell-session
$ cd ~
$ comb get git.branch
$
```

Outside a repository there is no branch. A prompt asking for it simply shows nothing rather than breaking.

## Where you are matters

From any **path**, comb resolves its **state** into a single **tree** for where you are standing — combining **global** values (`battery.percent`, the same everywhere) with **path** **layers** (`git.branch` for the repository you're in).

How comb resolves values across paths is the next page.

**Next:** [The cascade](./cascade.md)
