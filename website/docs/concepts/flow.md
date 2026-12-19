---
sidebar_position: 3
title: The flow
---

# The flow

## Four ways values enter state

Every value in state comes from one of four mechanisms. You query them all the same way with `comb get`, but they differ in where the value is computed and when:

| Mechanism | Computed by | When |
|---|---|---|
| Source | The comb daemon | In the background, kept fresh automatically |
| Persist | CLI (`comb persist`) or SDK | When written (durable across daemon restarts) |
| Put | CLI (`comb put`) or SDK | When written (in memory, clears on daemon restart) |
| Template | CLI or SDK | On every query, using your shell's env and path |

## Sources: computed in the background

The first `comb` command you run starts a lightweight background process called the **daemon**.

A provider is a TOML configuration that populates a namespace (such as `git` or `battery`).

A provider's fields come from one or more Sources. Splitting a provider into multiple Sources lets fast and slow fields refresh on independent schedules.

The daemon only runs a Source when someone queries one of its fields, then keeps it fresh in one of two ways:

- **Watched** — re-runs automatically when underlying files change (for example, `direnv` watches `.envrc` and `mise` watches `mise.toml`).
- **Polled** — re-runs on a timer (such as `battery.percent`). When nobody queries a polled Source for a while, its interval decays exponentially until the daemon evicts it.
  - **TTL** — shorthand for a one-shot timer that stays live for a fixed duration with no background polling, then refreshes on the next query after it expires.

:::tip
Run `comb status` to see every cached field the daemon holds, its age, and when it will next refresh.
:::

## Puts and persists: values you push

As you saw in [The cascade](./cascade.md), `comb put` writes an ephemeral value directly into state from the CLI or an SDK. It lives in the daemon's memory and clears when the daemon restarts.

To keep a pushed value across daemon restarts, use `comb persist` instead. A `comb put` at the same key shadows `comb persist` without deleting it — removing or expiring the put exposes the persisted value again.

:::info
See [Store your own values](../custom-providers/data-you-push.md) for expiring puts and custom persistence stores.
:::

## Templates: computed on query

A client template is a Jinja expression that computes a value from other keys or environment variables (for example, `aws.profile` reads `$AWS_PROFILE`).

The daemon stores the template text and hands it to the CLI or SDK, which evaluates it locally using your current path and shell environment. The resulting value is called a product.

## How mechanisms override each other

More than one mechanism can supply the same key. While [the cascade](./cascade.md) resolves across paths, the flow resolves across mechanisms — each step below overrides the one above it. (Stored values and templates each cascade across paths independently, so a global template still formats a nearer path's Source, persist, or put.)

Starting inside a Terraform project at `~/infra/shop` whose built-in `terraform` Source reads `staging` from `.terraform/environment`:

1. **Source** — provides the baseline cached value at its path. Because Sources, persists, and puts are stored values, they still follow the cascade, so a Source at a nearer path beats a put on the global layer:

   ```shell-session
   $ cd ~/infra/shop
   $ comb get terraform.workspace
   staging

   # A global put does not beat a nearer path's Source
   $ comb put --global terraform.workspace sandbox
   $ comb get terraform.workspace
   staging
   ```

2. **Persist** — overrides a Source at the same path:

   ```shell-session
   $ comb get terraform.workspace
   staging
   $ comb persist terraform.workspace prod-ro
   $ comb get terraform.workspace
   prod-ro
   ```

3. **Put** — overrides a persist or a Source at the same path:

   ```shell-session
   $ comb get terraform.workspace
   prod-ro
   $ comb put terraform.workspace debug
   $ comb get terraform.workspace
   debug
   ```

4. **Product** — a template's evaluated output runs on top of stored values because it computes locally on every query:

   ```shell-session
   $ comb get terraform.workspace
   debug
   # Don't worry about the :template or {{ }} syntax yet — we'll unpack templates shortly
   $ comb put terraform:template.workspace '{{ comb.terraform.workspace | upper }}'
   $ comb get terraform.workspace
   DEBUG
   ```

To see the full stack at your current path — the winning value on top and every shadowed layer behind it — run `comb inspect`:

```shell-session
$ comb inspect
PROVIDER   FIELD         SOURCE         VALUE                                     PATH
terraform  workspace     rendered       DEBUG                                     ~/infra/shop
           ├─ :template  put            "{{ comb.terraform.workspace | upper }}"  ~/infra/shop
           ├─ shadowed   put            debug                                     ~/infra/shop
           ├─ shadowed   persist        prod-ro                                   ~/infra/shop
           ├─ shadowed   source(state)  staging                                   ~/infra/shop
           └─ shadowed   put            sandbox                                   ~
```
*(Timing columns like `AGE` and `POLL` are omitted here; `:template` is a facet we'll unpack later.)*

:::info
To read any individual layer directly (for example `terraform:put.workspace`, `terraform:persist.workspace`, or `terraform:source.workspace`) — or to override a product with a static value — see [Facets](./facets.md).
:::

**Next:** [A value's life](./a-values-life.md)
