# beachcomber Roadmap

Open work and the current release target. What shipped in prior releases is in `CHANGELOG.md`; how things got fixed is git history.

> **Workflow:** Move items selected for the upcoming release under `### Target: <version>` (use `<major>.<minor>?.?` when the next version number is not decided yet) and tick them `[x]` as they are completed. **Do not delete ticked items before the release is cut** — both `CHANGELOG.md` and the ticked target section are used to write the end-user-facing release PR description (top-line changes + breaking changes). Clear the ticked items and advance the heading only *after* the release is complete.

---

### Target: 0.13

- [x] **Template randomness and rounding: `_.rand()`, `choice`, `floor`, `ceil`.** Randomness held still by the memo, and the two missing rounding filters.
- [x] **Run statistics: the `:stats` facet, `[daemon.stats]`, `RUN` column, and protocol `2.2`.** Per-layer run timings in memory, `slow_ms` warnings, opt-in batched SQLite history (`stats` store), `RUN` column in `comb status`/`inspect`, and `render_ms` in `comb get -v`.
- [x] **Recipes section (`website/docs/recipes/`, `examples/recipes/`).** 30 tested configurations with HTTP replay/record fixtures (`cargo xtask recipes`), CI website build check, and release-gating recipe run.
- [x] **`tools` version sources beyond `mise`, language share, opt-in freshness, and unified shape.** Polyglot (`mise`, `asdf`, `proto`) and language-specific version files before `PATH`; `tools.languages` (git `ls-files` share/dominant/extras); opt-in daily `tools.freshness` (`latest`, `outdated`, `eol`/`eol_past`/`eol_soon` with configurable `eol_warn_days`, naive OSV.dev `cve`); unified `tools.all` / `tools.count` / `tools.languages` with identical `{full, major, minor, patch}` across `version`/`latest`/`outdated`.
- [x] **`deps` provider (`defaults/deps.toml`, opt-in).** Project dependency outdated & CVE aggregator across `cargo`, `npm`, `python`, `go`, `ruby`, and `php`, exposing `deps.all`, `deps.count`, and `deps.prompt`.
- [x] **Per-host rate limiting, jitter, and `strict=false` for `_.url()`.** Daemon defaults in `[daemon.http]` (`rate`, `jitter`) and per-call `rate=`, `jitter=`, `strict=` kwargs on `_.url()`.
- [x] **Integrator guides: `comb` as a backend & progress bars / sparklines.** Two new pages under `website/docs/integrating/` covering app backend integration and `_.bar()` / `| persist('history')` / `_.history()` / `_.spark()`.
- [x] **Consistent provider field shapes (`battery`, `python`).** Renamed `battery.estimated_remaining_secs` → `time_remaining_estimated_secs`, `python.local_venv_name` → `venv_local_name`, and structured `python.version` as `{full, major, minor, patch}`.

---

## Next

- [ ] **Docker integration test containers & Hyperfine benchmarks.** Controlled environments for each integration target
      (oh-my-tmux, p10k, starship, etc.) with both stock and beachcomber-integrated configs. Enables reproducible
      Hyperfine before/after benchmarks (published to the website), perf tuning, and side-by-side demos for upstream
      adoption PRs.
- [ ] **`comb ui` / `combtop` — live TUI sister binary.** Essentially `comb status` with a live feed plus filter, sort,
      and explore controls (drill into nested objects, inspect lifecycle state and run stats, force refresh). Keep TUI
      dependencies out of `comb` itself: separate `comb-ui` binary, dispatched git-style (`comb ui` execs `comb-ui`
      from `PATH`). Related to `comb inspect` — that's the one-shot form, this is the live form.
- [ ] **CAAS — API binary & Docker image for infra stacks.** Ship `comb` as a network-facing service (e.g. a dedicated
      API binary + Docker image on `:2662`?) acting as a lightweight KV store with TTL options and automated data
      fetching — a middleware cache between apps and databases/services so apps don't have to manage polling,
      invalidation, or external fetches themselves.

---

### High Priority

- [ ] **Every documented claim has a test.** The docs-against-code walk is done (about thirty statements corrected in
      `0.11.0`; see `CHANGELOG.md` 0.11.0 → Docs). What it did not do: for each claim in `website/docs/reference/` and
      `website/docs/internals/`, name the test that asserts it, and add one where none does. Goal: the next 0.6.1-class
      docs-said-X / code-did-Y bug fails a test before a user finds it.
- [ ] **Sub-millisecond reads for non-shell callers.** Shell reads now use the shared per-user resolver (`comb init`,
      shipped in `0.11.0`). Follow-up: fast-path integrations for tmux, starship, and editors:
  - [ ] **tmux (0 ms on redraw):** Replace `#(comb ...)` polling with a long-lived `comb watch` subscriber pushing
        updates into tmux user options (`tmux set -gq @comb_...`) so `status-left`/`status-right` reads `#{@comb_...}`
        with zero forks.
  - [ ] **Editors (Neovim, etc., ~30–100 µs):** Direct in-process Unix socket reads (e.g. `vim.uv.new_pipe()` in Neovim
        or `libbeachcomber-ffi` / `sdks/lua`) instead of spawning `comb`.
  - [ ] **Starship (0 ms or <1 ms):** Either zero-fork `precmd` export (`comb init` populating `COMB_*` env vars in
        ~0.2 ms for Starship's `env_var` module), or a minimal C shim against the resolver socket to cut binary startup
        below 1 ms when a fork is unavoidable.

### General

- [ ] **Tiered compaction / downsampling rollups.** Built-in RRD-style multi-tier downsampling (e.g. minute → hourly →
      daily averages inside a single persist store) if composable pseudo-rollups via derived Sources / memoised
      templates ever prove insufficient.
- [ ] **Precompute a directory's values before the prompt asks.** (Measured with `.comb.toml`, release build: the first
      read in a new directory with a project file is 0.22 ms over the socket against 0.17 ms without one, and the same
      within noise through `comb get`; the project file adds no lag worth precomputing for.) Entering a directory with a
      project file, or one direnv binds an environment to, starts cold: the first prompt waits for every Source it reads
      to run. The daemon could warm them ahead of the read: when a project file is trusted or edited, and when direnv
      exports an environment for a directory (ingest it, and key the env-derived entries by `(path, that env)`), so `cd`
      lands on cache hits. This bends "a read of a missing value runs whatever provides it; nothing pre-computes",
      deliberately and for prompt latency; what it warms, and for how long, are the design.

### Additional Providers & Plugins

- [ ] **Additional data-store / query plugins (Redis, Prometheus, MongoDB/NoSQL, etc.).** Demand-driven: build as
      external/optional plugins following `_.sql()`'s boundary and guardrails (spec `2026-12-06-sql-plugin-design.md`)
      when requested.

### Project Quality

- [ ] **CI supply-chain hardening.** Rather than stripping core deps into a `comb-paranoid` build, harden the build
      pipeline: enforce `--locked` across all Cargo invocations, pin GitHub Actions to full commit SHAs, add
      `cargo-deny` (advisories, licenses, allowed sources), cache/vendor locked dependencies in CI, and configure
      release-age cooldowns on automated dependency updates.
- [ ] Publish the LuaRocks rock under a `navist` account (LuaRocks has no orgs) instead of `jhogendorn`; then point the
      website (`Hero.tsx`) and README links at `luarocks.org/modules/navist/libbeachcomber`.
