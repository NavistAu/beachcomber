---
name: comb
description: Use when reading, configuring, debugging, or integrating beachcomber (`comb`) — including `comb get`/`put`/`persist`/`rm`/`history`/`eval`/`watch`/`refresh`/`check`/`status`/`kill`, custom providers and Sources, Jinja templates, hierarchical facets (`:final`, `:eval`, `:comb`, `:template`, `:persist`, `:history`, `:cache`), `.comb.toml` project configs, shell prompts/tmux/statusbars, or beachcomber SDKs (Python, Node.js, Go, Ruby, Lua).
---

# beachcomber (`comb`)

`comb` is a local reactive state daemon, KV cache, and template evaluator — built for shells, TUIs, and apps (prompts, tmux, editors, dashboards, and local services).

## Core Mental Model

- **Daemon vs. client:** One `comb` daemon runs Sources and caches their data under `:comb`. Clients (the `comb` CLI and SDKs) render Jinja templates under `:eval` over `:template` using daemon data (`comb.*`) and the caller's environment (`env.*`).
- **Hierarchical facet cascade (0.12+):** A bare key `foo.bar` resolves `foo:final.bar`:
  ```text
  :final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )
  ```
- **Type purity & history:** Value facets (`:final`, `:eval*`, `:comb*`, including `:comb:source:persist` and `:eval:memo:persist`) always return values. Code facets (`:template*`) return template strings. `:history` (`<p>:history[.addr]`, `<p>:<layer>:history[.addr]`) is a read-only structured suffix returning newest-first `[{at, value}, ...]` on demand from bundled SQLite.
- **Directory cascade:** Nearest directory wins, walking upward from the target directory to `~` (global). Sources with `nearest` stop upward fallback at the nearest matching root.
- **Absent is `null`:** Missing keys print nothing in text mode (exit `0`; pass `--strict` to exit `1`) and `null` in JSON. Multi-tag templates that render blank are treated as absent and fall through to `:comb`.
- **Non-destructive overlays:** Every writable stage (`:final`, `:template`, `:comb`) has `:put > :put:persist` (shorthand `:persist`). Ephemeral `comb put` shadows `comb persist` without deleting it; removing or expiring `:put` exposes `:put:persist` again.

## Everyday CLI Cheatsheet

Every command also has a one-letter alias (`g`, `p`, `e`, `w`, `r`, `s`, `c`, `k`). Append `.j` / `.s` / `.t` / `.T` as shorthand for `-f json` / `sh` / `tsv` / `TSV`.

```sh
# Read values (current dir, explicit path, or global)
comb get git.branch
comb get git.branch ~/proj          # trailing / ~ . path targets that dir (or -p <path>)
comb get myapp.env --global         # read global (~) entry only
comb get.j git.branch git.dirty     # JSON output (preserves types, prints null on miss)

# Diagnose why a key answered a certain way (ALWAYS do this before guessing)
comb get -vv tools.prompt           # full provenance tree with copy-pastable layer addresses

# Write ephemeral (:put) or durable (:persist) values — VALUES MUST BE VALID JSON
comb put deploy.status '"passing"' --ttl 5m
comb persist deploy.env '"staging"' --global
comb persist deploy.latency '42' --store history    # append to named SQLite store
comb put tools:final.prompt '"override"'    # hard override bypassing :eval and :comb
comb put tools:template.prompt '{{ git.branch }}'

# Query persisted history (newest-first, pulled on demand from SQLite)
comb history battery.percent --since 24h --limit 100
comb history.j deploy.latency --store history

# Remove user overlays or evict memo (layer address, no --put/--persist flags)
comb rm deploy.status               # clears :comb:put + :comb:put:persist at cwd
comb rm deploy:put.status           # clears only ephemeral :comb:put
comb rm deploy.latency --store history  # tombstones in a specific persist store
comb rm tools:final:put.prompt      # clears only ephemeral hard override
comb rm tools:eval:memo.prompt      # evicts cached template memo (RAM + SQLite)
comb rm tools:eval:memo:persist.prompt  # tombstones persisted memo in SQLite only

# Evaluate an ad-hoc Jinja template over multiple keys in one request
comb eval '{{ git.branch }}{% if git.dirty %}*{% endif %} on {{ hostname.short }}'

# Validate config, refresh a key, inspect cache, and stop daemon
comb check config                   # validate config.toml, conf.d/*.toml, .comb.toml
comb refresh git.branch             # force-rerun Sources for a key immediately
comb inspect                        # tree of warm providers & rendered templates at cwd
comb status                         # table of cached values, age, poll, TTL
comb kill                           # gracefully stop the daemon (auto-starts on next read)
```

## Agent Safety & Anti-Footgun Rules

1. **Never kill the daemon with `pkill` or `killall`.** Always use `comb kill`. For isolated testing, run a separate daemon with `--socket /tmp/comb-test.sock` so you never disturb the user's live daemon.
2. **Values passed to `comb put` and `comb persist` are JSON.** Quote strings inside shell quotes (`'"hello"'`, not `hello`); bare numbers (`42`), booleans (`true`), objects (`'{"a":1}'`), and `null` are valid JSON.
3. **Always run `comb check config` after editing** `~/.config/beachcomber/config.toml`, `conf.d/*.toml`, or `.comb.toml`. Fix warnings and errors before declaring done.
4. **Diagnose with `comb get -vv <key>` before guessing.** The provenance tree shows the exact canonical layer address (`:final:put`, `:eval:memo`, `:template:config`, `:comb:source`, etc.) and directory that answered.
5. **Never hardcode secrets or credentials in TOML.** Use `_.secret('<name>')` (scoped per provider/source via `[daemon.secrets]`) or delegate to `shuhi`. Secrets are never stored in `:comb`/`:eval` caches or leaked to `_.exec()` subprocesses.
6. **Know why a plain `comb put` may not change a templated key.** `comb put foo.bar` writes `foo:comb:put.bar` so templates can read and format `comb.foo.bar`. To force a static value over a templated key without running Jinja, write to `foo:final.bar` (`comb put foo:final.bar '42'`).
7. **Respect `.comb.toml` trust boundaries.** Untrusted project `.comb.toml` files can read values, but acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, `_.secret`, remote `listening`) are blocked until the user explicitly approves them with `comb trust <path>`. Never auto-trust an unreviewed repo file.

## Reference Guides (Read On Demand)

- [references/cli-and-debugging.md](references/cli-and-debugging.md) — Read when you need CLI flags, output formats (`-f`), `comb watch`/`refresh`/`check`/`status`, `-vv` provenance traces, or isolated test daemon usage.
- [references/facets-and-resolution.md](references/facets-and-resolution.md) — Read when addressing specific facet layers (`:final`, `:eval`, `:comb`, `:template`, `:cache`, `:template._.macro.*`), debugging shadowing/cascade precedence, or configuring `[daemon.persist]`.
- [references/authoring-providers.md](references/authoring-providers.md) — Read when writing or editing daemon Sources (`root`/`data`/`result`/`return`), `poll`/`watch`/`ttl`/`failback`/`nearest`, `_.exec`/`_.url`/`_.sql`/`_.secret`, client templates, or `.comb.toml` files.
- [references/sdks.md](references/sdks.md) — Read when integrating `comb` from Python, Node.js/TypeScript, Go, Ruby, or Lua via `libbeachcomber`.
- [references/integrations-and-providers.md](references/integrations-and-providers.md) — Read for the shipped provider index, shell/Starship/tmux/app integration snippets, and Unix socket NDJSON wire protocol summary.
