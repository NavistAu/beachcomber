---
sidebar_position: 3
title: Where values come from
---

# Where values come from

## Three ways values enter state

Every value in state comes from one of three mechanisms. You query them all the same way with `comb get`, but they differ in where the value is computed and when:

| Mechanism | Computed by | When |
|---|---|---|
| Source | The comb daemon | In the background, kept fresh automatically |
| Put | CLI (`comb put` / `comb persist`) or SDK | When written |
| Template | CLI or SDK | On every query, using your shell's env and path |

## Sources: computed in the background

The first `comb` command you run starts a lightweight background process called the **daemon**.

A provider is a TOML configuration that populates a namespace (such as `git` or `battery`).

A provider's fields come from one or more Sources (or from provider-level templates that compute fields from those Sources). Splitting a provider into multiple Sources lets fast and slow fields refresh on independent schedules.

The daemon only runs a Source when someone queries one of its fields, then keeps it fresh in one of two ways:

- **Watched** — re-runs automatically when underlying files change (for example, `direnv` watches `.envrc` and `mise` watches `mise.toml`).
- **Polled** — re-runs on a timer (such as `battery.percent`). When nobody queries a polled Source for a while, its interval decays exponentially until the daemon evicts it.
  - **TTL** — shorthand for a one-shot timer that stays live for a fixed duration with no background polling, then refreshes on the next query after it expires.

:::tip
Run `comb status` to see every cached field the daemon holds, its age, and when it will next refresh.
:::

## Puts: values you push

As you saw in [The cascade](./cascade.md), `comb put` writes a value directly into state from the CLI or an SDK. Puts live in the daemon's memory and clear when the daemon restarts.

To keep a pushed value across daemon restarts, use `comb persist` instead of `comb put`.

:::info
See [Store your own values](../custom-providers/data-you-push.md) for expiring puts and custom persistence stores.
:::

## Templates: computed on query

A client template is a Jinja expression that computes a value from other keys or environment variables (for example, `aws.profile` reads `$AWS_PROFILE`).

The daemon stores the template text and hands it to the CLI or SDK, which renders it locally using your current path and shell environment. That makes templates the right tool whenever a value depends on your shell's environment.

:::info
We'll walk through writing templates on the next page, [Templates](./templates.md).
:::

## Precedence when multiple mechanisms set the same key

More than one mechanism can supply the same key. At any given path, precedence runs from highest to lowest:

1. **Template** — always runs on top of stored values because it renders locally on every query.
2. **Put** — overrides a Source at the same path.
3. **Source** — provides the baseline cached value at its path.

Because Sources and puts are stored values, they still follow [the cascade](./cascade.md) — a Source at a nearer path beats a put on the global layer.

For example, inside a repository at `~/code/shop` where `git` sets `git.branch` to `main`:

| What is set | Result in `~/code/shop` |
|---|---|
| `git` Source at `~/code/shop` (`main`) | `main` |
| + global put (`from-a-put`) | `main` *(nearer path wins)* |
| + put at `~/code/shop` (`put-here`) | `put-here` *(put beats Source at same path)* |
| + template that uppercases `git.branch` | `PUT-HERE` *(template runs on top)* |

:::info
To inspect each layer separately (for example `git:put.branch` vs `git:source.branch`), see [Facets](./facets.md).
:::

**Next:** [Templates](./templates.md)
