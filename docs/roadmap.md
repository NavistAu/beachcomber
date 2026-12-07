# beachcomber Roadmap

Open work only. What shipped is `CHANGELOG.md`; how things got fixed is git history.

---

### Target: 0.12

- [x] **Hierarchical facets, `:eval`, `persist`, `comb rm`, and `PersistStore` (`json` + `sqlite`).** Replace flat
      facets with
      `:final( :put > :put:persist > :eval( :memo > :memo:persist > :live( :template( :put > :put:persist > :config ) ) ) > :comb( :put > :put:persist > :source > :source:persist ) )`,
      attach `:cache` as a per-layer metadata suffix, move macros under `:template._.macro.*`, clean up redundant CLI
      flags (`put --persist` → `comb persist`), and back persistence with a `PersistStore` trait (`json` and `sqlite`).
      Decision: `DEC-261206164000`; spec: `docs/superpowers/specs/2026-12-06-hierarchical-facets-design.md`.
- [x] **Scoped secrets backends (`[daemon.secrets]`).** `_.secret(name)` scoped per `(provider, source)` with
      `SecretBackend`s (`env` with configurable prefix defaulting to `COMB_SECRET_` harvested/scrubbed at startup,
      `0600` `file`, `shuhi`, and `cmd`), in-memory-only secret caching, output-leak refusal, and log/error redaction.
      Spec: `docs/superpowers/specs/2026-12-06-secrets-backend-design.md`.
- [x] **Built-in `_.sql()` plugin.** Compiled-in plugin with `sql-sqlite`, `sql-postgres`, and `sql-mysql`
      (MySQL/MariaDB) Cargo features, normalized `?` placeholders, strictly read-only at the driver/transaction level,
      timeouts, row caps, and lightweight per-DSN connection pooling. Spec:
      `docs/superpowers/specs/2026-12-06-sql-plugin-design.md`.
- [x] **Installable `comb` agent skill (`skills/comb/`) + website docs page.** Standard Agent Skill (`SKILL.md` +
      `references/`) so coding agents know how to query, configure, and debug beachcomber safely, with a CI drift check
      against `comb --help` and a website docs page covering installation and usage.
      Spec: `docs/superpowers/specs/2026-12-06-agent-skill-design.md`.
- [x] **Runtime polish: multi-hash memos, callee freshness, and `realpath` skip.** (1) Bounded LRU of `hash -> MemoRecord`
      per leaf so shells alternating `$KUBECONFIG`/`$AWS_PROFILE` share hits without thrashing. (2) `:comb:put` /
      `:comb:put:persist` invalidating dependent callers + fixing the `callee_moved` race in `src/provider/source_call.rs`.
      (3) `getcwd` physical-path hint through `resolve::Fetch::get` to skip `realpath` on warm reads (~4–10 µs saved).
      Spec: `docs/superpowers/specs/2026-12-06-runtime-polish-design.md`.
- [x] **`docker` / `containers`: project-scoped docker-compose state.** Extend `docker` / `podman` / `containers`
      client templates with nearest-compose-file detection (`compose.yaml`, `docker-compose.yml`, etc.) and
      per-project running/total/unhealthy/services state.
      Spec: `docs/superpowers/specs/2026-12-06-docker-compose-provider-design.md`.
- [x] **`comb inspect [path]`.** Shorthand for `comb status --tree` scoped to `[path]`'s ancestor chain (defaulting to
      `cwd`), showing every rendered template and warm provider visible there in one shot (`-f human|table|json|sh|...`,
      plus format suffixes like `comb inspect.j`).
- [x] **Client-local fast path.** Pure-file Sources (including `git.sources.head`) and pure client templates evaluate
      in-process with zero daemon IPC when no overlay marker exists.
- [x] **Event-driven validity for a warm read (`--fresh`).** Default warm reads serve directly from memory (skipping
      per-read `kept_root` dir `stat`s, `record_state` input `stat`s, and `Barrier`), relying on file watchers/poll for
      invalidation; synchronous validation is opt-in via `--fresh` (`fresh: true`).
- [x] **Named SQLite persist stores, `<layer>:persist` / `:history` facets, Source & memo persistence, and historical queries.**
      Multiple named bundled-SQLite stores (`[daemon.persist.stores.*]`, default `default` + `history`) with unified
      `max_rows`/`max_age`/`dedupe` retention and keep-latest pruning, `:comb:source:persist` cold-start fallback, `:eval:memo:persist`, `:history`
      read-only structured suffix, `| persist(...)` on Source `result.*` and memoised client templates, `_.history()`,
      series filters (`values`, `avg`, `delta`, `rate`), `_.sql("store:<name>", ...)`, `comb history`, `battery`
      trends/rate/ETA, and opt-in `github` pseudo-rollup provider.
      Spec: `docs/superpowers/specs/2026-12-08-persist-stores-and-history-design.md`.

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

### CLI Ergonomics

- [ ] `comb ui` — live TUI as a sister binary. `watch comb status` works but can't render nested-object values and has
      no interactivity; a proper TUI could add controls (force refresh, inspect lifecycle state, drill into a value).
      Keep TUI dependencies out of `comb` itself: separate `comb-ui` binary, dispatched git-style (`comb ui` execs
      `comb-ui` from PATH). Fits the dependency-audit / comb-paranoid goals. Open questions: workspace member vs
      separate repo; what the control surface actually is. Related to `comb inspect` above — that's the one-shot form,
      this is the live form.

### Additional Providers & Plugins

- [ ] **`tools`: weigh a project's languages, as GitHub does.** Today the nearest marker names the languages, so a
      repository root shows its root marker's language only, never its secondary ones (this repo: rust, not the go, ts
      and lua of `sdks/`). A share by file count per extension (`git ls-files`, one exec, watched on the index) or by
      lines would give a dominant language and the extras above a threshold, as a `langs` order and an `extras` field.
      Open: counts or bytes, the threshold, generated and vendored files.
- [ ] **`tools`: how current each version is.** Colour a version by how far behind it is (a patch, a minor, a major
      behind the latest: a scale from the tool's colour to a warning), mark one nearing or past its end of support, and
      show the count of known CVEs against it. comb should wrap a companion, not hold the data: endoflife.date's API has
      release cycles and EOL dates, OSV.dev the vulnerabilities by package and version, and mise (`mise latest`,
      `mise outdated`) the newest version. A Source per signal, polled daily (`_.url()` or the companion's CLI), giving
      fields beside `versions` (`behind`, `eol`, `cves`) that the templates colour. Open: a small companion CLI that
      answers all three for a `tool@version`, so other prompts can use it too.
- [ ] **`tools`: version sources besides mise.** A tool's version is mise's, else the one on `PATH`. Add asdf
      (`.tool-versions`, already read by the `asdf` provider), nvm (`.nvmrc`), pyenv (`.python-version`), rustup
      (`rust-toolchain.toml`) and the like, each tried before `PATH`, as users of them turn up.
- [ ] **Additional data-store / query plugins (Redis, Prometheus, MongoDB/NoSQL, etc.).** Follow the same plugin
      boundary and guardrails established by `_.sql()` (spec `2026-12-06-sql-plugin-design.md`): credentials via
      `_.secret(...)`, strictly read-only, short timeouts, hard result-size caps, and lightweight connection reuse —
      shippable as external/bundled `.dylib`/`.so` plugins or optional Cargo features without bloating the core binary.

### Performance Validation

- [ ] Hyperfine benchmarks — before/after comparisons for tmux status bar refresh and p10k prompt render with
      beachcomber vs native tools. Publish results on the website.
- [ ] **Track the suite's speed in CI.** The 10s target holds on one 12-core Mac, and CI's runners are slower and vary,
      so neither a fixed number nor a cutoff works there. Keep each run's nextest junit report (total and per test),
      compare it with recent runs on the same runner type, and flag a run or a test that is well over its own history,
      so a slower suite shows up in review instead of being found later on a laptop.
- [ ] Docker test containers — controlled environments for each integration target (oh-my-tmux, p10k, starship, etc.)
      with both stock and beachcomber-integrated configs. Enables reproducible perf tuning, CI benchmarks, and
      side-by-side demos for upstream adoption PRs.

### Documentation

- [ ] Fun examples — copy-paste config Source recipes for the website. Show beachcomber as a general-purpose cached data
      layer, not just a devtools daemon. Practical: local weather, quote of the day, today's Wordle number, countdown to
      next One Piece episode, ISS overhead pass, Hacker News top story, Spotify current track, Home Assistant entity
      state (front door lock, thermostat, lights via HA REST API). Weird/fun (not all committed, pick the best):
  - Mercury Retrograde deploy guard — a Source polling an astrology API with `url()`, git pre-push hook refuses to push
    to production during retrograde. `mercury_yolo_mode = true` to override.
  - Don't Deploy On Friday — same pattern, simpler astrology. Block or warn on pushes to production branches after
    Thursday EOD.
  - Physical deploy confidence gauge — combine git.dirty, git.ahead, load, battery, time-since-commit into a 0-100
    score. Pipe via `comb watch` to an Arduino servo gauge on your desk. Zones: "YOLO", "Maybe", "Safe", "It's Friday
    Don't".
  - Vibe check emoji — single emoji in prompt computed from weather, day of week, battery, git state, load. Monday +
    rain + dirty repo + low battery = 💀. Friday + sunshine + clean = 🏖️. Full decision tree as a flowchart.
  - Office thermostat wars — poll HA thermostat, alert in tmux when someone changes it with who and by how much. Rolling
    sparkline of temperature battles over the day.
  - Banana scale — compute physical length of terminal scrollback in bananas (lines x font size x approximate character
    height ÷ 17.78cm). Display as a literal string of 🍌 emoji. Utterly useless, deeply satisfying.
  - Claude token odometer — `wc -l` of Claude Code conversation history from the last 24 hours. Show in tmux/prompt as a
    rolling count of how much you've been talking to your AI pair programmer today.
  - Magic 8-Ball deploy oracle — config Source that caches a random 8-ball response ("Outlook not so good", "Signs point
    to yes", etc.) and reshakes at random intervals. Git pre-push hook checks `comb get 8ball.sentiment` and blocks
    deploys on negative readings. Show the current reading in tmux. The universe has opinions about your release
    schedule.
- [ ] Timeseries / sparkline guide — document how to use `comb put` to accumulate rolling timeseries data (e.g. service
      response times, error rates, CPU samples) and render sparkline/histogram status tickers in tmux or prompts. Cover
      append-to-array patterns, TTL-based expiry, and how to structure the data for consumers that render sparklines
      (e.g. oh-my-tmux, tmux-sparkline, unicode block characters).

### CAAS

- Comb is effectively a very versatile fast kv cache that can self fetch/invalidate its values, in a way its kind of
  like a generic service cache proxy.
- There is probably scope to ship a comb docker image that lets it talk over a port (:2662?) for use in this way,
  expanding it past 'fast prompts for your shell' into 'blindingly fast kv store that can automate fetching from your
  other services, databases, etc, so your app doesnt have to manage it'

### Project Quality

- [ ] Dependency audit — evaluate all Rust dependencies, document each one on the website with rationale for inclusion.
      Remove anything not strictly necessary.
  - [ ] Consider a comb-paranoid build that cuts down featureset significantly and dependency chain. depends on how
        painful this would be to do and maintain. For example, dropping all the formatting tools drops the minijinja
        dep. Maybe core dependencies go back to as old a version as makes sense to reduce supply chain attack.
- [ ] Publish the LuaRocks rock under a `navist` account (LuaRocks has no orgs) instead of `jhogendorn`; then point the
      website (`Hero.tsx`) and README links at `luarocks.org/modules/navist/libbeachcomber`.
