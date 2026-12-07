---
id: "DEC-261206164000"
title: "How should facets represent resolution stages, user overlays (put/persist), memos, macros and cache metadata?"
status: accepted
date: 2026-12-06
y-statement: >-
  In the context of provider facets that had grown to mix resolution stages,
  write lifetimes (put/persist), code (templates/macros) and cache metadata in
  one flat list, facing destructive `put --persist` semantics and awkward
  facet-on-facet writes like `comb put foo:template.bar`, we decided for a
  hierarchical chained-`:` facet model
  `:final( :put > :persist > :eval( :memo > :live( :template( :put > :persist > :config ) ) ) > :comb( :put > :persist > :source ) )`
  with `:cache` as a per-layer metadata suffix and macros under
  `:template._.macro.*`, and against flat facets or a new `@origin`/URI key
  grammar, to achieve strict separation between values and template code and a
  1:1 match between the override tree and addressable keys with no new
  punctuation, accepting unambiguous single-colon shorthands for backwards
  compatibility.
decision-makers: [Joshua Hogendorn]
tags: [resolution, facets, keys, persist, templates, eval, cache, macros]
supersedes: ["DEC-261007074623"]
---

# How should facets represent resolution stages, user overlays (put/persist), memos, macros and cache metadata?

## Context and Problem Statement

`DEC-261007074623` and `DEC-261007081820` introduced flat provider facets
(`:template`, `:macro`, `:memo`, `:put`, `:source`, `:cache`) coalescing in the
order `memo > template > put > source`.

In practice, treating these as flat peers exposed four structural tensions:

1. **`put` and `persist` are write lifetimes, not peers of `:template` or
   `:source`.** Putting a template (`comb put foo:template.bar`) is effectively
   a facet on a facet (`foo:template:put.bar`), whereas putting a value
   (`comb put foo.bar`) targets an unnamed daemon data layer. Meanwhile,
   `put --persist` as a flag meant a plain `put` destructively overwrote a
   persisted value instead of shadowing it.
2. **`:memo` floated as a sibling stage above `:template`, mixing values and
   code.** A memo holds a *rendered value*, whereas `:template` holds *Jinja
   source code*. Nesting `:memo` under `:template` would either mix types in
   one branch or break the contract that `comb get foo:template.bar` returns
   the winning template string.
3. **`:cache` did not fit as a single top-level facet.** Different layers carry
   independent lifetimes (a Source record's poll/watch/decay, a put's TTL, a
   memo's hash/TTL/cache key, a put template's TTL). Because templates had no
   separate cache slot, template caching policy (`| cache()`, `| ttl()`) lived
   inside the template text itself, so overriding a template silently clobbered
   its caching policy.
4. **`:macro` was an odd duck in the runtime data tree.** Macros are supporting
   template code that only lived in the runtime dataset because clients need
   them to render templates.

## Decision Drivers

* Every node in the override tree (`comb get -vv`) should have a real, uniform
  address so provenance, reads, and `comb rm` agree 1:1.
* Strict type purity: value facets always return values; `:template*` facets
  always return template code.
* A bare stage name (`foo.bar`, `foo:eval.bar`, `foo:comb.bar`,
  `foo:template.bar`) always returns that branch's resolved result.
* An ephemeral `put` must shadow a `persist` value rather than destroy it.
* No new key punctuation that collides with Jinja (`/`) or shells (`#` under
  zsh `extendedglob`).
* Reuse existing vocabulary (`comb`, `eval`, `_`, `:`) rather than introducing
  a parallel coordinate or URI grammar.

## Considered Options

* **Flat facets + CLI flags** (`comb rm --put` / `--persist`, keep `:put` and
  `:template` flat): avoids key-grammar changes, but breaks the 1:1 mapping
  between the override tree and addressable keys.
* **Two-axis syntax (`@origin` / 5D URI coordinates)** (e.g.
  `foo:template@persist.bar` or `template:/foo/bar;persist=~`): separates kind
  from origin, but introduces new punctuation and over-abstracts the CLI
  grammar for rare cross-product cases.
* **Two-stage hierarchy without `:eval`** (`:final( :template(*) > :comb(*) )`):
  simpler, but forces `:template` to either return rendered values (breaking
  0.11's `comb get foo:template.bar`) or mix a rendered `:memo` alongside raw
  template code.
* **Hierarchical chained `:` facets with `:eval`**
  (`:final( :put > :persist > :eval( :memo > :live( :template( :put > :persist > :config ) ) ) > :comb( :put > :persist > :source ) )`):
  separates evaluated client values (`:eval`) from template code (`:template`),
  gives every stage (`:final`, `:template`, `:comb`) the same `:put > :persist`
  overlay pair, attaches `:cache` as a per-layer metadata suffix, and moves
  macros under `:template._.macro.*`.

## Decision Outcome

Chosen option: **hierarchical chained `:` facets with `:eval`**.

The complete resolution model is:

```text
:final( :put > :persist > :eval( :memo > :live( :template( :put > :persist > :config ) ) ) > :comb( :put > :persist > :source ) )
```

Expanded:

```text
foo.bar                                 (:final — implicit default)
├── :final:put                          ephemeral hard override (bypasses :eval and :comb)
├── :final:persist                      persisted hard override (bypasses :eval and :comb)
├── :eval                               client-evaluated value stage
│   ├── :eval:memo                      cached render (short-circuits :eval:live if fresh)
│   └── :eval:live                      fresh evaluation of :template (bypasses memo)
└── :comb                               merged daemon value stage (matches `comb.<p>` in templates)
    ├── :comb:put                       ephemeral value
    ├── :comb:persist                   persisted value
    └── :comb:source                    Source records

:template                               template source code (feeds :eval:live)
├── :template:put                       ephemeral template override
├── :template:persist                   persisted template override
├── :template:config                    template from config files
└── :template._.macro.*                 supporting macro libraries (prototype metadata)
```

* **`:final`** is the implicit default when no facet is given (`foo.bar` ≡
  `foo:final.bar`). Writing explicitly to `foo:final` (`comb put foo:final.bar`
  / `comb persist foo:final.bar`) lands in `:final:put` / `:final:persist`,
  forcing a static value over `:eval` and `:comb` without running Jinja.
* **`:eval`** is the client-evaluated value stage (`:eval:memo > :eval:live`).
  Reading `foo:eval:live.bar` forces a fresh evaluation of `:template`,
  bypassing `:eval:memo`.
* **`:comb`** names the merged daemon stage (matching `comb.<p>` inside
  templates, including any daemon-side `result`/`return` transform). A bare
  `comb put foo.bar` / `comb persist foo.bar` continues to write `:comb:put` /
  `:comb:persist` so templates can read and enrich put values via `comb.foo.bar`.
* **`:template`** remains strictly template source code
  (`:template:put > :template:persist > :template:config`), preserving 0.11's
  `comb get foo:template.bar` contract.
* **`:cache`** is a metadata suffix on any layer with a lifetime
  (`:final:put:cache`, `:final:persist:cache`, `:comb:source:cache`,
  `:comb:put:cache`, `:comb:persist:cache`, `:eval:memo:cache`,
  `:template:put:cache`, `:template:persist:cache`).
* **Macros** move from a top-level `:macro` facet to prototype metadata under
  `:template._.macro.*` (and `*:template._.macro.*` for global macros),
  matching `git:cache._.decay` and `*:cache._.decay`.
* **Unambiguous shorthands** remain valid because the layer vocabulary is small
  and closed: `:put` → `:comb:put`, `:persist` → `:comb:persist`, `:source` →
  `:comb:source`, `:memo` → `:eval:memo`, `:cache` → effective/default cache
  metadata.

### Consequences

* Good, because value facets (`:final`, `:eval*`, `:comb*`) and code facets
  (`:template*`) never mix types, and every bare stage name returns its own
  resolved result.
* Good, because `comb get foo:template.bar` remains backwards-compatible with
  0.11 (returns the winning Jinja template string).
* Good, because `comb get foo:eval:live.bar` gives a clean, built-in way to
  evaluate a template while bypassing its memo.
* Good, because ephemeral `put` cleanly shadows `persist` in both `:comb` and
  `:template`, and `comb rm <layer-address>` needs no rank flags.
* Good, because `-vv` provenance rows map 1:1 to addressable layer keys.
* Good, because chaining `:` requires no new separator character and stays safe
  unquoted in bash/zsh and invalid in Jinja.
* Good, because `:cache` as a per-layer suffix gives template cache policy a
  home separate from template text.
* Good, because `:eval` continues to beat `:comb:put` (so templates can enrich
  bare puts), while `:final:put` / `:final:persist` provides a clean,
  same-vocabulary way to force a typed static value over any templated key
  without going through Jinja.
* Bad, because key parsing, protocol layer rows, SDKs, and docs need updating
  for chained `:` facets, `:eval`, and the `:persist` tier.

## More Information

* Full specification: [2026-12-06-hierarchical-facets-design.md](file:///Users/jhogendorn/ws/beachcomber/docs/superpowers/specs/2026-12-06-hierarchical-facets-design.md)
* Supersedes the flat facet list in `DEC-261007074623`; builds on `:` syntax from
  `DEC-261007081820` and aligns with `0002-one-way-to-do-each-thing.md`.
