---
sidebar_position: 2
title: Writing a Source
---

# Writing a Source

Every provider that `comb` ships is defined as configuration in `defaults/<name>.toml`, using the same format a user writes. Any line of a shipped provider can be overridden in `config.toml` or `conf.d/`. To add a provider, write a Source; for logic that Jinja cannot express, call a plugin (§8).

---

## 1. The model

### Three layers

- **Provider** — a namespace addressed by `comb get <name>.<field>`. It holds one or more Sources and is configured under `[daemon.providers.<name>]`.
- **Source** — the unit of execution, with one schedule, one lifecycle, and one set of fields. It is configured under `[daemon.providers.<name>.sources.<source>]`.
- **Field** — a value belonging to one Source, unless the provider's `data` or `result.<field>` merges or adds fields across Sources.

A Source is defined by up to four Jinja lines:

| line | says | sees |
|---|---|---|
| `root` | Directory an instance answers for (omitted: one instance at `~`) | `env`, `_` |
| `data` | Body rendered on a blocking thread with `root` as cwd (may run commands) | `env`, `comb`, `sources`, `daemon`, `_`, and each provider by plain name (stored value, same as `comb.<p>`) |
| `result` | Fields as per-field lines (`result.<field>`) or one object for the node | `data`, `comb`, `_` |
| `return` | Schedule decorators: `poll`, `watch`, `failback`, `budget`, `timeout`, `nearest` | — |

How execution outcomes are stored:

- **Errors:** A failing `data` or `result` line is a failure. Nothing is written to cache and the scheduler counts it toward `failback`.
- **Empty results:** A `result` that renders nothing is a valid result. It replaces the instance's previous record so a Source never leaves stale values behind.
- **Absent fields:** A field line that renders nothing omits that field (`null` means absent, never `""`).

How **`root`** selects the instance that answers for a directory:

- Project-scoped Sources (`git`, `mise`, `direnv`, `asdf`, `terraform`, `python`) walk upward to a marker and render that directory, or render nothing when no marker is found.
- A Source with no `root` line has a single global instance at `~`.
- Returning `$HOME` explicitly resolves to the instance at `~`, which is distinct from finding no root (see Cascade vs Nearest below).
- A `root` line that fails with an error fails the read outright; it never falls back to the instance at `~`.

A Source's instances combine in one of two ways, controlled by `| nearest` on its `return` line:

- **Cascade (default).** Reading `p.<key>` from directory `D` checks the nearest instance first (`R1 = root(D)`). If the key is missing there, it walks to `root(parent(R1))` and repeats until it reaches `~` (never past `~`); finding no root continues to `~`. A namespace read merges every instance along the chain, with nearer instances winning per leaf. This lets `asdf` use a single Source: inside a project `asdf.node` comes from the project's `.tool-versions`, while `asdf.go` falls back to `~/.tool-versions`.
- **Nearest.** Only the instance returned by `root(D)` answers. Missing keys remain absent without walking upward. If no root is found, no instance runs and `~` is not used as a fallback (finding `$HOME` itself still selects the instance at `~`). This is how `git` works: inside a nested repository `git.branch_parent` comes from the inner repository or is absent (never the superproject's), and directories outside any repository have no git values.

Choose `nearest` when the instance represents *the environment you are in* (`git`, `direnv`, a Python venv, a terraform root, `mise` overrides). Keep `cascade` when instances act as layered settings (such as `asdf`'s `.tool-versions`). A rootless Source always has its single instance at `~`. Records written by `put` and `config:` seeds always merge up the directory chain regardless of Source mode.

Each instance's lifecycle key is `(provider, root, source)` (with no root for the instance at `~`). Its schedule registers on first demand, never at config load. Relative `watch` paths resolve under the instance's root, while absolute paths are watched regardless of root. Declaring a relative `watch` on a rootless Source is a load error because there is no directory to resolve it against.

---

## 2. Writing one

### 2.1 Decide on Sources

Answer these questions for each group of fields. Separate groups with different answers into distinct Sources so an expensive field does not slow down a cheap one:

1. How do these fields change? (a file, a timer, or both)
2. Does it have a root? (no root: one instance at `~`; with a root: one instance per project root, either cascading or `nearest`)
3. What can it read from disk instead of spawning a command?

| Signal | Root | `return` |
|---|---|---|
| File changes only | with or without | `watch(...)` |
| Timer only | with or without | `poll(...)` |
| File changes + safety timer | with or without | `watch(...) \| poll(...)` |
| A file outside any project | none | `watch('/absolute/path')` |

A Source with `watch` and no `poll` runs on first demand and again only when a watched path changes. Like every Source, it decays once nothing reads it (after the default Active window of `60s × 12`, or 12 minutes) and drops its watches; the next read runs it again. There is no "run once" mode: the shipped `hostname`, `user`, and `uname` Sources poll every 10 minutes, 10 minutes, and 1 hour while read so a renamed machine is picked up.

### 2.2 Write the file

For example, in `~/.config/beachcomber/conf.d/docker.toml`, read the current Docker context directly from Docker's config file with no subprocess:

```toml
[daemon.providers.dockercontext.sources.config]
# No root: one instance, at ~, so only absolute paths can be watched.
data = "{{ '~/.docker/config.json' | read | fromjson }}"
result.name = "{{ (data.currentContext or 'default') if data is not none }}"
return = "{{ result | watch('~/.docker/config.json') | failback('60s', 3) }}"
```

A missing file reads as undefined and every line over it renders nothing, so without a Docker config file the Source reports nothing (which is not a failure).

### 2.3 Use it

```bash
comb get dockercontext.name
comb check config      # lints every line, and names the file that set it
```

Edits under `providers` reload in place. Read the shipped files in `defaults/` for real-world patterns: `defaults/python.toml` shows `root` and `data` logic, `defaults/hostname.toml` shows a single plugin call, and `defaults/git.toml` shows a full multi-Source provider.

### 2.4 Worked example: git

`git` is defined in `defaults/git.toml` as six Sources with different invalidation strategies, sharing one `root` line in their `_` prototype. All six call the compiled-in `git` plugin (§8):

```
git.head    → watch .git/HEAD, `_.plugin('git', 'head', root)`, no subprocess
              fields: branch, detached

git.refs    → watch what the refs, the stash and an operation in progress live in, `_.plugin('git', 'refs', root)`
              fields: commit, tag, state, state_step, state_total,
                      stash, last_commit_timestamp, commit_summary, push_ahead, push_behind

git.diff    → poll 30s, `_.plugin('git', 'diff', root)`
              fields: lines_added, lines_removed, lines_staged_added, lines_staged_removed

git.branches → watch the refs, `_.plugin('git', 'branches', root)`
git.lineage → watch the refs, `_.plugin('git', 'lineage', root)`
              fields: branch_parent, lines_added_parent, lines_removed_parent,
                      branch_default, lines_added_default, lines_removed_default

git.status  → watch the index and the refs + poll 60s, `_.plugin('git', 'status', root)`
              fields: upstream, ahead, behind, staged, unstaged, untracked, conflicted, dirty
```

Splitting `git` this way ensures a read waits only for what it asked for and a filesystem event runs only what could have changed: `git add` triggers `status` and `diff`, while reading `git.branch` waits for neither. Because `git status` reports both upstream info and file counts in one invocation, a single Source holds both so an event runs it once.

Consumers still query `comb get git.branch .`; the registry's `field → source` map routes the query to the `head` Source automatically.

---

## 3. Data providers and template-backed namespaces

Some providers serve raw data sets that clients consume through templates, separating two concerns:

- **Data provider** — a daemon provider that caches all variants of an environment-selected source, named after the data it holds (for example, `aws_profiles`, `gcloud_configs`). Each field is a variant keyed by name whose value is an object of per-variant fields. The daemon caches the full set regardless of any shell selector.
- **Consumer namespace** — a `[client.providers.<ns>] template.*` table shipped in `defaults/<ns>.toml` that presents the user-facing namespace (for example, `aws`, `gcloud`). Its templates index the data provider via `comb.<data_provider>[<selector>].<field>`; the daemon serves the templates as data and the client renders them with the caller's environment.

```
# data provider: daemon-side, env-blind
aws_profiles.default  → Object{ region: "us-east-1" }
aws_profiles.staging  → Object{ region: "us-west-2" }

# consumer namespace: templates in defaults/aws.toml, rendered by the client
[client.providers.aws]
template.profile = "{{ env.AWS_PROFILE or env.AWS_VAULT or env.AWS_DEFAULT_PROFILE or 'default' }}"
template.region = "{{ env.AWS_REGION or env.AWS_DEFAULT_REGION
              or comb.aws_profiles[ env.AWS_PROFILE or env.AWS_VAULT
                                     or env.AWS_DEFAULT_PROFILE or 'default' ].region }}"
```

`comb get aws_profiles` returns the raw dump, whereas `comb get aws` renders the consumer templates. The daemon never reads `$AWS_PROFILE`.

### The `comb.*` reference convention

Inside value expressions, `comb.<provider>.<field>` addresses the **raw cached value**, bypassing any field template. By contrast, `<provider>.<field>` evaluates that field's template expression (recursively, with cycle detection).

Because a template at a cached field's path wins on read, `comb.*` lets a template override a same-named cached value without a cycle:

```
# defaults/terraform.toml: the template at terraform.workspace overrides the cached workspace without a cycle
[client.providers.terraform]
template.workspace = "{{ env.TF_WORKSPACE or comb.terraform.workspace }}"
```

Here `comb.terraform.workspace` is the stored value and `terraform.workspace` is the resolved field — no self-reference and no rename required.

---

## 4. What a read checks

By default, warm reads serve a Source's stored record directly from memory while it is within its poll lifetime, relying on background file watchers and poll timers for invalidation. When `--fresh` (`-F`) is passed, the read synchronously validates the record's **stat inputs** (one `stat(2)` per input on the request task) and any tree-watch `Barrier` before answering. If any input changed since the run stamped it, the Source re-executes and the read waits up to the Source's budget for the new value. Because each run stamps its inputs immediately before reading them, a concurrent modification during execution fails the next `--fresh` check rather than returning a stale answer.

A record's inputs are the paths declared by `watch(...)` (relative paths joined to the instance's root, absolute paths as written, and single-component paths under `$HOME` for the `~` instance) plus the files read by the Source's `data` and `result` lines. Computed paths (such as a linked worktree's `HEAD` or a file named by `env.AWS_CONFIG_FILE`) are tracked automatically without explicit `watch(...)` declarations. A poll-only Source that reads no files has no stat inputs and is validated by lifetime alone.

| item | what it tracks |
|---|---|
| `p \| read`, `p \| stat`, `p \| realpath` | The target path itself. |
| `_.lup(name)` | Every `<dir>/<name>` path probed during the upward walk (plus `<dir>/.git` when `git=true`). |
| `pattern \| glob` | Each listed directory as a node, plus any literal component that was missing or matched at the end. |

Two subtleties of `_.lup` and `glob` tracking:

- **`_.lup(name)`:** Probed misses are tracked too, so creating `name` in a nearer directory triggers invalidation. A hit invalidates when the path disappears or changes file type, not when entries inside a matched directory change. Chaining `_.lup('x') | read` also tracks the file's contents via `read`.
- **`pattern | glob`:** Adding, removing, or renaming an entry in a listed directory invalidates the record; intermediate directories merely traversed on the way are not tracked.

```toml
[daemon.providers.flag.sources.s]
root   = "{{ _.lup('.flagroot') | dirname }}"
# checked: every state.json probe, and the one read
data   = "{{ _.lup('state.json') | read }}"
result.v = "{{ data }}"
# no watch() needed for a read to see a rewrite
return = "{{ result | poll('10m') }}"
```

Tracking limits and boundaries:

- **64-file cap:** The first 64 files a run reads are checked on `--fresh` reads. If a run reads more, the daemon logs once per Source (`flag.s: 150 files read; the first 64 are checked on read`) and changes to later files wait for a watch or poll.
- **Subprocesses and external plugins:** Files read inside an `_.exec()` subprocess or an external shared library are not tracked automatically. Declare them with `watch(...)`, `stat` them in a Source line, or rely on polling. Compiled-in plugins record their own reads (§8).
- **Root walks:** A `root` line's walk is not a record input; resolved roots are cached per directory by the registry (see [Root caching](#5-the-schedule)).
- **Background watches vs read checks:** `watch(...)` paths are watched in the background to keep records warm before anyone reads them; files read by Jinja lines are checked on `--fresh` reads only.

How stamps work:

- **File stamps:** A stamp records `dev`, `ino`, size, nanosecond mtime, and file kind (following symlinks), plus the link's own inode and mtime for symlinks. An absent path has its own stamp, so creating an input invalidates the record. A path that cannot be stat'd (`EACCES`) is treated as unknown and keeps the record.
- **Directory nodes:** A directory is tracked by its own mtime. Creating, removing, or renaming an entry directly in that directory invalidates the record (for example, `git` updates `HEAD` and `index` by renaming a lockfile in `.git/`), while deeper changes are left to background watches.
- **Network and FUSE mounts:** Paths on NFS, SMB, AFP, FUSE, or unrecognized mounts are never stat'd on read because `stat` can hang and attribute caches can be stale. Records with inputs on these mounts are checked by lifetime only, and the daemon logs one warning per mount.
- **Racy stamps:** A stamp taken within the mount's timestamp resolution of the file's mtime (and at least 10 ms) cannot distinguish a same-size in-place write during that window. The first `--fresh` read after the window closes treats the record as invalid and re-runs the Source.

Name only files the Source actually reads: watching a noisy path causes unnecessary runs. For example, `watch('.git')` tracks `.git` as a directory input whose mtime changes whenever any git command creates a lockfile, triggering a rerun on the next `--fresh` read. Instead, name the specific paths read — `watch('.git/HEAD', '.git/refs')` matches by whole path components, so `.git/HEAD.lock` wakes nothing, `.git/refs/heads/main` wakes it, and only `.git/HEAD` and `.git/refs` are stat'd on read.

If a `--fresh` read detects an input change while an older run is already in flight (having stamped inputs before the change), it does not wait on that run. A replacement run starts immediately, waiters follow the new run, and the superseded run's output is discarded.

Each record's validity hash is exposed as `hash` on its `:cache` facet (for example, `comb get git:cache.branch`), formatted as 16 lowercase hex digits written exclusively by the daemon.

---

## 5. The schedule

A Source's `return` line selects one of three strategies:

| Signals available | Line |
|---|---|
| Timer only, no watchable file | `poll(interval, count)` |
| Filesystem events only, no poll needed | `watch(paths...)` |
| Filesystem events + safety backstop timer | `watch(paths...) \| poll(interval, count)` |

**`poll(interval, count)`** runs the Source on a timer. The instance stays `Active` for `count` polls (`interval × count`) after its last read. Use `poll` when no file reliably reflects state changes:

```toml
return = "{{ result | poll('30s', 4) }}"      # battery level: no file to watch reliably
```

**`watch(paths...)`** runs the Source when a watched path changes:

- **Path resolution:** Relative paths are watched under the instance's root (rooted Sources only). Absolute and `~` paths are watched directly regardless of root.
- **Constant arguments:** `watch(...)` accepts constant path strings. Dynamically computed paths are checked on `--fresh` reads (§4) rather than watched.
- **Tree watches (`'.'`):** Passing `.` watches the directory tree below the instance's root (rooted Sources only), and each `!name` argument excludes any path with that component — for example, `watch('.', '!.git')` watches a repository's working tree.
- **Lazy invalidation for tree watches:** Changes under a tree watch do not trigger background runs. Instead, they mark the record invalid so the next read re-runs the Source, avoiding wasted work on unread build output. While the instance is not `Active`, its tree is not watched and the next read always runs the Source.

```toml
# those paths and anything below them, per repository
return = "{{ result | watch('.git/HEAD', '.git/refs') | nearest }}"
```

There is no automatic poll fallback for `watch`. If a watch cannot be registered at runtime, the scheduler logs a warning and the Source serves its last cached value. When a safety backstop is needed, combine `watch` and `poll` as `git.status` does:

```toml
return = '''{{ result
  | watch('.git/index', '.git/refs')
  | poll('60s', 2)
  | failback('30s', 3)
  | nearest }}'''
```

A `return` line replaces the inherited `return` line whole — including `| nearest`, so retuning a `nearest` Source must repeat `| nearest` or it reverts to `cascade`. Any `failback`, `budget`, or `timeout` omitted from `return` uses the engine defaults (`failback('1s', 3)`, `[daemon] budget`, `[daemon] timeout`). A Source with no `return` line inherits from its nearest `_` prototype (the abstract Source in `defaults/00-comb.toml` sets `poll('60s', 12) | failback('1s', 3)`). Use `| super` to extend the prototype's `return` line instead of replacing it.

To retune a shipped Source, override its `return` line (or any other line) in a later config layer:

```toml
[daemon.providers.git.sources.status]
return = '''{{ result
  | watch('.git/index')
  | poll('120s', 6)
  | failback('2s', 5)
  | nearest }}'''
```

Three additional mechanisms a Source can rely on:

- **Prototypes.** A table named `_` (`[daemon.providers.<p>.sources._]` for one provider's Sources, or `[daemon.providers._.sources._]` for all providers) supplies defaults. A Source's own `root`, `data`, `result`, or `return` line overrides the prototype whole; omitted lines inherit from the nearest `_`; and `| super` on `return` extends the prototype's line.
- **The engine.** `data` can call `exec`, `url`, `plugin`, `read`, `stat`, `lup`, `fromjson`, `fromini`, `merge`, `map` over objects, `pluck`, `dirname`, and `tojson` (see the [Template Library](../reference/template-library.mdx) and [Configuration Reference](../reference/configuration-reference.mdx#daemonproviderspsourcess)). Because `_.exec(...)` runs under `sh -c`, shell variables like `$BAR` inside the command string are invisible to the engine and to `cache()` hashes — prefer `_.exec('cmd ' ~ env.bar)`.
- **Calling another Source.** `sources.<s>()` reads a sibling Source's stored record, and `daemon.providers.<q>.sources.<s>()` reads any provider's Source. If the callee has nothing stored, it runs once inline for the read or refresh that needs it (a cold call). Static call cycles are a load error. Called Sources stay warm and decay with their callers, and a caller's record is invalidated whenever a callee's input changes or the callee stores a newer value.

To disable a provider, set `[daemon.providers.<p>] enabled = false`: none of its Sources run, reads miss without template evaluation, and existing `put` values remain readable. Edits under `providers` reload in place; only bare `[daemon]` and `[client]` keys restart the daemon.

**Root caching.** The directory resolved by a `root` line is cached per requested directory so `root` does not re-execute on every query. Each cached entry records `stat` stamps for the directories walked from the requested path up to the resolved root (or up to `$HOME` / `/` when no root was found). Under `--fresh`, the read validates those directory stamps (one `stat` per directory) so creating or removing a marker file is detected immediately; default warm reads skip per-read `stat`s and rely on eviction or `--fresh`. Changes invisible to directory mtimes (such as file contents read by a command inside `root`) take effect once the instance decays and is evicted. A failing `root` line caches its error for a few seconds rather than re-running on every request.

### Cache lifecycle

For the full decay model (state machine, step durations, and reinstatement rules), see [Architecture §5](./architecture.md#5-demand-driven-cache-lifecycle). A Source holds filesystem watches only while `Active`: entering decay drops its watches, and the next read reinstates the instance and re-registers them (with `--fresh` synchronously stat-checking inputs while watches are absent; see §4).

**Decay depth and watch TTL are data.** After the Active window expires, an entry steps through its configured `decay` steps (`4` by default, with step `n` lasting `lifespan × 2^n`) before eviction. Decay depth can be set with `comb put` like any other value: `comb put '<provider>:cache._.decay' 6` for one provider, or `comb put '*:cache._.decay' 3` for all providers (use `--path` to scope to a directory subtree). The nearest prototype wins, and each lifecycle fixes its depth and watch TTL at registration time. Run `comb get <provider>:cache.<field>` to inspect the `poll`, `watch`, and `decay` values an entry registered with. A watch-only Source uses `[daemon.providers.<p>.cache._] watch.ttl` (`12m` by default) as its Active window before entering decay and releasing its kernel watches.

---

## 6. Performance

Sources execute on tokio's blocking thread pool. A slow Source delays cache freshness but does not block the scheduler loop. Even so, keep Sources fast — see the tier list from [Performance](./performance.md#provider-execution-time-tiers):

| Tier | Time | Providers | Method |
|---|---|---|---|
| Direct read / syscall | ~90–170 µs | `hostname`, `user`, `load`, `uptime`, `gcloud_configs` | File read or `sys` plugin call; no subprocess |
| Single subprocess | 3–12 ms | `network`, `battery` | One subprocess spawned inside `sys` |
| CLI commands | 10–50 ms | `mise`, `direnv` (with binary), `_.exec()` Sources | Multiple spawns or an interpreted CLI |
| Repository queries | 16–64 ms per Source | `git` (`status`, `diff`, `lineage`, `refs`) | One `git` subprocess per fact via plugin (`head` spawns none) |

**Rule 1: Never run a process when you can read a file.**

Spawning a process costs at least 2–6 ms, whereas reading a file costs microseconds. Before reaching for `_.exec()`, check whether the tool writes its state to a file you can parse:

```toml
# Bad: a process for a value that is on disk
data = "{{ _.exec('gcloud config get-value project') }}"
# Good: read the file the tool reads
data = "{{ '~/.config/gcloud/configurations/config_default' | read | fromini }}"
```

Real examples from [Performance](./performance.md):

- `gcloud`: reading `~/.config/gcloud/properties` instead of spawning the Python CLI — 500 ms to 1 µs (~500,000x).
- `git` stash: reading `.git/logs/refs/stash` instead of `git stash list` — 5 ms to 1 µs.
- `git` `head`: reading `<gitdir>/HEAD` in the plugin, so `git.branch` spawns no process at all.

**Rule 2: If you must run a process, run as few as you can.** `git.status` runs one `git status` command and lives in its own Source so reading `git.dirty` never pays for `git.lines_added`.

**Rule 3: Match poll intervals to execution cost.** A Source polling every 5 seconds and taking 50 ms per run consumes 1% of a blocking thread slot continuously:

- Microseconds: 5–10 s is safe.
- Milliseconds: 30 s minimum.
- Slow (>10 ms): 60 s minimum, or use `watch` instead.

**Rule 4: Keep plugin symbols reentrant.** External shared libraries are serialized so only one thread enters a library at a time. Compiled-in plugins take no lock, so their symbols must be reentrant and keep no mutable state between calls.

See [Performance](./performance.md) for the full performance profile, benchmark commands, and regression checklist.

---

## 7. Testing

Shipped provider files are tested end-to-end under `tests/suite/shipped/<namespace>.rs` (wired through `tests/suite/shipped/mod.rs`), using three harnesses:

- **`scenario()`** — runs an in-process daemon against a temporary `HOME` and `XDG_CONFIG_HOME`, writing managed defaults just like `comb daemon`.
- **`served(vars, conf)`** — runs the shipped registry behind a server with an idle scheduler (no background refreshes), verifying that reads detect file changes directly.
- **`with_shipped_defaults().source(p, s).execute(dir)`** — executes a single Source directly without a daemon or socket.

```rust
#[test]
fn terraform_answers_nothing_outside_a_project() {
    let s = scenario();
    assert_eq!(s.get("terraform.workspace", &s.project), None);
}
```

Populate the scenario's directory with the files the Source expects (for example, a repository via `GitRepoFixture`, a `.tool-versions`, or a `pyvenv.cfg`), query it, and assert on the returned JSON. For machine-dependent values (such as hostname or load), assert on shape and types. When an external tool may be absent in CI, place a stand-in binary on the isolated `PATH` via `TestDaemon::spawn_with_tools`.

Compiled-in plugins are unit tested alongside their implementation in `src/plugin/`: test parsers against canned output through a seam such as `GitExecutor` so tests spawn no subprocesses. Daemon tests that need a custom Source (such as a gated mock or counter) implement the `Source` trait and register it with `ProviderRegistry::register_sources`, gated behind `cfg(test)` and the `test-helpers` feature.

### Platform differences

Some system facts differ across operating systems. The shipped `battery` and `network` providers illustrate the pattern: each uses a single Source with no platform branch in TOML, calling a `sys` symbol that hides the OS difference. `src/plugin/sys/mod.rs` holds shared code and dispatches to `sys/macos.rs` or `sys/linux.rs` through a single `#[cfg]` alias, with platform modules exposing `pub(super)` functions.

Keep text parsers pure in `sys/parse.rs` and compile them under `#[cfg(any(target_os = "...", test))]` so Linux parsers are tested on macOS and vice versa. Gate only live-system calls with `#[cfg(target_os = "...")]`.

---

## 8. Plugins

A plugin is a shared library (`.so` on Linux, `.dylib` on macOS) that a Source's `data` line calls via `_.plugin(name, symbol, args...)`. Plugins avoid the per-run process spawn of `_.exec()` and can be written in any language that exports C symbols. A plugin is just a function, not a provider: the surrounding Source still declares the fields, schedule, and root.

### Calling a plugin

```toml
[daemon.providers.hello.sources.main]
data = "{{ _.plugin('hello', 'greet', 'world') }}"
result.greeting = "{{ data }}"
```

`_.plugin(name, symbol, args...)` invokes `symbol` in library `name` with `args` and returns the parsed JSON result (a map, list, string, number, boolean, or `null`). The call blocks the Source's run until the library returns.

- **Library lookup by name:** A `name` without `/` resolves to `lib<name>.dylib` (macOS) or `lib<name>.so` (Linux) across the directories in `[daemon.plugin] path` in order; the first match wins. If the file is not found, the call fails with an error naming the file and searched directories (for example, `_.plugin(): libhello.so not found on [daemon.plugin] path (/home/me/.config/beachcomber/plugins)`).
- **Explicit library paths:** A `name` containing `/` is treated as an explicit path — either absolute or starting with `~/` (expanded from the daemon's `HOME`). Relative paths are an error.
- **Caching and lifetime:** A library loads on the first call that names it and remains loaded for the lifetime of the daemon. Once loaded, a name stays bound to that library even if another file appears earlier on `path`; a name first used after a rebuild loads the new file. Restart the daemon to reload already-loaded libraries. Names that resolve to the same file (via symlinks or hard links) share one loaded library.

```toml
[daemon.plugin]
path = ["~/.local/lib/beachcomber", "/opt/beachcomber/plugins"]
```

`path` is a list of directories (absolute or starting with `~/`), defaulting to `["<config dir>/plugins"]` (`~/.config/beachcomber/plugins`). Setting `path` in a later config file replaces the earlier list whole. Any key other than `path`, or a `path` that is not a list of directory strings, is a config error. Changing `[daemon.plugin]` restarts the daemon.

### The C ABI

Every plugin symbol uses the same C function signature:

```c
const char* symbol(const char* input);
```

- `input` is a NUL-terminated JSON array containing the call arguments (for example, `_.plugin('hello', 'greet', 'world', 3)` passes `["world",3]`).
- The return value is a NUL-terminated UTF-8 JSON value **owned by the library** and valid until the next call into the same library. Because the daemon copies the result before making another call and serializes calls per library, a static or thread-local buffer is sufficient and no free function is needed.
- Returning `NULL` signals failure (`_.plugin(): <symbol> in <name>: returned NULL`). Missing symbols, invalid UTF-8, and invalid JSON each produce distinct error messages.
- The function **must not unwind.** A panic or C++ exception escaping an `extern "C"` boundary aborts the daemon. In Rust, wrap the body in `std::panic::catch_unwind` and return `NULL` on panic.
- Calls may arrive from any blocking worker thread (one at a time per library); do not rely on thread-local state persisting across calls.

### Example: a minimal C plugin

```c
#include <stdio.h>

// _.plugin('hello', 'greet', 'world')  ->  "hello, world"
static char out[256];

const char* greet(const char* input) {
    char name[128];
    // input is ["world"]; a real plugin parses it with a JSON library
    if (sscanf(input, "[\"%127[^\"]\"]", name) != 1) return NULL;
    snprintf(out, sizeof out, "\"hello, %s\"", name);
    return out;
}
```

Compile with `cc -shared -fPIC -o libhello.so hello.c` (Linux) or `cc -shared -o libhello.dylib hello.c` (macOS) and place the library in `~/.config/beachcomber/plugins/`. With the Source above, `comb get hello.greeting` prints `hello, world`.

Use plugins when `_.exec()` is too expensive or the logic does not belong in the daemon binary (such as compiled parsers, vendor SDKs, or local socket protocols). Plugins run inside the daemon process with its full permissions, so place only trusted libraries on `[daemon.plugin] path`.

### `sys`: the plugin compiled in

OS-level facts are provided by a compiled-in plugin named `sys`, called identically to an external plugin:

```toml
[daemon.providers.box.sources.load]
data = "{{ _.plugin('sys', 'loadavg') }}"
result.one = "{{ data.one }}"
return = "{{ result | poll('10s') }}"
```

`sys` uses the same C ABI (`const char* symbol(const char* input)`, JSON in and out, `NULL` on failure) backed by an in-binary symbol table instead of `dlsym`. Every symbol takes no arguments, returns a JSON object, and omits unavailable fields rather than returning `""`.

| symbol | answers | from |
|---|---|---|
| `hostname` | `{name, short}` | `gethostname`; `short` is the first label |
| `loadavg` | `{one, five, fifteen}` | `getloadavg` |
| `uname` | `{sysname, release, version, machine}` | `uname` |
| `uptime` | `{seconds}` | macOS `sysctl KERN_BOOTTIME`; Linux `/proc/uptime` |
| `user` | `{name, uid}` | `getuid`, `getpwuid_r`; `name` omitted if uid has no entry |
| `network` | `{interface, ip, ipv6, vpn_active, vpn_name, ssid, online}` | `getifaddrs`; OS default interface and Wi-Fi SSID tools (see below) |
| `battery` | `{percent, charging, status, time_remaining_secs}` (+ `status_raw` on Linux; `{}` if absent) | macOS `pmset -g batt`; Linux sysfs (`capacity`, `status`, time/rate) |

Platform-specific details for `network` and `battery`:

- **`network`:** Selects an `en*` interface on macOS and the default-route interface from `/proc/net/route` on Linux. Reads SSID from `airport` on macOS (absent on macOS 14.4+, where `airport` was removed) and from `nmcli`, falling back to `iw`, on Linux.
- **`battery`:** On Linux, `time_remaining_secs` is read from `time_to_empty_now` or `time_to_full_now` in sysfs, falling back to energy or charge divided by rate.

The name `sys` is reserved: `_.plugin('sys', …)` never searches `[daemon.plugin] path`, and `comb check config` warns if a `libsys.dylib` or `libsys.so` exists there. Calling an unknown symbol fails with `_.plugin(): <symbol> in sys: symbol not found`, and passing arguments returns `NULL`.

The shipped `hostname`, `user`, `uname`, `load`, `uptime`, `battery`, and `network` providers are config Sources in `defaults/<name>.toml` calling these symbols; override any line in `config.toml` or `conf.d/`.

### `git`: the plugin compiled in for repositories

`git` is the second compiled-in plugin, sharing the same symbol-table dispatch as `sys`. Git commands require a controlled environment, tolerance for commands that fail in healthy repositories, and branching logic for `lineage`, so implementing them in a plugin avoids spawning a shell on every refresh. Each symbol takes one argument — the worktree root — and returns a JSON object, omitting missing fields (never `""`) and returning `{}` for a directory that is not a worktree root.

| symbol | answers | runs |
|---|---|---|
| `head` | `{branch, detached}` | none |
| `refs` | `{stash, state, state_step, state_total, commit, last_commit_timestamp, commit_summary, tag, push_ahead, push_behind}` | `git log -1`, `describe`, `config --list` in parallel; `rev-parse` and `rev-list` when a push remote exists |
| `diff` | `{lines_added, lines_removed, lines_staged_added, lines_staged_removed}` | `git diff --numstat` and `diff --cached --numstat` in parallel |
| `branches` | `{branch_parent, branch_default}` | `rev-parse` for any branch without a loose ref |
| `lineage` | `{lines_added_parent, lines_removed_parent, lines_added_default, lines_removed_default}` | `git merge-base`, `diff --numstat` once per pair of commits; `rev-parse` when no loose ref exists |
| `status` | `{upstream, ahead, behind, staged, unstaged, untracked, conflicted, dirty}` | `git status` |

Every git subprocess runs with `GIT_OPTIONAL_LOCKS=0` (so `git status` never rewrites the index its Source watches), `GIT_TERMINAL_PROMPT=0` and askpass guards, and with `GIT_DIR`, `GIT_COMMON_DIR`, and `GIT_WORK_TREE` removed. This environment is defined once in `src/boundaries/git.rs` so no Source can forget it. A symbol returns `NULL` on failure (for example, if `git status` fails where required, or if arguments are not a single string).

Like `sys`, `git` is reserved: `_.plugin('git', …)` never searches `[daemon.plugin] path`, and `comb check config` warns if a `libgit.dylib` or `libgit.so` exists there.

How `defaults/git.toml` integrates with the plugin:

- **Six shipped Sources:** `defaults/git.toml` defines one Source per symbol above. Each `data` line locates its directory with `_.lup('.git', root=true) | dirname`, which hits immediately because `data` runs in the instance's root.
- **Automatic input tracking:** Each compiled-in `git` symbol stamps and records every file it reads before reading it (`HEAD`, `packed-refs`, the branch's loose ref, plus symbol-specific files such as the index, upstream ref, default branch ref, tags, stash log, and in-progress operation state files). This lets `--fresh` reads validate the exact files read, including in linked worktrees.
- **External plugins and overrides:** External shared-library plugins do not participate in automatic tracking — their Sources must declare or `stat` their dependencies in their own lines. Users can override any line of `defaults/git.toml`, though not the compiled-in symbol implementations themselves.
