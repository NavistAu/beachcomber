---
sidebar_position: 10
title: Where did this value come from?
---

# Where did this value come from?

A value can come from a source, a put, a persisted override, or a template, and the cascade can find it in any
directory above you. When a value surprises you, you can inspect any stage or layer on its own.

## The facet resolution cascade

A bare key `foo.bar` resolves `foo:final.bar` through a hierarchical facet cascade:

```text
:final( :put > :persist > :eval( :memo > :live( :template( :put > :persist > :config ) ) ) > :comb( :put > :persist > :source > :latest ) )
```

- **Value facets** (`:final`, `:eval*`, `:comb*`) always return values.
- **Code facets** (`:template*`, `:macro`) always return template source text.
- **Non-destructive overlays:** every writable stage (`:final`, `:template`, `:comb`) has an ephemeral `:put` tier over
  a durable `:persist` tier. `comb put` shadows `comb persist` without deleting it; removing or expiring `:put` exposes
  `:persist` again.
- **Fall-through:** if `:eval` has no template (or a multi-tag template renders blank), resolution falls through to
  `:comb`. To force a static value over a templated key without running Jinja, write to `:final` (`comb put
  foo:final.bar '42'`).

Add a colon (or chained colons) to a namespace's name to address any stage or tier directly:

| ask for | to see |
|---|---|
| `git.branch` / `git:final.branch` | the resolved value (`:final:put > :final:persist > :eval > :comb`) |
| `prompt:eval.where` | the rendered template value (uses `:eval:memo` when fresh, else `:eval:live`) |
| `prompt:eval:live.where` | a fresh template render, bypassing `:eval:memo` |
| `prompt:memo.where` (`:eval:memo`) | the cached render stored by `\| cache()` |
| `prompt:template.where` | the active template text (`:template:put > :template:persist > :template:config`) |
| `team:comb.name` | the daemon data stage (`:comb:put > :comb:persist > :comb:source > :comb:latest`) |
| `team:put.name` / `team:persist.name` | ephemeral (`:comb:put`) or durable (`:comb:persist`) user values |
| `git:source.branch` | only what the Source computed, ignoring any `put` or `persist` over it |
| `battery:latest.percent` (`:comb:latest`) | the latest persisted record from SQLite on cold start / eviction, type-uniform with `:source` |
| `battery:history.percent` (or `<layer>:history`) | newest-first `[{at, value}, ...]` series pulled on demand from SQLite (default 50, read-only) |
| `git:cache.branch` (or `<layer>:cache`) | what the daemon knows about each value (or a specific layer) |

These views are called **facets**. Each one has the same shape as the namespace, so you can read a whole facet or
one value in it:

```shell-session
$ comb get team:put
name  checkout
$ comb get prompt:template
where  {{ git.branch ~ ' · ' if git.branch }}{{ team.name }}
$ comb get git:source.branch
main
$ comb get prompt:eval:live.where
main · checkout
```

## What the daemon knows

`:cache` answers "how old is this, and what keeps it fresh?", and can be suffixed to any layer (`git:comb:source:cache.branch`):

```shell-session
$ comb get git:cache.branch
age_ms  26326
source  source(head)
watch
└─ .git/HEAD
…
```

`git.branch` was made 26 seconds ago by git's `head` source, and is made again when `.git/HEAD` changes.

## Persisted fallback (`:comb:latest`) and series (`:history`)

- **`:comb:latest`** (shorthand `:latest`) sits at the bottom of `:comb` (`:put > :persist > :source > :latest`). It is queried on demand from SQLite only on a cold miss (after a daemon restart, decay eviction, or failed initial run), so warm reads never touch disk. Because it returns the leaf's own scalar/object value (`battery:latest.percent` → `87`), the cascade stays 100% type-uniform.
- **`:history`** is a read-only structured suffix (like `:cache`) pulled on demand from SQLite (never held in RAM). Valid forms include `<p>:history[.addr]`, `<p>:comb:source:history[.addr]`, `<p>:comb:persist:history[.addr]`, `<p>:eval:memo:history[.addr]`, and `<p>:final:persist:history[.addr]`. It returns a newest-first JSON array of `{"at": <unix_ms>, "value": <v>}` objects (default 50 entries), so `battery:history.percent[0].value` works directly with key subscripts. For windowed queries (`--since`, `--until`, `--limit`, `--store`), use `comb history` or `_.history()`.

## Every layer at once

- **`comb get -vv <key>`** prints the full provenance tree for one key — every layer that could answer, which one won,
  and the exact canonical address you can pass to `comb get` or `comb rm`.
- **`comb inspect [path]`** (shorthand for path-scoped `comb status --tree`) shows every warm provider and rendered
  template visible at a directory, with all layers stacked in resolution order.

That's the whole of comb: one tree of named values, each found by walking up from where you are and walking down
`:final` → `:eval` → `:comb`.

## Where next

- [Custom Providers](../custom-providers/overview.md): recipes for your own values.
- [Built-in Providers](../providers/built-in-providers.md): everything that ships.
- [Template library](../reference/template-library.md): every filter and function.
- [Command reference](../reference/cli-commands.md): every command and flag.
