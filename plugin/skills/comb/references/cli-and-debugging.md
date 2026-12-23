# CLI Reference & Debugging

## Command Overview

| Command | Alias | Purpose |
|---|---|---|
| `comb get <key>...` | `comb g` | Read one or more keys (supports brace expansion `git.{branch,dirty}`) or whole namespaces |
| `comb io <put-key> <get-key>` | — | Put JSON object from stdin at `<put-key>`, then read `<get-key>` with `input` bound (also `comb get --stdin`) |
| `comb put <key> <data>` | `comb p` | Write ephemeral value/template (`:put` tier); accepts JSON, bare strings, bare Jinja, or `-` (stdin) |
| `comb persist <key> <data>` | — | Write durable value/template (`:persist` tier, optional `--store <name>`) |
| `comb rm <key>` | — | Remove user overlays (optional `--store <name>`) or evict `:eval:memo` |
| `comb history <key>` | — | Query persisted history from SQLite (`-m/--max`, `--since`, `--until`, `-P/--store`, `-l/--layer`, `-f`/suffixes) |
| `comb eval <template>` | `comb e` | Render an ad-hoc Jinja template over any keys in one request (`-F/--fresh`) |
| `comb watch <key>...` | `comb w` | Stream one or more keys on change, or wait until `--until <expr>` / `--timeout <duration>` (`-q/--quiet`) |
| `comb refresh <key>` | `comb r` | Trigger recomputation of daemon Sources for `<key>` |
| `comb status` | `comb s` | Inspect cached rows, source, path, age, poll, TTL, RUN (`-i/--include`, `-e/--exclude`, `-r/--tree`, `-d/--depth`) |
| `comb inspect [path]` | — | Path-scoped `status --tree` showing warm providers & rendered templates at `[path]` (default cwd) |
| `comb check [subject]` | `comb c` | Run health/config checks (`config`, `daemon`, `providers`, `cache`, `watches`, `timers`) |
| `comb trust <path>` | — | Review and approve a project `.comb.toml` or plugin (`-a/--all` to batch-list/review; `comb untrust <path>` to revoke) |
| `comb let <var> <args>...` | — | Assign a query result to a shell variable without a subshell (requires shell wrapper) |
| `comb migrate [files]...` | — | Migrate config files to current schema (`-n/--dry-run`) |
| `comb kill` | `comb k` | Gracefully stop the running daemon (`-W/--timeout`) |
| `comb ditty ...` | `comb-ditty` | External extension manager (`add`, `rm`, `list`, `update`, `search`, `run`) |
| `comb ui` | `comb-ui` | External live interactive TUI (`combtop`) |

## Directory Targeting

Reads, writes, watches, and removals target the current working directory unless specified:

| Syntax | Targets |
|---|---|
| `comb get git.branch` | Current working directory |
| `comb get git.branch ~/proj` | `~/proj` (trailing arg starting with `/`, `~`, or `.`) |
| `comb get git.branch -p ~/proj` | `~/proj` via explicit flag |
| `comb get myapp.env --global` | Global (`~`) entry, ignoring cwd (`-g`) |

Both `comb get` and `comb watch` accept multiple keys and brace-grouped shorthands (`comb get 'git.{branch,dirty}'`, `comb watch 'git.{dirty,ahead}'`).

## Output Formats (`-f` and Short Suffixes)

Append a dot suffix to `get`/`g`, `eval`/`e`, `watch`/`w`, `status`/`s`, `inspect`, `history` as shorthand for `-f`:

| Format | Suffix | Notes |
|---|---|---|
| `text` (default) | — | Plain text for `$(...)`; aligned `field  value` for a whole namespace; empty on miss |
| `json` | `.j` | Preserves JSON types; `null` on miss; array when multiple keys requested (compact single-line per frame on `watch`) |
| `sh` | `.s` | Shell-quoted assignments for `eval "$(comb g.s git)"` |
| `tsv` / `TSV` | `.t` / `.T` | Tab-separated (`TSV` adds header row) |
| `csv` / `CSV` | `.c` / `.C` | Comma-separated (`CSV` adds header row) |
| Jinja template | `-f '{{ ... }}'` / `.f` | Any `-f` string containing `{{` or `{%` renders as a template over the fetched slot(s) |

## Waiting on Conditions (`comb watch --until`)

`comb watch` streams changes for one or more keys and can exit automatically when state becomes ready:

```sh
# Scalar conditions (parsed JSON-first, then Jinja if {{ or {%, else bare string)
comb watch git.dirty --until false --timeout 30s
comb watch git.branch --until main -q
comb watch 'git.{dirty,ahead}' --until false          # casts bool (truthiness) across ALL watched keys: matches (false, 0)
comb watch build.errors --until 0                     # numeric cast (matches 0, 0.0, "0", false)
comb watch deploy.lock --until null                   # matches when all watched keys are absent/null
comb watch flag.val --until '"false"'                 # JSON-quoted string matches literal "false"

# Jinja conditions (single key binds `value` + object fields; multi-key binds `values` + object fields)
comb watch git --until '{{ not dirty and ahead == 0 }}'
comb watch git.dirty ci.status --until '{{ not git.dirty and ci.status == "pass" }}'

# Multi-state exit codes via _.exit(code) or <cond> | exit(code=0)
comb watch ci.status --until '{% if value == "pass" %}{{ _.exit(0) }}{% elif value == "fail" %}{{ _.exit(1) }}{% endif %}'
comb watch git.ahead --until '{{ (value > 0) | exit(value) }}'  # parens required: | binds tighter than > / ==

# Synchronous "is it ready right now?" check (evaluates initial snapshot, including facet keys)
comb watch git.dirty --until false --timeout 0s -q
```

**Watch flags & exit codes:**
- `-u, --until <EXPR>`: exit once satisfied (checked on the initial snapshot immediately so already-ready state never hangs).
- `-W, --timeout <DURATION>`: max wait after the initial snapshot (`0s`, `500ms`, `30s`, `5m`); works with or without `--until`.
- `-q, --quiet`: suppress stdout frames (useful when only the exit code matters).
- Exit codes: `0` (matched / clean EOF without `--until`), `n` (`0..=255` from `_.exit(n)` or `| exit(n)`), `1` (EOF before `--until` matched), `124` (`--timeout` expired), `2` (error: bad args/template, invalid exit code, daemon unreachable).
- Only the keys passed to `comb watch` are subscribed to and wake the loop; unwatched refs inside `--until` still evaluate on each wake. `_.exit()` / `| exit` is only allowed in `--until` (refused in `comb eval`, `-f`, and provider templates).

## Freshness & Strictness Flags on `comb get`

- `-S, --strict`: exit `1` if any requested key is absent (default exits `0` with empty stdout).
- `-F, --fresh`: synchronously validate recorded input files, walked root directories, and tree-watch barriers before answering (default warm reads serve from memory and rely on background watchers/polls).
- `-FF, --force`: re-execute all Sources required by the read before answering.
- `-w, --wait <duration>`: wait up to `<duration>` (e.g. `0`, `100ms`, `2s`, `forever`) for an in-flight/stale run. `--wait 0` returns whatever is cached immediately, even if stale.
- `comb get foo:eval:live.bar`: force fresh template evaluation, bypassing `:eval:memo`.

## Writing and Removing (`put`, `persist`, `rm`)

- `comb put` and `comb persist` accept valid JSON, bare strings (`passing`), bare Jinja templates (`'{{ git.branch }}'`), or `-` to read from stdin (max 1 MB, 1s EOF timeout). Malformed JSON containers (`{bad`) are rejected.
- Both accept `-t/--ttl <duration>`, `-p/--path <path>`, and `-g/--global`. `comb persist` and `comb rm` also accept `-P/--store <name>` to target a named SQLite store (e.g. `-P history`).
- `put` writes `:put` (ephemeral, daemon lifetime or TTL) and **never** deletes `:persist`; it shadows `:persist` while live.
- `comb rm <layer-address>` removes only what is addressed:
  ```sh
  comb rm tools.prompt                     # clears :comb:put + :comb:put:persist at cwd
  comb rm tools:comb:put.prompt            # clears only ephemeral :comb:put (shorthand: tools:put.prompt)
  comb rm tools:comb:put:persist.prompt    # clears only :comb:put:persist (shorthand: tools:persist.prompt)
  comb rm deploy.latency -P history        # tombstones in a specific persist store
  comb rm tools:final.prompt               # clears :final:put + :final:put:persist
  comb rm tools:template.prompt            # clears :template:put + :template:put:persist
  comb rm tools:eval:memo.prompt           # evicts cached render (RAM + SQLite; shorthand: tools:memo.prompt)
  comb rm tools:eval:memo:persist.prompt   # tombstones persisted memo in SQLite without evicting RAM
  ```
- Attempting `comb rm` on read-only layers (`:comb:source`, `:comb:source:persist`, `:history`, `:stats`, `:template:config`, `:eval:live`) is refused.

## Querying History (`comb history`)

```sh
comb history battery.percent                               # last 50 persisted samples (newest-first)
comb history battery.percent --since 24h -m 200            # windowed query (-m/--max, alias --limit)
comb history.j deploy.latency -P history                   # JSON [{at, value}, ...]
comb history github.stars_delta_1d -l eval:memo            # filter to a specific persisted layer
comb history git:comb:source:stats.branch --since 1d       # persisted run stats (when history = true)
```

## Debugging Workflow

### 1. Trace Provenance with `comb get -vv`

Always inspect `-vv` before guessing why a value is wrong, stale, or missing:
```sh
comb get -vv tools.prompt
```
Every row prints a canonical address you can pass directly to `comb get` or `comb rm`. `-v` shows a compact summary including render time (`RUN`), warnings, and project-file trust notices; `-vvv` adds `:cache` details and debug log lines.

### 2. Inspect Cache State with `comb status` & `comb inspect`

```sh
comb status -i provider=git -i field=branch     # -i/--include (alias --filter), -e/--exclude
comb status -e lifecycle=static                 # exclude matching rows
comb status -a                                  # include facets, shadowed rows, and absent values
comb status -r                                  # --tree: show layers behind each value
comb status -f json                             # machine-readable rows (includes run_ms, p95_ms, slow)
comb inspect                                    # path-scoped status --tree at cwd
```

### 3. Validate Config and Origins with `comb check`

```sh
comb check                           # all health checks (exit 0=pass, 1=warn, 2=fail)
comb check config                    # validate config.toml, conf.d/*.toml, .comb.toml
comb check config --origins <key>    # show which file defined a setting
comb check daemon                    # pid, socket, uptime, watch backend, in_flight, stats_dropped
```

### 4. Isolated Testing Without Touching the Live Daemon

Use `--socket` (or `BEACHCOMBER_SOCKET`) with a temporary path when testing configs or scripts:
```sh
SOCK="/tmp/comb-test-$$.sock"
comb --socket "$SOCK" get git.branch
comb --socket "$SOCK" kill
```
Never run `pkill comb` or `killall comb`.
