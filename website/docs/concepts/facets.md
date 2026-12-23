---
sidebar_position: 11
title: Facets
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# Facets

## Reading a specific layer

A normal query (`comb get terraform.workspace`) walks [the cascade](./cascade.md) and [the flow](./flow.md) to give you one final answer. When you want to look behind that answer — to see what the Source returned, what a put overrode, or what template is attached — add `:<facet>` after the namespace:

```shell-session
$ cd ~/infra/shop

# Final resolved answer (shorthand for terraform:final.workspace)
$ comb get terraform.workspace
DEBUG

# Just the active template text
$ comb get terraform:template.workspace
{{ comb.terraform.workspace | upper }}

# Just the daemon's stored value (skipping templates)
$ comb get terraform:comb.workspace
debug

# Just the underlying Source (skipping puts and persists)
$ comb get terraform:source.workspace
staging
```

Every facet keeps the same tree shape as its namespace, so you can query either a whole facet node (`comb get terraform:put`) or a single field (`comb get terraform:put.workspace`). Short forms like `:put`, `:persist`, and `:source` are aliases for their canonical layers (`:comb:put`, `:comb:put:persist`, `:comb:source`).

## The full flow \{#the-facet-resolution-cascade\}

Every bare key is shorthand for `<namespace>:final.<field>`. Stored values (`:comb`) and templates (`:eval`) each cascade across paths independently, and then the flow resolves through three stages — **`:final`**, **`:eval`**, and **`:comb`** — falling through on a miss:

<Tabs>
  <TabItem value="diagram" label="Diagram" default>

```mermaid
flowchart LR
  subgraph final[":final"]
    direction TB
    fp[":put"] --> fpp[":put:persist"]
  end

  subgraph eval[":eval (product)"]
    direction TB
    em[":memo"] --> emp[":memo:persist"] --> el[":live"]
    subgraph template[":template (code)"]
      direction TB
      tp[":put"] --> tpp[":put:persist"] --> tc[":config"]
    end
    el -.->|evaluates| template
  end

  subgraph comb[":comb (daemon state)"]
    direction TB
    cp[":put"] --> cpp[":put:persist"] --> cs[":source"] --> csp[":source:persist"]
  end

  final -->|miss| eval -->|miss| comb
```

  </TabItem>
  <TabItem value="equation" label="Equation">

```lisp
(:final
  :put                                    ; ephemeral static override
  :put:persist                            ; durable static override
  (:eval                                  ; template product
    :memo                                 ;   cached product in daemon memory
    :memo:persist                         ;   persisted cached product in SQLite
    (:live                                ;   fresh product evaluated on query
      (:template                          ;     template source text
        :put                              ;       ephemeral template override
        :put:persist                      ;       durable template override
        :config)))                        ;       template from TOML config
  (:comb                                  ; daemon state
    :put                                  ;   ephemeral put (comb put)
    :put:persist                          ;   durable persist (comb persist)
    :source                               ;   Source value in daemon memory
    :source:persist))                     ;   persisted Source fallback in SQLite
```

  </TabItem>
</Tabs>

### Why this order?

Each stage has a distinct job in the chain:

- **`:final` comes first** so you can pin any key to a static value (`comb put terraform:final.workspace pinned`) and bypass client templates altogether without editing or deleting the template.
- **`:eval` comes second** so client templates can reshape or style the stored value underneath them. If no template is defined (or it evaluates empty), resolution falls through cleanly to `:comb`:
  - **Cached vs. live:** `:eval` checks the in-memory `:memo` first (running the template's pre-`cache()` prefix to validate `ttl()`, `watch()`, and hash inputs), then falls back to the SQLite `:memo:persist`, and only evaluates `:live` on a miss.
  - **Template lookup:** `:live` loads the template text from `:template`, which has its own `:put` → `:put:persist` → `:config` chain so you can override a configured template at runtime without editing TOML.
- **`:comb` comes third** as the daemon's stored baseline: ephemeral `:put` overrides durable `:persist`, both override the live `:source`, and `:source:persist` provides a cold-start fallback after a daemon restart or eviction.
- **`:put` sits above `:persist` in every writable stage** so temporary overrides are non-destructive — removing or expiring a put exposes the persisted value underneath again.

*(Value facets `:final`, `:eval*`, and `:comb*` return values; code facets `:template*` return template source text.)*

## The `:config` cascade \{#the-config-cascade\}

Configuration layers compose through their own `:config` facet in precedence order:

```text
:config( :project > :user > :ditty > :default )
```

| Facet | What it reads |
|---|---|
| `:config` | Composite of all four config tiers |
| `:config:project` | Project `.comb.toml` files |
| `:config:user` | Your `config.toml` and `conf.d/*.toml` |
| `:config:ditty` (shorthand `:ditty`) | Installed [ditties](../ditties/overview.md) in `ditties.toml` order |
| `:ditty:<name>` / `:config:ditty:<repo>/<name>` | One specific installed ditty |
| `:config:default` | Built-in `defaults/*.toml` shipped with comb |

`:ditty` is dormant when no ditties are installed. When multiple ditties are installed, each ditty is its own layer ordered by `ditties.toml`: colliding Sources or templates across two ditties never half-merge — the higher-precedence ditty wins cleanly, and only the winning Source runs on normal reads. You can inspect any tier directly:

```shell-session
# Built-in default definition vs. a specific installed ditty
$ comb get git:config:default.branch
$ comb get github:ditty.prs
$ comb get github:ditty:cove/github.prs
```

## Read-only inspection facets

Four read-only facets let you inspect cache metadata, execution timing, persisted history, and access-control policies without changing state.

### Cache metadata (`:cache`) \{#what-the-daemon-knows\}

Bare `<p>:cache.<f>` shows metadata for whichever layer currently wins a read of `<p>.<f>` — its age, which Source or memo produced it, and what keeps it fresh:

```shell-session
$ comb get terraform:cache.workspace
age_ms  26326
source  source(state)
watch
└─ .terraform/environment
```

`:cache` also attaches as a suffix to **any** specific layer facet — such as `:source:cache` (`:comb:source:cache`), `:memo:cache` (`:eval:memo:cache`), `:put:cache` (`:comb:put:cache`), `:persist:cache`, or `:template:put:cache` — so you can inspect that layer's metadata even when a higher layer shadows it:

```shell-session
# Inspect the underlying Source's cache metadata even when a put or template wins
$ comb get terraform:source:cache.workspace

# Inspect a memoised template leaf's cache metadata directly
$ comb get kubecontext:memo:cache.context
```

### Timing and slow runs (`:stats`) \{#how-long-it-took-stats\}

`:stats` reports timing percentiles and failure counts for a Source (`<p>:comb:source:stats.<f>`) or a cached memo (`<p>:eval:memo:stats.<f>`):

```shell-session
$ comb get git:comb:source:stats.branch
{"run_ms": 41, "max_ms": 6120, "p50_ms": 38, "p95_ms": 2210, "runs": 412, "slow": 3, "failed": 1, "window": 32, "slow_ms": 1000}
```

For a walkthrough on tracking down slow providers, see [Finding a slow Source](../about/debugging.md#finding-a-slow-source).

### Past samples (`:history`) \{#persisted-fallback-combsourcepersist-evalmemopersist-and-series-history\}

When a Source or memo persists samples to SQLite (such as `battery.percent`), `:history` queries those records on demand without holding them in memory. It returns a newest-first JSON array of `{"at": <unix_ms>, "value": <v>}` entries, so subscripts work directly:

```shell-session
$ comb get battery:history.percent[0]
{"at": 1766100000000, "value": 87}
```

`:history` works on a whole namespace (`battery:history.percent`) or on a specific persisted layer (such as `:comb:source:history` or `:eval:memo:history`). For windowed queries (`--since`, `--until`, `--limit`), use `comb history` or `_.history()`.

To read just the single latest persisted fallback directly, query `:source:persist` (for Sources) or `:memo:persist` (for memos).

:::tip
You can feed `:history` or `_.history()` into time-series helpers like `avg`, `delta`, `rate`, and `_.spark()` to build trends, rate-of-change indicators, and sparklines — that's how built-in fields like `battery.trend` and `battery.rate_per_hour` work. See the [Template library](../reference/template-library.mdx).
:::

### Access control policies (`:acl`) \{#access-control-policies\}

`:acl` exposes the read-only access-control policies governing writes (`put`, `persist`), deletes (`rm`), and refreshes (`refresh`). Policies attach as facets at `*:acl` (global), `_:acl` (built-in self-provider), or `<p>:acl` (provider-scoped), and cascade across paths like any other facet:

```shell-session
# Inspect the built-in self-provider policies
$ comb get _:acl

# Inspect all active global policies
$ comb get *:acl
```

Policies are read-only over the wire and evaluate with explicit-deny-wins semantics. For the full rule syntax, `version = 1` schema, resource globs, and sandboxed template conditions, see [Access Control (`:acl`)](../reference/acl.mdx).

## Seeing every layer at once

When debugging why a key returned a specific value, two commands show the whole stack at once:

- **`comb get -vv <key>`** prints the full provenance tree for one key — every layer that could answer, which one won, and the exact facet key you can pass to `comb get` or `comb rm` (while `-v` prints a compact summary and warnings).
- **`comb inspect [path]`** shows every warm provider and template visible at a path, with all layers stacked in resolution order.

:::info[Protocol reference]
For the complete facet grammar, sub-facet chaining rules, and wire protocol details, see the [Protocol Reference](../reference/protocol-reference.mdx).
:::

## Where next

You've covered all of comb's core concepts: one tree of values resolved across paths (the cascade) and layers (the flow), caching, configuration, trust, custom providers, and facets.

- [Built-in Providers](../providers/built-in-providers.mdx): every provider that ships out of the box.
- [Ditties](../ditties/overview.md): install community providers, native plugins, and external commands.
- [Custom Providers](../custom-providers/overview.md): recipes for building your own Sources and templates.
- [Template library](../reference/template-library.mdx): every filter and helper function.
- [Command reference](../reference/cli-commands.mdx): every CLI command and flag.
