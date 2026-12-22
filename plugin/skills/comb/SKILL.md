---
name: comb
description: Use when reading, configuring, debugging, or integrating beachcomber (`comb`) — including `comb get`/`put`/`persist`/`rm`/`history`/`eval`/`watch` (`--until`, `--timeout`, multi-key, `_.exit()`/`| exit`)/`refresh`/`io`/`let`/`check`/`status`/`inspect`/`trust`/`kill`, `comb-ditty` extensions, `comb-ui` (`combtop`), custom providers and Sources, Jinja templates, hierarchical facets (`:final`, `:eval`, `:comb`, `:template`, `:persist`, `:history`, `:stats`, `:cache`, `:config`), `.comb.toml` project configs, shell prompts/tmux/Neovim/statusbars, or beachcomber SDKs (Python, Node.js, Go, Ruby, Lua, PHP).
---

# beachcomber (`comb`)

`comb` is a local reactive state daemon, KV cache, and template evaluator — built for shells, agents, TUIs, and apps (prompts, tmux, editors, dashboards, and local services).

## Core Mental Model

- **Daemon vs. client:** One `comb` daemon runs Sources and caches their data under `:comb`. Clients (the `comb` CLI and SDKs) render Jinja templates under `:eval` over `:template` using daemon data (`comb.*`) and the caller's environment (`env.*`).
- **Hierarchical facet cascade:** A bare key `foo.bar` resolves `foo:final.bar`:
  ```text
  :final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config(:project > :user > :ditty > :default) ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )
  ```
- **Type purity, history & stats:** Value facets (`:final`, `:eval*`, `:comb*`) always return values. Code facets (`:template*`) return template strings. `:history` (`<p>:history[.addr]`, `<p>:<layer>:history[.addr]`) returns newest-first `[{at, value}, ...]` on demand from bundled SQLite. `:stats` (`<p>:stats`, `<p>:comb:source:stats.<f>`, `<p>:eval:memo:stats`) reports run/render timings (`run_ms`, `p50_ms`, `p95_ms`, `max_ms`, `runs`, `slow`, `failed`).
- **Directory cascade:** Nearest directory wins, walking upward from the target directory to `~` (global). Sources with `nearest` stop upward fallback at the nearest matching root.
- **Absent is `null`:** Missing keys print nothing in text mode (exit `0`; pass `--strict` to exit `1`) and `null` in JSON. Multi-tag templates that render blank are treated as absent and fall through to `:comb`.
- **Non-destructive overlays:** Every writable stage (`:final`, `:template`, `:comb`) has `:put > :put:persist` (shorthand `:persist`). Ephemeral `comb put` shadows `comb persist` without deleting it; removing or expiring `:put` exposes `:put:persist` again.

## Everyday CLI Cheatsheet

Every core command has a one-letter alias (`g`, `p`, `e`, `w`, `r`, `s`, `c`, `k`). Append `.j` / `.s` / `.t` / `.T` / `.c` / `.C` / `.f` as shorthand for `-f`.

```sh
# Read values (current dir, explicit path, global, or brace-grouped keys)
comb get git.branch
comb get 'git.{branch,dirty,ahead}' ~/proj   # brace expansion + trailing path
comb get myapp.env --global                  # read global (~) entry only
comb get.j git.branch git.dirty              # JSON output (preserves types, null on miss)

# Diagnose why a key answered a certain way (ALWAYS do this before guessing)
comb get -vv tools.prompt                    # full provenance tree with copy-pastable layer addresses

# Wait for state to become ready (event-driven, no polling loops)
comb watch git.dirty --until false --timeout 30s      # exits 0 on clean, 124 on timeout
comb watch 'git.{dirty,ahead}' --until false -q       # multi-key: casts bool across all keys
comb watch ci.status --until '{% if value == "pass" %}{{ _.exit(0) }}{% elif value == "fail" %}{{ _.exit(1) }}{% endif %}'
comb watch git.ahead --until '{{ (value > 0) | exit(value) }}'  # parens required: | binds tighter than >

# Write ephemeral (:put) or durable (:persist) values (JSON, bare strings, or bare Jinja)
comb put deploy.status passing --ttl 5m               # bare string (0.14+)
comb persist deploy.env staging --global
comb persist deploy.latency 42 --store history        # append to named SQLite store
comb put tools:final.prompt override                  # hard override bypassing :eval and :comb
comb put tools:template.prompt '{{ git.branch }}'     # bare Jinja template

# Query persisted history & run stats
comb history battery.percent --since 24h --limit 100
comb history.j deploy.latency --store history
comb get.j git:stats.branch

# Remove user overlays or evict memo (layer address, no --put/--persist flags)
comb rm deploy.status                        # clears :comb:put + :comb:put:persist at cwd
comb rm deploy:put.status                    # clears only ephemeral :comb:put
comb rm deploy.latency --store history       # tombstones in a specific persist store
comb rm tools:final:put.prompt               # clears only ephemeral hard override
comb rm tools:eval:memo.prompt               # evicts cached template memo (RAM + SQLite)
comb rm tools:eval:memo:persist.prompt       # tombstones persisted memo in SQLite only

# Evaluate ad-hoc Jinja, stdin put+get (io), shell assignment (let), and lifecycle
comb eval '{{ git.branch }}{% if git.dirty %}*{% endif %} on {{ hostname.short }}'
comb check config                            # validate config.toml, conf.d/*.toml, .comb.toml
comb refresh git.branch                      # force-rerun Sources for a key immediately
comb inspect                                 # tree of warm providers & rendered templates at cwd
comb status -i provider=git                  # table of cached values, age, poll, TTL, RUN
comb kill                                    # gracefully stop the daemon (auto-starts on next read)
```

External companion binaries dispatched via git-style `comb <name>` (installed alongside `comb`): `comb-ditty` (extension manager: `add`/`rm`/`list`/`update`/`search`/`run`) and `comb-ui` (`combtop` live interactive TUI).

## Agent Safety & Anti-Footgun Rules

1. **Never kill the daemon with `pkill` or `killall`.** Always use `comb kill`. For isolated testing, run a separate daemon with `--socket /tmp/comb-test.sock` so you never disturb the user's live daemon.
2. **Use `comb watch --until` instead of shell `sleep` polling loops** when waiting for repo/build/service state. Pair with `--timeout` (`124` on expiry) and `-q` when only the exit code matters.
3. **Understand `comb put` / `comb persist` value parsing.** Valid JSON (`42`, `true`, `null`, `{"a":1}`), bare strings (`passing`), and bare Jinja (`'{{ git.branch }}'`) are accepted directly; malformed JSON containers (`{bad`) are rejected. Quote `"false"` or `"0"` as JSON strings if you want literal text instead of bool/number.
4. **Always run `comb check config` after editing** `~/.config/beachcomber/config.toml`, `conf.d/*.toml`, or `.comb.toml`. Fix warnings and errors before declaring done.
5. **Diagnose with `comb get -vv <key>` before guessing.** The provenance tree shows the exact canonical layer address (`:final:put`, `:eval:memo`, `:template:config:project`, `:comb:source`, etc.) and directory that answered.
6. **Never hardcode secrets or credentials in TOML.** Use `_.secret('<name>')` (scoped per provider/source via `[daemon.secrets]`) or delegate to `shuhi`. Secrets are never stored in `:comb`/`:eval` caches or leaked to `_.exec()` subprocesses.
7. **Know why a plain `comb put` may not change a templated key.** `comb put foo.bar` writes `foo:comb:put.bar` so templates can read and format `comb.foo.bar`. To force a static value over a templated key without running Jinja, write to `foo:final.bar` (`comb put foo:final.bar 42`).
8. **Respect `.comb.toml`, plugin, and ditty trust boundaries.** Untrusted project `.comb.toml` files can read values, but acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, `_.secret`, `_.sql`, remote `listening`) are blocked until the user explicitly approves them with `comb trust <path>` (or `comb trust --all`). Never auto-trust an unreviewed file.

## Reference Guides (Read On Demand)

- [references/cli-and-debugging.md](references/cli-and-debugging.md) — CLI flags, output formats (`-f`), `comb watch --until`/`--timeout`/`-q`, `comb io`/`let`/`ditty`/`ui`/`refresh`/`check`/`status`, `-vv` provenance traces, and isolated test daemon usage.
- [references/facets-and-resolution.md](references/facets-and-resolution.md) — Facet layers (`:final`, `:eval`, `:comb`, `:template`, `:config`, `:stats`, `:cache`, `:history`, `:template._.macro.*`), shadowing/cascade precedence, cache lifecycle tuning (`watch.ttl`, `memo.lru`), and `[daemon.persist]`.
- [references/authoring-providers.md](references/authoring-providers.md) — Daemon Sources (`root`/`data`/`result`/`return`), provider-level `data`/`result.*`, `poll`/`watch`/`ttl`/`failback`/`nearest`, `_.exec`/`_.url` (`rate`/`jitter`/`strict`)/`_.sql`/`_.secret`/`_.rand`, `fmt`/`truncate`, client templates, and `.comb.toml`.
- [references/sdks.md](references/sdks.md) — Integrating `comb` from Python, Node.js/TypeScript, Go, Ruby, Lua, or PHP via `libbeachcomber`.
- [references/integrations-and-providers.md](references/integrations-and-providers.md) — Shipped provider index (`tools.all`/`deps`/`git.upstream_branch`), first-party Zsh/Neovim/tmux plugins, cached shell init (`comb let`), and NDJSON wire protocol 2.3 summary.
