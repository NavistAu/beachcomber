# beachcomber Roadmap

Open work and the current release target. What shipped in prior releases is in `CHANGELOG.md`; how things got fixed is
git history.

> **Workflow:** Move items selected for the upcoming release under `### Target: <version>` (use `<major>.<minor>?.?`
> when the next version number is not decided yet) and tick them `[x]` as they are completed. **Do not delete ticked
> items before the release is cut** — both `CHANGELOG.md` and the ticked target section are used to write the
> end-user-facing release PR description (top-line changes + breaking changes). Clear the ticked items and advance the
> heading only _after_ the release is complete.

---

### Target: 0.15.0

- [x] **`comb ui` / `combtop` — live TUI sister binary.** Essentially `comb status` with a live feed plus filter, sort,
      and explore controls (drill into nested objects, inspect lifecycle state and run stats, force refresh, 3-view `v`
      cycle, adaptive theme surfaces, and native trust review modal). Keep TUI dependencies out of `comb` itself:
      separate `comb-ui` binary (`comb-ui/` crate, backed by protocol `2.3` passive `events` stream and `passive: true`
      `get`).
- [x] **`comb ditty` & git-style external command dispatch.** Separate `comb-ditty` sister binary shipped alongside
      `comb` for pulling community and custom ditties (configs, declarative themes, native plugins, and `comb-<name>`
      binaries) with SHA-256 verification, unified trust review, `--allow-bin`, canonical HTTPS author URLs with scoped
      author trust, `ditties.toml` ordering/toggles, and the `:config( :project > :user > :ditty > :default )` /
      `:ditty` facet cascade. Git-style external command dispatch (`comb <name>` → `comb-<name>`) with managed-bin trust
      verification and interactive first-run handoff for official ditties like `comb ui` and `comb tail`.
- [x] **`comb tail` — chronological log & state-change tailer.** Separate `comb-tail` sister binary (CLI + TUI) with
      `@<path>` subject filtering and persisted `_.ditty.*` defaults.
- [x] **Built-in `_` self-data provider & unified theme system (`libbeachcomber::theme`).** Isolated in-process `_`
      provider (`_.version`, `_.pid`, `_.uptime_secs`, `_.ditties`, `_.cache`, `_.stats`, `_.theme`, `_.themes.<name>`,
      `_.theme_overrides`) driving unified CLI and `comb-ui` theming with native TOML and `.tmTheme` importers.
- [x] **`:acl` policy engine (`v1`), `_.self()`, and per-facet `:cache`.** Fail-closed `version = 1` `:acl` facet with
      sandboxed template conditions, generic `_.self()` template helper, and per-layer `:cache` suffixes.

---

## Next

- [ ] **Docker integration test containers & Hyperfine benchmarks.** Controlled environments for each integration target
      (oh-my-tmux, p10k, starship, etc.) with both stock and beachcomber-integrated configs. Enables reproducible
      Hyperfine before/after benchmarks (published to the website), perf tuning, and side-by-side demos for upstream
      adoption PRs.
- [ ] **CAAS — API binary & Docker image for infra stacks.** Ship `comb` as a network-facing service (e.g. a dedicated
      API binary + Docker image on `:2662`?) acting as a lightweight KV store with TTL options and automated data
      fetching — a middleware cache between apps and databases/services so apps don't have to manage polling,
      invalidation, or external fetches themselves.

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
