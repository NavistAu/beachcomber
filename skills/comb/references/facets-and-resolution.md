# Facets, Resolution & Directory Cascade

## Hierarchical Facet Model (0.12+)

Every key resolves through a strict hierarchy separating **values** (`:final`, `:eval*`, `:comb*`) from **template code** (`:template*`):

```text
:final( :put > :persist > :eval( :memo > :live( :template( :put > :persist > :config ) ) ) > :comb( :put > :persist > :source ) )
```

Expanded tree:

```text
Value facets (always return values):
  <provider>.<path>                     ≡ <provider>:final.<path>
  ├── :final:put                        ephemeral hard override (bypasses :eval and :comb)
  ├── :final:persist                    persisted hard override (bypasses :eval and :comb)
  ├── :eval                             client-evaluated value stage
  │   ├── :eval:memo                    cached render (short-circuits :eval:live if fresh)
  │   └── :eval:live                    fresh evaluation of :template (bypasses memo)
  └── :comb                             daemon data stage (matches `comb.<p>` in templates)
      ├── :comb:put                     ephemeral value (daemon lifetime or TTL)
      ├── :comb:persist                 persisted value (survives daemon restarts)
      └── :comb:source                  daemon Source records

Code facets (always return template source strings; feed :eval:live):
  :template                             winning template string (:put > :persist > :config)
  ├── :template:put                     ephemeral template override
  ├── :template:persist                 persisted template override
  ├── :template:config                  template from config files (global / project)
  └── :template._.macro.<name>          supporting macro library (prototype metadata)
```

## Canonical Addresses and Shorthands

| Canonical Form | Shorthand | Returns | Meaning |
|---|---|---|---|
| `p:final.k` | `p.k` | value | Final resolved value (`:put > :persist > :eval > :comb`) |
| `p:final:put.k` | — | value | Ephemeral hard override (bypasses `:eval` and `:comb`) |
| `p:final:persist.k` | — | value | Persisted hard override (bypasses `:eval` and `:comb`) |
| `p:eval.k` | *(already short)* | value | Client-evaluated value (`:memo > :live`) |
| `p:eval:memo.k` | `p:memo.k` | value | Cached render of the active template |
| `p:eval:live.k` | — | value | Fresh evaluation of `:template` (skips memo) |
| `p:comb.k` | *(already short)* | value | Merged daemon stage (`comb.p.k` in templates) |
| `p:comb:put.k` | `p:put.k` | value | Ephemeral user value |
| `p:comb:persist.k` | `p:persist.k` | value | Persisted user value |
| `p:comb:source.k` | `p:source.k` | value | Daemon Source output |
| `p:template.k` | *(already short)* | code | Winning template string (`:put > :persist > :config`) |
| `p:template:put.k` | — | code | Ephemeral template override |
| `p:template:persist.k` | — | code | Persisted template override |
| `p:template:config.k` | — | code | Config-defined template |
| `p:<stage>:<layer>:cache.k` | `p:cache.k` | metadata | Cache metadata/policy for that layer |

## Resolution Rules

1. **`:final`** checks `:final:put > :final:persist`. If neither is present, it evaluates `:eval`. If `:eval` produces no value (no template exists, a multi-tag template renders blank, or a rendered ancestor object lacks the requested leaf), resolution falls through to `:comb`.
2. **`:eval`** resolves `:eval:memo > :eval:live`. First `:template` picks the active template string (`:put > :persist > :config`). If `:eval:memo` is fresh and matches the active template text and input dependency hash, `:eval` returns it; otherwise `:eval:live` renders the template against `comb.*`, `env.*`, and macros.
3. **`:comb`** resolves `:comb:put > :comb:persist > :comb:source`, applying any provider-level daemon `result`/`return` transform at the `:comb` boundary.
4. **Bare stage names** always return their own branch's resolved result (`p.k`, `p:eval.k`, `p:comb.k`, `p:template.k`).

### Forcing a Static Value Over a Templated Key

A bare `comb put foo.bar '"x"'` writes `foo:comb:put.bar`, which sits **below** `:eval` so templates can read and enrich it via `comb.foo.bar`. To bypass Jinja completely and force a static typed value:

```sh
comb put foo:final.bar '42'          # ephemeral hard override (foo:final:put.bar)
comb persist foo:final.bar '42'      # durable hard override (foo:final:persist.bar)
```

### Callee Invalidation

When a daemon Source reads another provider via `comb.<p>` (the `:comb` stage), writing or removing `:comb:put` or `:comb:persist` on that callee invalidates dependent callers on their next read.

## Per-Layer `:cache` Metadata

`:cache` attaches as a suffix to any layer with a lifetime or cache policy:

- `p:comb:source:cache.k` — `age`, `poll`, `watch`, `decay`, Source root
- `p:comb:put:cache.k`, `p:final:put:cache.k`, `p:template:put:cache.k` — `ttl`, `written`, expiry
- `p:comb:persist:cache.k`, `p:final:persist:cache.k`, `p:template:persist:cache.k` — `ttl`, `written`, expiry, backing store
- `p:eval:memo:cache.k` — input dependency hash, `ttl`, cache key, `written` (decouples template cache policy from template text)

Node-level metadata inheritance walks `_` up the tree (e.g. `git:comb:source:cache._.decay` → `*:comb:source:cache._.decay`, shorthand `git:cache._.decay` → `*:cache._.decay`).

## Macros (`:template._.macro.*`)

Macros are supporting template code stored under `:template`'s `_` prototype namespace (not a top-level data facet):

- Provider-scoped: `tools:template._.macro.show`
- Global/shared: `*:template._.macro.format`
- Ephemeral override: `tools:template:put._.macro.show`

## Directory Cascade

Within each leaf layer (`put`, `persist`, `config`, `source`), **nearest directory wins**:
- Lookup starts at the target directory and walks upward to `~` (global).
- Globals act as defaults, never overriding a nearer directory's value.
- Cascade operates per leaf field: if `~/proj` sets `team.name` and `~` sets `team.channel`, reading `team` in `~/proj` merges both.
- Sources with `| nearest` in `return` stop upward fallback at the nearest matching `root` (used by `git` so nested repos never inherit an outer repo's branch).

## Persistence Backends (`[daemon.persist]`)

Persisted tiers (`:comb:persist`, `:template:persist`, `:final:persist`) are stored via `[daemon.persist]`:
- `json` *(default)*: human-readable JSON file (e.g. `~/.cache/beachcomber/puts.json`).
- `sqlite`: local SQLite database (e.g. `~/.cache/beachcomber/persist.db`) with atomic per-key writes.
- Point `path` at `$XDG_RUNTIME_DIR` (Linux) or `/tmp`/`$TMPDIR` (macOS) for persistence across daemon restarts that clears on reboot.
