---
sidebar_position: 5
title: The Underscore (_)
---

# The Underscore (`_`) Convention

Across beachcomber, `_` carries one consistent meaning: **outside the normal user/provider namespace** — internal daemon state, helper globals, or inherited defaults. Keeping these behind `_` leaves bare names (`git`, `aws`, `docker`, …) completely clean for providers and user data.

## Where `_` appears

| Form | Meaning | Examples | Docs |
|---|---|---|---|
| **Top-level provider** (`_.*`) | Built-in in-process self-data provider (hidden by default; pass `-a` or `provider=_`) | `comb get _.version`, `comb put _.theme monokai` | [Self-Data Provider (`_`)](../reference/self-provider.mdx) |
| **Template global** (`_.*()`) | Beachcomber's Jinja helper library and ambient context (keeps bare identifiers free for providers) | `{{ _.now() }}`, `{{ _.lup('.git') }}`, `{{ _.self().field }}`, `{{ _.os.name }}` | [Template Library](../reference/template-library.mdx) |
| **Prototype node** (`._`) | Inherited defaults that cascade down a subtree or group | `git:cache._.decay`, `*:cache._.decay`, `[daemon.providers.<p>.sources._]`, `[…acl.<group>._]` | [Protocol Reference](../reference/protocol-reference.mdx#the-cache-facet), [ACL Policy Engine](../reference/acl.mdx) |
| **Leading prefix** (`_*`) | Reserved for comb internals — rejected at runtime in external configs and third-party ditties | `_:acl`, `_.themes` | [Self-Data Provider (`_`)](../reference/self-provider.mdx#isolation--acl-protection) |

## Reading the `_` provider inside templates

Inside Jinja templates, bare `_` is always the template helper library so calls like `_.now()` and `_.self()` never collide with daemon keys. To read the built-in `_` self-data provider from a template, address it through the `comb` namespace — just like any other daemon value:

```jinja
{{ comb._.version }}
{{ comb._.theme }}
{{ comb._.stats.failing_sources }}
```

## Prototype inheritance (`._`)

A table or key segment named `_` sets defaults inherited by its siblings and descendants without colliding with real field or rule names:

- **Source defaults:** `[daemon.providers.<p>.sources._]` supplies shared fields (such as `root` or `return`) inherited by every Source under `<p>`.
- **Cache prototypes:** `<p>:cache._.decay` (and global `*:cache._.decay`), `_.watch.ttl`, and `_.memo.lru` cascade from the queried directory up to `~` and control lifecycle defaults for Sources and memos.
- **ACL prototypes:** `[…acl.<group>._]` supplies shared defaults (such as `version = 1`) inherited by every rule in `<group>`.
