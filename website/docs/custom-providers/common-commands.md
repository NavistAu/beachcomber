---
sidebar_position: 2
title: Command Tour
---

# Command Tour

Everyday `comb` workflows with real output, run inside a git repository at `~/proj` on branch `feature/login` with uncommitted changes. For every flag and exit code, see the [CLI reference](../reference/cli-commands.mdx).

## Read a value: `comb get`

`comb get <provider>.<field>` reads one cached value (`git` is the provider, `branch` is the field). Every subcommand also has a one-letter shorthand (`comb g` = `comb get`):

```shell-session
$ comb g git.branch
feature/login
```

The first read of an uncached key runs its provider and waits for the result; subsequent reads return from memory.

### Read a whole provider

Omit `.field` to print every field of a provider as aligned `field  value` rows:

```shell-session
$ comb g hostname
name   laptop.local
short  laptop
```

Several keys in one call print one line each, in order:

```shell-session
$ comb g git.branch git.dirty battery.percent
feature/login
true
80
```

A key nothing answers prints nothing and exits `0`. Add `--strict` to make that exit `1`, for scripts that need to
tell "empty" from "missing".

### Which directory

Some providers are directory-scoped (`git` answers for the nearest repository root); others are global (`hostname`, `battery`). Reads target the current directory unless you specify a path:

| You write | It reads |
|---|---|
| `comb g git.branch` | the current directory |
| `comb g git.branch .` | the current directory, spelled out |
| `comb g git.branch ~/proj` | another directory: a last argument starting with `/`, `~` or `.` |
| `comb g git.branch -p ~/proj` | the same, as a flag |
| `comb g myapp.status --global` | the global entry, `~`, ignoring where you are |

```shell-session
$ cd ~
$ comb g git.branch
$ comb g git.branch ~/proj
feature/login
```

The first read prints nothing: `~` is not in a repository. Values cascade from a directory up to `~`; see
[The Cascade](../concepts/cascade.md).

### Output formats

Text is the default, made for `$(…)` in a shell. `-f` picks another format, and a suffix on the command is its short
spelling: `comb g.j` is `comb g -f json`.

```shell-session
$ comb g -f json git.ahead
1
$ comb g.j git.ahead git.branch hostname.short
[
  1,
  "feature/login",
  "laptop"
]
$ comb g.s git.branch git.dirty
branch  'feature/login'
dirty   'true'
```

`json` keeps types (a number stays a number) and prints `null` for a miss. `sh` writes quoted assignments you can
`eval "$(comb g.s git)"`. There are also `csv`/`CSV` and `tsv`/`TSV` (uppercase adds a header row):

```shell-session
$ comb g.T hostname
name	short
laptop.local	laptop
```

### A template

Anything passed to `-f` that holds `{{` or `{%` is a template. Reading a whole provider binds its fields by name:

```shell-session
$ comb g -f '{{ branch }}{% if dirty %}*{% endif %}' git
feature/login*
$ comb g.f '{{ branch }} +{{ ahead }}' git
feature/login +1
```

The template language is explained in [Templates](../concepts/templates.md).

## See what is cached: `comb status`

`comb status` (`comb s`) shows the cache as a table, one row per field, holding the values a read from this directory
would answer. This excerpt is from the repository, after a prompt had read `git`, `hostname` and `aws`:

```shell-session
$ comb s
  PROVIDER  FIELD    SOURCE          VALUE          PATH     AGE   POLL  TTL
  aws       profile  rendered        ▸ default      ~/proj     -      -  ---
  git       ahead    source(status)  1              ~/proj   13s×0  45s  ★  60s×02 (2m) ∙
  git       branch   source(head)    feature/login  ~/proj    14s      -  ★              ∙
  hostname  short    source(host)    laptop         ~        13s×0 9m46s  ★ 600s×06 (1h)
```

| Column | Meaning |
|---|---|
| PROVIDER, FIELD | The key: `git` and `branch` are `git.branch` |
| SOURCE | What produced the value: a provider's Source (`source(head)`), `put` for stored data, or `rendered` for a template your shell rendered just now (marked `▸`) |
| PATH | The directory the value belongs to; `~` for a global value |
| AGE | Time since the value was computed; `×0` is how many polls have run since anyone last read it |
| POLL | Time until the next poll |
| TTL | `★` while the value is being read; a number counts down the idle steps left before eviction. `60s×02` is the poll rate and count, `(2m)` the time to eviction, `∙` that it watches files |

`comb status --help` prints the same legend. Filter rows with `-i` / `--include` and `-e` / `--exclude` (repeatable):

```shell-session
$ comb s -i provider=git -i field=branch
  PROVIDER  FIELD   SOURCE        VALUE          PATH     AGE  POLL  TTL
  git       branch  source(head)  feature/login  ~/proj   25s     -  ★           ∙
$ comb s -i value=main
  PROVIDER  FIELD           SOURCE            VALUE  PATH     AGE  POLL  TTL
  git       branch_default  source(branches)  main   ~/proj   24s     -  ★           ∙
  git       branch_parent   source(branches)  main   ~/proj   24s     -  ★           ∙
```

`-a` shows every row, including facets and absent values; `-r` (`--tree`) shows the layers behind each value; `-f json` or
`-f tsv` give machine-readable rows. See [`comb s`](../reference/cli-commands.mdx#comb-status-s).

## Follow a value: `comb watch`

`comb watch` (`comb w`) prints a value now, then a new line each time it changes, until you press Ctrl-C:

```shell-session
$ comb w git.branch
feature/login
fix/typo
```

The second line appeared when another shell ran `git switch -c fix/typo`. It takes the same formats as `get`;
`comb w.j` prints one compact JSON document per change.

## Combine values: `comb eval`

`comb eval` (`comb e`) renders a template over any keys, all fetched in one request:

```shell-session
$ comb e '{{ git.branch }}{% if git.dirty %}*{% endif %} on {{ hostname.short }}'
feature/login* on laptop
$ comb e '{{ env.USER }} up {{ uptime.days }}d'
jane up 52d
```

A template that is a single `{{ … }}` keeps its value's type, which `-f json` shows:

```shell-session
$ comb e '{{ git.ahead + git.behind }}'
1
$ comb e.j '{{ git.dirty }}'
true
```

## Store your own values: `comb put`

`comb put` (`comb p`) stores JSON under a key, so a script can publish state for your prompt or status bar to read.
It prints nothing on success.

```shell-session
$ comb p deploy '{"status":"passing","build":412}'
$ comb g deploy
build   412
status  passing
```

A put applies to its directory and every directory below it, and `--global` stores one value for everywhere:

```shell-session
$ cd ~/proj/src
$ comb g deploy.status
passing
```

A put replaces what it addresses. Put a field to change only that field; put the provider to replace all of it:

```shell-session
$ comb p deploy.status '"failing"'
$ comb g deploy
build   412
status  failing
```

`null` removes a value:

```shell-session
$ comb p deploy null
$ comb g.j deploy
null
```

`--ttl` makes a value expire: it is live for the ttl, stale (still served) for as long again, and gone at about twice
the ttl. Reads do not renew it; putting it again does:

```shell-session
$ comb p --global build.eta '"4m"' --ttl 30s
$ comb g build.eta
4m
```

See [`comb p`](../reference/cli-commands.mdx#comb-put-p), [`comb persist`](../reference/cli-commands.mdx#comb-persist), and [`comb rm`](../reference/cli-commands.mdx#comb-rm).

## Get a fresh value: `refresh`, `--fresh`, `--force`, `--wait`

Providers stay current via file watchers and pollers, so default `comb get` reads serve straight from memory. When you need stricter freshness or control over waiting, pick the flag that matches what you need:

| Command | What it does |
|---|---|
| `comb g -F git.branch` (`--fresh`) | Checks input file timestamps (`stat`) before answering; re-runs the Source only if an input actually changed. Best for scripts that just wrote a file and need read-your-writes consistency. |
| `comb g -FF git.lines_added` (`--force`) | Unconditionally re-runs the Source now (even if inputs look unchanged) and returns the new value. |
| `comb r git` (`comb refresh`) | Triggers a recomputation without printing a value (`comb r git.commit` refreshes only the Source owning `commit`). |
| `comb g -w forever git.commit` (`--wait`) | Controls how long a read waits for an in-flight or triggered run (`-w forever` waits until done; `-w 0` returns immediately with whatever is cached, even if stale). Does not force a re-run on its own. |

```shell-session
$ comb r git
$ comb g -FF git.lines_added
1
```

`refresh` prints nothing on success. A provider created purely with `put` has no Sources to recompute:

```shell-session
$ comb r deploy
error: deploy: nothing to refresh: deploy has no sources
```

## Check health: `comb check`

`comb check` (`comb c`) runs health checks and prints `[PASS]`, `[WARN]` or `[FAIL]` for each. With no subcommand it
runs all of them; name one to narrow it:

```shell-session
$ comb c daemon
Daemon
  [PASS] beachcomber 0.9.1 — pid 42062 — uptime 1m37s
  [PASS] socket   /tmp/beachcomber-501/sock
  [INFO] config   no config.toml
  [PASS] requests_total=308  in_flight=0  active_watchers=0  cache_entries=29
  [PASS] daemon responsive
  [PASS] in_flight=0
  [PASS] watch backend: native fs events
  [PASS] reaper: not armed (side daemon)
```

`comb c config` validates your configuration, and `comb c config --origins <key>` shows which file set a setting:

```shell-session
$ comb c config --origins daemon.providers.git.sources.diff.return
  KEY                                       SOURCE                                           VALUE
  daemon.providers.git.sources.diff.return  config(~/.config/beachcomber/defaults/git.toml)  {{ result | watch('.', '!.git') | poll('30s', 4) | failback('60s', 3) | budget('100ms') | nearest }}
```

It exits `0` when healthy, `1` on a warning and `2` on a failure. The other subjects (`providers`, `cache`, `watches`,
`timers`, …) are listed under [`comb c`](../reference/cli-commands.mdx#comb-check-c).

## Stop the daemon: `comb kill`

The daemon starts on the first `comb` command and stays resident unless `[daemon] idle_shutdown` is set. `comb kill` (`comb k`) stops it now, for
instance after upgrading comb; the next command starts a fresh one.

```shell-session
$ comb k
Daemon stopped (pid 42062).
$ comb k
Daemon is not running.
```

## Next

- [Built-in Providers](../providers/built-in-providers.mdx): every provider and field that ships out of the box.
- [CLI reference](../reference/cli-commands.mdx): every command, flag, and exit code.
