---
sidebar_position: 11
title: Facets
---

# Facets

A value in comb can come from a source, a `comb put`, a persisted override (`comb persist`), or a template — and the
cascade can pick it up from any directory above you. When a value surprises you, **facets** let you inspect any layer
on its own.

Add `:<facet>` (or chained colons) to a namespace name to read a specific layer instead of the final resolved value:

| Ask for | Returns |
|---|---|
| `git.branch` / `git:final.branch` | The final resolved value you normally read |
| `prompt:eval.where` | The rendered template value (uses the cached `:memo` when fresh, otherwise renders live) |
| `prompt:eval:live.where` | A fresh template render, bypassing any cached memo |
| `prompt:memo.where` | The cached template render stored by `\| cache()` |
| `prompt:template.where` | The active template source text |
| `team:comb.name` | The daemon-stored value, ignoring client templates |
| `team:put.name` / `team:persist.name` | Ephemeral (`comb put`) or durable (`comb persist`) user values |
| `git:source.branch` | Only what the Source computed, ignoring any `put` or `persist` over it |
| `git:cache.branch` | Metadata about how the daemon cached the value (age, origin, watches) |

Each facet has the same shape as the namespace itself, so you can read an entire facet or a single field:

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

## How layers resolve \{#the-facet-resolution-cascade\}

A bare key like `foo.bar` is shorthand for `foo:final.bar`. comb resolves it from left to right through three top-level
stages — `:final`, `:eval`, and `:comb`:

```text
:final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )
```

A few rules govern how these layers interact:

- **Value facets vs. code facets:** `:final`, `:eval*`, and `:comb*` always return values. `:template*` and `:macro`
  return template source text.
- **Non-destructive overlays:** Every writable stage (`:final`, `:template`, `:comb`) layers an ephemeral `:put` tier
  above a durable `:persist` tier. `comb put` shadows `comb persist` without deleting it; removing or expiring the
  `:put` exposes `:persist` again.
- **Fall-through:** If `:eval` has no template (or a multi-tag template renders blank), resolution falls through to
  `:comb`. To override a templated key with a static value without running Jinja, write directly to `:final`
  (`comb put foo:final.bar '42'`).

## Inspecting cache metadata (`:cache`) \{#what-the-daemon-knows\}

`:cache` answers "how old is this value, and what keeps it fresh?". You can read it directly on a namespace or suffix
it to a specific layer (such as `git:comb:source:cache.branch`):

```shell-session
$ comb get git:cache.branch
age_ms  26326
source  source(head)
watch
└─ .git/HEAD
…
```

Here, `git.branch` was computed 26 seconds ago by git's `head` source and refreshes whenever `.git/HEAD` changes.

## Timing and slow runs (`:stats`) \{#how-long-it-took-stats\}

`:stats` answers "how long did this take, and how often is it slow?". Like `:cache`, it is a read-only suffix with
three entry points:

- **`<p>:stats.<f>`** — stats for whichever layer answered the read.
- **`<p>:comb:source:stats.<f>`** — stats for the Source that owns `<f>` at the matching directory root. Every field
  produced by one Source shares the same stats, and a Source that has only ever failed still reports them.
- **`<p>:eval:memo:stats.<f>`** — timing for client-side renders of a memoised template field.

```shell-session
$ comb get git:comb:source:stats.branch
{"run_ms": 41, "max_ms": 6120, "p50_ms": 38, "p95_ms": 2210, "runs": 412, "slow": 3, "failed": 1, "window": 32, "slow_ms": 1000}
```

- `run_ms` is the wall-clock duration of the last run in whole milliseconds (runs under 1 ms report `0`).
- `max_ms`, `p50_ms`, and `p95_ms` summarize the most recent `window` runs (up to 32).
- `runs`, `slow`, and `failed` are cumulative counts since the daemon started. A run counts as slow when it exceeds the
  `slow_ms` threshold in effect when it finished. (Memos have no `failed` count because failed renders do not write a
  memo.)
- Layers without timed execution — such as a `put`, a `config` seed, a template without `cache()`, or a Source run
  in-process by `comb get` — return empty.

When `history = true` is enabled under [`[daemon.stats]`](../reference/configuration-reference.md#daemonstats) (off by
default), `<p>:comb:source:stats:history.<f>` returns per-run records (`{"at": …, "value": {"run_ms": 41, "slow": false, "failed": false}}`),
newest first. For a walkthrough on diagnosing slow providers, see
[Finding a slow Source](../about/debugging.md#finding-a-slow-source).

## Persisted fallbacks and history (advanced) \{#persisted-fallback-combsourcepersist-evalmemopersist-and-series-history\}

For durability across daemon restarts and time-series queries, comb also exposes SQLite-backed facets on demand (warm
reads never touch disk):

- **`:comb:source:persist`** (shorthand `:source:persist`) sits at the bottom of `:comb`. It is queried from SQLite
  only on a cold miss (after a daemon restart, decay eviction, or failed initial run) and returns the same value type
  as `:source` (for example, `battery:source:persist.percent` → `87`).
- **`:eval:memo:persist`** (shorthand `:memo:persist`) reads the latest persisted `:eval:memo` value from SQLite.
  Running `comb rm <p>:eval:memo:persist.<f>` tombstones the persisted record in SQLite without evicting the live
  in-memory `:eval:memo` entry.
- **`:history`** is a read-only suffix pulled on demand from SQLite (never held in RAM). It works on `<p>:history` as
  well as specific persisted layers (`:comb:source:history`, `:comb:persist:history`, `:eval:memo:history`,
  `:final:put:persist:history`, `:template:put:persist:history`). It returns a newest-first JSON array of
  `{"at": <unix_ms>, "value": <v>}` objects (default 50 entries), so subscripts like `battery:history.percent[0].value`
  work directly. For windowed queries (`--since`, `--until`, `--limit`, `--store`), use `comb history` or `_.history()`.

See the [Protocol Reference](../reference/protocol-reference.md) for the complete layer addressing and wire details.

## Seeing every layer at once

When debugging a key, two commands show the whole picture at once:

- **`comb get -vv <key>`** prints the full provenance tree for one key — every layer that could answer, which one won,
  and the exact canonical facet address you can pass to `comb get` or `comb rm`.
- **`comb inspect [path]`** (shorthand for path-scoped `comb status --tree`) shows every warm provider and rendered
  template visible at a directory, with all layers stacked in resolution order.

## Where next

You've covered all of comb's core concepts: one tree of values resolved across paths (the cascade) and layers (the flow), caching, configuration, trust, custom providers, and facets.

- [Built-in Providers](../providers/built-in-providers.md): every provider that ships out of the box.
- [Custom Providers](../custom-providers/overview.md): recipes for building your own Sources and templates.
- [Template library](../reference/template-library.md): every filter and helper function.
- [Command reference](../reference/cli-commands.md): every CLI command and flag.
