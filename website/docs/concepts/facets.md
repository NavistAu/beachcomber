---
sidebar_position: 11
title: Facets
---

# Facets

## Reading a specific layer or metadata view

A query can be answered by a Source, a persist, a put, a memo, or a live template product — and [the cascade](./cascade.md) can pick it up from any parent path up to global. When a value surprises you, facets let you inspect any individual layer or metadata view on its own.

Attach `:<facet>` (or chained `:` sub-facets) to a namespace to query that layer instead of the final resolved value:

| Query | Returns |
|---|---|
| `terraform.workspace` / `terraform:final.workspace` | The final resolved value you normally read |
| `kubecontext:eval.context` | The template's product (reuses `:memo` when fresh, otherwise evaluates live) |
| `kubecontext:eval:live.context` | A fresh product, bypassing any cached memo |
| `kubecontext:memo.context` | The cached product stored by `\| cache()` |
| `kubecontext:template.context` | The active template source text |
| `terraform:comb.workspace` | The daemon-stored value, ignoring client templates |
| `terraform:put.workspace` / `terraform:persist.workspace` | Ephemeral (`comb put`) or durable (`comb persist`) pushed values |
| `terraform:source.workspace` | Only what the Source computed, ignoring any put or persist over it |
| `terraform:cache.workspace` | Metadata about how the daemon cached the value (age, origin, watches) |

Each facet has the same tree shape as the namespace itself, so you can query an entire facet node or a single field:

```shell-session
$ comb get terraform:put
workspace  debug
$ comb get terraform:source.workspace
staging
$ comb get kubecontext:template.context
{{ ('kubectl config current-context 2>/dev/null || true' | ... ) }}
$ comb get kubecontext:eval:live.context
prod-eu
```

## The full flow equation \{#the-facet-resolution-cascade\}

A bare key such as `terraform.workspace` is shorthand for `terraform:final.workspace`. At each path, [the flow](./flow.md) resolves it top-to-bottom through three stages — `:final`, `:eval`, and `:comb`:

```text
:final
  :put                            ; ephemeral static override (beats even templates)
  :put:persist                    ; durable static override
  :eval                           ; template product stage
    :memo                         ;   cached product in daemon memory
    :memo:persist                 ;   persisted cached product in SQLite
    :live                         ;   fresh product evaluated on query
      :template                   ;     template source text
        :put                      ;       ephemeral template override
        :put:persist              ;       durable template override
        :config                   ;       template from TOML config
  :comb                           ; daemon-stored value stage
    :put                          ;   ephemeral put (comb put)
    :put:persist                  ;   durable persist (comb persist)
    :source                       ;   Source value in daemon memory
    :source:persist               ;   persisted Source fallback in SQLite
```

Three rules govern how these stages interact:

- **Value facets vs. code facets:** `:final`, `:eval*`, and `:comb*` return values. `:template*` and `:macro` return template source text.
- **Non-destructive overlays:** Every writable stage (`:final`, `:template`, `:comb`) layers an ephemeral `:put` tier above a durable `:persist` tier. `comb put` shadows `comb persist` without deleting it; removing or expiring the put exposes `:persist` again.
- **Fall-through:** If `:eval` has no template (or renders empty), resolution falls through to `:comb`. To override a templated key with a static value without evaluating Jinja, write directly to `:final` (`comb put terraform:final.workspace pinned`).

## Inspecting cache metadata (`:cache`) \{#what-the-daemon-knows\}

`:cache` answers "how old is this value, and what keeps it fresh?". You can query it directly on a namespace or suffix it to a specific layer (such as `terraform:comb:source:cache.workspace`):

```shell-session
$ comb get terraform:cache.workspace
age_ms  26326
source  source(state)
watch
└─ .terraform/environment
…
```

Here, `terraform.workspace` was computed 26 seconds ago by `terraform`'s `state` Source and refreshes whenever `.terraform/environment` changes.

## Timing and slow runs (`:stats`) \{#how-long-it-took-stats\}

`:stats` answers "how long did this take, and how often is it slow?". Like `:cache`, it is a read-only suffix with three entry points:

- **`<p>:stats.<f>`** — stats for whichever layer answered the query.
- **`<p>:comb:source:stats.<f>`** — stats for the Source that owns `<f>` at the matching root path. Every field produced by one Source shares the same stats, and a Source that has only ever failed still reports them.
- **`<p>:eval:memo:stats.<f>`** — timing for client-side evaluations of a memoised template field.

```shell-session
$ comb get git:comb:source:stats.branch
{"run_ms": 41, "max_ms": 6120, "p50_ms": 38, "p95_ms": 2210, "runs": 412, "slow": 3, "failed": 1, "window": 32, "slow_ms": 1000}
```

- `run_ms` is the wall-clock duration of the last run in whole milliseconds (runs under 1 ms report `0`).
- `max_ms`, `p50_ms`, and `p95_ms` summarize the most recent `window` runs (up to 32).
- `runs`, `slow`, and `failed` are cumulative counts since the daemon started. A run counts as slow when it exceeds the `slow_ms` threshold in effect when it finished. (Memos have no `failed` count because failed evaluations do not write a memo.)
- Layers without timed execution — such as a put, a config seed, or a template without `cache()` — return empty.

When `history = true` is enabled under [`[daemon.stats]`](../reference/configuration-reference.md#daemonstats) (off by default), `<p>:comb:source:stats:history.<f>` returns per-run records (`{"at": …, "value": {"run_ms": 41, "slow": false, "failed": false}}`), newest first. For a walkthrough on diagnosing slow providers, see [Finding a slow Source](../about/debugging.md#finding-a-slow-source).

## Persisted fallbacks and history (advanced) \{#persisted-fallback-combsourcepersist-evalmemopersist-and-series-history\}

For durability across daemon restarts and time-series queries, comb exposes SQLite-backed facets on demand (warm queries never touch disk):

- **`:comb:source:persist`** (shorthand `:source:persist`) sits at the bottom of `:comb`. It is queried from SQLite only on a cold miss (after a daemon restart, decay eviction, or failed initial run) and returns the same value type as `:source` (for example, `battery:source:persist.percent` → `87`).
- **`:eval:memo:persist`** (shorthand `:memo:persist`) reads the latest persisted `:eval:memo` product from SQLite. Running `comb rm <p>:eval:memo:persist.<f>` tombstones the persisted record in SQLite without evicting the live in-memory `:eval:memo` entry.
- **`:history`** is a read-only suffix pulled on demand from SQLite (never held in RAM). It works on `<p>:history` as well as specific persisted layers (`:comb:source:history`, `:comb:persist:history`, `:eval:memo:history`, `:final:put:persist:history`, `:template:put:persist:history`). It returns a newest-first JSON array of `{"at": <unix_ms>, "value": <v>}` objects (default 50 entries), so subscripts like `battery:history.percent[0].value` work directly. For windowed queries (`--since`, `--until`, `--limit`, `--store`), use `comb history` or `_.history()`.

:::info[Protocol reference]
For the complete facet grammar, layer addressing, and wire protocol details, see the [Protocol Reference](../reference/protocol-reference.md).
:::

## Seeing every layer at once

When debugging a key, two commands show the whole picture at once:

- **`comb get -vv <key>`** prints the full provenance tree for one key — every layer that could answer, which one won, and the exact canonical facet key you can pass to `comb get` or `comb rm`.
- **`comb inspect [path]`** (shorthand for path-scoped `comb status --tree`) shows every warm provider and template visible at a path, with all layers stacked in resolution order.

## Where next

You've covered all of comb's core concepts: one tree of values resolved across paths (the cascade) and layers (the flow), caching, configuration, trust, custom providers, and facets.

- [Built-in Providers](../providers/built-in-providers.md): every provider that ships out of the box.
- [Custom Providers](../custom-providers/overview.md): recipes for building your own Sources and templates.
- [Template library](../reference/template-library.md): every filter and helper function.
- [Command reference](../reference/cli-commands.md): every CLI command and flag.
