---
sidebar_position: 3
title: Where values come from
---

# Where values come from

## Three ways values enter state

Every value in state comes from one of three mechanisms. From the outside you query them all the same way with `comb get`, but they differ in who computes the value and when:

| Mechanism | Computed by | When | Example |
|---|---|---|---|
| Source | The comb daemon | In the background, kept fresh automatically | `git.branch` |
| Put | You, a script, or a hook | When you run `comb put` | `team.name` *(custom)* |
| Client template | The calling client (`comb` or an SDK) | On every query, using your shell's env and path | `aws.profile` |

## Sources: computed in the background

The first `comb` command you run starts a lightweight background process called the **daemon**.

A provider is a TOML configuration that populates a namespace (such as `git` or `battery`), and each background fetcher inside a provider is a Source.

The daemon only runs a Source when someone queries one of its fields. After that first query, the daemon keeps the value fresh in memory in one of three ways:

- **Watched** — re-runs automatically when underlying files change (for example, `git.branch` watches `.git/HEAD`, so `git switch` updates it immediately).
- **Polled** — re-runs on a timer when there is no file to watch (such as `battery.percent`).
- **TTL** — stays live for a fixed duration without background polling, then refreshes on the next query after it expires.

When nobody queries a Source for a while, the daemon checks it less often and eventually evicts it until the next query.

:::tip
Run `comb status` to see every cached field the daemon holds, its age, and when it will next refresh.
:::

## Puts: values you push

As you saw in [The cascade](./cascade.md), `comb put` writes a value directly into state from a script, hook, or app. Puts live in the daemon's memory and clear when the daemon restarts.

To keep a value across daemon restarts, use `comb persist` instead of `comb put`.

:::info
For expiring puts (`--ttl`) and persistent stores, see [Store your own values](../custom-providers/data-you-push.md).
:::

## Client templates: computed on query

A client template is a Jinja expression that computes a value from other keys or environment variables (for example, `aws.profile` reads `$AWS_PROFILE`).

The daemon stores the template text and hands it to the calling client (`comb` or an SDK), which renders it locally using your current path and shell environment. That makes client templates the right tool whenever a value depends on your shell's environment variables.

:::info
We'll walk through writing template expressions on the next page, [Templates](./templates.md).
:::

## When multiple mechanisms set the same key

More than one mechanism can supply the same key. Stored values (Sources and puts) follow [the cascade](./cascade.md), with a put winning over a Source at the same path.

A client template always runs on top of stored values, wherever the template was defined, because it renders locally at your current path.

For example, inside a repository at `~/code/shop` where `git`'s Source sets `git.branch` to `main`:

| What is set | Query result in `~/code/shop` |
|---|---|
| Only `git`'s Source (`main`) | `main` |
| Plus a global put (`from-a-put`) | `main` |
| Plus a put on `~/code/shop` (`put-here`) | `put-here` |
| Plus a global client template that uppercases the stored branch | `PUT-HERE` |

:::info
To inspect each layer separately (for example `git:put.branch` vs `git:source.branch`), see [Where did this value come from?](./facets.md).
:::

**Next:** [Templates](./templates.md)
