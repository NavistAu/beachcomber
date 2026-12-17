---
sidebar_position: 1
title: CLI Commands
---

# CLI Commands

All Beachcomber commands are subcommands of `comb`. The background daemon is socket-activated, so you never need to start it manually.

If the running daemon is an older release than the `comb` binary (for example, after a package upgrade), query commands (`get`, `put`, `eval`, `refresh`, `watch`) gracefully stop it (just like `comb kill`), start the new release, and print `comb: restarted daemon <old> -> <new>` to stderr. A newer daemon is left running untouched. `comb status` only warns when the running daemon is older.

Every common command has a single-letter shorthand alongside its full name (`comb g` for `comb get`, `comb s` for `comb status`, and so on).

## Output formats

**Default output is plain text** — for example, `comb g git.branch .` prints just the branch name. Pass `-f <format>` to choose another format or supply an inline template, or append a short format suffix directly to the command name:

| Suffix | `-f` value | Format |
|--------|------------|--------|
| _(none)_ | `text` | **text** (`get`, `watch`) or **human** (`status`): the defaults |
| `.j` | `json` | Bare JSON value, nested at any depth |
| `.s` | `sh` | Shell variable assignments, safe to source with `eval` or `source` |
| `.c` / `.C` | `csv` / `CSV` | Comma-separated values; uppercase adds a header row |
| `.t` / `.T` | `tsv` / `TSV` | Tab-separated values; uppercase adds a header row |
| `.f TEMPLATE` | `TEMPLATE` | Inline Jinja template (any `-f` value containing `{{` or `{%`) |

A `-f` template renders with the same engine and environment as `comb eval` (`env`, `comb.*`, provider references, and `_.exec()` all behave identically), with the command's result bound alongside them:

- On `get` and `watch`: `value` (or `values`, in key order, when querying multiple keys), plus an object's fields bound directly by name.
- On `status`: each row's fields (`provider`, `path`, `field`, `source`, `value`, `age_ms`, `age_human`, `kind`, and so on).
- Any name bound by the command shadows provider lookups and is never fetched as a provider.
- A template that fails to compile fails the command once (`-f: template compile error: …`, exit `2`). On `status`, a row whose template fails at render time prints the error in place of the row.

A template is recognised strictly by its Jinja tags (`{{` or `{%`), never merely because it is not a format name. Any other `-f` value must match a format supported by that command, or it is rejected (for example: `get has no 'bogus' format: expected text (default), json, sh, csv, CSV, tsv, TSV, or a template ({{ … }})`). `status` also supports `table` (an uncoloured `human` table), and `check config --origins` accepts `human` or `json`.

Format suffixes only work on commands that support `-f` and that specific format. Using a suffix on a command without `-f` fails (`comb p.j` prints `comb p takes no format`), and an unknown suffix fails with `unknown format suffix '.x'`.

| Short | Long | Formats |
|-------|------|---------|
| `comb g` | `comb get` | `text` (default), `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| `comb s` | `comb status` | `human` (default), `table`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| — | `comb inspect` | `human` (default), `table`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| `comb p` | `comb put` | — |
| — | `comb persist` | — |
| — | `comb rm` | — |
| — | `comb history` | `text` (default), `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| `comb r` | `comb refresh` | — |
| `comb w` | `comb watch` | Same as `get` |
| `comb e` | `comb eval` | `text` (default), `json`, `sh` |
| `comb i` | `comb init` | — |
| `comb c` | `comb check` | `check config --origins`: `human` (default), `json` |
| `comb d` | `comb daemon` | — |
| `comb k` | `comb kill` | — |
| — | `comb io` | Same as `get` |
| — | `comb migrate` | — |
| — | `comb trust` | — |
| — | `comb untrust` | — |

## Addressing a directory

Five commands read or write relative to a directory: `get`, `put`, `refresh`, `watch`, and `eval`. All five accept a target directory in the same three mutually exclusive ways:

- **Trailing `[path]` argument:** treated as a directory only when it starts with `/`, `~`, or `.` (no provider key starts with these characters).
  - For `get`, which accepts multiple keys, a final argument that does not start with `/`, `~`, or `.` is treated as another key, and a single argument is always treated as a key.
  - For the other four commands, whose final positional argument can only be a directory, any other value is rejected with the valid spelling (for example, `comb put p.k 1 repo` prints `repo is not a directory: write ./repo or --path repo`).
- **`-p <path>` / `--path <path>`:** explicitly specify the target directory.
- **`--global`:** target the global entry (`$HOME`), which sits at the top of every directory's inheritance chain.

If none of these options is provided, the command addresses the current working directory. Relative paths are resolved against the caller's working directory (never the daemon's), and a quoted leading `~` that the shell did not expand is resolved to `$HOME` (`~user` is an error). The SDKs resolve paths through the same function, and the daemon rejects any non-absolute path.

When a read renders a template, `_.exec()`, `_.lup()`, and `read` run in the directory that the read addresses (the given path, the current directory, or `$HOME` for `--global`). As a result, `comb get t.x ./repo`, `comb eval '{{ t.x }}' ./repo`, `comb watch t.x ./repo`, and an SDK call `resolve(t.x, cwd=./repo)` all see the same files.

## Durations

Every duration accepted by `comb` — including `put --ttl`, `kill --timeout`, `check --connect-timeout`, `check procs --duration`, `[daemon]` duration settings, and the `poll`, `ttl`, `failback`, and `budget` decorators — uses the same syntax:

- One or more whole numbers paired with a unit (`d`, `h`, `m`, `s`, or `ms`), ordered largest unit first (for example: `250ms`, `30s`, `1m30s`, `2h14m`, `2d3h`).
- A bare integer is interpreted as seconds (`60` equals `60s`; TOML integers in configuration files also mean seconds).
- Invalid durations are rejected with a consistent error message before a daemon is started.

Each option enforces its own valid range:

- **TTL (`--ttl`, `ttl`):** whole seconds, at least `1s`.
- **Poll interval (`poll`):** at least `1s`.
- **Budget (`budget`):** at least `1ms`.
- **Connect timeout (`--connect-timeout`):** `0` performs a single attempt without retrying.

Every duration displayed by `comb` — `status`'s `AGE` and `POLL` columns, `check`'s uptime, intervals, and elapsed times, and timeout error messages — uses the same format so you can copy and paste it back:

- Sub-minute non-whole seconds display in milliseconds (`250ms`).
- Seconds and minutes display with seconds (`14s`, `3m`, `1m18s`).
- Hours drop the seconds component (`2h`, `2h14m`).
- The `TTL` column's poll-interval field (`60s×12`) stays in whole seconds so digits align vertically.

## Exit codes

Every command uses the same exit-code convention regardless of output format; formatting is applied last and never changes the exit status:

- `0` — Success. A cache miss (finding no value) also exits `0`: `text` prints nothing, `json` prints `null`, and a miss among multiple keys preserves its position.
- `1` — A miss under `--strict` (for `get` and `eval`), or a `WARN` result from `check`.
- `2` — An error: unreachable or refusing daemon, invalid key syntax, template compile error, failed `_.exec()`, `kill` timing out before the daemon exits, or a `check` `FAIL`.

`-S` / `--strict` is a global flag accepted before or after the subcommand (`comb -S g git.branch` or `comb g git.branch -S`). Setting `BEACHCOMBER_STRICT=1` enables it globally (`0`, `false`, `no`, `off`, or empty leaves it off); the CLI flag takes precedence over the environment variable.

## Colour and glyphs

`-c` / `--color auto|always|never` and `--ascii` are global flags accepted before or after any subcommand. Every command that draws tables or status output (`status`, `check`, `check config --origins`, and `status --help`'s legend) respects them.

- Under `auto` (the default), tables use colour on a terminal unless `NO_COLOR` is set to a non-empty value (an empty `NO_COLOR` counts as unset).
- `--color` overrides `NO_COLOR`.
- `--ascii` replaces all Unicode symbols, tree branches, ellipses, and dashes with ASCII equivalents.

The template colour filters (`fg`, `bg`, `bold`, and `dim`) follow the same rule without checking for a terminal, because shell prompts typically capture them through a pipe. They emit ANSI escape codes unless `NO_COLOR` is set in the render environment or `--color never` is passed; `--color always` emits escape codes regardless of `NO_COLOR`. The CLI writes the resolved `--color` setting into the run environment so `env.NO_COLOR` and `_.exec()` child processes observe the same setting. SDK `resolve`/`eval` calls read `NO_COLOR` from the `env` map passed to them.

## Global flags

These flags are accepted before or after any subcommand:

- `-S` / `--strict` — Exit `1` on a miss (`get` and `eval`); see [Exit codes](#exit-codes).
- `-c` / `--color auto|always|never` and `--ascii` — Control colour and Unicode glyphs; see [Colour and glyphs](#colour-and-glyphs).
- `--socket <PATH>` — Override the daemon Unix socket path; see [`comb daemon`](#comb-daemon-d).
- `--no-exec` — Disable `_.exec()` in every template the command renders (`get`, `eval`, `watch`, `status` rows, or `-f` templates). Any template that calls `_.exec()` fails with `exec() is disabled in this context` without spawning a process. Without `--no-exec`, `comb` allows `_.exec()` because it runs in the user's own shell. SDK subprocess tiers pass `--no-exec` when the client's `exec` option is off (the default).
- `--no-autostart` — Fail immediately if no daemon is listening on the resolved socket instead of spawning one. The Lua and Node subprocess tiers pass this when constructed with `autostart: false`.

## `comb get` (`g`)

```sh
comb g <key>... [path] [-p <path>] [-g|--global] [-f <format>] [-F|-FF] [-w <dur>] [-S|--strict]
```

Query one or more values. On a warm cache, `comb get` returns immediately from memory. On a cold cache (the first query for a key), it executes the backing **Source** (a daemon-side data collector) inline and blocks briefly until the result is ready; subsequent queries return immediately.

`comb get` calls `libbeachcomber::resolve`, the same resolution function used by `comb eval` and every SDK's `resolve`. It always connects to the daemon, even for keys like `env.HOME` that it answers locally. Multiple keys can be passed in a single invocation and share one connection.

**Flags:**

| Flag | Description |
|------|-------------|
| `-F`, `--fresh` | Synchronously validate recorded input files, walked root directories, and tree-watch barriers before answering. By default, `get` serves warm cache directly from memory and relies on background watchers and polls. |
| `-FF`, `--force` | Trigger immediate recomputation before returning: a Source re-executes, and a cached template renders past its memo (cached result). On a namespace created by `put`, forcing an address with no template is an error. |
| `-w`, `--wait <DURATION\|forever>` | Bound how long to wait for a needed run before returning the stored value. `--wait 0` answers immediately (using a cached template's memo even past its TTL instead of re-rendering). `--wait forever` waits until the run completes. When omitted, a stored record waits up to its Source's `budget` and a cold read waits for the run to finish. A bare `--wait` without a value is a usage error. |
| `-p`, `--path <dir>` | Query a directory other than the current working directory; see [Addressing a directory](#addressing-a-directory). |
| `-g`, `--global` | Query the global entry (`$HOME`) alone; cannot be combined with a path. |
| `-f`, `--format <format>` | Choose output format (`text`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, or a Jinja template). |
| `-S`, `--strict` | Exit `1` if any queried key misses. |
| `-I`, `--stdin <put-key>` | Put JSON from stdin at `<put-key>`, then read; equivalent to [`comb io`](#comb-io). |
| `-t`, `--ttl <duration>` | TTL for the `--stdin` put (as on `comb io`; an error without `--stdin`). For durable writes, use [`comb persist`](#comb-persist). |
| `-v`, `-vv`, `-vvv` | Print read provenance, layer chain, and logs to stderr; see below. |

**Path resolution:** After at least one key, a final argument starting with `/`, `~`, or `.` is interpreted as the target directory (`comb g git.branch .`, `comb g git "$PWD"`). Because no key starts with those characters, a key containing `/` (such as `mise.npm:@scope/pkg`) is always a key, and a lone argument is always a key. A quoted leading `~` resolves to `$HOME`. With neither `--path` nor a trailing path argument, `get` queries the current working directory.

A directory read resolves data stored by `put` and configuration up the directory chain to `$HOME`, with the nearest write winning. A provider's Source data stays at the directory determined by its source scope. `--global` reads `$HOME` alone and cannot be combined with a path.

**Key addressing forms:**

| Form | What it selects |
|---|---|
| `provider.field` | Single field (most common form) |
| `provider.{a, b, c}` | Brace-grouped fields — expands to `provider.a provider.b provider.c` (spaces around commas allowed; works quoted, in `fish`, and in non-shell callers) |
| `provider.path.to.node` | Any node at any depth — a leaf returns a scalar, an interior node returns its subtree as an object |
| `provider` | The whole namespace: every cached field, deep-merged with every rendered template |
| `provider:template.path…` | The raw template text at that node, unrendered |
| `env.NAME` | The caller's own environment variable |

Keys use Jinja's own address syntax, so a key looks identical on the CLI and inside a template. Each segment below the provider takes one of three forms:

| Spelling | Example | Notes |
|---|---|---|
| `.seg` | `git.branch`, `mise.cargo:cargo-nextest`, `mise.npm:@scope/pkg` | Any characters except `.`, `[`, and `]`. Below the provider segment, `:` is an ordinary character. |
| `[n]` | `p.list[0]`, `p.list[-1]` | Array index (equivalent to `p.list.0`). Negative indices count from the end, as in Jinja. |
| `['…']` / `["…"]` | `'mise["go:golang.org/x/tools/gopls"]'` | Quoted segment for names containing `.`, `[`, or `]`. A backslash escapes only the quote character and itself. |

Brackets are the only quoting syntax; quote the whole key for your shell (`comb g 'p["a.b"]'`). Every address `comb` prints — in `comb s`'s `FIELD` column, `-f sh` variable names, and error messages — uses canonical form and can be typed back as a key (segments that require quoting print as `['…']`, such as `['go:golang.org/x/tools/gopls']`). Plain `comb g` text output prints field names unquoted.

`provider.field` routes automatically to whichever Source owns that field. A Source name is metadata on the record, never part of the key address — Sources themselves have no address.

**Templates:** If a namespace defines a template (via `[client.providers.<p>] template.*`, the managed `defaults/`, or `comb p <p>:template.<f>`), `comb get` renders it client-side using your shell's environment and directory, with `_.exec()` enabled. Built-in keys such as `python.version`, `aws.region`, and `kubecontext.context` are all templates.

- A template at the same path as a cached field wins on read.
- A template that fails to compile or contains a cycle exits `2` with an error naming the field — including on a whole-namespace query (`comb g scanline` fails on a broken `scanline.widgets.foo` rather than silently omitting it).
- A runtime failure (such as a failed `_.exec()`) fails a single-leaf query, and omits that leaf from a whole-namespace object. See [Templates](../concepts/templates.md).
- A template that caches its value with `| cache()` (a **memo**) is served directly from its memo while valid without running anything. When a read renders a fresh value, it prints the value first and writes the new memo back before exiting. See [Caching a template](./template-library.md#caching-a-template).

```sh
# Query a specific field — text is the default
comb g git.branch .              # → main
comb get git.branch .            # equivalent long form

# Query a field from a provider with no root (no path needed)
comb g battery.percent           # → 87
comb g hostname.short            # → myhost

# Query the entire provider (all fields from all sources) — alternate formats
comb g git .                     # → an aligned tree: rows of key and value, nesting under its key (text default)
comb g.j git .                   # → the bare JSON object, nested (no envelope — metadata is in the :cache facet)
comb g.s git .                   # → a shell assignment per leaf, every value shell-quoted
comb g.c git .                   # → one comma-separated row, a cell per field
comb g.C git .                   # → the same, under a header row of the field names
comb g.t git .                   # → one tab-separated row
comb g.T git .                   # → the same, under a header row

# Template formatting
comb g.f '{{ branch }} ({{ dirty }})' git .      # → main (false)

# Shell assignments, sourceable: `eval "$(comb g.s git .)"`
comb g.s git .
# ahead='0'
# behind='0'
# branch='main'
# dirty='false'
comb g.s git.branch .            # → branch='main' (a scalar is named by its key's last segment)

# Multiple keys in one connection (variadic)
comb g git.branch git.dirty battery.percent .

# Force immediate recomputation before returning
comb g --force git .

# Wait for the fresh value however long its run takes (useful after a trigger)
comb g --wait forever git.branch .

# Answer at once with what is stored, however stale; the run goes on
comb g --wait 0 git.branch .

# Template-backed keys render here, with this shell's environment
comb g python.version.full .         # → 3.12.1 (defaults/python.toml's cascade)
comb g kubecontext.context           # → prod-cluster (kubectl, through _.exec())
comb g scanline:template.widgets.foo # → {{ env.SCANLINE_FOO }} (the raw template)

# The global entry ($HOME) alone, ignoring the current directory
comb g --global myapp.status

# Field metadata — the :cache facet mirrors the tree
comb g.j git:cache.branch .      # → {"age_ms": 1523, "source": "source(head)", ...}
comb g.j git:source .            # → what the Source computed, even where a put hides it
```

**Output formatting:** `get`, `watch`, and `eval` share the same format renderers:

- **Absent values:** A miss or a `null` prints nothing (no line and no assignment), leaves an empty cell in tabular columns, and prints `null` in JSON.
- **text:** A scalar prints bare. A container prints as an aligned tree sorted alphabetically at each level: leaves align with two spaces between the padded key and value, and nested objects or arrays hang beneath their key with `├─`, `└─`, and `│` (`|-`, `` `- ``, and `|` under `--ascii`, matching `comb s --tree`). Lists print one item per line. Keys and strings print unquoted with nothing trailing the value so `cut` can split rows; scripts should prefer `-f sh` or `-f json`.
- **sh:** Each line assigns a single-quoted shell variable so `eval "$(comb g.s …)"` is safe. Leaf variables are named by their path below the queried key with characters outside `[A-Za-z0-9_]` replaced by `_` (`c.d` → `c_d`, `['a.b']` → `a_b`, `e f` → `e_f`). A scalar is named by its key's final segment.
- **csv and tsv:** One cell per top-level field of an object, or per queried key. Strings print as raw text; other types print as JSON. `csv` quotes per RFC 4180; `tsv` escapes `\`, tab, CR, and LF as `\\`, `\t`, `\r`, and `\n`. `CSV` and `TSV` prepend a header row of cell names.
- **Newlines:** A scalar in `text` format has no trailing newline so it embeds cleanly in prompts. Every other output (`json`, `sh`, `csv`, `tsv`, containers, and multi-key `text`) ends each line with a newline.
- **Multiple keys:** Emits one document across all keys, preserving misses in place (`null` in a JSON array, an empty line in `text` and `sh`, an empty cell in `csv` and `tsv`).

### Verbose provenance (`-v`, `-vv`, `-vvv`)

Passing `-v`, `-vv`, or `-vvv` leaves stdout unchanged and writes read provenance metadata to stderr in the same `-f` format.

The metadata mirrors the provider's tree shape, storing each node's metadata under `_` (matching `<p>:cache._.decay`, which is why no field may be named `_`): `age_ms`, `executing`, `chain`, and `log`.

The **`chain`** lists every layer that could supply a leaf in precedence order — the answering layer first (`"answered": true`), followed by every layer it shadows:

- Each entry is `{"layer", "path", "value", "log"}`, where `layer` is one of `put`, `source(<name>)`, `config(<file>)`, `computed(<line>)`, `template`, or `memo`; `path` is the directory as formatted by `comb status` (`~` for global); `value` is the stored value; and `log` holds lines raised by that layer.
- Starting at `-vv`, `source(<name>)` entries also include `config`: an array of `[{"file", "sets", "shadowed"}]` for each config file that sets a leaf on that Source (`[daemon.providers.<p>.sources.<name>]` or an inherited `sources._` prototype leaf written `_.<leaf>`), ordered last-composed first, with its absolute path, the leaves it sets, and `"shadowed": true` when a later file overrides all of them.

| Flag | Chain and fields | Log lines |
|---|---|---|
| `-v` | Answering row; `age_ms`, `executing` | `error`, `fatal`, `warn` |
| `-vv` | All rows with `value`; Source `config` files | + `info` |
| `-vvv` | + remaining `:cache` fields (`hash`, `decay`, `poll`, `watch`) | + `debug` |

Log lines include:

- **Provider and template logs:** `_.log.*` lines from a Source's latest stored run or a template's render (on a memo hit, from the render that stored the memo).
- **Hidden failures:** failed Sources falling back to their last good value (`error`), Sources stopped by `_.log.fatal` (`fatal`), leaves omitted from an object because their template failed (`error`), and units excised or kept after a config error (`error`/`warn`, origin `config`; see [Configuration Reference: Errors](./configuration-reference.md#errors)).
- **Beachcomber decisions (each naming the key):** memo misses and reasons (`info`), memo hits with age (`debug`), stale memos served via `--wait 0` (`warn`), failback backoff (`warn`), reads of disabled or unknown providers (`warn`, origin `read`), refused daemon keys (`warn`), template render durations and dependencies (`debug`), and `exec`/`execa` argv, outcome, and duration (`debug`).
- **Client tracing:** client `tracing` events (origin `client`) at the level requested by `-v` (`RUST_LOG` overrides).

Each log line attaches to the row that raised it; lines not tied to a single row (or raised by a Source covering multiple leaves) attach to the node with their `origin` (and `path` for a Source). A Source captures `debug` lines for 12 minutes after a `-vvv` read queries its provider, so the subsequent run includes them (for example, `comb g -vvv --force …`).

```
$ comb g git.branch -vv
demo
FIELD           SOURCE                                             VALUE                                                 PATH     AGE
git.branch      put                                                ▸ demo                                                ~/proj  0.0s
└─ shadowed     source(head)                                       main                                                  ~/proj    4s
     ┆          [warn] index.lock present, branch may be stale
     ├─ origin  config(~/.config/beachcomber/conf.d/10-poll.toml)  return                                                -        12s
     └─ origin  config(~/.config/beachcomber/defaults/git.toml)    data, result.branch, result.detached, return, _.root  -         2d

$ comb g prompt.branch -vv
demo
FIELD          SOURCE                                     VALUE                             PATH    AGE
prompt.branch  rendered                                   ▸ demo                            ~/proj  0.0s
└─ :template   config(~/.config/beachcomber/config.toml)  {{ comb.git.branch | default… }}  ~         2d
```

In `text` format, the metadata table fits to stderr's terminal width (or 120 columns when not a terminal):

- **Answer and layers:** Rendered like [`comb status --tree`](#--tree-the-layers-behind-each-value) under a single header. Each answering row starts with `▸` (`>` under `--ascii`) and shows sub-minute ages to a tenth of a second. From `-vv`, shadowed layers hang beneath it (`:template`, `shadowed`, `config(<file>)`); on a memo hit, the field row is the memo with its log lines directly below.
- **Source config origins:** Under any Source row (answering or shadowed), `origin` rows list each contributing config file (`SOURCE` as `config(<file>)`, `VALUE` as the leaves it sets, `PATH` as `-`, `AGE` since last modified; fully overridden files show dimmed `origin shadowed`). Origins are read directly from disk like [`comb check config --origins`](#comb-check-c), so un-reloaded edits appear immediately.
- **Log lines:** Indented two columns under the raising row with `┆` (`:` under `--ascii`), showing `[level] message` uncut and coloured at 7:1 contrast on a terminal (respecting `COLORFGBG`). Unattached lines hang under the field row with their origin (`  ┆  [warn] source(head) ~/proj: …`).
- **Extra columns:** `RUN` shows template render time (from `-v`) and Source last-run time (at `-vvv`, including p95 when more than double, highlighted when slow). At `-vvv`, `POLL` and `TTL` appear as in `comb status` (`hash` appears in structured formats only). Enabling debug capture logs an `info` note (`origin: comb`) explaining that prior runs lack debug lines until the next run (`comb g -vvv --force` or `comb refresh`).
- **Structured formats & overhead:** Non-text formats print the metadata tree as an object (for multiple keys, a single document keyed by key, such as `{"git.branch": {"_": {…}}}`). `-v` adds one `:cache` read and one `layers` op per key, and `-vv` composes config origins once. Reads without `-v` incur no extra cost.

### Layers, facets, and `:cache`

A **facet** is a colon-separated view on a provider (such as `git:cache` or `git:template`) that addresses a specific stage or metadata layer instead of the default resolved value.

By default, a field resolves to the first layer that provides a value: the effective template (rendered client-side), then `put` (written by `comb p` or `config:` seeds), then the Source. Layers do not merge implicitly, and `null` means absent. You can read individual layers directly at any depth:

- `provider:template` — raw template definitions.
- `provider:put` and `provider:source` — read-only views of the `put` and Source layers.
- `provider:memo` — cached template output written back by `| cache()`.
- `provider:cache` — daemon metadata mirroring the provider's tree.

| `:cache` key | Type | Description |
|--------|------|-------------|
| `age_ms` | int | Milliseconds since the value was last computed (`0` for a rendered template) |
| `source` | string | Producing layer: `put`, `template`, `memo` (cached template), `config(<file>)`, `computed(<line>)`, or `source(<name>)` (such as `source(head)`) |
| `hash` | string | 16-hex-digit validity hash stamped by the Source run or stored with a memo, cleared on invalidation |
| `poll` | object | `{interval, count}` — present for polled Sources, `--ttl` puts, and memos with `ttl()` |
| `watch` | array | Watched paths — present for watching Sources and memos with `watch()` |
| `decay` | int | Decay steps remaining before eviction (default `4`) |
| `persist` | bool | `true` when answered by a persisted write (`comb persist`); absent otherwise |

**Facet rules and key grammar:**

- Only a colon in the provider segment names a facet (`git:cache`). Below the provider segment, a colon is an ordinary character, so `git.branch:age` is simply a miss like any unknown field.
- Facets form a closed hierarchical set: `:final`, `:eval`, `:comb`, `:persist`, `:history`, `:stats`, `:template`, `:macro`, `:memo`, `:put`, `:source`, and `:cache`, plus chained layer addresses such as `:final:put`, `:eval:memo`, `:eval:live`, `:template:put`, `:comb:source`, and read-only `:persist`, `:stats`, `:cache`, or `:history` suffixes.
- Any unknown facet (such as `git:notes`) fails with `invalid facet key: git:notes (a facet is final, eval, comb, template, macro, memo, put, persist, source or cache …)` and exits `2` across `get`, `put`, `refresh`, and `watch`.
- A syntactically invalid key (such as `p..a`, `p['a`, `p[01]`, or a provider starting with `/` or `~`) fails with `invalid key: <key>` and exits `2`.

**Exit codes** ([same as every command](#exit-codes)):

- `0` — Success, including a miss in every format (for example, `git` queried outside a git repository): `text` prints nothing, `json` prints `null`, and a miss among multiple keys preserves its place.
- `1` — A miss under `--strict`.
- `2` — Error (daemon unreachable, invalid key, or a template that fails to compile or cycles — the message names the offending field).

## `comb status` (`s`)

Show the warm cache as a table with one row per provider field, displaying the values a read would return. Facet rows (`aws:template`, `*:cache`) and absent values are hidden by default; see [Filters](#filters). `SOURCE` names what produced each value, and `TTL` shows each entry's lifecycle state (`★` active, `3`/`2`/`1`/`0` **decay** countdown before eviction), effective poll interval, active-window poll count, and whether file watching is active (`∙`).

For a live view under `watch` or `viddy`, pass `--color=always` because stdout is a pipe and `--color=auto` disables colour:

```sh
watch -c 'comb status --color=always'
viddy 'comb status --color=always'
```

`watch` requires its own `-c` flag to interpret ANSI colour codes. Each refresh re-renders the caller's template leaves (including `_.exec()`), so avoid overly tight intervals when templates spawn commands.

```sh
$ comb s
PROVIDER  FIELD    SOURCE          VALUE    PATH    AGE   POLL  TTL
git       branch   source(head)    main     /repo   14s    46s  ★     60s×12 ∙
git       dirty    source(status)  true     /repo   14s    46s  ★     60s×12 ∙
hostname  short    source(host)    artemis  -        4m  5m46s  ★    600s×06

# Every row, facets and absent values included
comb s -a

# Filter to entries in a specific lifecycle state
comb s --filter=lifecycle=active
comb s --filter=lifecycle=decay1

# Sort options
comb s --sort age             # youngest first (rows with no age first)

# Script-friendly formats (bypass the human preset)
comb s -f tsv
comb s -f json
```

**Flags:**

| Flag | Description |
|------|-------------|
| `-f`, `--format <fmt>` | Output format: `human` (default), `table`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, or a Jinja template. |
| `--filter <key=value\|key!=value>` | Repeatable row filter; see [Filters](#filters). |
| `-a`, `--all` | Disable the three default filters (show facets, absent values, and shadowed rows). |
| `--tree` | Show the full layer chain behind each value; see [`--tree`](#--tree-the-layers-behind-each-value). |
| `--sort <key>` | Sort by `default`, `provider`, `path`, `field`, `value`, `age`, `lifecycle`, or `poll_interval`. `default` groups each provider's rows together (plain rows first, then each facet), ordered by field and then path with the global entry first. Ties preserve daemon order (provider, path, source, field). |
| `--no-trunc` | Disable column truncation. |
| `--max-width <auto\|N>` | Maximum table width (default `auto`: terminal width, or `120` off a terminal; invalid values are rejected). |
| `--depth <N>` | Object destructuring depth (default `2` for `human`/`table`, `1` for machine formats; `0` is unlimited). |
| `--color`, `--ascii` | Global colour and glyph flags; see [Colour and glyphs](#colour-and-glyphs). |

**Machine formats:** `csv`, `CSV`, `tsv`, `TSV`, `json`, and `sh` emit the columns `PROVIDER PATH FIELD SOURCE VALUE AGE_MS KIND DECAY POLL_INTERVAL_SECS POLL_COUNT FAILURE_CONSECUTIVE_FAILURES FAILURE_SUPPRESSED_UNTIL_UNIX_MS FAILURE_LAST_ERROR` using the same cell encoders as `comb get`:

- **`csv` / `tsv` (`CSV` / `TSV`):** `csv` and `tsv` omit headers while `CSV` and `TSV` include them. `VALUE` is raw text (or JSON for objects and arrays), and absent fields are empty cells.
- **`json`:** One JSON row object per line.
- **`sh`:** Names each variable `provider_path_field` (replacing characters outside `[A-Za-z0-9_]` with `_`), accompanied by `_SOURCE`, `_KIND`, and the lifecycle variables.

In `human` and `table` output (as well as `SOURCE` file labels, `check` paths, and `check config --origins`), paths under `$HOME` are shortened with `~`, and the global entry displays as `~` (whether symlinked or canonical). Machine formats keep the raw stored path and represent the global entry as an empty cell (`null` in JSON).

### Filters

`--filter` accepts `key=value` or `key!=value` and can be repeated; a row is displayed only if it matches every filter. `*` acts as a glob in any value, and `-` means "none" for `facet` and `value`.

| Key | Matches |
|-----|---------|
| `provider` | The provider's base name (`aws` matches both `aws` and `aws:template`) |
| `facet` | The facet after the colon (`template`, `cache`); `*` matches any facet; `-` matches no facet |
| `path` | The row's directory, either as displayed or as stored (`~` for global; `~/ws/*` and `/Users/me/ws/*` both work) |
| `field` | Exact field name, including destructured dotted names |
| `source` | The displayed `SOURCE` label |
| `value` | The displayed value (for a failing Source with no stored value, the first line of its latest error, up to 160 characters); `-` matches absent values. Globs match present values only, so `value=*` means "not absent" |
| `shadowed` | `true` / `false` — whether a read from the current directory ignores this record because another layer supersedes it (a nearer `put`, a template over data, or a `put` replacing an ancestor node) |
| `lifecycle` | `active`, `decay<N>`, `once`, `static`, `rendered` |

Three filters apply by default so the table reflects what `comb get` answers in the current directory:

- `facet=-` hides facet rows (metadata about a provider rather than resolved values).
- `value!=-` hides absent values (while still showing failing Sources whose `VALUE` is their error).
- `shadowed=false` hides records superseded by another layer in this directory.

Passing your own filter on any of those keys (with `=` or `!=`) replaces that key's default; `-a` / `--all` removes all three. Records stored at directories outside the current directory's ancestor chain belong to other directories and are listed as-is.

```sh
comb s                              # values only
comb s -a                           # everything
comb s --filter facet=template      # the template records
comb s --filter facet='*'           # every facet row
comb s --filter value=-             # only absent values
comb s --filter shadowed=true       # only what something else here shadows
comb s --filter provider!=mise      # everything but mise
```

An absent value is a template leaf that rendered nothing (a Source never stores an absent field). Its `VALUE` cell displays `null` (dimmed when colour is on) and `"value": null` in `json`.

### SOURCE, and the caller's rendered template leaves

The `SOURCE` column sits between `FIELD` and `VALUE` and identifies what produced each row, matching `:cache`:

- `source(<name>)` — a provider Source (such as `source(head)` or `source(refs)`). The function wrapper prevents a Source named `put` or `rendered` from colliding with reserved labels.
- `put` — an ephemeral or persisted `put` record.
- `config(<file>)` — a record seeded from a configuration file.
- `computed(<line>)` — a leaf computed by a provider line.
- `rendered` — a template leaf rendered client-side by this CLI using your current directory and environment.
- `memo` — a cached template leaf (`| cache()`) served from its memo without re-running; its `AGE` is the memo's age. (To inspect raw memos stored by the daemon at their own directories, pass `--filter facet=memo`.)

Because the daemon stores templates (`[client.providers.<p>] template.*`, managed `defaults/`, or `comb p <p>:template.<f>`) as unrendered data, `comb status` resolves every template leaf visible from your current directory (its own path, ancestors up to `$HOME`, or the global entry) exactly as `comb get` does and adds it as its own row alongside any cached value or raw template row (shown with `-a`):

```sh
$ comb p scanline:template.greeting '"hi {{ env.USER }}"'
$ USER=jane comb s -a --filter=provider=scanline
PROVIDER            FIELD     SOURCE    VALUE               PATH          AGE  POLL  TTL
scanline:template   greeting  put       hi {{ env.USER }}   ~/ws/project  0s      -  ---
scanline            greeting  rendered  ▸ hi jane           ~/ws/project  0s      -  ---
```

When a template overrides a cached field, **both** rows appear at the same address (for example, `git.branch` from `source(head)` and the rendered `git:template.branch` override) so you can inspect the raw cached value and effective rendered value side by side. If a template fails to render, its error text appears in `VALUE` instead of dropping the row.

Rendered rows are highlighted in `VALUE`: cyan when colour is enabled, or prefixed with `▸ ` (`> ` under `--ascii`) when colour is off. In structured formats (`json`, `tsv`, `csv`, `sh`, and `-f` templates), they carry `kind: rendered` and `source: rendered` (or `memo` on a memo hit), and can be selected directly with `--filter lifecycle=rendered`. If a `provider` filter excludes a provider, `comb status` skips resolving that provider's templates (and any `_.exec()` calls inside them).

Templates render with your shell's environment and working directory, with `_.exec()` enabled, matching `comb get`, `comb eval`, and `comb watch`.

**Column width and truncation:** In `human` and `table` presets, `SOURCE` keeps its full width (including full `config(<file>)` paths shortened with `~`) while the row fits `--max-width`. Only if the row still exceeds `--max-width` after `VALUE`, `FIELD`, and `PATH` hit their minimum widths is `SOURCE` middle-truncated (`config(~/.con…/defaults/aws.toml)`), down to 24 characters (or less at narrow `--max-width`) so the filename stays visible. `--no-trunc` disables all truncation. Under `--tree` (and `comb get -v`), `FIELD` stays wide enough for its widest layer label (such as `└─ :template shadowed`) until `SOURCE`, `VALUE`, and `PATH` reach their minimums.

### `--tree`: the layers behind each value

`--tree` prints the layer chain consulted for each value row, in lookup order:

1. Template records (`:template`), nearest directory first.
2. For each directory (nearest first): `put`, `config(<file>)` seeds, and Source records reachable by the read.
3. For config-defined leaves, each contributing config file appears as its own layer in reverse composition order (`conf.d/`, then `config.toml`, then `defaults/`), so each file sits above the files it overrides.

The winning layer is the value row itself and is not repeated beneath it. Remaining layers hang under the field name, labelled `:template` or `shadowed` (dimmed when colour is on). Values with no underlying layers have no child rows. Rows on your directory chain (current directory, ancestors, or global) are evaluated from your current directory; rows stored elsewhere are evaluated from their own directory.

```sh
$ comb s --tree --filter provider=aws --filter field=profile --color never
PROVIDER  FIELD                  SOURCE                                             VALUE                       PATH          AGE  POLL  TTL
aws       profile                rendered                                           ▸ work                      ~/ws/project    -     -  ---
          ├─ :template           config(~/.config/beachcomber/conf.d/10-mine.toml)  {{ env.MY_PROFILE … }}      -             20m
          ├─ :template shadowed  config(~/.config/beachcomber/config.toml)          {{ 'personal' }}            -              2d
          └─ :template shadowed  config(~/.config/beachcomber/defaults/aws.toml)    {{ env.AWS_PROFILE or … }}  -              2d
```

Each layer row's `AGE` reflects when that specific file or `put` last changed. Facet rows are not value rows and have no layers (`-a` still lists them). `--tree` destructures every value to its leaves unless `--depth` overrides it. It supports `human`, `table`, and `json` formats (in `json`, each row gains a `layers` array of `{label, facet?, path, value, age_ms, answered?}`); any other format is an error. Layer data comes from the daemon's `layers` operation ([Protocol Reference](./protocol-reference.md#layers)), which does not warm the cache.

**Destructuring (`--depth`):** Object values expand recursively into one row per key, inheriting the parent's path, age, and lifecycle metadata. `--depth 0` is unlimited, `1` shows top-level fields only, `2` expands one level down, and so on. Arrays are never expanded.

| Preset | Default depth |
|--------|---------------|
| `human`, `table` | `2` — one level down |
| `json`, `tsv`, `csv`, `sh`, custom templates | `1` — no destructuring |

The `human` default stops at `2` so deep cached API responses do not explode into thousands of rows whose long dotted names crowd out `VALUE`; pass `--depth 0` to inspect the full tree. Machine presets stay at `1` to keep script output predictable.

```sh
$ comb p agent '{"session":{"name":"claude","ctx_pct":42}}'
$ comb s --filter=provider=agent
PROVIDER  FIELD            SOURCE  VALUE   PATH  AGE  POLL  TTL
agent     session.ctx_pct  put     42      -     0s      -  ---
agent     session.name     put     claude  -     0s      -  ---

$ comb s --filter=provider=agent --depth 1
PROVIDER  FIELD    SOURCE  VALUE                           PATH  AGE  POLL  TTL
agent     session  put     {"ctx_pct":42,"name":"claude"}  -     0s      -  ---
```

`--filter` and `--sort` operate on destructured field names, so `--filter=field=session.name` matches expanded rows.

**TTL column key:**

| Lead | Lifecycle | Meaning |
|------|-----------|---------|
| `★`  | Active    | Alive, polling at base rate |
| `3`  | Decay 1   | 3 decay steps before eviction (at default depth `4`) |
| `2`  | Decay 2   | 2 remaining |
| `1`  | Decay 3   | 1 remaining |
| `0`  | Decay 4   | 0 remaining — next tick evicts |
| `---` | Once / Static / Template | No lifecycle (`hostname`, `put` entries, rendered template rows) |

**Status indicators and warnings:**

- **File watching (`∙`):** A trailing `∙` indicates the entry is actively watching its files. Decaying entries drop their watches, and reads validate their files on demand instead.
- **Failure suppression (`⚠ #NN`):** Replaces `★` (and renders the row in red) when a provider is in failure-suppress backoff. `#NN` counts consecutive failures, and `POLL` counts down to the next retry.
- **Stopped Source (`⚠ stop`):** Indicates a Source stopped by `_.log.fatal(msg)`. No retry is scheduled (`POLL` is `-`), `VALUE` shows the fatal message when nothing is stored, and the Source runs again only after a watched input file changes, config reloads, `comb refresh`, or `comb get --force`.
- **Source warnings (`_.log.warn`):** Sources whose stored run logged a warning are listed once per instance on stderr below the table (`warning: git source(head) at ~/proj: index.lock present`). `-f json` rows include the warning under `warn`, and `comb check providers` reports each as `[WARN]` (`git.head warned at ~/proj: …`).
- **Configuration errors:** If the running configuration has errors, stderr prints a summary below the table noting how many units were excised (`warning: config: the running configuration has 2 error(s): 2 unit(s) excised (comb check config lists them)`; see [Configuration Reference: Errors](./configuration-reference.md#errors)).

The default output preset is `human` even when stdout is not a TTY; scripts expecting tab-separated output should pass `-f tsv` explicitly. Colour still follows `--color` (`auto` colours only on a TTY, so piping to a pager or live viewer requires `--color=always`).

For daemon health (PID, uptime, version, active watchers, request counts, and watch backend), run `comb check daemon`. Its watch backend line reports `native fs events` when the startup self-test confirmed kernel event delivery, or a `WARN` with `polling` if it fell back to a 1-second scan.

## `comb inspect`

```sh
comb inspect [path]
```

Shorthand for `comb status --tree` scoped to `[path]`'s ancestor chain (defaulting to the current working directory). It displays every rendered template and warm provider visible at that directory in one view, excluding unrelated directories. It accepts all `comb status` formatting flags (`-f human|table|json|sh|tsv|csv`, `--no-trunc`, `--max-width`, `--color`, `--ascii`) and format suffixes (`comb inspect.j`, `comb inspect.t`).

```sh
comb inspect                 # tree of all warm providers & templates visible at cwd
comb inspect ~/proj          # scoped to ~/proj and its ancestors
comb inspect.j               # JSON output
```

## `comb put` (`p`)

```sh
comb p <key> <json-data> [path] [-t|--ttl <duration>] [-p <path>] [-g|--global]
```

Write ephemeral (`:put`) data into the cache. External tools use `comb put` to publish state to prompt and statusline consumers without writing a Source. For durable writes that survive daemon restarts, use [`comb persist`](#comb-persist). To remove overlays or evict a memo, use [`comb rm`](#comb-rm).

```sh
# Put application status into cache — scoped to the current directory
comb p myapp '{"status":"healthy","version":"1.2.3"}'

# Put with TTL — live 30s, stale 30s more, gone at about 60s; reads don't renew it, the next put does
comb p myapp '{"status":"healthy"}' --ttl 30s

# Put with path scope
comb p myapp '{"status":"building"}' --path /home/user/project

# Put once for every directory
comb p myapp '{"status":"healthy"}' --global

# Hard override bypassing :eval templates and :comb data
comb p myapp:final.status '"maintenance"'

# Remove only the :put tier (null means absent; reveals any :persist beneath)
comb p myapp null

# Write a template — the next `comb g myapp.greeting` renders it
comb p myapp:template.greeting '"hello {{ env.USER }}"'

# Read the data from stdin: `-` for the data, whatever wrote it
some-tool --json | comb p myapp -
```

**Data rules and behaviour:**

- **Stdin (`-`):** Passing `-` as `<json-data>` reads JSON from stdin under the same validation rules as inline data, supporting all flags. Stdin is capped at 1 MB (1,048,576 bytes) and must reach EOF within 1 second; exceeding either bound fails with an error naming the limit and writes nothing.
- **Templates:** Writes to `:template` are validated like configuration templates. Every leaf must be a string (for example, `comb p myapp:template.a 5` is rejected) and must compile cleanly (otherwise it fails naming the leaf, `myapp:template.greeting: syntax error: …`, and writes nothing). References to providers that do not exist yet are permitted.
- **Replace semantics:** A `put` replaces whatever a previous `put` stored at that node. Writing `comb p myapp '{"version":"1.2.4"}'` replaces all of `myapp` (removing any earlier `status`), whereas `comb p myapp.version '"1.2.4"'` replaces only `version`. A `put` never deletes a Source's data — it sits above the Source in the layer order until removed (`comb g provider:source` still returns the Source's value). Writing `comb p myapp null` removes the node.
- **JSON types:** At a namespace root, `<json-data>` must be a JSON object (`put data at the root must be an object`). Below the root, any valid JSON is accepted (`comb p myapp.deploy.count 3`, `comb p myapp.status '"healthy"'`). `<json-data>` is required (`comb p myapp` is a usage error; use `null` to remove). A nested `null` represents an absent leaf, not `""`. Arrays are treated as atomic leaves: putting an array replaces the node wholesale, and a nearer layer's array replaces a farther one's completely.
- **TTL (`--ttl`):** Accepts whole seconds of at least `1s` (cannot be combined with `null`). Each addressed put gets its own lifecycle entry: live for the TTL, stale (still served) for another TTL, and evicted at roughly twice the TTL. Reads do not renew the TTL; a subsequent `put` does. Independent keys expire independently (`comb p --ttl 300 build.status '"passing"'` and `comb p --ttl 60 build.eta '"4m"'`), and re-putting without `--ttl` removes the expiry. Inspect expiry state with `comb g build:cache.status`.
- **Non-destructive `:put > :persist` tiers:** Every writable stage (`:final`, `:template`, `:comb`) maintains independent `:put` (ephemeral) and `:persist` (durable) tiers. An ephemeral `put` shadows a persisted value without deleting it; removing or expiring `:put` immediately exposes `:persist` again.
- **Warnings:** `put` prints stderr warnings when it hides a Source (`warning: git.branch: the put hides source(head) at ~`), is shadowed by a template so reads will not see it, or replaces child keys (`warning: q: replaced, so these went: q.b`).
- **Reserved field name (`_`):** `_` is reserved for node metadata (such as `cache._.decay` and `comb get -v` output). A `put` whose key or value contains a `_` field is rejected (`'_' is reserved: …`), as are templates and Source `result` fields named `_` at config load. (A Source whose whole `result` is an object containing `_` is not checked.)
- **Path scope:** Defaults to the current working directory (matching `get`), so a plain `comb p` followed by `comb g` in the same directory round-trips. `--global` writes to `$HOME`, publishing one value for every directory; it cannot be combined with a path (see [Addressing a directory](#addressing-a-directory)).
- **No ownership restrictions:** Writing to a field produced by a Source is allowed; the `put` layers above the Source and removing it immediately restores the Source's value.

### Session-scoped entries

The `--path` value is a cache coordinate rather than a filesystem lookup, so a path that does not exist on disk is stored verbatim. Appending a session discriminator lets multiple agents working in the same directory publish independent state:

```sh
# Two agents in one project, each with its own path
comb p agent '{"context_pct":42}' --path "/home/user/project#session-a"
comb p agent '{"context_pct":97}' --path "/home/user/project#session-b"

comb g agent.context_pct "/home/user/project#session-a"   # 42
```

Readers must pass the exact path the writer used. Because `project#session-a` is a sibling of `project` rather than a child, it inherits from the parent directory (`/home/user`) upward — never from `/home/user/project`. Relative paths resolve against your current directory as usual.

Read back a value with `comb g`:

```sh
comb g myapp.status        # healthy
```

**Exit codes:** `0` on success, `2` on error.

## `comb persist`

```sh
comb persist <key> <json-data> [path] [-P|--store <name>] [-t|--ttl <duration>] [-p <path>] [-g|--global]
```

Write durable data to the `:persist` tier of `:comb` (default), `:final`, or `:template`, surviving daemon restarts.

```sh
comb persist deploy.env '"staging"' --global
comb persist deploy.latency '42' --store history
comb persist tools:template.prompt '"{{ tools.style.label.full }}"' --global
comb persist deploy.override '"pinned"' --ttl 1h
```

Persisted records are stored in named bundled-SQLite databases configured under `[daemon.persist.stores.*]`. By default, writes go to `[daemon.persist] default_store` (`default`, at `~/.cache/beachcomber/persist.db` with `max_rows = 1`). Pass `--store <name>` (such as `--store history`) to append historical samples to another named store.

Entries whose `--ttl` expired while the daemon was stopped are dropped on startup. `comb g myapp:cache.status.persist` returns `true` when the answering layer is `:persist`.

## `comb rm`

```sh
comb rm <key> [path] [-P|--store <name>] [-p <path>] [-g|--global]
```

Remove user overlays (`:put` / `:persist`) or evict a cached template memo (`:eval:memo`). Pass `--store <name>` to scope removal or tombstoning to a specific persist store.

```sh
comb rm deploy.status               # clears both :comb:put and :comb:put:persist at cwd
comb rm deploy:put.status           # clears only ephemeral :comb:put (exposes :put:persist)
comb rm deploy:persist.status       # clears only durable :comb:put:persist
comb rm deploy.latency --store history  # tombstones persisted entries in the history store
comb rm tools:final:put.prompt      # clears only ephemeral hard override
comb rm tools:eval:memo.prompt      # evicts cached template memo (RAM + SQLite)
comb rm tools:eval:memo:persist.prompt  # tombstones persisted memo in SQLite without evicting RAM
```

Read-only stages (`:source`, `:source:persist`, `:history`, `:template:config`, `:eval`, `:eval:live`) cannot be removed and return an error.

## `comb history`

```sh
comb history <key> [path] [-m|--max N] [--since <dur>] [--until <dur>] [-P|--store <name>] [-l|--layer <layer>] [-p <path>] [-g|--global] [-f <format>]
```

Query persisted historical samples for `<key>` from SQLite, ordered newest-first. Supports all `-f` formats and format suffixes (`comb history.j`, `comb history.t`, and so on).

```sh
comb history battery.percent                               # last 50 persisted samples
comb history battery.percent --since 24h --max 200         # windowed query
comb history.j deploy.latency --store history              # JSON array of {at, value}
comb history github.stars_delta_1d --layer eval:memo       # filter to a specific layer
```

**Flags:**

- `-m` / `--max <N>` (alias `--limit`) — Maximum number of samples to return (default `50`, capped by `[daemon.limits] max_history_rows`, default `10000`).
- `--since` / `--until` — Filter by relative duration (`15m`, `24h`, `7d`, `1y`) or Unix timestamp.
- `-l` / `--layer <layer>` — Filter to a specific persisted layer (`comb:source`, `comb:source:persist`, `comb:put:persist` / `comb:persist`, `eval:memo`, `eval:memo:persist`, `final:put:persist` / `final:persist`, `template:put:persist` / `template:persist`).
- `-P` / `--store <name>` — Query a specific named store from `[daemon.persist.stores.*]`.

## `comb refresh` (`r`)

```sh
comb r <key> [path] [-p <path>] [--global]
```

Re-execute the Sources behind `<key>` at the instance answering for the target directory without reading any value back:

- A bare `provider` re-runs every Source in that namespace.
- `provider.field` re-runs only the Source that owns that field (for example, `comb r git.commit` runs `refs` and leaves `diff` alone).
- A rootless Source runs at its single `~` instance regardless of the requested path; a rooted Source runs at the root answering for the target directory.

```sh
comb r git                  # every git Source, for the current directory
comb r git.commit .         # the one Source owning `commit`
comb r git --path ~/project # a directory other than the current one
comb r hostname --global    # at the global entry ($HOME)
```

The path defaults to the current working directory (matching `get` and `put`), relative paths resolve against the caller's directory, and `--global` cannot be combined with a path.

Refreshing a key also invalidates the hash of every template memo at or under that key across all directories, forcing the next read to re-render. A key with no Sources and no memos fails with `nothing to refresh: <key> has no sources` (a key with no Sources but an existing memo succeeds). Configuration reloads are handled automatically by the config watcher, not by `comb refresh`.

`refresh` prints nothing on success. Use `comb refresh` to warm or invalidate keys from hooks (such as a git hook or deploy step), and use `comb g --force` when you want to recompute and immediately read the new value.

**Exit codes:** `0` on success, `2` on error (daemon refusal or unreachable daemon).

## `comb watch` (`w`)

```sh
comb w <key> [path] [-p <path>] [--global] [-f <format>]
```

Stream a key's *resolved* value (the same value `comb get` would print), emitting a new frame whenever that value changes. `comb watch` calls `libbeachcomber::watch`, the same fan-in engine behind every SDK's `watch`, re-resolving the key whenever any referenced dependency changes.

```sh
comb w git.branch --path /home/user/project   # one line per resolved change
comb w git --path /home/user/project          # whole-provider, re-resolved on any change
comb w.j git.branch                           # bare JSON value per line, one compact document per frame
```

The path defaults to the current working directory (matching `get`, `put`, and `refresh`), relative paths resolve against the caller's directory, and `--global` cannot be combined with a path.

**Stream behaviour:**

- **Initial frame:** Prints the current resolved value immediately when the watch opens (just like `comb get`) without waiting for a change.
- **Change deduplication:** Only emits a new frame when the resolved value actually changes; re-resolutions that produce an identical value emit nothing.
- **Dependencies and facets:** Writes to a namespace or any of its facets wake watchers, so editing a template triggers re-resolution just like a cache update. Invalidating a cached template's memo (via `refresh`, template edit, or underlying data write) also wakes the watch, re-renders the leaf, writes the memo back, and emits a frame if the value changed.
- **Missing keys:** You can watch any address, including one that does not exist yet. A miss emits `null` under `-f json`, renders with no value bound under a `-f` template, and emits no line under other formats. The watch stays open: a later `put` emits immediately, and removing a value (`put <key> null`) emits `null` under `-f json`.
- **Format differences:** Frames format identically to `comb get`, except `-f json` compacts each frame to a single line rather than pretty-printing.
- **Special keys:** Watching `env.X` fails immediately before connecting (`env keys cannot be watched`, exit `2`) because environment variables are constant for the process. Watching a facet key (such as `p:template`) streams raw, unrendered frames from the daemon matching `comb get p:template -f json`.

Press Ctrl-C to stop.

**Exit codes:** `0` if all daemon subscriptions close cleanly with nothing left that could answer; `2` on error (daemon unreachable, `env` key, or resolution failure).

## `comb io`

```sh
comb io <put-key> <get-key> [-p <path>] [--global] [-f <format>] [--force] [--wait <duration>] [--ttl <duration>]
```

Write JSON from stdin and immediately read a rendered value in a single call. This is designed for hosts that spawn a fresh process per refresh, pass JSON state on stdin, and display stdout (such as Claude Code's statusline, status bars, or prompt hooks). `comb get <get-key> --stdin <put-key>` is an alias for the exact same implementation.

```sh
# Claude Code's statusline: its JSON on stdin is put per session, and the render is read
comb io 'claude_statusline.{session_id}' claude.statusline
```

**Execution flow:**

1. **Read stdin:** Reads JSON from stdin under the same limits as `comb put <key> -` (at most 1 MB, EOF within 1 second). Exceeding either limit fails the call and names the bound.
2. **Put input:** Stores the JSON object at `<put-key>`. If stdin is invalid JSON or not a JSON object, nothing is stored and execution proceeds to step 3 (with a stderr warning at `-v` and above). Unlike `comb put`, `comb io` targets `--global` by default because host payloads are typically session- or host-scoped; pass `--path <dir>` to scope both the put and the read to a directory.
3. **Read output:** Reads `<get-key>` over the same connection once the put completes, supporting all `comb get` flags (`-f`, `--wait`, `--force`, `--strict`, `-v`). Templates reading `comb.<provider>` see the freshly stored data, and the raw payload is also bound as `input` (for example, `{{ input.session_id }}`) in both rendered templates and `-f` templates. (`input` is not defined on ordinary `comb get` calls.)

**Put options:** `--ttl <duration>` (also accepted by `get --stdin`) applies `comb put`'s TTL semantics (whole seconds, at least `1s`, validated before starting a daemon). Hosts calling `io` on every refresh can set a TTL so entries expire if the host exits: `comb io --ttl 15s 'claude_statusline.{session_id}' claude.statusline`. For durable writes, use [`comb persist`](#comb-persist). `comb put`'s `-` and `null` arguments do not apply because stdin is always a JSON object.

**Key placeholders:** Either `<put-key>` or `<get-key>` may contain `{field}` placeholders substituted from top-level fields of the stdin JSON object (for example, `claude_statusline.{session_id}`). If a referenced field is missing or is neither a string nor a number, the entire call fails without storing or rendering and exits `1`. Substituted values are inserted verbatim, so values containing `.` or `:` address nested paths.

**Performance notes:**

- Writing an unchanged payload is cheap: it only renews the entry's TTL without notifying watchers.
- Templates using `| cache()` will serve stale memos unless invalidated by a write at or under their own leaf.
- Stale Sources wait up to their `budget` (default `50ms`) to refresh; high-frequency callers (such as 1-second status bars) should pass `--wait 0` or keep Sources warm.

Commands that only talk to a running daemon (`get`, `io`, `put`, `refresh`, `watch`, `eval`, `status`, `kill`) do not load configuration files themselves when a daemon is already serving — they only resolve the socket path (`--socket`, `[daemon] socket_path`, `$BEACHCOMBER_SOCKET`, or the default). If no daemon is running (or the running one is older), the command starts or restarts the daemon, which loads the configuration.

## `comb eval` (`e`)

```sh
comb e <template> [path] [-p <path>] [--global] [-f <format>]
```

Evaluate a Jinja expression or template against cached provider data, resolving all referenced keys over a single connection. `comb eval` uses the same `libbeachcomber::resolve` path as `comb get`, so `comb e '{{ p.f }}'` and `comb g p.f` always agree — and like `get`, it always connects to the daemon even when the expression contains no daemon references.

`-f` accepts `text` (default), `json`, or `sh` (`e.j` and `e.s` are the short forms). `-f json` preserves native types (numbers stay numbers, absent values print `null`) and is used by SDK subprocess tiers. Any other format is rejected.

An expression takes one of three forms:

- **Single tag:** Exactly one `{{ expr }}` spanning the argument aside from surrounding whitespace (`'{{ git.dirty }} '`). Preserves the expression's natural type (boolean, number, object, and so on). `none` or undefined counts as absent: `comb e` prints nothing, while the C API `bc_eval` and all SDK `eval` methods return null.
- **Statements followed by one tag:** Jinja statements or comments followed by a single `{{ expr }}` with only whitespace between them (`'{% set x = 1 %}{{ x }}'`). Runs the statements and preserves the final expression's natural type (here, the number `1`). Macro bodies, `call` blocks, and block `set` bodies do not count as top-level output, but any statement that emits output (such as `{% call %}`) fails with `a typed line's statements print nothing`.
- **Template:** Literal text and/or multiple tags. Always string-valued. A template whose tags produce only whitespace (such as `'{{ a }} {{ b }}'` when both are absent, or an empty loop) counts as absent rather than `""`. Input with no tags at all renders as literal text, whitespace included.

```sh
# Template (two tags + literal text) — a formatted prompt segment, string-valued
comb e "{{ git.branch }} | {{ battery.percent }}%" .

# Single tag keeping its natural type
comb e '{{ git.dirty }}' .

# No tags at all — literal text, rendered as written
comb e hello   # → hello

# With path
comb e "{{ git.branch }}" /home/user/project

# Template: conditionals and filters
comb e '{% if git.dirty %}*{{ git.branch }}{% else %}{{ git.branch }}{% endif %}' .
comb e '{{ git.branch | truncate(20) }}' .
```

**Available filters:** All MiniJinja built-ins (`default`, `upper`, `lower`, `length`, `tojson`, and so on) plus `truncate`, `basename`, `fg`, `bg`, `bold`, `dim`, and `fromjson` (parses a JSON string, commonly from `_.exec()`). `fg`, `bg`, `bold`, and `dim` return text unchanged when `NO_COLOR` is set or `--color never` is passed (see [Colour and glyphs](#colour-and-glyphs)).

In plain `text` output, scalar types look identical (`true` prints the same as `"true"`), though containers preserve structure (objects print as aligned trees and arrays print one item per line). Programmatic callers (`bc_eval` and all SDK `eval` methods) receive the full typed value (boolean, number, object, array), while multi-tag templates always return a string (or absent if their tags produced only whitespace).

**Exit codes:** `0` on success (including an absent value, which prints nothing); `1` for an absent value under `--strict`; `2` on error.

### `_.exec()` — running a command from an expression

A value expression evaluated by `comb e` can call `_.exec()` to run a command and capture its stdout:

```sh
comb e '{{ _.exec("git rev-parse --short HEAD") }}' .
comb e '{{ _.exec(["git", "rev-parse", "--short", "HEAD"]) }}' .
```

| Aspect | Behaviour |
|---|---|
| Signature | `_.exec(cmd, timeout='10s', stdin=none, sh='sh')`, or as a filter `cmd \| exec()` (supplying a command via both pipe and argument is an error). |
| Spawn | A **string** runs under `sh -c` (`sh=` selects another shell), so the shell handles `$FOO`, globs, pipes, and quoting. A **list** runs directly as `argv` with no shell: each element is one literal argument (`'$FOO'` is not expanded). |
| Environment & directory | Runs with the render's `env` map (your shell environment for `comb`, `env_json` for SDKs) so `$FOO` and `env.FOO` match, and in the render's target working directory. |
| List element coercion | String → as-is; bool → `"true"` / `"false"` (not MiniJinja's `True`/`False`); number → canonical string; `undefined`/`none` → error (usually an unguarded missing ref); sequence or map → error pointing to `stdin=`. |
| `timeout` | Duration string (`'2s'`, `'500ms'`) or seconds number; default `'10s'`. Kills the entire process group on expiry and fails the call. |
| `stdin` | Optional string passed to child stdin (default `none`). Serialize structured data with `\| tojson` first (for example, `stdin=(some_map \| tojson)`). |
| Output | Stdout decoded as lossy UTF-8, stripping at most one trailing `\n` (and preceding `\r`). |
| Output cap | Stdout exceeding 1 MiB fails the call rather than truncating. |
| Failure | Non-zero exit, timeout, oversized stdout, or spawn failure raises an eval error naming the command with truncated stderr attached. |
| Availability | Enabled on all CLI template surfaces (`comb get`, `comb eval`, `comb watch`, `comb status`, and `-f` templates) because the user already has a shell. In SDKs, requires explicitly enabling `exec` (`Client(exec=True)` or equivalent; off by default), otherwise fails immediately with `exec() is disabled in this context`. |

`_.exec()` always executes client-side — never inside the daemon. See the [Template Library](./template-library.md) for examples wrapping external scripts.

## `comb init` (`i`)

```sh
comb i [bash|zsh|fish]
```

With no shell argument, `comb init` detects installed tools from their config files and environment variables (Starship, Powerlevel10k, tmux, Neovim, Polybar, Waybar, SketchyBar, Oh My Zsh, and more) and prints ready-to-paste integration snippets:

```sh
comb i
```

With a shell argument (`bash`, `zsh`, or `fish`), `comb init` prints a shell wrapper function that routes `get` and `eval` through a persistent resolver process (preserving the binary's output and exit code) and falls back to the binary for all other subcommands. In `bash` and `zsh`, it also defines `comb let VAR ARGS…` (alias `comb_into VAR ARGS…`), which captures `VAR=$(comb ARGS…)` without spawning a subshell. See [Faster shell calls](../integrations/shell/fast-shell.md).

```sh
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh" 2>/dev/null   # ~/.zshrc
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.bash" 2>/dev/null  # ~/.bashrc (bash 4.4+)
```

The daemon automatically writes and refreshes `$XDG_CACHE_HOME/beachcomber/init.{zsh,bash,fish}` on startup and after upgrades so your shell RC can source it with zero forks. Alternatively, generate it on the fly with `eval "$(comb init zsh)"`, `eval "$(comb init bash)"`, or `comb init fish | source`.

## `comb check` (`c`)

```sh
comb c [subcommand]
```

Run health checks and introspect daemon state. With no subcommand, runs an aggregate check across all subjects.

```sh
comb c                   # aggregate across all subjects
comb c daemon            # daemon health: pid, version, uptime, request counts, watchers
comb c providers         # provider health and failure-suppress state
comb c config            # validate config file syntax
comb c config --origins  # every config key, the file that set it, what it overrode
comb c cache             # cache entries, hit/miss summary
comb c lifecycle         # keys in the decay/drain sequence
comb c watches           # active filesystem watch registrations
comb c timers            # poll timers and last-run times
comb c demand            # demand-tracked keys and last-query times
comb c procs             # 1-minute process snapshot (-d 2m for longer), categorize against providers
```

Each check reports `[PASS]`, `[WARN]`, or `[FAIL]` with a brief explanation.

`comb c config` validates configuration from two perspectives without modifying any files:

- **Local validation:** Composes `defaults/` (using this binary's built-in defaults for managed files plus any extra `*.toml` files on disk), `config.toml`, and `conf.d/`, with the shell environment overlaid by the env file. Reports `[FAIL]` for each error alongside what a newly started daemon would excise (`(excised: the template scanline.cache_hit)`), and `[WARN]` for non-fatal issues such as a client template referencing an unknown provider.
- **Daemon view:** Relays errors from the running daemon's configuration, noting whether each unit was excised or kept at its previous definition (`(kept: …, its last good definition)`).
- **Managed `defaults/` check:** Probes directory writability with a temporary `.comb-probe.<pid>` file without writing defaults. Reports `[PASS]` when all shipped files are current, `[WARN]` when shipped files are missing/stale or unmanaged files exist, and `[FAIL]` when the directory is not writable.

`comb c config --origins [KEY]` inspects the composed configuration directly from disk without needing a daemon (so it works even when the daemon cannot start):

- **Rows:** Lists every leaf (`[daemon]` settings, Source and provider lines, `_` prototypes, `enabled`, `cache._.decay`, `[client.providers.*] template.*`) with its canonical key (`daemon.providers.git.sources._.return`, quoting dots like `template['a.b']`), its `config(<file>)` source, and its value.
- **Shadowed layers:** Beneath each leaf, lists every earlier file that set the same key in override order (`conf.d/` last-to-first, `config.toml`, `defaults/`).
- **Built-in defaults:** Settings with built-in defaults (`daemon.log_level`, `daemon.timeout`, `daemon.budget`, `daemon.env_file`, `daemon.plugin.path`, and `daemon.watchdog_threshold` when an interval is set) show `built-in`; unset optional keys (`socket_path`, `watchdog_interval`, `idle_shutdown`) are omitted.
- **Filtering:** Pass an optional `KEY` to narrow output to that subtree (`--origins daemon.providers.git`, `--origins 'client.providers.aws.template.profile'`).

```
$ comb c config --origins client.providers.aws.template.profile
  KEY                                    SOURCE                                             VALUE
  client.providers.aws.template.profile  config(~/.config/beachcomber/conf.d/10-mine.toml)  {{ env.MY_PROFILE or 'mine' }}
  ├─ shadowed                            config(~/.config/beachcomber/config.toml)          {{ 'from-config' }}
  └─ shadowed                            config(~/.config/beachcomber/defaults/aws.toml)    {{ env.AWS_PROFILE or … }}
```

Passing `-f json` prints one object per leaf: `{"key", "value", "file", "shadowed": [{"file", "value"}…]}`, with `file` as the absolute path or `null` for built-in defaults. Global `--color` and `--ascii` flags apply as in `comb status --tree`. If a file cannot be read, fails to parse, or violates a rule, the errors print below the table (or to stderr under `-f json`) and the command exits `2`; the rows still reflect the active configuration minus any excised units.

`--connect-timeout <DURATION>` bounds how long `comb check` retries connecting to the daemon before reporting it unreachable (default `1s`; `0` makes a single attempt; accepts any [duration](#durations) such as `250ms` or `2s`). Retries start at 5 ms and double so a restarting daemon is reached as soon as it binds. Accepted before or after the subcommand (`comb c --connect-timeout 0 daemon`).

**Exit codes:** `0` if healthy, `1` on `WARN`, `2` on `FAIL` or error.

## `comb daemon` (`d`)

```sh
comb d [--no-reap] [--ready-fd <FD>]
```

Run the daemon in the foreground. Because the daemon is socket-activated automatically, you normally only need this for debugging or running under a process supervisor.

**Socket path resolution order** (shared by all CLI commands):

1. Global `--socket <PATH>` flag (accepted before or after any subcommand)
2. `daemon.socket_path` in configuration (composed in order: `defaults/`, `config.toml`, `conf.d/*.toml`; last wins, and unreadable/invalid files or newer schemas are ignored)
3. `BEACHCOMBER_SOCKET` environment variable
4. Default: `/tmp/beachcomber-<uid>/sock`

SDKs do not read configuration files, so they check `BEACHCOMBER_SOCKET` and then the default (`bc_socket_path` returns the resolved path).

```sh
# Run with debug logging
RUST_LOG=beachcomber=debug comb d

# Override socket path
comb d --socket /tmp/beachcomber-debug.sock
```

The daemon shuts down cleanly on `SIGINT` (Ctrl-C) or `SIGTERM`. Prefer `comb kill` from another shell instead of signalling manually.

**One daemon per user (`--no-reap`):** The daemon serving the resolved socket path is the *canonical* daemon. At startup and hourly thereafter, it cleans up orphaned `comb daemon` processes (those reparented to PID 1 on sockets nothing resolves to). Foreground debug daemons under your shell are never touched. If you run a supervised daemon on a *non-default* socket (which is parented to PID 1), pass `--no-reap` to exempt it.

**Readiness (`--ready-fd <FD>`):** Accepts an inherited file descriptor (`3` or higher). The daemon writes a newline to it and closes it once its socket is serving (or once it detects a daemon of the same build already serving that socket). If the daemon exits before becoming ready, it closes the descriptor without writing so the parent detects the failure immediately. `comb`, all SDKs, and process supervisors can use this mechanism.

## `comb kill` (`k`)

```sh
comb k [-W|--timeout <duration>]
```

Stop the running daemon by sending `SIGTERM` and waiting for it to exit. The next `comb` query automatically socket-activates a fresh daemon. Succeeds as a no-op if no daemon is running.

```sh
comb kill                 # default 5s timeout
comb k                    # short form
comb kill --timeout 30s   # wait longer on slow shutdowns
comb kill --socket /tmp/beachcomber-debug.sock   # target a custom socket (the global flag)
```

`comb kill` queries the daemon's PID via `introspect{subject:"daemon"}`, so there is no PID file to go stale.

**Exit codes:** `0` on success (including no-op), `2` on error (timeout expired before exit, PID lookup failed, or signal failed).

## `comb migrate`

```sh
comb migrate [FILE...] [-n|--dry-run]
```

Upgrade configuration files to this release's [schema](configuration-reference.md#schema-and-migration), printing a unified diff for each modified file along with the `.bak` backup path it created.

- With no `FILE` arguments, migrates every `config.toml` and `conf.d/*.toml` file that has migration enabled.
- Explicitly named `FILE` arguments are migrated even when `schema.migrate = false`.
- The daemon automatically migrates eligible files on config load; use `comb migrate` to preview changes (`--dry-run`), migrate files with auto-migration disabled, or migrate before starting the daemon.

```sh
comb migrate --dry-run            # the diffs; nothing written
comb migrate                      # every file migration is on for
comb migrate ~/.config/beachcomber/conf.d/10-mine.toml
```

**Exit codes:** `0` when complete or nothing needs migration; `2` if any file could not be migrated (unreadable, written for a newer `comb`, or not writable — remaining files are still migrated).

## `comb trust`

```sh
comb trust <path> | -a|--all
```

Review a project file (`.comb.toml`) or plugin shared library and approve it by its exact content hash. While untrusted, a project file applies only its read-only parts with active calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, and `listening` probes of non-local hosts) disabled, and an untrusted plugin is never loaded. See [Project files and trust](../concepts/trust.md).

**What `comb trust <path>` shows:**

- **Project file (`.comb.toml`):** Displays its leaves in the `comb status --tree` layout (`PROVIDER`, `FIELD`, `SOURCE`, `VALUE`, `PATH`), lists each included file above them, marks active lines with `!` in `SOURCE` (bold on a terminal) alongside what they call, and lists any ignored keys. If the file changed since its last approval, differences are marked with `+` (added), `-` (removed), and `~` (changed, with the previously approved text on a `was` row underneath).
- **Plugin (Mach-O or ELF):** Shows a header with path, size, SHA-256 (middle-truncated unless `--no-trunc` is passed), and symlink target if any. Below that, lists each exported function (read via `nm` from a copy of the reviewed bytes), marked `!` (runs inside the daemon) with a `USED BY` column showing which config or approved project-file lines invoke it (`provider.source  leaf`, or `-`). Changes since last approval mark the header `~` with a `was` row showing the prior size and hash, and mark added or removed exports with `+` / `-`.
- **Approval prompt:** Prints the current standing (`trusted`, `not trusted (never approved here)`, or `changed since it was trusted (edited)`). When not trusted, prompts `Trust <path>? [y/N]` for a single keypress with no Enter required: `y` approves, and any other key (`n`, Enter, Esc, Ctrl-C, Ctrl-D) declines. Buffered keypresses typed before the prompt are ignored. Without a terminal on stdin and stdout, `comb trust` prints the review and exits `2` (`no terminal to ask on`).
- **Exact-bytes guarantee:** Approval records the exact bytes read for the review, never re-reading the file after you answer.
- **Listing approvals (`-a` / `--all`, alias `--list`):** Prints every recorded approval with its standing (`trusted`, `changed`, or `missing`), file path (including how many files it includes), how long ago it was approved, and how approval was granted.

```shell-session
$ comb trust .comb.toml
project file  ~/ws/shop/.comb.toml

PROVIDER         FIELD     SOURCE   VALUE                              PATH
prompt:template  ~ cmd     ! exec   {{ _.exec('make version') }}       ~/ws/shop
                   └─ was  ! exec   {{ _.exec('make -s version') }}    ~/ws/shop
prompt:template    tools     reads  node {{ mise.node }}               ~/ws/shop

! 1 line(s) act: run a program, reach the network or load code. Untrusted, they are off and the rest applies.

~/ws/shop/.comb.toml: changed since it was trusted (edited)
Trust ~/ws/shop/.comb.toml? [y/N] n
```

Approvals are stored in `$XDG_STATE_HOME/beachcomber/trust.json` (falling back to `~/.local/state/beachcomber/trust.json`), mode `0600`, alongside `trust.json.log` (one JSON object per approval or withdrawal) and `trust.json.snapshots/` (approved file/plugin content used to render diffs). The daemon picks up a project-file approval on the next read beneath it; a plugin loads on its next call.

## `comb untrust`

```sh
comb untrust <path>
```

Withdraw approval for a project file or plugin library. A project file's active calls are disabled starting on the next read beneath it; an already-loaded plugin stays loaded until the daemon restarts.
