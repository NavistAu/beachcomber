# beachcomber

A daemon that caches shell environment state. macOS and Linux.

- Binary `comb`. Crates: `beachcomber` (workspace root), `libbeachcomber` (Rust client), `libbeachcomber-ffi` (C-ABI
  cdylib for the SDKs).
- Rust and `cargo-nextest` pinned in `mise.toml` (`mise install`); run cargo via `mise exec --` where it is not on
  PATH. `vendor/` is a gitignored local cache, not used by the build.
- Open work: `docs/roadmap.md`. Shipped: `CHANGELOG.md`. Also `docs/decisionlog/`, and in `website/docs/`:
  `internals/architecture.md`, `internals/performance.md`, `reference/protocol-reference.md` (wire protocol).

## Branches and releases

- `main` is the default branch and integration target (protected; requires green CI via PR).
- Release: open a PR to `main` with `cargo xtask set-version X.Y.Z` (every version touchpoint) + `CHANGELOG.md`; once
  merged on green CI, push a `release/vX.Y.Z` branch from `main` (`git push origin main:refs/heads/release/vX.Y.Z`).
  `release.yml` on push to `release/*` tags `vX.Y.Z` and publishes to all registries (incl. Homebrew).
- Checklist: `docs/releasing.md` (read in full; cutting a release covers all 7 steps end-to-end: prep PR → merge → push `release/vX.Y.Z` → monitor `release.yml` to green → verify publishes → groom `docs/roadmap.md`).
- Roadmap workflow (`docs/roadmap.md`): move items selected for the upcoming release under `### Target: <version>`
  (or `<major>.<minor>?.?` when undecided) and tick them `[x]` as completed. Never delete ticked target items before the
  release is cut — use both `CHANGELOG.md` and the ticked target section to write the end-user-facing release PR body
  (top-line changes + breaking changes), then clear the ticked items and advance the heading *after* the release completes.
- CI (`.github/workflows/ci.yml`) runs on pushes/PRs to `main` and `release/*`.

## Build and test

```sh
cargo build
cargo nextest run        # or `cargo t`; plain `cargo test` exits 2 at startup (ctor advisory) unless NEXTEST=1
cargo nextest run --lib  # unit tests only
cargo bench              # criterion (cache, protocol, providers, socket, throughput)
cargo clippy -- -D warnings
cargo fmt -- --check
```

- The whole suite should finish in about 10s: a slower run is a regression to find and fix, not to accommodate.
  `.config/nextest.toml`'s `global-timeout = "60s"` only stops a hang (the `ci` profile allows 10m).
- `uptime_provider_executes` needs an unsandboxed environment; CI runs
  `cargo nextest run --workspace -E 'not test(uptime_provider_executes)'`. Without `--workspace` only the root crate's
  tests run, not `libbeachcomber`'s.
- Watcher tests use `FsWatcher::new_polling` (works under sandboxes without FSEvents/inotify); production uses
  `FsWatcher::new`.
- Unit tests are `#[cfg(test)]` modules in `src/`. Integration tests are one binary per crate,
  `tests/suite/main.rs`, with a module per file.
- The exception: `tests/recipes/main.rs`, the recipes in `examples/recipes/` (one module each, steps in
  `test.toml`, HTTP replayed from `fixtures/http/`). It builds only with `--features test-hooks`, so the default run
  skips it; `cargo xtask recipes` runs it, `cargo xtask recipes record <slug>` re-records a public recipe.

## Architecture

Async tokio daemon on a Unix socket, one task per connection.

- `src/scheduler/` — poll timers, filesystem watching (notify), demand tracking, cache lifecycle (Active / Decay1-4 /
  Evicted; `src/scheduler/lifecycle.rs`), provider execution via `spawn_blocking` (providers are synchronous).
- `src/server.rs` — accept loop; `src/server/` has a module per op (`read`, `put`, `refresh`, `status`,
  `introspect`, `watch`) and `connection.rs` dispatches to them. `src/cache/` — DashMap keyed `"provider\0path"`.
- `src/protocol.rs` re-exports `libbeachcomber::protocol` (NDJSON `Request`/`Response`, shared with the C ABI and
  SDKs). `src/config.rs` — TOML, XDG paths, env files (`#[serde(default)]` throughout).
- `src/provider/` — the `Source` trait and `ConfigSource`, its one implementation: every provider is config
  (`defaults/<name>.toml` plus the user's), registered by `registry.rs`. Field values are `provider::Value`.
- `src/plugin/` — compiled-in `sys`, `git`, and read-only `sql` (`sql-sqlite`/`sql-postgres`/`sql-mysql`) plugins; `src/boundaries/library.rs` loads `.so`/`.dylib` C-ABI plugins via `libloading`.
- `src/secrets/` — scoped `[daemon.secrets]` backends (`env`, `file`, `shuhi`, `cmd`) for `_.secret()`.
- `src/persist.rs` — `PersistManager` managing named bundled-SQLite (`rusqlite`, WAL mode) stores (`[daemon.persist.stores.*]`, default `default` + `history` + `stats`; `records` table with `max_rows`/`max_age`/`dedupe`, keep-latest pruning, and auto-migration from legacy `puts.json`/`persisted_puts`). Also the stats writer: a bounded in-memory queue of run samples drained in batches by its own thread (`start_stats_writer`, final drain at shutdown), never SQLite on the run path; run timing is in `src/run.rs`, series in `src/stats.rs`.
- `src/cli/local_fast.rs` — client-local fast path evaluating pure-file Sources and pure client templates in-process without daemon IPC.
- `src/daemon/` — process lifecycle, watchdog on the scheduler heartbeat.
- Only actively queried keys poll at the base rate; idle keys decay with exponential backoff and are evicted.
- Adding a provider: `website/docs/internals/provider-development.md`.

## Protocol and config

- NDJSON over the socket, `{"op":"..."}` dispatch: `get`, `refresh`, `put`, `memo`, `history`, `watch`, `status`,
  `layers`, `introspect`, `hello`. Keys are `provider.field` or `provider:facet.field`. Responses
  `{"ok":true,"data":...,"age_ms":...}`, absent fields omitted. Wire contract:
  `website/docs/reference/protocol-reference.md`. A `put` writes the `:put` layer, which hides what it covers.
- Config `~/.config/beachcomber/config.toml` (+ `conf.d/`): `[daemon]` and `[client]`; Sources at
  `[daemon.providers.<p>.sources.<s>]`.
- Socket path: config override → `$BEACHCOMBER_SOCKET` → `/tmp/beachcomber-<uid>/sock` (SDKs skip the config step).
  `$TMPDIR` and `$XDG_RUNTIME_DIR` are not consulted.
- SDKs in `sdks/` (c, go, lua, node, php, python, ruby), each self-contained with its own tests, binding the
  `libbeachcomber` C ABI. Python, Ruby, C, PHP stdlib-only; Go vendors `purego`; Node takes `koffi` as an optional peer;
  Node, PHP and PUC-Lua have subprocess fallbacks.

## How comb behaves

- One tree, read at any depth: `comb get git` and `comb get git:cache` return that whole subtree. Hierarchical facet
  cascade: `:final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )`,
  with `:cache` and `:history` as read-only per-layer suffixes and macros under `:template._.macro.*`.
- Warm reads serve directly from memory by default (relying on watchers/polls for invalidation); pass `--fresh`
  (`fresh: true` on wire) for synchronous input/root/barrier validation.
- Nearer directory beats farther; globals (`~`) are defaults, never overrides. A Source's own setting beats its
  prototype's (`_`).
- Values merge per leaf up the directory chain to `~`.
- A read of a missing value runs whatever provides it (cold-miss path); nothing pre-computes.
- `null` means absent, never `""`.
