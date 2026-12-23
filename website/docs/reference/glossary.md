---
sidebar_position: 10
title: Glossary
---

# Glossary

Canonical terms used across Beachcomber's documentation, CLI, and SDKs. Every term below is automatically underlined with a hover tooltip on its first mention in each documentation section.

## Anatomy of a key

A **key** is any lookup string you pass to `comb` — from a bare namespace (`battery`) to a nested leaf (`docker.compose.project`) or a faceted lookup. Below is a fully qualified key showing every optional part:

```text
docker:comb:source:persist.compose.project
│      │    └────┬───────┘ │       │
│      │     sub-facets   node    leaf
│      └─────────┴───────┘ └───┬───┘
│             facet          field
└─ namespace
└────────────────────────────────────────┘
                   key
```

## Tree terms

### state \{#state\}
Everything the daemon holds across all paths, global entries, and facets.

### tree \{#tree\}
The resolved JSON-like view of state as seen from a specific path (after cascading up to global).

### key \{#key\}
Any lookup string passed to `comb get`, `comb put`, `comb watch`, or an SDK — a bare namespace (`battery`), a node (`docker.compose`), a leaf (`battery.percent`), or a faceted lookup (`battery:final.percent`).

### namespace \{#namespace\}
The top-level node of a subtree (everything before `:` or `.`), and the only place a facet can attach (for example `git`, `battery`, `docker`). Usually populated by a provider, or created on the fly with `comb put` / `comb persist`.

### facet \{#facet\}
Optional `:`-separated view on a namespace selecting metadata or a storage layer (`:final`, `:cache`, `:stats`, `:template`, `:put`, `:persist`, `:history`). Chained qualifiers (`:comb:source:persist`) are **sub-facets**.

### field \{#field\}
Everything below the namespace after `.` or `[index]` (for example `branch`, `compose.project`, `items[0]`).

### node \{#node\}
An object in the tree containing child fields — for example `battery` (a top-level namespace) or `compose` in `docker.compose.project`.

### leaf \{#leaf\}
A single scalar value at the end of a key (a string, number, boolean, or array; array elements can be read with `[index]`), such as `percent` in `battery.percent`.

### path \{#path\}
A filesystem directory or file (for example `~/code/shop`, `/etc/hosts`, `.`) — never a key.

### global \{#global\}
The fallback layer above every path, used when no nearer path sets a field (`comb put ... --global`).

### query \{#query\}
A read request for a key at a path (for example `comb get git.branch` or an SDK `get` call).

### cascade \{#cascade\}
The upward path lookup comb uses to resolve a query: checking your current path, then each parent path, then the global layer.

### flow \{#flow\}
The precedence order comb uses to resolve competing mechanisms and facets at a single path (for example, Source → persist → put → product, and the full `:final` → `:eval` → `:comb` chain). Together with the cascade across paths, flow is the second axis of query resolution.

## Configuration and runtime terms

### provider \{#provider\}
A configured TOML definition (`[daemon.providers.<p>]` and/or `[client.providers.<p>]`) that populates a namespace with Sources and/or client templates.

### Source \{#source\}
A background fetcher inside a daemon provider (`[daemon.providers.<p>.sources.<s>]`) that gathers data on a `watch`, `poll`, or `ttl` schedule. A single provider can own multiple Sources.

### put \{#put\}
An ephemeral value written into state via `comb put` or an SDK. It lives in daemon memory and clears when the daemon restarts.

### persist \{#persist\}
A durable value written into state via `comb persist` or an SDK. It is stored in SQLite so it survives daemon restarts, and is shadowed by any `put` at the same key.

### template \{#template\}
A Jinja expression that computes a value from other keys, functions, or environment variables.

### client template \{#client-template\}
A Jinja expression under `[client.providers.<p>.template]` stored by the daemon and evaluated inside the calling client (shell or SDK) with the caller's environment and path.

### product \{#product\}
The value produced by evaluating a template (as distinct from the template source text itself).

### memo \{#memo\}
The cached product of a client template piped through `cache()`, stored in the daemon so subsequent reads skip re-running expensive work (such as `_.exec()`).

### layer \{#layer\}
A precedence level in configuration (`defaults/` → `config.toml` → `conf.d/` → `.comb.toml`) or in the path cascade (current path → parent paths → global).

### prototype (`_`) \{#prototype\}
A `_`-named config table (`[daemon.providers._]`, `sources._`, `[client.providers._]`) that supplies defaults to real providers or Sources without creating a runnable entry of its own.
