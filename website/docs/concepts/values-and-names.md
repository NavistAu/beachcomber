---
sidebar_position: 1
title: One tree of values
---

# One tree of values

Everything comb knows is one tree of values, shaped like a JSON object. At the top are **namespaces** such as `git`, `battery`, and `team`. Inside each namespace are its **fields** — either a **leaf** (a terminal value like `"main"` or `80`) or a nested **node** (`links`) containing more fields.

```json
{
  "git":     { "branch": "main", "dirty": false, "staged": 0, … },
  "battery": { "percent": 80, "charging": false, … },
  "team":    { "name": "checkout", "links": { "chat": "#ops", "board": "https://example.com/board" } }
}
```

You read from the tree by **key**: the namespace and field names joined with dots (`namespace.field`). You can read at any depth to get a single leaf, a nested node, or an entire namespace:

```shell-session
$ comb get git.branch
main
$ comb get team.links.chat
#ops
$ comb get battery
charging  false
percent   80
status    unknown
```

A leaf prints as its value. A node or namespace prints as aligned `name  value` rows (nested nodes print as a tree). Add `-f json` for JSON output, or `-f sh` for shell assignments:

```shell-session
$ comb get team -f json
{
  "links": {
    "board": "https://example.com/board",
    "chat": "#ops"
  },
  "name": "checkout"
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
