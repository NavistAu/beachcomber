---
sidebar_position: 8
title: Glossary
---

# Glossary

Canonical terms used across Beachcomber's documentation, CLI, and SDKs.

## Anatomy of a key

A **key** is any lookup string you pass to `comb` — from a bare namespace (`battery`) to a nested leaf (`team.links.chat`) or a faceted lookup. Below is a fully qualified key showing every optional part:

```text
team:comb:source:persist.links.chat
│    │    └────┬───────┘ │     │
│    │     sub-facets   node  leaf
│    └─────────┴───────┘ └──┬──┘
│           facet          field
└─ namespace
└─────────────────────────────────┘
                key
```

## Tree terms

| Term | Meaning | Example |
|---|---|---|
| **state** | Everything the daemon holds across all directories, global entries, and facets. | — |
| **tree** | The resolved JSON-like view of **state** as seen from a specific directory (after cascading up to global). | — |
| **key** | Any lookup string passed to `comb get`, `comb put`, `comb watch`, or an SDK — a bare namespace, a node, or a leaf, with an optional facet. | `battery`, `team.links`, `git.branch`, `git:cache.branch` |
| **namespace** | The top-level **node** of a subtree (everything before `:` or `.`), and the only place a `:facet` can attach. Usually populated by a **provider**, or created on the fly with `comb put` / `comb persist`. | `git`, `battery`, `docker` |
| **facet** | Optional `:`-separated view on a namespace selecting metadata or a specific storage layer (such as `:cache`, `:stats`, `:template`, `:put`, `:persist`, `:history`). Chained qualifiers (`:comb:source:persist`) are **sub-facets**. | `:cache`, `:comb:source:persist` |
| **field** | Everything below the namespace after `.` (or `[index]`). | `branch`, `compose.project`, `items[0]` |
| **node** | An object in the tree containing child fields (a namespace is simply a top-level node). | `battery`, `compose` in `docker.compose.project` |
| **leaf** | A single scalar value at the end of a key (a string, number, boolean, or array; array elements can be read with `[index]`). | `percent` in `battery.percent` |
| **path** | A filesystem directory or file — never a key. | `~/code/shop`, `/etc/hosts`, `.` |

## Configuration and runtime terms

| Term | Meaning |
|---|---|
| **provider** | A configured TOML definition (`[daemon.providers.<p>]` and/or `[client.providers.<p>]`) that populates a namespace with Sources and/or client templates. |
| **Source** | A background fetcher inside a daemon provider (`[daemon.providers.<p>.sources.<s>]`) that gathers data on a `watch`, `poll`, or `ttl` schedule. A single provider can own multiple Sources. |
| **client template** | A Jinja expression under `[client.providers.<p>.template]` stored by the daemon and rendered inside the calling client (shell or SDK) with the caller's environment and directory. |
| **memo** | The cached output of a client template piped through `cache()`, stored in the daemon so subsequent reads skip re-running expensive work (such as `_.exec()`). |
| **layer** | A precedence level in configuration (`defaults/` → `config.toml` → `conf.d/` → `.comb.toml`) or in the directory cascade (`$PWD` → parent directories → global `~`). |
| **prototype (`_`)** | A `_`-named config table (`[daemon.providers._]`, `sources._`, `[client.providers._]`) that supplies defaults to real providers or Sources without creating a runnable entry of its own. |
