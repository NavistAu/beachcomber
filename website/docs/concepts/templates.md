---
sidebar_position: 5
title: Templates
---

# Templates

## Evaluating client templates with `comb eval`

Beachcomber uses [Jinja](https://jinja.palletsprojects.com/en/stable/templates/) template syntax in several places across configuration and the CLI. This page focuses on client templates — expressions evaluated in your shell or SDK to produce a product — and introduces the template basics you will reuse everywhere else in comb.

Templates run on [MiniJinja](https://docs.rs/minijinja/latest/minijinja/syntax/index.html), extended with [Beachcomber's own library](../reference/template-library.mdx) of helpers for prompts and status bars. Anything inside `{{ }}` is evaluated; text outside `{{ }}` is printed as-is.

Use `comb eval` to test an expression directly from your shell:

```shell-session
$ cd ~/code/shop
$ comb eval '{{ git.branch }} on {{ hostname.short }}'
main on laptop
```

## Reading keys, stored values, and environment

Inside a client template, you read any key by its full name (`git.branch`, `terraform.workspace`) at your current path. Resolution follows the normal cascade and flow, including products from other templates.

Two prefixes let you reach beyond the normal resolved value: `comb.` for stored daemon state, and `env.` for your shell's environment.

### Stored values with `comb.`

Sometimes in a template you want to explicitly reference the value the daemon holds in state — skipping any client template on that key. To do this, prefix the key with `comb.`.

For example, in a Terraform project at `~/infra/shop` where the `terraform` Source holds `staging` and `$TF_WORKSPACE` overrides it via the built-in client template:

```shell-session
$ cd ~/infra/shop
$ TF_WORKSPACE=canary comb eval '{{ terraform.workspace }}'
canary
$ TF_WORKSPACE=canary comb eval '{{ comb.terraform.workspace }}'
staging
```

`terraform.workspace` returns the template's product (`canary`), while `comb.terraform.workspace` reads the daemon's stored value (`staging`) directly.

If a key is defined purely as a client template with no Source, persist, or put underneath it, `comb.` returns nothing:

```shell-session
$ comb eval '{{ aws.profile }}'
default
$ comb eval '{{ comb.aws.profile }}'
$
```

`aws.profile` is a built-in client template that reads environment variables and defaults to `default`, so the daemon holds no stored value for it.

### Shell environment with `env.`

`env.NAME` reads an environment variable from the shell running the query:

```shell-session
$ comb eval '{{ env.AWS_PROFILE or "default" }}'
default
$ AWS_PROFILE=staging comb eval '{{ env.AWS_PROFILE or "default" }}'
staging
```

Because client templates evaluate locally in the CLI or SDK, two terminals with different environment variables each get their own product.

## Common template patterns

### Conditionals and fallbacks

Use `if` to include text only when a condition holds:

```shell-session
$ comb eval '{{ battery.percent }}%{{ " charging" if battery.charging }}'
80%
```

A missing key evaluates to empty, so `or` supplies a fallback:

```shell-session
$ comb eval '{{ kubecontext.context or "no cluster" }}'
no cluster
```

### Transforming values with filters

A pipe (`|`) passes a value through a **filter** to transform it:

```shell-session
$ comb eval '{{ hostname.short | upper }}'
LAPTOP
```

Filters can also be chained from left to right. Colour and style filters emit terminal ANSI escape codes:

<pre className="terminal"><span className="terminal-prompt">$ </span>comb eval '&#123;&#123; git.branch | fg("cyan") &#125;&#125; &#123;&#123; "dirty" | fg("red") | bold &#125;&#125;'{'\n'}<span className="terminal-cyan">main</span> <b className="terminal-red">dirty</b></pre>

Beachcomber ships filters for colour, dates and durations, paths, numbers, JSON, and more — see the [template library](../reference/template-library.mdx).

### Layering a template over a stored value

A namespace does not just hold one flat value per key — it separates roles into facets. Stored values (from a Source, persist, or put) live in daemon state, while client template text lives in the `:template` facet.

Because those facets are separate, a Source can keep a key up to date in daemon state while a client template in `:template` controls how that key renders — with [the flow](./flow.md) resolving the template's product on top of the stored value. You get to reshape, annotate, or style a provider's field in place without overwriting the Source or inventing a second key.

Inside a template sitting over its own key, reading the bare key (`terraform.workspace`) would create a self-reference cycle, which comb blocks. Prefixing with `comb.` reads the stored value held by the daemon underneath so the template can transform it:

```shell-session
$ cd ~/infra/shop
$ comb get terraform.workspace
staging
$ comb put terraform:template.workspace '{{ comb.terraform.workspace | upper }}'
$ comb get terraform.workspace
STAGING
```

:::info
We'll explore the full set of facets and how to inspect each one directly in [Facets](./facets.md).
:::

## Where client templates can live

You can use client templates in four places:

- **`comb eval`** — ad-hoc expressions from the command line, as shown above.
- **`-f` / `--format` on CLI commands** — commands that print values (such as `comb get`, `comb status`, and `comb inspect`) accept a template string in addition to format presets like `-f json`, with each item's fields in scope by short name:

  ```shell-session
  $ comb get battery -f '{{ percent }}%'
  80%
  ```

- **Configuration files** — named client templates defined in TOML so any tool can query their product by key.
- **Pushed to `:template`** — ephemeral or persisted templates written at runtime with `comb put` or `comb persist` (as in the `terraform:template.workspace` example above), overriding configured templates on the fly.

**Next:** [Configuration](./configuration.md)
