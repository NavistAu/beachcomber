---
sidebar_position: 1
title: CLI Commands
---

# CLI Commands

All commands are subcommands of `comb`. The daemon is socket-activated — you never need to start it manually. If the running daemon is an older release than `comb` (a package upgrade left it running), a query command (`get`, `put`, `eval`, `refresh`, `watch`) stops it gracefully, as `comb kill` does, and starts the new one, printing `comb: restarted daemon <old> -> <new>` on stderr; a newer daemon is left alone. `comb status` only warns about an older daemon.

Every command has a single-letter shorthand. Long forms (`get`, `status`, etc.) also work.

**Default output is plain text** — `comb g git.branch .` prints just the branch name. `-f` picks another format, or takes a template, and a suffix on the command is its short spelling:

| Suffix | `-f` value | Format |
|--------|------------|--------|
| _(none)_ | `text` | **text** (`get`, `watch`) or **human** (`status`): the defaults |
| `.j` | `json` | json — the bare value, nested at any depth |
| `.s` | `sh` | shell assignments, sourceable with `eval`/`source` |
| `.c` / `.C` | `csv` / `CSV` | comma-separated; uppercase adds a header row |
| `.t` / `.T` | `tsv` / `TSV` | tab-separated; uppercase adds a header row |
| `.f TEMPLATE` | `TEMPLATE` | a template: any `-f` value holding `{{` or `{%` |

A `-f` template renders exactly as `comb eval` renders one — `env`, `comb.*`, provider refs and `_.exec()` all read as they do there — with what the command read bound beside them: `value` (`values`, in key order, for several keys) and an object's fields by name on `get` and `watch`, and each row's fields (`provider`, `path`, `field`, `source`, `value`, `age_ms`, `age_human`, `kind`, …) on `status`. A name it binds is never fetched as a provider. A template that does not compile fails the command once (`-f: template compile error: …`, exit 2); a `status` row whose render fails shows the error in its place.

A template is recognised by its tags, never by not being a format's name: `-f` with anything else must name a format the command has, or it's refused (`get has no 'bogus' format: expected text (default), json, sh, csv, CSV, tsv, TSV, or a template ({{ … }})`). `status` also has `table` (an uncoloured `human`), and `check config --origins` takes `human` or `json`.

| Short | Long | Formats |
|-------|------|---------|
| `comb g` | `comb get` | `text` (default), `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| `comb s` | `comb status` | `human` (default), `table`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, a template |
| `comb p` | `comb put` | — |
| `comb r` | `comb refresh` | — |
| `comb w` | `comb watch` | as `get` |
| `comb e` | `comb eval` | — |
| `comb i` | `comb init` | — |
| `comb c` | `comb check` | `check config --origins`: `human` (default), `json` |
| `comb d` | `comb daemon` | — |
| `comb k` | `comb kill` | — |
| — | `comb io` | — |
| — | `comb migrate` | — |
| — | `comb trust` | — |
| — | `comb untrust` | — |

A suffix applies only to a command that has `-f` and that format: `comb p.j` is `comb p takes no format`, and an unknown suffix is `unknown format suffix '.x'`.

## Addressing a directory

`get`, `put`, `refresh`, `watch` and `eval` read or write at a directory, and all five take it the same three ways:

- a trailing `[path]` argument, which is a directory only when it starts with `/`, `~` or `.` — no key starts so. For `get`, which takes any number of keys, a last argument written otherwise is another key, and a lone argument is always a key. For the others, whose last argument can only be a directory, anything else is refused with the spelling that works: `comb put p.k 1 repo` is `repo is not a directory: write ./repo or --path repo`;
- `-p <path>` / `--path <path>`;
- `--global`, the global entry (`$HOME`), which every directory's chain ends at.

The three conflict with one another, and with none the command addresses the current directory. A relative path is the caller's, not the daemon's, and a leading `~` the shell left unexpanded (because it was quoted) is `$HOME`; `~user` is an error. The SDKs read a path the same way, through the same function, and the daemon refuses any path that is not absolute.

A template rendered for a read runs its `_.exec()`, `_.lup()` and `read` in the directory the read addresses — the given path, else the current directory, and `$HOME` for `--global` — so `comb get t.x ./repo`, `comb eval '{{ t.x }}' ./repo`, `comb watch t.x ./repo` and an SDK's `resolve(t.x, cwd=./repo)` look at the same files.

## Durations

Every duration comb takes — `put --ttl`, `kill --timeout`, `check --connect-timeout`, `check procs --duration`, the `[daemon]` duration keys and the `poll`, `ttl`, `failback` and `budget` decorators — is written the same way: whole numbers each with a unit, `d`, `h`, `m`, `s` or `ms`, largest first, a bare number being seconds (`250ms`, `30s`, `1m30s`, `2h14m`, `2d3h`, `60`; in config a TOML integer is seconds too). Every duration comb shows is written this way too, so it can be copied back. Anything else is refused in the same words, before a daemon is started. What each one may be is its own: a ttl is whole seconds of at least `1s`, a poll interval at least `1s`, a `budget` at least `1ms`, a `--connect-timeout` of `0` is a single attempt.

Every duration comb shows — `status`'s AGE and POLL, `check`'s uptime, intervals and elapsed times, a timeout in an error message — reads one way: `14s`; `3m`, `1m18s`; `2h`, `2h14m`, the seconds dropped once there are hours; and `250ms` when under a minute and not whole seconds. The TTL column's poll-interval field (`60s×12`) stays whole seconds, to line its digits up.

## Exit codes

Every command exits the same way, whatever its format — the format is applied last and never decides the code:

- `0` — done. A read that found nothing, a miss, is done too: `text` prints nothing, `json` prints `null`, and a miss among several keys holds its place.
- `1` — a miss, under `--strict` (`get` and `eval`); and `check` finding something worth a look (`WARN`).
- `2` — an error: the daemon unreachable or refusing, a key the grammar cannot read, a template that does not compile, a failed `_.exec()`, a `kill` the daemon outlived, a `check` `FAIL`.

`-S` / `--strict` is a global flag, accepted before or after the command (`comb -S g git.branch`, `comb g git.branch -S`); `BEACHCOMBER_STRICT=1` sets it (`0`, `false`, `no`, `off` or empty leave it off), and the flag wins.

## Colour and glyphs

`-c` / `--color auto|always|never` and `--ascii` are global flags, accepted before or after the command, and every command that draws — `status`, `check`, `check config --origins`, `status --help`'s legend — draws by them. `--color` wins over `NO_COLOR`, which counts only when it holds something (an empty `NO_COLOR` is unset). Under `auto`, the default, a table is coloured on a terminal unless `NO_COLOR` is set. `--ascii` swaps every Unicode mark, tree branch, ellipsis and dash for its ASCII form.

The template filters `fg`, `bg`, `bold` and `dim` follow the same choice without asking for a terminal — a prompt reads them through a pipe — so they draw their escapes unless `NO_COLOR` is set in the render's environment or `--color never` is given, and `--color always` draws them whatever `NO_COLOR` says. `--color` is written into the environment of the run, so `env.NO_COLOR` and an `_.exec()` child see the same choice. An SDK's `resolve`/`eval` reads `NO_COLOR` from the `env` it is handed.

`--no-exec` is a global flag too: every template the command renders (`get`, `eval`, `watch`, a `status` row or `-f` template) runs with `_.exec()` off, so a template that calls it fails with `exec() is disabled in this context` and nothing is spawned. Without it, `comb` allows `_.exec()`, as it is the user's own shell. The SDK subprocess tiers pass it for a client whose `exec` option is off, which is the default.

`--no-autostart` is a global flag: when no daemon is serving the resolved socket, `comb` fails immediately instead of spawning one. The Lua and Node subprocess tiers pass it when constructed with `autostart: false`.

## `comb get` (`g`)

```sh
comb g <key>... [path] [-p <path>] [-g|--global] [-f <format>] [-F|-FF] [-w <dur>] [-S|--strict]
```

Query a value. Returns cached data immediately. On a cold cache (first query for a key), executes the provider inline and blocks briefly while it runs — subsequent queries return the cached value with no delay. `comb get` is a client of `libbeachcomber::resolve`, the same function behind `comb eval` and every SDK's `resolve`: it always needs the daemon, even for a key (`env.HOME`) it answers without a request.

**Flags:** `-F` / `--fresh` (synchronously validate recorded input files, walked root directories, and tree-watch barriers before answering; default serves warm cache directly from memory and relies on background watchers/polls), `-FF` / `--force` (trigger immediate recomputation before returning: a Source re-executes, and a cached template renders past its memo; on a namespace a `put` made, an address with no template has nothing to force and is an error), `-w` / `--wait <DURATION|forever>` (how long to wait for a run the read needs before answering what is stored: `--wait 0` answers at once, and takes a cached template's memo past its ttl rather than render it; `--wait forever` waits for the run; without it a stored record waits its Source's `budget` and a cold read waits for its run; the bare `--wait` is a usage error), `-p` / `--path <dir>` (query a directory other than the current one), `-g` / `--global` (query the global entry, `$HOME`) — see [Addressing a directory](#addressing-a-directory), `-I` / `--stdin <put-key>` (put stdin, then read: [`comb io`](#comb-io)), `-t` / `--ttl` and `-P` / `--persist` (the stdin put's options, as on `io`; an error without `--stdin`). Multiple keys can be passed in a single connection (variadic).

**Path:** after at least one key, a last argument that starts with `/`, `~` or `.` is the directory to read from (`comb g git.branch .`, `comb g git "$PWD"`); no key starts with those, so a key holding a `/` (`mise.npm:@scope/pkg`) is always a key, and a lone argument is always a key. A leading `~` the shell left unexpanded (it was quoted) is `$HOME`. With no `--path` and no such argument, `get` queries the current working directory. A read at a directory resolves data stored by `put` (and by config) up the directory chain to `$HOME`, the nearest write winning; a provider's own data stays where its source scope puts it. `--global` reads `$HOME` alone and cannot be combined with a path.

**Key addressing forms:**

| Form | What it selects |
|---|---|
| `provider.field` | Single field — most common form |
| `provider.{a, b, c}` | Brace-grouped fields — expands to `provider.a provider.b provider.c` (spaces around commas allowed; works quoted, in `fish`, and in non-shell callers) |
| `provider.path.to.node` | Any node at any depth — a leaf returns a scalar, an interior node its subtree as an object |
| `provider` | The whole namespace: every cached field, deep-merged with every rendered template |
| `provider:template.path…` | The raw template text at that node, unrendered |
| `env.NAME` | The caller's own environment variable |

A key is jinja's own address syntax, so a key reads the same here as in a template. Each segment below the provider is one of:

| Spelling | Example | Notes |
|---|---|---|
| `.seg` | `git.branch`, `mise.cargo:cargo-nextest`, `mise.npm:@scope/pkg` | Any characters but `.`, `[` and `]` — a colon below the provider is just a character |
| `[n]` | `p.list[0]`, `p.list[-1]` | An array index; the same as `p.list.0`. A negative index counts from the end, as in jinja |
| `['…']` / `["…"]` | `'mise["go:golang.org/x/tools/gopls"]'` | A quoted segment, for a name holding `.`, `[` or `]`; a backslash escapes only the quote and the backslash |

Brackets are the one quoting form; quote the whole key for the shell (`comb g 'p["a.b"]'`). Every address comb prints — the `comb s` FIELD column, `-f sh` names, error messages — is in canonical form and can be typed back as a key: a segment that needs quoting prints as `['…']`, as in `['go:golang.org/x/tools/gopls']`; `comb g` text prints a name as it is.

The `provider.field` form automatically routes to the source that owns the field — a source name is metadata on the record, never a key you address directly. Unlike a field, a source has no address at all.

**Templates.** A key whose namespace carries a template (`[client.providers.<p>] template.*` in configuration, the managed `defaults/`, or a `comb p <p>:template.<f>`) is rendered by `comb get` with this shell's environment and directory — `comb g python.version`, `comb g aws.region` and `comb g kubecontext.context` are all templates, and `_.exec()` is enabled here. A template at a cached field's path wins on read. A template that does not compile, or cycles, exits `2` with a message naming the field — for a namespace query too, so `comb g scanline` fails on a broken `scanline.widgets.foo` rather than silently omitting it; a runtime failure such as a failed `_.exec()` is omitted from a namespace object and fails a single-leaf query. See [Configuration Reference — Templates](../concepts/templates.md). A template that caches its value (`| cache()`) is served from its memo while the memo is live, and runs nothing then; a read that renders it prints the value first and writes the new memo back before it exits. See [Caching a template](/docs/reference/template-library#caching-a-template).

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

**Output.** Every format is rendered once, for `get`, `watch` and `eval` alike:
- **Absent.** A miss, or a `null` anywhere in a value, prints nothing — no line, no assignment — an empty cell where a column holds its place, and `null` only in json.
- **text.** A scalar prints bare. A container prints as an aligned tree: a level's leaves are rows of the key, two spaces and the value (the key padded to the widest leaf key at that level), and a nested object or array hangs under its key with `├─`, `└─` and `│` (`|-`, `` `- `` and `|` under `--ascii`, as `comb s --tree` draws them). A list is one item per line. Keys print as they are, unquoted and not typed back as addresses, strings unquoted; the rows carry nothing after the value, so `cut` splits them. Scripts read `-f sh` or `-f json`. A key sorts alphabetically within its level.
- **sh.** Every line assigns a shell variable: a leaf is named by its address below the key with each character outside `[A-Za-z0-9_]` written as `_` (`c.d` → `c_d`, `['a.b']` → `a_b`, `e f` → `e_f`), a scalar by the key's last segment, and every value is single-quoted, so `eval "$(comb g.s …)"` is safe.
- **csv and tsv.** A cell per top-level field of an object, or per key; a string is its raw text and anything else its JSON text. csv quotes per RFC 4180, tsv writes `\`, tab, CR and LF as `\\`, `\t`, `\r` and `\n`, and `CSV`/`TSV` add a header row of the cells' names.
- **Newlines.** A scalar printed under text has no trailing newline, so it embeds verbatim. Everything else — json, sh, csv, tsv, and text of a container or of several keys — ends each line in one.
- **Several keys.** One document across the keys, a miss holding its place: `null` in the json array, an empty line under text and sh, an empty cell under csv and tsv.

**`-v`, `-vv`, `-vvv`: how the value was read.** stdout is the value exactly as without the flag; stderr carries the read's metadata, through the same `-f`. The metadata is a tree with the provider's shape, and each node keeps its own metadata under `_` at that node, as `<p>:cache._.decay` does (so no field may be named `_`): its `age_ms`, whether a run is `executing`, its `chain` and its `log`.

The **chain** is every layer that could supply the leaf, in the order each supersedes the next: the one that answered first (`"answered": true`), then each one it hides. A row is `{"layer", "path", "value", "log"}`: the layer (`put`, `source(<name>)`, `config(<file>)`, `computed(<line>)`, `template`, `memo`), the directory it is stored at as `comb status` writes one (`~` is the global entry), the value it holds, and the lines that layer raised. From `-vv` a `source(<name>)` row also has `config`, `[{"file", "sets", "shadowed"}]`: each config file that sets a leaf of that Source (`[daemon.providers.<p>.sources.<name>]`, or a leaf of the provider's `sources._` prototype it inherits, written `_.<leaf>`), the last composed first, its absolute path, the leaves it sets, and `"shadowed": true` when a later file overrides every one. Each `-v` shows more:

| flag | chain and fields | log lines |
|---|---|---|
| `-v` | the answering row; `age_ms`, `executing` | `error`, `fatal`, `warn` |
| `-vv` | every row, each with its `value`; a Source's `config` files | + `info` |
| `-vvv` | + the rest of its `:cache`: `hash`, `decay`, `poll`, `watch` | + `debug` |

The lines are the `_.log.*` lines behind the value (a Source's latest stored run's, a template's from this render or, on a memo hit, the render that stored the memo), the reasons comb gives for its own decisions (a memo hit or miss and why), and the failures a read hides: a Source that failed and was served its last good value (`error`), one `_.log.fatal` stopped (`fatal`), a leaf left out of an object because its template failed (`error`), and what a configuration error took out of the read: the leaf, a Source or a line of its provider, or, for a read that found nothing, a file that did not load (`error`, origin `config`; `warn` for a unit a reload kept at its last good definition; [Configuration Reference: Errors](./configuration-reference.md#errors)). A line sits under the row that raised it; one no row raised, or that a Source raised for several leaves, sits on the node, saying where it came from (`origin`, and `path` for a Source's). comb's own reasons, each naming the key: a memo's miss and why (no memo, `--force`, past its ttl, its hash dropped by an invalidation, an input or watched file changed; `info`), its hit with its age (`debug`), a stale memo `--wait 0` served (`warn`); a Source in failback backoff, for how long and after how many failures (`warn`); a read of a disabled provider, or of a provider no one has (`warn`, origin `read`); a template's read of a key the daemon refused (`warn`); each template render's duration and the names it read, and each `exec`/`execa` run's argv, outcome and duration (`debug`). The client's own `tracing` events are lines too, origin `client`, at the level `-v` asks (`RUST_LOG` overrides). A Source keeps `debug` lines while a `-vvv` read has asked about its provider in the last 12 minutes, so the run after that read has them (`comb g -vvv --force …`).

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

Under `text` the metadata is drawn as [`comb status --tree`](#--tree-the-layers-behind-each-value) draws its rows, with its headings, words, glyphs and colours, under one header for every key read: per key, and per leaf of an object, a field row that is the answer, its VALUE marked `▸` (`>` under `--ascii`), aged to a tenth of a second under a minute. From `-vv` the layers behind it hang under it as `--tree` hangs them: `:template` for a template record, `shadowed` for a layer the read did not take, a `config(<file>)` row for each config file that sets the leaf. A memo hit's field row is the memo, its lines straight under it. Under a Source's row, the answer or a shadowed one, hangs an `origin` row per file of its `config`, two columns in from that row's FIELD text as its lines are, after them: SOURCE `config(<file>)`, VALUE the leaves the file sets, PATH `-`, AGE since the file last changed, and `origin shadowed`, dimmed, for a file a later one overrides in full. These are the files as this comb reads them now, the same reading as [`comb check config --origins`](#comb-check-c), so an edit the daemon has not yet reloaded already shows; nothing marks one. A log line hangs under the row that raised it, marked `┆` (`:` under `--ascii`) two columns in from the start of that row's FIELD text rather than with a branch, since it is no layer, and a `│` runs past it only to reach a later sibling: `[level] message` from the SOURCE column on, uncut, the level coloured on a terminal at 7:1 contrast (dark or light by `COLORFGBG`). A line no single row raised (a hidden layer's at `-v`, comb's own, the client's) hangs under the field row, saying where it came from (`  ┆  [warn] source(head) ~/proj: …`). A RUN column shows how long a leaf took: from `-v` a template leaf this read rendered, its render time; at `-vvv` a Source leaf, its last run (`run_ms`, with p95 beside it when more than double, in the warning colour when slow), as `comb status` shows it. At `-vvv` the POLL and TTL columns join, showing a Source's answer as `comb status` does (decay, poll, watch), AGE and POLL as wide as status keeps them; `hash` is in the other formats only. A `-vvv` read that starts a provider's debug capture says so (`info`, origin `comb`): a stored run from before it kept none, so they appear after its next run (`comb g -vvv --force`, or `comb refresh`). The columns fit stderr's width, 120 off a terminal, as `comb status` fits its own. Every other format prints the tree as it prints any object: for one key that key's, for several one document keyed by key (`{"git.branch": {"_": {…}}, "git.ahead": {"_": {…}}}` under json). `-v` costs a `:cache` read and a `layers` op per key, and `-vv` composes the configuration's origins once; a read without it costs nothing more.

**Layers and the `:cache` facet.** A field's value is the first layer that has it: the effective template (rendered here), then `put` (what `comb p` and the `config:` seeds stored), then the Source. Nothing merges implicitly, `null` means absent, and each layer is readable on its own at any depth: `provider:template`, `provider:put` and `provider:source` (the last two are read-only), `provider:memo` (what a cached template stored; only its write-back writes it), and `provider:cache`, the daemon's metadata about the same tree.

| `:cache` key | Type | Description |
|--------|------|-------------|
| `age_ms` | int | Milliseconds since the value was last computed (0 for a rendered template) |
| `source` | string | What answered: `put`, `template`, `memo` (a cached template's memo), `config(<file>)`, `computed(<line>)`, or `source(<name>)` such as `source(head)` |
| `hash` | string | The validity hash, 16 hex digits: a Source record's inputs as its run stamped them, or the hash a memo was stored under, until an invalidation drops it |
| `poll` | object | `{interval, count}` — present for polled Sources, `--ttl` puts and memos with a `ttl()` |
| `watch` | array | Watched paths — present for watching Sources and memos with a `watch()` |
| `decay` | int | Decay steps before eviction (default 4) |
| `persist` | bool | `true` for a put made with `--persist`; absent otherwise |

Only a colon in the provider's own segment names a facet (`git:cache`), and the facets are `template`, `macro`, `memo`, `put`, `source` and `cache` alone: any other (`git:notes`) is `invalid facet key: git:notes (a facet is template, macro, memo, put, source or cache)`, exit `2`, on `get`, `put`, `refresh` and `watch` alike. Below the provider's segment a colon is an ordinary character, so `git.branch:age` is a miss like any unknown field. A key the grammar cannot read — `p..a`, `p['a`, `p[01]`, a provider starting with `/` or `~` — is `invalid key: <key>`, exit `2`.

**Exit codes** ([as for every command](#exit-codes)):
- `0` — success, a miss included in every format (e.g. `git` queried outside a git repository): `text` prints nothing, `json` prints `null`, and a miss among several keys holds its place
- `1` — a miss under `--strict`
- `2` — error (daemon unreachable, invalid key, a template that does not compile or cycles — the message names the field)

## `comb status` (`s`)

Show the warm cache as a table — one row per provider field, the values a read would answer. Facet rows (`aws:template`, `*:cache`) and absent values are hidden unless asked for (see [Filters](#filters)). SOURCE names what produced each row's value, and the `TTL` column encodes each entry's lifecycle position (`★` active, `3`/`2`/`1`/`0` decay countdown), effective poll interval, Active-window poll count, and whether the entry watches its files while it is Active (`∙`).

For a live view, ask for colour explicitly — under `watch` and `viddy` stdout is a pipe, so `--color=auto` (the default) resolves to no colour:

```sh
watch -c 'comb status --color=always'
viddy 'comb status --color=always'
```

`watch` needs its own `-c` to interpret the colour it is handed; without it the escape sequences render as literal text. Each refresh re-renders the caller's template leaves, `_.exec()` included, so a tight interval multiplies whatever the templates spawn.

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

The machine formats lay a row out in the columns `PROVIDER PATH FIELD SOURCE VALUE AGE_MS KIND DECAY POLL_INTERVAL_SECS POLL_COUNT FAILURE_CONSECUTIVE_FAILURES FAILURE_SUPPRESSED_UNTIL_UNIX_MS FAILURE_LAST_ERROR`, through the same cell encoders as `comb get`: `csv` and `tsv` have no header row and `CSV` and `TSV` do, a VALUE is its raw text (JSON for an object or array), and an absent field is an empty cell. `json` is one row object per line. `sh` names each variable `provider_path_field` with every character outside `[A-Za-z0-9_]` written as `_`, plus `_SOURCE`, `_KIND` and the lifecycle fields beside it.

**Flags:** `-f`/`--format` (`human` (default), `table`, `json`, `sh`, `csv`, `CSV`, `tsv`, `TSV`, or a template), `--filter <key=value|key!=value>` (repeatable; see [Filters](#filters)), `-a`/`--all` (drop the default filters), `--tree` (the layers behind each value), `--sort <default|provider|path|field|value|age|lifecycle|poll_interval>` (`default` keeps each provider's rows together — its plain rows, then each facet's — by field, then by path with the global entry first; rows a column ties on keep the daemon's order, by provider, path, source and field), `--no-trunc`, `--max-width=auto|N` (default auto: the terminal width, 120 when not a terminal; a bad value is refused), `--depth N`, and the global `--color` and `--ascii` ([Colour and glyphs](#colour-and-glyphs)).

A path at or below `$HOME` is written from `~` in both tables, the global entry as `~` itself — in its symlinked form or its real one — and so is a file in a SOURCE label, `check`'s path lines and `check config --origins`. The machine formats keep the stored path, the global entry as an empty cell (`null` in json).

### Filters

`--filter` takes `key=value` or `key!=value`, repeatable; a row is shown when it matches every filter. `*` is a glob in any value, and `-` means none for `facet` and `value`.

| Key | Matches |
|-----|---------|
| `provider` | the provider's base name — `aws` matches `aws` and `aws:template` |
| `facet` | the facet after the colon (`template`, `cache`); `*` any facet; `-` none |
| `path` | the row's directory, as the table shows it or as stored: `~` is the global entry and `~/ws/*` a glob under home, as `/Users/me/ws/*` is |
| `field` | the field, exactly (destructured names included) |
| `source` | the SOURCE label shown |
| `value` | the value shown, which for a failing Source with nothing stored is its latest error (the tables show its first line, at most 160 characters); `-` absent. A glob matches present values only, so `value=*` is "not absent" |
| `shadowed` | `true` / `false` — a record the read from here does not take: another layer of the same leaf answers (a nearer put, a template over data), or the read answers nothing there (a put replaced the node above it) |
| `lifecycle` | `active`, `decay<N>`, `once`, `static`, `rendered` |

Three filters apply by default, so the table is what `comb get` here answers: `facet=-` hides facet rows, which are data *about* a provider rather than values a read answers; `value!=-` hides absent values, though not a failing Source's row, whose VALUE is its error; and `shadowed=false` hides records the read from this directory does not take. A filter you give on any of those keys, with either operator, replaces that key's default; `-a`/`--all` drops all three. Records stored at directories off this one's chain are other directories' values, and are listed as they are.

```sh
comb s                              # values only
comb s -a                           # everything
comb s --filter facet=template      # the template records
comb s --filter facet='*'           # every facet row
comb s --filter value=-             # only absent values
comb s --filter shadowed=true       # only what something else here shadows
comb s --filter provider!=mise      # everything but mise
```

An absent value is a template leaf that rendered nothing — a Source stores no absent field. Its row shows `null` in VALUE (dimmed with colour on) and `"value": null` in `json`.

### SOURCE, and the caller's rendered template leaves

SOURCE sits between FIELD and VALUE and names what produced the row, as a `:cache` answer does: a Source of the provider (`source(head)`, `source(refs)`, …), the static label `put`, a config-seeded record's `config(<file>)`, a leaf a provider line computed (`computed(return)`), or `rendered` for a row this CLI rendered itself, from the caller's own directory and environment, and `memo` for one it served from the leaf's memo (`| cache()`), whose AGE is the memo's; such a row ran nothing. A `<p>:memo` facet row (`--filter facet=memo`) is a memo as the daemon stores it, at its own directory. The function form keeps a Source named `put` or `rendered` from reading as one of those words.

The daemon holds a template (`[client.providers.<p>] template.*`, the managed `defaults/`, or a `comb p <p>:template.<f>`) as data and never evaluates it, so `status` used to show a column of raw expressions — `{{ env.SCANLINE_FOO }}` — where the point of looking is to see what a prompt would actually get. Every template leaf visible from the caller's directory (its own path, an ancestor up to `$HOME`, or the global entry) is now resolved exactly as `comb get` would resolve it and added as its own row, beside any cached value at the same address — and beside the raw template row, which `-a` shows:

```sh
$ comb p scanline:template.greeting '"hi {{ env.USER }}"'
$ USER=jane comb s -a --filter=provider=scanline
PROVIDER            FIELD     SOURCE    VALUE               PATH          AGE  POLL  TTL
scanline:template   greeting  put       hi {{ env.USER }}   ~/ws/project  0s      -  ---
scanline            greeting  rendered  ▸ hi jane           ~/ws/project  0s      -  ---
```

A cached field with a template over it shows **both** rows at that same address — `git.branch` cached by the `head` Source plus a `git:template.branch` override both list, so the raw cached value and the effective rendered one are visible side by side rather than one hiding the other. A leaf whose expression fails to render shows the failure text as its value instead of dropping the row.

A rendered row is marked in its VALUE cell: cyan when colour is on, a `▸ ` lead-in (`> ` under `--ascii`) when it's off. In the structured formats (`json`, `tsv`, `csv`, `sh`, a `-f` template's row fields) it carries `kind: rendered` and `source: rendered` (`memo` when served from its memo), and it's selectable on its own with `--filter lifecycle=rendered`. A `provider` filter that rules a provider out entirely skips resolving that provider's templates — and any `_.exec()` inside them — rather than rendering them only to discard the rows afterward.

Rendering resolves with this shell's own environment and directory, and `_.exec()` is enabled, as for `comb get`, `comb eval` and `comb watch`.

In the `human`/`table` preset, SOURCE takes its whole width while the row fits: a `config(<file>)` label names its file whole, home written as `~`. Only when the row is still wider than `--max-width` with VALUE, FIELD and PATH cut to their floors is SOURCE cut, from the middle (`config(~/.con…/defaults/aws.toml)`), down to 24 characters (less at a narrow `--max-width`), so the file name stays; `--no-trunc` never cuts it. Under `--tree` (and `comb get -v`) FIELD is as wide as its widest layer label (`└─ :template shadowed`) before SOURCE, VALUE or PATH is cut, and is cut below that only when the row is still too wide with those at their floors.

### `--tree`: the layers behind each value

`--tree` follows each value row with the layers a read of it consults, in the order the read consults them: the template records first (`:template`, nearest directory first), then for each directory nearest first its `put`, its `config(<file>)` seeds and the Source records at the instances the read reaches. Every config file that sets a leaf is a layer of its own, the last in composition order (`defaults/`, then `config.toml`, then `conf.d/`) first, so a file is followed by those it overrides. The layers hang under the field name; the one the read takes is the row itself and is not repeated, and every other says what it is to the value — `:template` for a template record, `shadowed` for a layer the read did not take, dimmed as well when colour is on. A value with nothing behind it has no layers. A row on your directory chain (this directory, an ancestor, the global entry) is read from here; a row stored anywhere else is read from its own directory.

```sh
$ comb s --tree --filter provider=aws --filter field=profile --color never
PROVIDER  FIELD                  SOURCE                                             VALUE                       PATH          AGE  POLL  TTL
aws       profile                rendered                                           ▸ work                      ~/ws/project    -     -  ---
          ├─ :template           config(~/.config/beachcomber/conf.d/10-mine.toml)  {{ env.MY_PROFILE … }}      -             20m
          ├─ :template shadowed  config(~/.config/beachcomber/config.toml)          {{ 'personal' }}            -              2d
          └─ :template shadowed  config(~/.config/beachcomber/defaults/aws.toml)    {{ env.AWS_PROFILE or … }}  -              2d
```

A layer row's AGE is its record's own: how long since that file or `put` last changed it. Facet rows are not value rows and get no layers (`-a` still lists them). `--tree` destructures every value to its leaves unless `--depth` says otherwise, and works with the `human`, `table` and `json` formats — in `json` each row gains a `layers` array (`{label, facet?, path, value, age_ms, answered?}`); any other format is an error. The layers come from the daemon's `layers` op ([Protocol Reference](./protocol-reference.md#layers)), which warms nothing.

**Destructuring (`--depth`):** object values expand into one row per key, recursively, with the parent's path, age and lifecycle metadata carried down. `--depth 0` is unlimited, `1` shows top-level fields only, `2` goes one level down, and so on.

| Preset | Default depth |
|--------|---------------|
| `human`, `table` | `2` — one level down |
| `json`, `tsv`, `csv`, `sh`, custom templates | `1` — no destructuring |

The human default stops at 2 deliberately: a provider caching a deep API response expands to thousands of rows at unlimited depth, and the long dotted field names then crowd out the VALUE column. Pass `--depth 0` when you do want the whole tree. The machine presets stay at `1` so scripts reading `-f json` keep the output they have today unless they ask for more. Arrays are never expanded.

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

`--filter` and `--sort` see the destructured field names, so `--filter=field=session.name` works on the expanded rows.

**TTL column key:**

| Lead | Lifecycle | Meaning |
|------|-----------|---------|
| `★`  | Active    | alive, polling at base rate |
| `3`  | Decay 1   | 3 decay steps before eviction (at the default depth of 4) |
| `2`  | Decay 2   | 2 remaining |
| `1`  | Decay 3   | 1 remaining |
| `0`  | Decay 4   | 0 remaining — next tick evicts |
| `---` | Once / Static / Template | no lifecycle (hostname, put entries, a rendered template row) |

A `∙` trailing indicator means the entry watches its files while it is Active; a decaying entry has dropped its watches, and a read checks its files instead. A `⚠` lead replaces `★` when the provider is in failure-suppress (row renders red). `⚠ #03` counts the failures in a row, and POLL counts down to the retry; `⚠ stop` is a Source a template's `_.log.fatal(msg)` stopped: no retry is coming (POLL is `-`), VALUE shows the message when nothing is stored, and it runs again only after a change to a file its run read, a configuration reload, `comb refresh` or `comb get --force`. A Source whose stored run raised a warning (`_.log.warn`) is named below the table, once per instance, with its latest one (`warning: git source(head) at ~/proj: index.lock present`), on stderr; `-f json` rows carry it as `warn`, and `comb check providers` gives each such Source a `[WARN]` (`git.head warned at ~/proj: …`). A running configuration with errors is named below the table too, on stderr, with how many units it runs without (`warning: config: the running configuration has 2 error(s): 2 unit(s) excised (comb check config lists them)`; [Configuration Reference: Errors](./configuration-reference.md#errors)).

The default output preset is `human` (coloured table) regardless of whether stdout is a TTY. Scripts that want tab-separated data should pass `-f tsv` explicitly. Colour follows `--color`: `auto` (the default) colours only a TTY, so piping into a pager or a live viewer needs `--color=always`.

Use `comb check daemon` for daemon health (pid, uptime, version, active watchers, request counts, watch backend). The watch backend line reports `native fs events` when the startup self-test confirmed kernel event delivery, or a WARN with `polling` when it didn't — provider file-watching still works, invalidating on a 1s scan instead of kernel events.

## `comb inspect`

```sh
comb inspect [path]
```

Shorthand for `comb status --tree` scoped to `[path]`'s ancestor chain (defaulting to the current working directory). Shows every rendered template and warm provider visible at that directory in one shot, without global entries for unrelated paths. Supports all `comb status` formatting options (`-f human|table|json|sh|tsv|csv`, `--no-trunc`, `--max-width`, `--color`, `--ascii`) as well as format suffixes (`comb inspect.j`, `comb inspect.t`).

```sh
comb inspect                 # tree of all warm providers & templates visible at cwd
comb inspect ~/proj          # scoped to ~/proj and its ancestors
comb inspect.j               # JSON output
```

## `comb put` (`p`)

```sh
comb p <key> <json-data> [path] [-t|--ttl <duration>] [-p <path>] [-g|--global]
```

Write ephemeral (`:put`) data into the cache. External processes use this to expose state to prompt/statusline consumers without writing a Source. For durable writes that survive daemon restarts, use [`comb persist`](#comb-persist); to remove overlays or evict a memo, use [`comb rm`](#comb-rm).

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

**Stdin:** `-` as the data reads it from stdin, as JSON under the same rules as inline data, and every flag works as it does there. It is bounded so a host that never closes stdin cannot hang the call: at most 1 MB (1048576 bytes), and stdin must reach EOF within 1 second; either way the put fails, saying which bound. Nothing is written then.

A template is checked as the configuration's are: every `:template` leaf must be a string, and a put of a non-string leaf (`comb p myapp:template.a 5`) is refused; one that does not compile is refused, naming the leaf (`myapp:template.greeting: syntax error: …`), and nothing is written. One that reads a provider nothing has yet is taken, since a later put may make it.

**Replace:** a write replaces whatever a put left at the node, so `comb p myapp '{"version":"1.2.4"}'` states all of `myapp` and a `status` written earlier is gone, while `comb p myapp.version '"1.2.4"'` replaces only that node. A `put` never removes a record a provider's Source produces: it sits above it in the layer order and hides it until the put is removed (`comb g provider:source` still shows the Source's answer). `comb p myapp null` removes the node and writes nothing in its place.

`data` at a namespace root must be a JSON object (`put data at the root must be an object`); below the root any JSON is legal, so `comb p myapp.deploy.count 3` and `comb p myapp.status '"healthy"'` are both fine. `data` is required: `comb p myapp` is a usage error, and removal is the JSON value `null`. A nested `null` inside `data` is an absent leaf, not `""`. Arrays are stored and returned as objects keyed by index.

**TTL:** `--ttl` (at least `1s`; not with `null`) makes the put a lifecycle entry of its own, one per put address: live for the ttl, then stale (still served) for as long again, and gone at about twice the ttl. Reads do not renew it; the next put does. `comb p --ttl 300 build.status '"passing"'` and `comb p --ttl 60 build.eta '"4m"'` expire independently, and a re-put without `--ttl` drops the expiry. `comb g build:cache.status` shows its `poll` and `decay`.

**Non-destructive `:put > :persist` tiers:** Every writable stage (`:final`, `:template`, `:comb`) holds independent `:put` (ephemeral) and `:persist` (durable) tiers. An ephemeral `comb put` shadows a persisted value without deleting it; removing or expiring `:put` exposes `:persist` again immediately.

**`put` warns of what it changes beneath you**, on stderr: a put that hides a Source's value (`warning: git.branch: the put hides source(head) at ~`), one a template answers over so no read sees it, and one that replaced what was put below it (`warning: q: replaced, so these went: q.b`).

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

Persisted records are stored in named bundled-SQLite databases configured under `[daemon.persist.stores.*]` (defaulting to `[daemon.persist] default_store`, i.e. `default` at `~/.cache/beachcomber/persist.db` with `max_rows = 1`; use `--store history` or another named store to append historical samples). Entries whose `--ttl` expired while the daemon was down are dropped on startup. `comb g myapp:cache.status.persist` is `true` when the answering layer is `:persist`.

## `comb rm`

```sh
comb rm <key> [path] [-P|--store <name>] [-p <path>] [-g|--global]
```

Remove user overlays (`:put` / `:persist`) or evict a cached template memo (`:eval:memo`). Pass `--store <name>` to scope removal/tombstoning to a specific persist store.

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

Query persisted historical samples for `<key>` from SQLite, newest-first (default `--limit 50`, capped by `[daemon.limits] max_history_rows`, default `10000`). Supports all `-f` formats and format suffixes (`comb history.j`, `comb history.t`, etc.).

```sh
comb history battery.percent                               # last 50 persisted samples
comb history battery.percent --since 24h --limit 200       # windowed query
comb history.j deploy.latency --store history              # JSON array of {at, value}
comb history github.stars_delta_1d --layer eval:memo       # filter to a specific layer
```

- `--since` / `--until` accept relative durations (`15m`, `24h`, `7d`, `1y`) or Unix timestamps.
- `--layer` selects a specific persisted layer (`comb:source`, `comb:source:persist`, `comb:put:persist` / `comb:persist`, `eval:memo`, `eval:memo:persist`, `final:put:persist` / `final:persist`, `template:put:persist` / `template:persist`).
- `--store` queries a specific named store from `[daemon.persist.stores.*]`.

**No field is named `_`.** `_` is a node's own, as the decay prototype and the metadata `comb get -v` keeps at each node are, so a put whose key or value names a field `_` is refused (`'_' is reserved: …`), and so is a template or a Source `result` field of that name at load. A Source whose whole `result` is an object with a `_` member is not checked.

**Path:** `put` defaults to the current working directory, exactly as `get` does, so a plain `comb p` followed by a plain `comb g` in the same directory round-trips. `--global` writes `$HOME`, the entry every directory's chain ends at, which is how you publish one value for the whole machine; it cannot be combined with a path ([Addressing a directory](#addressing-a-directory)).

### Session-scoped entries

The `--path` value is a cache coordinate, not a filesystem lookup — a path that doesn't exist on disk is stored
verbatim. Appending a session discriminator to the directory gives each writer its own cache entry, so several agents
working in the same directory can publish independent state:

```sh
# Two agents in one project, each with its own path
comb p agent '{"context_pct":42}' --path "/home/user/project#session-a"
comb p agent '{"context_pct":97}' --path "/home/user/project#session-b"

comb g agent.context_pct "/home/user/project#session-a"   # 42
```

Reads must pass the exact path the writer used: `project#session-a` is a sibling name, not a child of `project`,
so a session-scoped path inherits from the parent directory (`/home/user`) and up — never from the plain project
directory. A relative path is resolved against your directory, as everywhere.

Read back with standard `comb g`:

```sh
comb g myapp.status        # healthy
```

There is no ownership: storing to a field name a Source already produces is allowed. The put is a layer of its own above the Source's, and removing it shows the Source's value again at once.

**Exit codes:** `0` on success, `2` on error.

## `comb refresh` (`r`)

```sh
comb r <key> [path] [-p <path>] [--global]
```

Re-execute the Sources a key demands, each at the instance that answers for the directory, without reading anything back. A bare `provider` re-runs every Source of the namespace; `provider.field` re-runs the one Source that owns the field — and only that one, so `comb r git.commit` runs `refs` and leaves `diff` alone. A Source with no root runs at the one instance at `~` whatever path the request names; a rooted one at the root that answers for the directory given.

```sh
comb r git                  # every git Source, for the current directory
comb r git.commit .         # the one Source owning `commit`
comb r git --path ~/project # a directory other than the current one
comb r hostname --global    # at the global entry ($HOME)
```

The path defaults to the current working directory, as `get` and `put` do, and a relative path is the caller's. `--global` cannot be combined with a path.

A key with no Source behind it — a `put`-created namespace, an unknown name, a field no Source owns — has nothing to re-execute, and saying so would claim work that never happened: it is an error, `nothing to refresh: <key> has no sources`. A refresh also drops the hash of every memo at or under the key, at every directory, so the next read of a cached template renders it afresh; a key with no Source but a memo there is then a refresh, and succeeds. Reading configuration afresh is not a refresh; the config watcher does that.

`refresh` prints nothing on success. It is the re-execution alone: `comb g --force` selects the same Sources but then *reads*, returning the value — the read-and-refresh form. Use `refresh` to warm or invalidate a key on a trigger (a git hook, a deploy step) and `get --force` when you also want the answer now.

**Exit codes:** `0` on success, `2` on error (the daemon's refusal, or an unreachable daemon).

## `comb watch` (`w`)

```sh
comb w <key> [path] [-p <path>] [--global] [-f <format>]
```

Stream a key's *resolved* value — the value `comb get` would print — printing a new frame each time that value changes. `comb watch` is a client of `libbeachcomber::watch`, the same fan-in behind every SDK's `watch`: it re-resolves the key over every reference the resolution reads. A write to a namespace or to any of its facets wakes that namespace's watchers, so a template edited under the watch fires it just as a changed cache record does. A watch may name any address, including one nothing answers yet (an unknown provider is a miss, as for `get`). Only an actual change in the resolved value emits a frame — a re-resolution that comes out the same value is not one. A cached template's memo losing its hash (a `refresh`, an edit of the template, a data write under the field) wakes the watch too: it renders the leaf again, writes the memo back before it prints, and prints only if the value changed.

```sh
comb w git.branch --path /home/user/project   # one line per resolved change
comb w git --path /home/user/project          # whole-provider, re-resolved on any change
comb w.j git.branch                           # bare JSON value per line, one compact document per frame
```

The path defaults to the current working directory, as `get`/`put`/`refresh` do, and a relative path is the caller's. `--global` cannot be combined with a path.

The first line printed is the value as it is when the watch opens — not a wait for the first change, the same answer `comb get` would give right now. Every later line is one resolved change. A miss is a frame as `comb get` prints one: `null` under `-f json`, the template's own rendering under a `-f` template (the one rendering `get` uses, with no value bound), and no line at all under every other format. Either way the watch stays open: a later `put` that gives the key a value prints it the moment it lands, and a value that goes away (`put <key> null`) is a `null` frame under json.

Frames render per format exactly as `comb get` renders that same value, with one difference: under `-f json` a frame is the bare value compacted to one line, where `comb get -f json` pretty-prints. `comb watch env.X` is an error before any connection is made — exit `2`, `env keys cannot be watched` — since an environment value is constant for the process and there is nothing to subscribe to. A facet key (`p:template`) is already inside a facet, so it has no template half to resolve: its frames are the daemon's own raw stream, unrendered, exactly as `comb get p:template -f json` prints the raw tree.

Ctrl-C to stop.

**Exit codes:** `0` — the watch ends cleanly once nothing is left that could ever answer (every subscription the daemon held has closed). `2` — error (daemon unreachable, an env key, a key whose resolution fails).

## `comb io`

```sh
comb io <put-key> <get-key> [-p <path>] [--global] [-f <format>] [--force] [--wait <duration>] [--ttl <duration>] [--persist]
```

Put what arrives on stdin, then read a render of current state, in one call: for a host that starts a fresh process for every call, hands it a blob on stdin and shows what it prints (Claude Code's statusline, a status-bar script, a prompt hook). `comb get <get-key> --stdin <put-key>` is the same operation spelled as a get; both are one implementation.

```sh
# Claude Code's statusline: its JSON on stdin is put per session, and the render is read
comb io 'claude_statusline.{session_id}' claude.statusline
```

1. stdin is read as JSON, as `comb put <key> -` reads it: at most 1 MB, and EOF within 1 second, or the call fails and says which bound.
2. It is put at `<put-key>`. The input must be a JSON object; one that is not valid JSON, or not an object, stores nothing, and the call goes on to step 3 (the reason is a warning on stderr from `-v` up, where comb shows hidden failures). `io` addresses the global entry by default, because the input is about a session or a host and not a directory; `--path <dir>` addresses a directory, for the put and the read alike.
3. `<get-key>` is read on the same connection, once the put has replied, exactly as `comb get` reads it, with the same flags (`-f`, `--wait`, `--force`, `--strict`, `-v`). Templates that read `comb.<provider>` see this call's input. The input is also bound as `input` in the templates this read renders and in an `-f` template (`{{ input.session_id }}`); on an ordinary `get` there is no `input`.

**Put options:** `--ttl <duration>` and `--persist` are `comb put`'s, parsed and checked the same (a ttl is whole seconds of at least `1s`, refused before a daemon is started) and applied to the put in step 2; `get --stdin` takes them too. A host that calls `io` on every refresh can give its record a ttl, so that one whose host died expires: `comb io --ttl 15s 'claude_statusline.{session_id}' claude.statusline`. See [`comb put`](#comb-put-p) and [`comb persist`](#comb-persist) for what each does. `comb put`'s `-` data and `null` do not apply: stdin is always the data, and it is an object.

Either key may hold `{field}` placeholders, filled from the input's top-level fields: `claude_statusline.{session_id}` puts at `claude_statusline.<the input's session_id>`. A field that is missing, or is neither a string nor a number, is an error for the whole call: nothing is stored, nothing is rendered and the exit status is 1. The value is written into the key as it is, so a field holding a `.` or `:` addresses deeper.

An unchanged input is cheap: a put of a value equal to what is stored only renews its expiry and notifies no one. Two cautions for the templates it reads: one that memoises with `| cache()` renders stale, because the memo is dropped only by a write at or under its own leaf; and a Source that is stale waits up to its `budget` (50 ms by default) for its run, so a render run every second wants `--wait 0`, or Sources kept warm.

No command that only talks to a running daemon (`get`, `io`, `put`, `refresh`, `watch`, `eval`, `status`, `kill`) loads the configuration when one is serving: it needs only the socket, from `--socket`, `[daemon] socket_path`, `$BEACHCOMBER_SOCKET` or the default, and a daemon that is not running (or is older than this `comb`) is started (restarted) as for any command, which loads it then.

## `comb eval` (`e`)

```sh
comb e <template> [path] [-p <path>] [--global] [-f <format>]
```

Evaluate a value expression against cached provider data, resolving every referenced key in a single connection. `comb eval` renders through the same `libbeachcomber::resolve` as `comb get`, so `comb e '{{ p.f }}'` and `comb g p.f` agree by construction — and like `get` it always uses the daemon, even for an expression with no daemon refs.

`-f` takes the value formats `get` prints in: `text` (the default), `json` or `sh` (`e.j` and `e.s` spell the last two). `-f json` keeps a number a number and prints `null` for an absent value, which is how an SDK's subprocess tier reads an `eval`. Any other format is refused.

A value expression is written in one of three forms:

- **Single tag** — exactly one `{{ expr }}` spanning the whole argument apart from surrounding whitespace (`'{{ git.dirty }} '` is still a single tag): keeps the expression's natural type (bool, number, object, …). A `none` or undefined value is absent: `comb e` prints nothing, and `bc_eval` and every SDK's `eval` give null, as for a miss.
- **Statements, then one tag** — statements and comments, then the only `{{ expr }}`, with nothing but whitespace between (`'{% set x = 1 %}{{ x }}'`): the statements run and the expression keeps its natural type, so this is the number `1`. A macro's, a call's or a block `set`'s body does not count, since it prints nothing where it stands. The statements print nothing: one that does (a `{% call %}`) is `a typed line's statements print nothing`.
- **Template** — literal text and/or more than one tag: string-valued. One whose tags print only whitespace (`'{{ a }} {{ b }}'` with both absent, a loop over nothing) is absent, never `""`. A source with no tags at all is a template too — it renders to its own literal text, whitespace included.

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

Available filters: minijinja's built-ins (`default`, `upper`, `lower`, `length`, `tojson`, …) plus `truncate`, `basename`, `fg`, `bg`, `bold`, `dim` and `fromjson` (parse a string — typically `_.exec()` output — as JSON). `fg`, `bg`, `bold` and `dim` hand their text back unchanged under `NO_COLOR` or `--color never` ([Colour and glyphs](#colour-and-glyphs)).

The natural type a typed expression keeps is mostly *not* visible
in `comb e`'s own output, which is text: a bool prints `true`, and so does the
string `"true"`. Where it does show is in the shapes text cannot flatten — an
object prints as an aligned tree and an array as one item per line — and in every
programmatic consumer: `bc_eval`, and so every SDK's `eval`, hands back a typed
value (bool, number, object, array). A template is a string in all of
them, or absent when its tags printed only whitespace.

**Exit codes:** `0` on success, an absent value included (it prints nothing); `1` for an absent value under `--strict`; `2` on error.

### `_.exec()` — running a command from an expression

A value expression evaluated by `comb e` can call `_.exec()` to run a command and use its output:

```sh
comb e '{{ _.exec("git rev-parse --short HEAD") }}' .
comb e '{{ _.exec(["git", "rev-parse", "--short", "HEAD"]) }}' .
```

| | |
|---|---|
| Signature | `_.exec(cmd, timeout='10s', stdin=none, sh='sh')`, or the filter `cmd \| exec()` (a command from both the pipe and an argument is an error) |
| Spawn | a **string** runs under `sh -c` (`sh=` names another shell): the shell expands `$FOO`, globs and pipes, and quoting is yours. A **list** is argv, no shell: each element is exactly one argument and `'$FOO'` stays literal. |
| Environment and directory | the child's environment is exactly the render's `env` map (this shell's environment for `comb`, `env_json` for an SDK) — `$FOO` and `env.FOO` read the same value — and its working directory is the render's. |
| List element coercion | string → itself; bool → `"true"`/`"false"` (not minijinja's `Display`, which prints `True`/`False`); number → its canonical string form; `undefined`/`none` → error (typically a missed daemon ref reaching `_.exec()` un-guarded); a sequence or map → error, pointing at `stdin=` instead |
| `timeout` | keyword, a duration in the one grammar (`'2s'`, `'500ms'`, or a number of seconds), default `'10s'`. A command still running at the deadline is killed (whole process group) and the call fails. |
| `stdin` | keyword, default none. Must be a string — pass structured data through `\| tojson` first (e.g. `stdin=(some_map \| tojson)`). |
| Output | stdout, lossy-UTF-8 decoded, with at most one trailing `\n` (and a preceding `\r`) stripped |
| Output cap | stdout past 1 MiB is a failure, not a truncation |
| Failure | a non-zero exit, a timeout, an oversized stdout, or a spawn error is an eval error naming the command, with stderr (truncated) attached |
| Availability | Every CLI surface that renders a template — `comb get`, `comb eval`, `comb watch`, `comb status`, and a `-f` template on any of them — since the CLI user already has a shell, and an SDK client constructed with `exec` on (`Client(exec=True)` and the equivalent in each SDK; off by default). A call on an SDK client without the option fails immediately with `exec() is disabled in this context`. |

`_.exec()` always runs client-side — the daemon never executes it, the same as every other value expression. See the [Configuration Reference](./template-library.md) for a template that wraps a script call.

## `comb init` (`i`)

```sh
comb i [bash|zsh|fish]
```

With no shell: detect configured tools, by their config files or env vars (starship, powerlevel10k, tmux, neovim, polybar, waybar, sketchybar, oh-my-zsh, etc.) and print integration snippets for them.

```sh
comb i
```

The output is appropriate shell/config fragments that you can source or paste into your shell RC, tmux config, neovim config, etc.

With a shell: print the `comb` function for it, to load from its rc file. It answers `get` and `eval` through a
resolver that is already running, with the binary's output and exit status, and runs the binary for anything else.
bash and zsh also get `comb let VAR ARGS…` (alias `comb_into VAR ARGS…`): `VAR=$(comb ARGS…)` without the subshell. See
[Faster shell calls](../integrations/shell/fast-shell.md).

```sh
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh" 2>/dev/null   # ~/.zshrc
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.bash" 2>/dev/null  # ~/.bashrc (bash 4.4+)
```

The daemon writes and refreshes `$XDG_CACHE_HOME/beachcomber/init.{zsh,bash,fish}` automatically on startup and after upgrades, so you can source it directly with zero startup forks. Alternatively, `eval "$(comb init zsh)"` / `eval "$(comb init bash)"` / `comb init fish | source` prints the script on the fly.

## `comb check` (`c`)

```sh
comb c [subcommand]
```

Run health checks and introspect daemon internals. Without a subcommand, runs top-level aggregation across all subjects.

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

Each check prints `[PASS]`, `[WARN]`, or `[FAIL]` with a short explanation.

`comb c config` validates the composed configuration locally (a `FAIL` for each error, ending with what a daemon started on it runs without, `(excised: the template scanline.cache_hit)`; a `WARN` for each warning: a client template reading a name no provider has) as well as relaying the daemon's view (a `FAIL` for each error of the configuration it runs, with what it excised or `(kept: …, its last good definition)`) — locally on `defaults/` as a daemon started now would leave it (its shipped files this binary would write are this binary's bodies, so a fresh machine is linted as one with `defaults/` written is; a file it would leave, edited or not, and any other `*.toml` there are linted as they are) over which come `config.toml` and `conf.d/`, and with the variables a daemon started on it would have, the shell's with the env file's over them — and reports the managed `defaults/` directory without writing any defaults (a `.comb-probe.<pid>` write probe is created and removed to test writability): `[PASS] local    defaults <dir> (<n> files, comb <version>)` when every shipped file is current, `[WARN]` when shipped files are missing or stale (the daemon writes them on its next start) or when the directory holds files `comb` did not write, and `[FAIL]` when the directory is not writable.

`comb c config --origins [KEY]` shows how the composed configuration came together instead, read from the files with no daemon (so it works when the daemon cannot start). Every leaf of the composition — `[daemon]` settings, Source and provider lines, `_` prototypes, `enabled`, `cache._.decay`, `[client.providers.*] template.*` — is a row: its key in key form (`daemon.providers.git.sources._.return`, a name holding a `.` as `template['a.b']`), the file that set it as `status` labels one, `config(<file>)`, and its value. Beneath it, every earlier file that set the same leaf and was overridden is marked `shadowed`, the one it overrode first: `conf.d/` files from last to first, then `config.toml`, then `defaults/`. A setting no file sets but `comb` gives a value of its own shows `built-in` as its source: `daemon.log_level`, `daemon.timeout`, `daemon.budget`, `daemon.env_file` and `daemon.plugin.path` (both beside `config.toml`), and `daemon.watchdog_threshold` when an interval is set (three of it); one `comb` gives no value (`socket_path`, the watchdog, `idle_shutdown`) has no row. `KEY` limits the rows to that key and what is below it (`--origins daemon.providers.git`, `--origins 'client.providers.aws.template.profile'`).

```
$ comb c config --origins client.providers.aws.template.profile
  KEY                                    SOURCE                                             VALUE
  client.providers.aws.template.profile  config(~/.config/beachcomber/conf.d/10-mine.toml)  {{ env.MY_PROFILE or 'mine' }}
  ├─ shadowed                            config(~/.config/beachcomber/config.toml)          {{ 'from-config' }}
  └─ shadowed                            config(~/.config/beachcomber/defaults/aws.toml)    {{ env.AWS_PROFILE or … }}
```

`-f json` prints one object per leaf, `{"key", "value", "file", "shadowed": [{"file", "value"}…]}`, with `file` the absolute path or `null` for a built-in value; the global `--color` and `--ascii` apply as for `comb status --tree`, which this view draws like. A file that cannot be read or parsed, or breaks a rule, is reported beneath the rows as `comb c config` reports it (on stderr beside `-f json`) and exits `2`; the rows are the configuration in force, without what each error excised.

`--connect-timeout <DURATION>` bounds how long the check keeps trying to reach the daemon before reporting it unreachable (default `1s`; `0` for a single attempt, or any [duration](#durations), e.g. `250ms`, `2s`). Retries start 5ms apart and double, so a daemon that is mid-restart is reached as soon as it binds. The option is accepted before or after the subcommand: `comb c --connect-timeout 0 daemon`.

**Exit codes:** `0` if healthy, `1` if something is worth a look (a `WARN`), `2` on a `FAIL` or an error.

## `comb daemon` (`d`)

```sh
comb d [--no-reap] [--ready-fd <FD>]
```

Run the daemon in the foreground. You almost never need this — the daemon is socket-activated automatically. Use it for debugging or for running under a process supervisor.

Socket path resolution order, the same for every command and every SDK: the global `--socket <PATH>` flag (any command takes it, before or after the subcommand) → `daemon.socket_path` in config → `BEACHCOMBER_SOCKET` env var → `/tmp/beachcomber-<uid>/sock`. The files that can name it are read in composing order (`defaults/`, `config.toml`, `conf.d/*.toml`; the last to set it wins), and one that does not load (invalid TOML, a newer schema) says nothing, here and in a full load. The SDKs read no config file, so for them it is the variable, then the default (`bc_socket_path` returns it).

```sh
# Run with debug logging
RUST_LOG=beachcomber=debug comb d

# Override socket path
comb d --socket /tmp/beachcomber-debug.sock
```

The daemon exits cleanly on SIGINT (Ctrl+C) or SIGTERM. Prefer `comb kill` from another shell rather than signalling manually.

**One daemon per user.** The daemon whose socket matches its own resolution above is the *canonical* daemon. It removes orphaned `comb daemon` processes (reparented to PID 1, on sockets nothing resolves) at startup and hourly. A foreground debug run under your shell is never touched; a daemon you run under a supervisor on a *non-default* socket is parented to PID 1, so mark it exempt with `--no-reap`.

**Readiness.** `--ready-fd <FD>` names a descriptor the daemon inherited (3 or above): it writes a newline there once its socket is served, or once it finds a daemon of its own build already serving it, and closes it. A daemon that exits first closes it unwritten, so whoever holds the other end learns of the exit at once. comb and every SDK start a daemon this way, and a supervisor can too.

## `comb kill` (`k`)

```sh
comb k [-W|--timeout <duration>]
```

Stop the running daemon. Sends `SIGTERM` and waits for the daemon to exit; the next `comb` query will socket-activate a fresh daemon. No-op if the daemon is not running.

```sh
comb kill                 # default 5s timeout
comb k                    # short form
comb kill --timeout 30s   # wait longer on slow shutdowns
comb kill --socket /tmp/beachcomber-debug.sock   # target a custom socket (the global flag)
```

The command asks the daemon for its PID (`introspect{subject:"daemon"}`); there is no PID file to go stale.

**Exit codes:** `0` on success (including no-op), `2` on error (the daemon did not exit within `--timeout`, its pid could not be determined, the signal failed).

## `comb migrate`

```sh
comb migrate [FILE...] [-n|--dry-run]
```

Bring config files to this comb's [schema](configuration-reference.md#schema-and-migration), printing a unified diff of
each file it changes and the `.bak` it kept. With no `FILE`, every `config.toml` and `conf.d/*.toml` migration is on for;
a `FILE` named is migrated even with `schema.migrate = false`. The daemon migrates the same files by itself when it loads config; this
is for the ones it leaves, for doing it before the daemon next starts, and for seeing what changes.

```sh
comb migrate --dry-run            # the diffs; nothing written
comb migrate                      # every file migration is on for
comb migrate ~/.config/beachcomber/conf.d/10-mine.toml
```

**Exit codes:** `0` when done or nothing to do, `2` when a file could not be migrated (unreadable, written for a newer
comb, not writable); the rest are still migrated.

## `comb trust`

```sh
comb trust <path> | -a|--all
```

Review a project file (`.comb.toml`) or a plugin library, and approve it by its exact content. Untrusted, a project
file applies its read-only parts with its acting calls (`_.exec`, `_.execa`, `_.url`, `_.plugin`, a `listening` probe
of another host) off, and a plugin does not load. See [Project files and trust](../concepts/trust.md).

- A **project file**: its leaves as `comb status --tree` lays them out (PROVIDER, FIELD, SOURCE, VALUE, PATH), each
  file it includes named above them, an acting line marked `!` in SOURCE with what it calls (and in bold on a
  terminal), then what comb ignores in it. A file changed since it was approved shows the change: `+` added, `-`
  removed, `~` changed with the approved text on a `was` row under it.
- A **plugin** (a Mach-O or ELF file): a header line with its path, size and SHA-256 (cut to its ends; `--no-trunc`
  shows it whole), its symlink target if any, then a row per function it exports (read with `nm` from a copy of the
  bytes reviewed), each marked `!` (it runs inside the daemon) with the config lines that call it (USED BY: a
  Source's `provider.source  leaf`, or `-`), from your config and the project files you have approved. A library
  changed since it was approved is marked `~` with the approved size and hash on a `was` line, and an export added or
  gone `+` / `-`.
- Then its standing (`trusted`, `not trusted (never approved here)`, `changed since it was trusted (edited)`), and,
  when it is not trusted, `Trust <path>? [y/N]`, answered by one key, no Enter: `y` approves, any other (`n`, Enter,
  Esc, Ctrl-C, Ctrl-D) declines, and a key typed before the question counts for nothing. Without a terminal on stdin
  and stdout it asks nothing and exits 2 (`no terminal to ask on`), having printed the review.
- What is approved is what was shown: the bytes read for the review, not the file as it is when you answer.
- `--list` prints every approval: `trusted`, `changed` or `missing` now, its file (with how many it includes), how
  long ago, and how it was given.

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

The registry is `$XDG_STATE_HOME/beachcomber/trust.json` (else `~/.local/state/beachcomber/trust.json`), mode 0600,
with `trust.json.log` (every approval and withdrawal, one JSON object per line) and `trust.json.snapshots/` (the
approved content of project files and plugins, for the diff) beside it. The daemon notices an approval at its next read beneath
the file; a plugin loads at its next call.

## `comb untrust`

```sh
comb untrust <path>
```

Withdraw the approval of a project file or plugin library. The project file's acting calls are off from the next read
beneath it; a plugin already loaded stays loaded until the daemon restarts.
