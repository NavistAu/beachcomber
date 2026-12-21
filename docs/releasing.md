# Release Checklist

Step-by-step process for cutting a new beachcomber release.

> **Branch model:** `main` is the default/integration branch (protected; requires green CI via PR).
> Feature branches for an upcoming release may be integrated locally on a rolling `release` (or
> `prep/vX.Y.Z`) branch off `main` before opening the version-bump PR into `main`. Once merged to
> `main`, cut the release by pushing a `release/vX.Y.Z` branch from `main`. **Pushing `release/*`
> triggers the release workflow:** `release.yml` tags `vX.Y.Z` on that commit and publishes. No
> manual tagging.
> **A release is not complete until all 7 steps finish** — including monitoring `release.yml` to green,
> verifying published artifacts (step 6), opening/merging the post-release `docs/roadmap.md` grooming
> PR, and cleaning up stale `release` / `prep/vX.Y.Z` / feature branches and worktrees (step 7).
> See `CONTRIBUTING.md` → "Branch Workflow".

## `docs/roadmap.md` Rules

- **Selecting work:** Move items targeted for the upcoming release under `### Target: <version>` (use `<major>.<minor>?.?`, e.g. `0.15?.?`, when the version bump is not yet decided).
- **Completing work:** Tick items `[x]` as they land. **Never delete ticked target items before the release is cut** — Step 4 uses both `CHANGELOG.md` and the ticked target section to write the end-user release PR body.
- **Post-release (Step 7):** Only *after* `release.yml` is green and publishes are verified, clear the completed `[x]` items and advance the `### Target:` heading via a `chore/post-release-vX.Y.Z` PR into `main`.

## Prerequisites

- All feature work for the release merged to `main`, and `main` is green
- No outstanding feature branches or worktrees (`git worktree list`, `git branch -a`)
- Version bump and changelog (steps 1–3) are prepared on a branch off `main` and merged via PR into `main`

## 1. Version Bump

One command rewrites every version touchpoint:

```sh
cargo xtask set-version X.Y.Z          # preview first with --dry-run
```

This updates all 19 files — `Cargo.toml`, `libbeachcomber/Cargo.toml`, both lockfiles, the 5 SDK manifests, the 3 AUR PKGBUILDs, `packaging/deb-csdk/build.sh`, `packaging/rpm-csdk/build.sh`, `packaging/nix/flake.nix`, the `release.yml` rockspec reference, the website install/protocol/C-SDK docs, and the Lua rockspec (renaming its versioned filename and updating `version` + `tag`) — then runs `cargo check` to validate the workspace and refresh `Cargo.lock`. Each edit is count-guarded: if any file's occurrence count has drifted (e.g. a manifest was reformatted) the run aborts before writing anything, so re-sync that file and re-run. Use `--dry-run` to preview the plan and `--no-verify` to skip the `cargo check`.

The CHANGELOG is intentionally **not** touched — write release notes by hand (next step).

### Icon tables (only when bumping them)

`cargo xtask update-icons <nerd-fonts-tag> <nvim-web-devicons-commit>` refetches the inputs in `libbeachcomber/icons/`
(`glyphnames.json`, the two devicons tables, both `LICENSE` files, `VERSIONS`) and regenerates
`libbeachcomber/src/library/icons/{nerd,files}.rs`. Confirm both licences are still MIT, and add a CHANGELOG line naming
the versions: Nerd Fonts renames glyphs between majors. CI runs `cargo xtask gen-icons --check`.

## 2. Changelog

Add a new `## [X.Y.Z] - YYYY-MM-DD` section at the top of `CHANGELOG.md` following Keep a Changelog format. Sections: Added, Changed, Fixed, Removed (as applicable).

## 3. Documentation

Verify docs reflect the new version's features:

- `README.md` — CLI reference, protocol ops, feature descriptions
- `CLAUDE.md` — protocol ops list, architecture notes
- `website/docs/internals/architecture.md` — design decisions
- `docs/roadmap.md` — ensure all shipped items are moved under `### Target: X.Y` and ticked `[x]` (**do not delete them yet** — they feed the release PR description in step 4 and are cleared only after the release is complete in step 7)
- `website/docs/reference/cli-commands.mdx` — new subcommands (and run `cargo xtask gen-docs --check`)
- `website/docs/reference/protocol-reference.mdx` — new protocol ops

## 4. Release Prep PR → `main`, then Cut `release/vX.Y.Z`

Commit steps 1–3 on a prep branch off `main` (e.g. `prep/vX.Y.Z`), push it, and open a PR into `main`.

**Release PR body rules** (draw from both `CHANGELOG.md` and the ticked `### Target: X.Y` items in `docs/roadmap.md`):

- **Breaking changes go first.** State clearly what changed and what the user needs to update in their config, prompts, or scripts.
- **Write for an end user, not an implementer.** Explain *what* the feature does for someone using `comb` and *why* they'd care — avoid internal jargon (protocol revision numbers, internal batching/queue mechanics, engine tiers) unless a user directly configures it.
- **Group by user-facing theme with `####` headings**, not a single dense wall of terse, parenthetical bullets.
- **Stay concrete and scannable.** Name the command, config table, or provider field the user actually touches, and link to `CHANGELOG.md` for full technical details (never use `--fill` or dump raw changelog paragraphs).

```sh
git push -u origin prep/vX.Y.Z
gh pr create --base main --head prep/vX.Y.Z --title "Release vX.Y.Z" --body-file - <<'EOF'
## Release vX.Y.Z

### Breaking Changes (pre-1.0)
- ...

---

### What's New

#### <User-facing theme>
...

Full technical details in [`CHANGELOG.md`](https://github.com/NavistAu/beachcomber/blob/main/CHANGELOG.md).
EOF
```

`main` is protected: the PR cannot merge until **all CI jobs** pass:

- Check (macOS + Linux): cargo check, clippy, fmt
- Test (macOS + Linux): cargo nextest run
- Benchmark
- SDK tests: C, Go, Lua, Node.js, PHP, Python, Ruby
- Installer validation: npm, PyPI
- Audit: `cargo deny` against `Cargo.lock` (advisories, licenses, bans, sources) + workflow SHA-pin check (blocking; `audit.yml`). The npm audit job there is advisory only

Once the PR is merged into `main`, cut the release branch from `main`:

```sh
git checkout main && git pull --ff-only
git push origin main:refs/heads/release/vX.Y.Z
```

**Pushing `release/vX.Y.Z` is the release** — there is nothing to do by hand afterwards (see step 5). For a patch release against an older minor, cherry-pick fixes onto that `release/*` branch, bump the patch version, and push.

## 5. Release fires automatically on `release/*` push

`release.yml` triggers on **push to `release/*`** (step 4). A `gate` job reads the version from `Cargo.toml`, and unless `vX.Y.Z` already exists as a tag, runs the full pipeline — creating the `vX.Y.Z` provenance tag on that commit (via the default `GITHUB_TOKEN`; no PAT or App token, because the tag is no longer the trigger).

There is **no manual `git tag` step.** Push the `release/vX.Y.Z` branch, then monitor the `Release` workflow run until it completes and finish steps 6–7.

- **Re-run / recover** (a publish job hiccupped): re-run the failed job from the Actions UI (publishes are idempotent — `skip-existing` / `Already published, skipping`), or re-run the whole workflow via **Actions → Release → Run workflow** with `force: true` to bypass the already-tagged check.
- **Skip behaviour:** a push to `release/*` whose `Cargo.toml` version is already tagged is a no-op (the gate short-circuits and every downstream job skips), so a non-version-bumping commit won't re-publish.

The workflow:

1. Builds binaries for macOS (aarch64, x86_64) and Linux (x86_64 gnu, x86_64 musl)
2. Packages C SDK tarball
3. Builds .deb and .rpm packages for the daemon, smoke-tests them in containers
4. Builds .deb and .rpm packages for the C SDK (`libbeachcomber-dev` / `libbeachcomber-devel`), smoke-tests them
5. Creates a GitHub Release with all artifacts and `SHA256SUMS`
6. Publishes to: crates.io, PyPI, npm, RubyGems, LuaRocks, Packagist (`NavistAu/beachcomber-php` mirror)
7. Tags the Go module (`sdks/go/vX.Y.Z`)
8. Updates the Homebrew tap formula
9. Publishes binary installer packages to npm and PyPI

## 6. Verify Publish

After the release workflow completes, verify packages are live:

- **GitHub Release:** `gh release view vX.Y.Z --repo NavistAu/beachcomber`
- **crates.io:** `cargo search beachcomber`
- **npm:** `npm view libbeachcomber version` and `npm view beachcomber version`
- **PyPI:** `pip index versions libbeachcomber` and `pip index versions beachcomber`
- **RubyGems:** `gem search libbeachcomber`
- **LuaRocks:** `luarocks search libbeachcomber`
- **Packagist:** `composer show --all navistau/libbeachcomber`
- **Homebrew:** `brew info NavistAu/tap/beachcomber`

## 7. Post-Release

**Do not skip this step** — the release is not done until `docs/roadmap.md` is groomed and stale branches/worktrees are removed:

- Check the release workflow run for any publish failures (`gh run view <id> --repo NavistAu/beachcomber`). If any publish job failed, re-run it individually (`gh run rerun <id> --failed`).
- Verify website deployed (auto-triggers on push to `main`).
- **Groom `docs/roadmap.md`:** Clear every completed `[x]` item under `### Target: X.Y` and advance the heading for the next release (use `<major>.<minor>?.?`, e.g. `0.15?.?`, if the next version bump is not yet decided). Since `main` is protected, commit this on a `chore/post-release-vX.Y.Z` branch, open a PR into `main`, and merge it once CI is green.
- **Clean up branches & worktrees:** After the post-release PR merges, remove temporary worktrees and delete all merged feature branches *and* stale local release/prep branches (`release`, `prep/vX.Y.Z`, `chore/post-release-vX.Y.Z`) so the next release starts cleanly from `main`:
  ```sh
  git checkout main && git pull --ff-only
  git worktree list                 # remove merged worktrees with `git worktree remove <path>`
  git branch -d release prep/vX.Y.Z chore/post-release-vX.Y.Z  # plus merged feat/* branches
  ```
