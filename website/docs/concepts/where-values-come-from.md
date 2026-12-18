---
sidebar_position: 3
title: Where values come from
---

# Where values come from

## Three ways values enter state

Every value in state comes from one of three mechanisms. From the outside you query them all the same way with `comb get`, but they differ in who computes the value and when:

| Mechanism | Computed by | When | Example |
|---|---|---|---|
| **Source** | The comb daemon | In the background, kept fresh automatically | `git.branch` |
| **Put** | You, a script, or a hook | When you run `comb put` or `comb persist` | `team.name` |
| **Client template** | The calling client (`comb` or an SDK) | On every query, using your shell's env and path | `prompt.git` |

## Sources: computed in the background

The first `comb` command you run starts a lightweight background process called the **daemon**. A provider is a TOML configuration that populates a namespace (such as `git` or `battery`), and each background fetcher inside a provider is a Source.

The daemon only runs a Source when someone queries one of its fields. After that first query, the daemon keeps the value fresh in memory in one of two ways:

- **Watched** — re-runs automatically when underlying files change (for example, `git.branch` watches `.git/HEAD`, so `git switch` updates it immediately).
- **Polled** — re-runs on a timer when there is no file to watch (such as `battery.percent`).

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

A client template is a Jinja expression that computes a value from other keys or environment variables (for example, combining `git.branch` with `$AWS_PROFILE`).

The daemon stores the template text and hands it to the calling client (`comb` or an SDK), which renders it locally using your current path and shell environment. That makes client templates the right tool whenever a value depends on your shell's environment variables.

The next page walks through writing templates.

## When multiple mechanisms set the same key

More than one mechanism can supply the same key. For example, inside a repository at `~/code/shop` where `git`'s Source sets `git.branch` to `main`, you might also have a put or a client template for `git.branch`:

| What is set | Query result in `~/code/shop` |
|---|---|
| Only `git`'s Source (`main`) | `main` |
| Plus a global put (`from-a-put`) | `main` |
| Plus a put on `~/code/shop` (`put-here`) | `put-here` |
| Plus a global client template (`{{ comb.git.branch \| upper }}`) | `PUT-HERE` |

Stored values (Sources and puts) follow [the cascade](./cascade.md): comb walks up from your current path and takes the nearest layer. That is why the repository's `main` beats a global put, while a put at the same path (`~/code/shop`) beats the Source.

A client template always runs on top of stored values, wherever the template was defined, because it renders locally at your current path. Prefixing a key with `comb.` inside a template reads the underlying stored value (`comb.git.branch` → `put-here`) instead of recursing into the template itself.

:::info
To inspect each layer separately (for example `git:put.branch` vs `git:source.branch`), see [Where did this value come from?](./facets.md).
:::

**Next:** [Templates](./templates.md)
