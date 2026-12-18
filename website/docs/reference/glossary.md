---
sidebar_position: 8
title: Glossary
---

# Glossary

Canonical terms used across Beachcomber's documentation, CLI, and SDKs.

## Anatomy of a key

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
| **key** | The full lookup string passed to `comb get`, `comb put`, `comb watch`, or an SDK. | `git.branch`, `team.links.chat`, `git:cache.branch` |
| **namespace** | The top-level root of a subtree (everything before `:` or `.`). Usually populated by a **provider**, or created on the fly with `comb put` / `comb persist`. | `git`, `battery`, `team` |
| **facet** | Optional `:`-separated view on a namespace selecting metadata or a specific storage layer (such as `:cache`, `:stats`, `:template`, `:put`, `:persist`, `:history`). Chained qualifiers (`:comb:source:persist`) are **sub-facets**. | `:cache`, `:comb:source:persist` |
| **field** | Everything below the namespace after `.` (or `[index]`). | `branch`, `links.chat`, `items[0]` |
| **node** | An intermediate nested object inside a field. | `links` in `team.links.chat` |
| **leaf** | A terminal value inside a field (scalar or array; array elements can be read with `[index]`). | `chat` in `team.links.chat` |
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
