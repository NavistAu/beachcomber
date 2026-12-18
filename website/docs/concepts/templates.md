---
sidebar_position: 4
title: Templates
---

# Templates

## Evaluating templates with `comb eval`

A template is a [Jinja](https://jinja.palletsprojects.com/en/stable/templates/) expression that produces a value — called a product — from keys, filters, and your shell environment. Beachcomber evaluates templates with [MiniJinja](https://docs.rs/minijinja/latest/minijinja/syntax/index.html) and adds [its own filters and functions](../reference/template-library.md) for prompts and status bars.

Anything inside `{{ }}` is evaluated; text outside `{{ }}` is printed as-is. Use `comb eval` to test a template directly from your shell:

```shell-session
$ cd ~/code/shop
$ comb eval '{{ git.branch }} on {{ hostname.short }}'
main on laptop
```

## Reading keys and stored values

Inside a template, you read any key by its full name (`git.branch`, `battery.percent`) at your current path, using the normal cascade and flow — including products from other templates.

Prefix a key with `comb.` to skip templates and read only what the daemon has stored (Sources, persists, and puts):

```shell-session
$ comb eval '{{ aws.profile }}'
default
$ comb eval '{{ comb.aws.profile }}'

```

Because `aws.profile` is a built-in client template with no Source or put underneath it, `comb.aws.profile` is empty. Prefixing with `comb.` is how a template transforms the stored value underneath itself (just like `comb.terraform.workspace` in [The flow](./flow.md)) without looping on itself.

:::info
Daemon Sources read other keys the same way — see [Your own provider](./your-own-provider.md#reading-other-values).
:::

## Conditionals and fallbacks

Use `if` to include text only when a condition holds, and `or` to supply a fallback when a key is missing.

```shell-session
$ comb eval '{{ battery.percent }}%{{ " charging" if battery.charging }}'
80%
```

A missing key evaluates to empty, so `or` lets you provide a default:

```shell-session
$ comb eval '{{ kubecontext.context or "no cluster" }}'
no cluster
```

## Transforming values with filters

A pipe (`|`) passes a value through a **filter** to transform it:

```shell-session
$ comb eval '{{ hostname.short | upper }}'
LAPTOP
```

Filters can also be chained from left to right. Colour and style filters emit terminal ANSI escape codes:

<pre className="terminal"><span className="terminal-prompt">$ </span>comb eval '&#123;&#123; git.branch | fg("cyan") &#125;&#125; &#123;&#123; "dirty" | fg("red") | bold &#125;&#125;'{'\n'}<span className="terminal-cyan">main</span> <b className="terminal-red">dirty</b></pre>

Beachcomber ships filters for colour, dates and durations, paths (such as `shorten_path`), numbers, JSON, and more — see the [template library](../reference/template-library.md).

## Reading your shell's environment

`env.NAME` reads an environment variable from the shell running the query:

```shell-session
$ comb eval '{{ env.AWS_PROFILE or "default" }}'
default
$ AWS_PROFILE=staging comb eval '{{ env.AWS_PROFILE or "default" }}'
staging
```

Because client templates evaluate locally in the CLI or SDK, two terminals with different environment variables each get their own product.

## Where templates can live

You can use templates in three places:

- **`comb eval`** — ad-hoc expressions from the command line, as shown above.
- **`comb get -f`** — in addition to format presets like `-f json`, `-f` accepts a template string where the queried node's fields are in scope by short name:

  ```shell-session
  $ comb get battery -f '{{ percent }}%'
  80%
  ```

- **Named templates** — saved in your configuration (or pushed to `:template` with `comb put`) so any tool can query them by key.

**Next:** [Configuration](./configuration.md)
