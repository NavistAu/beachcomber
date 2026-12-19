# beachcomber Roadmap

Open work and the current release target. What shipped in prior releases is in `CHANGELOG.md`; how things got fixed is git history.

> **Workflow:** Move items selected for the upcoming release under `### Target: <version>` (use `<major>.<minor>?.?` when the next version number is not decided yet) and tick them `[x]` as they are completed. **Do not delete ticked items before the release is cut** — both `CHANGELOG.md` and the ticked target section are used to write the end-user-facing release PR description (top-line changes + breaking changes). Clear the ticked items and advance the heading only *after* the release is complete.

---

### Target: 0.14.0

- [x] **CI supply-chain hardening.** Rather than stripping core deps into a `comb-paranoid` build, harden the build
      pipeline: enforce `--locked` across all Cargo invocations, pin GitHub Actions to full commit SHAs, add
      `cargo-deny` (advisories, licenses, allowed sources), cache/vendor locked dependencies in CI, and configure
      release-age cooldowns on automated dependency updates.
- [x] Publish the LuaRocks rock under a `navistau` account (LuaRocks has no orgs) instead of `jhogendorn`; point the
      website (`Hero.tsx`, Lua SDK docs), `release.yml`, and README links at `luarocks.org/modules/navistau/libbeachcomber`.
- [x] **PHP SDK (`sdks/php`, `navistau/libbeachcomber`).** Pure-PHP tiered client (`ext-ffi` binding to `libbeachcomber` + `comb` subprocess fallback for stock PHP-FPM) following `docs/sdk-api.md` and published to Packagist via a read-only `NavistAu/beachcomber-php` mirror repo. Spec: `docs/proposals/php-sdk.md`.
- [x] **Sub-millisecond reads for non-shell callers (tmux & Neovim plugins).** First-party TPM tmux plugin using long-lived `comb watch` subscribers (`@comb_*` user options, 0 ms redraws) and Neovim plugin entrypoint with LuaJIT FFI status module (`~30–100 µs`).
- [x] **Generated reference docs & drift prevention (`cargo xtask gen-docs --check`).** Replaced manual claim-by-claim tracking with `doc-export` + 42 generated MDX partials, 22 live-included `examples/integrations/` configs, static `/scripts/polyfill.sh`, and automated TOML/Jinja doc example tests.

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

- [ ] **Docker smoke-test containers for all SDKs.** Lightweight per-SDK containers (Python, Node, Go, Ruby, Lua, C, PHP — including `php-fpm` with `ffi.enable=preload` vs. stock subprocess fallback) to verify install-from-package and runtime library discovery in clean environments.
