# CLI Reference & Debugging

## Command Overview

| Command | Alias | Purpose |
|---|---|---|
| `comb get <key>...` | `comb g` | Read one or more keys or whole namespaces |
| `comb put <key> <json>` | `comb p` | Write ephemeral value/template (`:put` tier) |
| `comb persist <key> <json>` | — | Write durable value/template (`:persist` tier, optional `--store <name>`) |
| `comb rm <key>` | — | Remove user overlays (optional `--store <name>`) or evict `:eval:memo` |
| `comb history <key>` | — | Query persisted history from SQLite (`--limit`, `--since`, `--until`, `--store`, `--layer`, `-f`/suffixes) |
| `comb eval <template>` | `comb e` | Render an ad-hoc Jinja template over any keys in one request |
| `comb watch <key>` | `comb w` | Stream values on change until Ctrl-C |
| `comb refresh <key>` | `comb r` | Trigger recomputation of daemon Sources for `<key>` |
| `comb status` | `comb s` | Inspect cached rows, source, path, age, poll, TTL |
| `comb inspect [path]` | — | Path-scoped `status --tree` showing warm providers & rendered templates at `[path]` (default cwd) |
| `comb check [subject]` | `comb c` | Run health/config checks (`config`, `daemon`, `providers`, `cache`, `watches`, `timers`) |
| `comb kill` | `comb k` | Gracefully stop the running daemon |
| `comb trust <path>` | — | Review and approve a project `.comb.toml` (`--list` to inspect; `comb untrust <path>` to revoke) |

## Directory Targeting

Reads, writes, and removals target the current working directory unless specified:

| Syntax | Targets |
|---|---|
| `comb get git.branch` | Current working directory |
| `comb get git.branch ~/proj` | `~/proj` (trailing arg starting with `/`, `~`, or `.`) |
| `comb get git.branch -p ~/proj` | `~/proj` via explicit flag |
| `comb get myapp.env --global` | Global (`~`) entry, ignoring cwd |

## Output Formats (`-f` and Short Suffixes)

Append a dot suffix to `get`/`g`, `eval`/`e`, `watch`/`w` as shorthand for `-f`:

| Format | Suffix | Notes |
|---|---|---|
| `text` (default) | — | Plain text for `$(...)`; aligned `field  value` for a whole namespace; empty on miss |
| `json` | `.j` | Preserves JSON types; `null` on miss; array when multiple keys requested |
| `sh` | `.s` | Shell-quoted assignments for `eval "$(comb g.s git)"` |
| `tsv` / `TSV` | `.t` / `.T` | Tab-separated (`TSV` adds header row) |
| `csv` / `CSV` | `.c` / `.C` | Comma-separated (`CSV` adds header row) |
| Jinja template | `-f '{{ ... }}'` / `.f` | Any `-f` string containing `{{` or `{%` renders as a template over the fetched namespace |

Examples:
```sh
comb g.j git.ahead git.branch          # [1, "main"]
comb g.T hostname                      # header + TSV row
comb g -f '{{ branch }}{% if dirty %}*{% endif %}' git
```

## Freshness & Strictness Flags on `comb get`

- `--strict`: exit `1` if any requested key is absent (default exits `0` with empty stdout).
- `--fresh`: synchronously validate recorded input files, walked root directories, and tree-watch barriers before answering (default warm reads serve from memory and rely on background watchers/polls).
- `--force`: re-execute all Sources required by the read before answering.
- `--wait <duration>`: wait up to `<duration>` (e.g. `0`, `100ms`, `2s`, `forever`) for an in-flight/stale run. `--wait 0` returns whatever is cached immediately, even if stale.
- `comb get foo:eval:live.bar`: force fresh template evaluation, bypassing `:eval:memo`.

## Writing and Removing (`put`, `persist`, `rm`)

- Both `comb put` and `comb persist` accept `--ttl <duration>`, `-p <path>`, and `--global`. `comb persist` and `comb rm` also accept `--store <name>` to target a named SQLite store (e.g. `--store history`).
- `put` writes `:put` (ephemeral, daemon lifetime or TTL) and **never** deletes `:persist`; it shadows `:persist` while live.
- `persist` writes `:persist` (survives daemon restarts; defaults to `[daemon.persist] default_store`, i.e. `default`).
- `comb rm <layer-address>` removes only what is addressed:
  ```sh
  comb rm tools.prompt                     # clears :comb:put + :comb:put:persist at cwd
  comb rm tools:comb:put.prompt            # clears only ephemeral :comb:put (shorthand: tools:put.prompt)
  comb rm tools:comb:put:persist.prompt    # clears only :comb:put:persist (shorthand: tools:persist.prompt)
  comb rm deploy.latency --store history   # tombstones in a specific persist store
  comb rm tools:final.prompt               # clears :final:put + :final:put:persist
  comb rm tools:template.prompt            # clears :template:put + :template:put:persist
  comb rm tools:eval:memo.prompt           # evicts cached render (RAM + SQLite; shorthand: tools:memo.prompt)
  comb rm tools:eval:memo:persist.prompt   # tombstones persisted memo in SQLite without evicting RAM
  ```
- Attempting `comb rm` on read-only layers (`:comb:source`, `:comb:source:persist`, `:history`, `:template:config`, `:eval:live`) is refused.

## Querying History (`comb history`)

```sh
comb history battery.percent                               # last 50 persisted samples (newest-first)
comb history battery.percent --since 24h --limit 200       # windowed query
comb history.j deploy.latency --store history              # JSON [{at, value}, ...]
comb history github.stars_delta_1d --layer eval:memo       # filter to a specific persisted layer
```

## Debugging Workflow

### 1. Trace Provenance with `comb get -vv`

Always inspect `-vv` before guessing why a value is wrong, stale, or missing:
```sh
comb get -vv tools.prompt
```
Example output:
```text
tools.prompt  (:final)                                       🦀 1.95
├─ tools:final:put.prompt            —
├─ tools:final:put:persist.prompt        —
├─ tools:eval.prompt
│  ├─ tools:eval:memo.prompt             ~/ws/beachcomber        🦀 1.95         ◀ answers (live)
│  ├─ tools:eval:memo:persist.prompt     —
│  └─ tools:eval:live.prompt             (renders tools:template.prompt)
│     ├─ tools:template:put.prompt       ~/ws/beachcomber        —
│     ├─ tools:template:put:persist.prompt ~                     "{{ tools.style.label.minor }}"
│     └─ tools:template:config.prompt    defaults/tools.toml    "{{ tools.style.emoji.minor }}"
└─ tools:comb.prompt                     (daemon stage)          —
   ├─ tools:comb:put.prompt              —
   ├─ tools:comb:put:persist.prompt      —
   ├─ tools:comb:source.prompt           —
   └─ tools:comb:source:persist.prompt   —
```
Every row prints a canonical address you can pass directly to `comb get` or `comb rm`. `-v` shows a compact summary including project-file trust warnings.

### 2. Inspect Cache State with `comb status`

```sh
comb status --filter provider=git --filter field=branch
comb status -a                       # include facets and absent values
comb status --tree                   # show layers behind each value
comb status -f json                  # machine-readable rows
```

### 3. Validate Config and Origins with `comb check`

```sh
comb check                           # all health checks (exit 0=pass, 1=warn, 2=fail)
comb check config                    # validate config.toml, conf.d/*.toml, .comb.toml
comb check config --origins <key>    # show which file defined a setting
comb check daemon                    # pid, socket, uptime, watch backend, in_flight
```

### 4. Isolated Testing Without Touching the Live Daemon

Use `--socket` (or `BEACHCOMBER_SOCKET`) with a temporary path when testing configs or scripts:
```sh
SOCK="/tmp/comb-test-$$.sock"
comb --socket "$SOCK" get git.branch
comb --socket "$SOCK" kill
```
Never run `pkill comb` or `killall comb`.
