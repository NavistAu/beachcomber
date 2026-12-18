---
sidebar_position: 7
title: Macros
---

# Macros

A macro is a named, reusable template fragment that accepts parameters. Macros are the primary mechanism for reusing template logic in beachcomber (`{% include %}`, `{% extends %}`, and `{% block %}` are intentionally disabled).

## Inline macros

`{% macro %}` defines a macro and `{% call %}` invokes one with a body block. Inline macros work in every template expression beachcomber evaluates: client templates (`[client.providers.<p>] template.*`), Source expressions (`root`, `data`, `result`, and `return`), and [provider lines](./configuration-reference.md#provider-lines) (`template`, `data`, `result` / `result.<field>`, and `return` on `[daemon.providers.<p>]`).

```jinja
{%- macro badge(text, colour) -%}
  {{- (" " ~ text ~ " ") | fg(colour) -}}
{%- endmacro -%}
{{- badge(git.branch, "#a6e22e") -}}
```

- A macro returns a string containing its rendered body.
- A macro has access to its parameters as well as the variables in scope where it is defined.
- Inside a `{% call %}` block, the macro renders the caller's body with `caller()`:

  ```jinja
  {%- macro boxed() -%}[{{ caller() }}]{%- endmacro -%}
  {%- call boxed() -%}{{ git.branch }}{%- endcall -%}
  ```

## Macro libraries \{#libraries\}

A macro library is a shared collection of macro definitions declared under `[client.providers.<p>.macro]` in your configuration:

```toml
[client.providers.scanline.macro]
usage = '''
{%- macro usage(p, tp) -%}
  {{- "red" if p > tp else "green" -}}
{%- endmacro -%}
'''
```

- **Addressing:** Each library is addressable via the `:macro` facet (`scanline:macro.usage`). Run `comb get scanline:macro` to list all libraries for `scanline`, or `comb get scanline:macro.usage` to read a single library's source.
- **Naming:** Library names follow the standard [configuration name rules](./configuration-reference.md#names) (no `.`, `:`, `[`, `]`, or `*`, and no leading `/`, `~`, or `<`). The value must be a string.
- **Allowed contents:** A library may contain `{% macro %}` definitions, top-level `{% set %}` bindings, and imports of other libraries. It must not emit top-level output: plain text, `{{ ... }}`, or `{% call %}` outside a `{% macro %}` block is an error.
- **Layering and overrides:** Configuration files layer per library — a later file replaces one library while preserving its siblings. You can also write directory-scoped or `--global` overlays with `comb put scanline:macro.usage '"…"'` (or `comb persist` for durable storage); the nearest directory wins, and `comb rm scanline:macro.usage` removes user overlays.
- **Client-only:** Declaring `macro` under `[daemon.providers.<p>]` is an `unknown key` error — macro libraries are evaluated client-side.

`comb check config` validates all configured libraries:

```text
[FAIL] local    config(~/.config/beachcomber/config.toml): [client.providers.scanline] macro.usage: a macro library prints nothing: its text, {{ }} and {% call %} belong inside a {% macro %}
[WARN] local    config(~/.config/beachcomber/config.toml): [client.providers.scanline] macro.rate: unknown macro library 'scanline:macro.theme' (no layer declares it)
```

- A library that fails to compile or emits top-level output is excised as a configuration error (a running daemon keeps its previous valid definition on reload, templates importing it fail at render time, and `comb put` refuses invalid libraries). See [Configuration Reference: Errors](./configuration-reference.md#errors).
- Importing an undeclared library produces a warning rather than an error, because a later `comb put` may supply it at runtime.

Use `comb status -a` (or `comb status --filter facet=macro`) to inspect libraries per layer, and `comb check config --origins` to see which config files define or shadow each `client.providers.<p>.macro.<name>`.

## Importing a library

Client templates import a library by its `<provider>:macro.<name>` address as a string literal:

```jinja
{%- from "scanline:macro.usage" import usage -%}
{{- usage(scanline.rate.five_hour.used_pct, 50) -}}
```

```jinja
{%- import "scanline:macro.rate" as rate -%}
{{- rate.row("five_hour", "5H") -}}
```

- **Return types:** Macros always return strings. Module imports (`import ... as`) also expose top-level `{% set %}` variables with their original types (for example, `rate.lw` remains a number).
- **Evaluation context:** An imported library runs in the importing template's context (`env`, `comb`, providers by name, and the importer's local variables). Any provider read inside the library is tracked as a dependency of the importing template.
- **Chained imports:** Libraries can import other libraries. Each library is fetched once per top-level resolution.
- **Where imports work:** Any client-evaluated template — `[client.providers.<p>] template.*` leaves, `<p>:template` puts, `comb eval`, `-f` format templates, `comb status` rendered rows, and SDK `get`/`eval` calls.
- **Watching and caching:** `comb watch` tracks imported libraries as dependencies, so editing a library triggers a re-render. Because libraries are template text rather than cached provider records, their modification time does not affect the resolved value's `age_ms`.
- **Command execution:** `_.exec()` inside a macro is allowed only when the importing render permits `_.exec()`.

### Import errors

| Condition | Result |
|---|---|
| Computed (non-literal) import path | Compile error before rendering |
| Address not in `<provider>:macro.<name>` form | Compile error |
| No library exists at the address | `<key>: scanline:macro.rate: no macro library there` (omitted when rendering a group) |
| Non-string value stored at the address | Configuration error |
| Runtime error inside a library | Error with library name and line number: `… (in scanline:macro.rate:3)` |
| Mutual library imports (cycle) | `recursion limit exceeded` |
| Library reads the template that imported it | Template cycle error |

Daemon-side expressions (Source lines and provider lines) cannot import macro libraries — doing so is a load error (`macros are client templates: a Source's line cannot import`). They may still define and call inline macros within the same expression.

## Returning typed values after statements

A template containing only statements (`{% set %}`, `{% for %}`, `{% macro %}`, `{% import %}`) and comments followed by a single `{{ expr }}` tag (with only whitespace between them) preserves the expression's native type instead of converting it to a string:

```jinja
{%- set ns = namespace(d={}) -%}
{%- for name in ["five_hour", "seven_day"] -%}
  {%- set ns.d = ns.d | merge({name: scanline.rate[name].used_pct}) -%}
{%- endfor -%}
{{- ns.d -}}
```

- Because `ns.d` keeps its map type, no `tojson`/`fromjson` round trip is needed.
- Macro definitions (`{% macro %}`), `{% call %}` bodies, and block `{% set %}` bodies do not count as top-level output.
- Top-level statements before the final `{{ expr }}` must not emit output; a top-level `{% call %}` before the expression fails with `a typed line's statements print nothing`.

## Disallowed Jinja tags

`{% include %}`, `{% extends %}`, and `{% block %}` are disabled in all expressions:

```text
{% include %} is refused: text is reused with a macro
```

- In configuration files, using these tags is a load error.
- In `comb put` to `<p>:template` or `<p>:macro`, the write is refused.
- In `comb eval` and `-f` templates, it is a compile error (exit `2`).
