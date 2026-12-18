---
sidebar_position: 1
title: One tree of values
---

# One tree of values

Everything comb knows is stored as a single JSON-like tree of values. Top-level entries are **namespaces** (`git`, `battery`, `docker`). Under each namespace are **fields**, which can be nested **nodes** (like `compose`) or **leaves** (single values like `"main"` or `80`).

```json
{
  "git":     { "branch": "main", "dirty": false, "staged": 0, … },
  "battery": { "percent": 80, "charging": false, "status": "discharging" },
  "docker":  { "running": true, "compose": { "running": 3, "unhealthy": 0 } }
}
```

You read from the tree by **key** — a bare namespace (`battery`), a nested node (`docker.compose`), or a leaf (`git.branch`, `docker.compose.running`):

```shell-session
$ comb get git.branch
main
$ comb get docker.compose.running
3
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

## A missing key is empty

Ask for a key that isn't in the tree and `comb get` prints nothing and exits `0` (pass `-S` / `--strict` if a script needs exit code `1` on a miss):

```shell-session
$ cd ~
$ comb get git.branch
$
```

Outside a repository there is no branch. A prompt asking for it simply shows nothing rather than breaking.

## Where you are matters

The tree you see depends on your current directory (**path**). `battery.percent` is **global** — the same everywhere — while `git.branch` belongs to the repository directory you are standing in.

How comb resolves values across directories is the next page. See the [Glossary](../reference/glossary.md) for the full terminology reference.

**Next:** [The cascade](./cascade.md)
