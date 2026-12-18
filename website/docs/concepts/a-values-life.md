---
sidebar_position: 7
title: A value's life
---

# A value's life

## The three stages of a value's life

The comb daemon caches Source values so it does not have to recompute them on every query. Because cached values can go stale, every cached entry follows a lifecycle: how it starts, how it stays current, and when it is evicted.

This page follows two built-in values through that lifecycle: `terraform.workspace`, which updates when a file changes, and `battery.percent`, which updates on a timer.

### 1. Born on the first query

Nothing runs until someone queries it. The first `comb get terraform.workspace` inside a Terraform project runs the `terraform` Source, caches its fields at that root path, and returns the answer. Every query after that reads from the cache.

### 2. Kept current while queried

While a value is actively queried, the daemon keeps it fresh in one of two ways:

- **Watched** — `terraform.workspace` watches `.terraform/environment`. When `terraform workspace select` rewrites that file, the daemon immediately re-runs the Source and updates the cached value with no polling delay.
- **Polled** — `battery.percent` changes over time, so the daemon polls the `battery` Source every 30 seconds while it is being queried.

### 3. Evicted when nobody queries it

A polled Source only stays at full speed while someone is querying it. When queries stop, it goes through two phases:

1. **Unread grace window** — the Source keeps polling on its normal timer for a set number of unread runs (`battery` allows 4 unread runs at 30 seconds, or 2 minutes).
2. **Exponential decay** — once the grace window passes with no queries, the interval doubles on each step: 1 minute, then 2 minutes, 4 minutes, and 8 minutes. After four decay steps with no queries, the entry is evicted from memory, and the next query starts its life again at stage 1.

A query at any point resets the Source back to its normal timer immediately. This is why comb can serve every project you have ever opened without background work piling up: only what is actively queried stays warm.

## Watching the lifecycle with `comb status`

Run `comb status` to see where every cached value sits in its lifecycle (some columns omitted here for brevity):

```shell-session
$ comb status
  PROVIDER   FIELD      VALUE    AGE    POLL  TTL
  battery    percent    80       12s×1   18s  ★  30s×04 (2m)
  terraform  workspace  staging  41s       -  ★               ∙
```

- **AGE** is how long ago the Source last ran. The `×1` suffix counts how many refreshes have happened since anyone last queried the value.
- **POLL** is the countdown to the next timer run. `terraform.workspace` shows `-` because it waits on a file watch rather than a timer.
- **TTL** shows the lifecycle state. `★` means the entry is actively queried and kept current. `30s×04 (2m)` is the poll schedule: every 30 seconds, beginning decay after 4 unread runs. A number in place of `★` counts the remaining decay steps before eviction, and `∙` marks a file watch.

:::info
Client templates that run expensive work can also cache their product as a memo — covered in [Caching templates](./cache.md).
:::

**Next:** [Keeping a Source current](./keeping-a-source-current.md)
