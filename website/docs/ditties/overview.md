---
sidebar_position: 1
title: Overview
---

# Ditties

**Ditties** are lightweight extension bundles for beachcomber. A single ditty can ship any mix of:

- **Provider configs** (`.toml`) — custom daemon Sources and client templates.
- **Native plugins** (`.so` / `.dylib`) — C-ABI libraries loaded by the daemon.
- **External commands** (`comb-<name>`) — standalone binaries dispatched git-style as `comb <name>`.

Ditties are managed by the `comb-ditty` sister binary, which ships alongside `comb` in release tarballs, Homebrew, `.deb`, `.rpm`, Nix, and AUR packages (not npm, PyPI, or crates.io) and is invoked as `comb ditty`.

## Installing and managing ditties

```shell-session
# Search the community index (NavistAu/beachcomber-cove)
$ comb ditty search

# Install a ditty by bare name from the community repo
$ comb ditty add ui

# Install from GitHub, an HTTPS URL, or a local directory
$ comb ditty add owner/my-ditty
$ comb ditty add owner/my-cove:spotify
$ comb ditty add https://example.com/ditties/weather
$ comb ditty add ./my-local-ditty

# List installed ditties (repo, name, version, author, assets, trust)
$ comb ditty list

# Update one or all installed ditties
$ comb ditty update
$ comb ditty update spotify

# Remove a ditty, its installed files, and its trust entries
$ comb ditty rm spotify

# Authoring & CI: scaffold, validate, and index ditties
$ comb ditty init my-ditty
$ comb ditty check ./my-ditty
$ comb ditty index --check
```

### Target spec formats

`comb ditty add <spec>` accepts five target forms:

| Spec | Meaning |
|---|---|
| `name` | Bare name fetched from the community repo (`NavistAu/beachcomber-cove`, `main`) |
| `owner/repo` | Single-ditty GitHub repository with `ditty.toml` at the repo root |
| `owner/repo:name` | Multi-ditty GitHub repository, fetching `<name>/ditty.toml` |
| `https://…` | Direct HTTPS base URL containing `ditty.toml` |
| `./path` or `/path` | Local directory for authoring and testing |

Ditties from different repositories are namespaced by **repo slug** (`cove` for the default `NavistAu/beachcomber-cove` repo, deterministic slugs like `owner-repo` for custom repos, `local` for local paths), so two repositories can never silently overwrite each other.

## External command dispatch (`comb <name>`)

Any unknown subcommand `comb <name> [args...]` dispatches git-style to `comb-<name>` (built-in subcommands and their short aliases always win). `comb` searches in order:

1. **Sibling binary** beside the running `comb` executable (for example, `comb-ditty`).
2. **Official `NavistAu` ditties' managed binaries** (always take precedence over third-party ditties).
3. **Other installed ditties' managed binaries** (`~/.local/share/beachcomber/bin/comb-<name>`).
4. **`PATH` lookup** for `comb-<name>`.

Global flags placed before `<name>` (such as `comb --socket /tmp/x --ascii ui`) are forwarded via environment variables rather than injected into `<name>`'s argv: `BEACHCOMBER_SOCKET`, `NO_COLOR`/`CLICOLOR_FORCE`, `BEACHCOMBER_ASCII=1`, `BEACHCOMBER_NO_EXEC=1`, `BEACHCOMBER_NO_AUTOSTART=1`, `BEACHCOMBER_STRICT=1`, and `BEACHCOMBER_VERBOSE=<n>`.

### First-run handoff for official ditties

Running `comb ui` before `comb-ui` is installed detects that `ui` is a known official ditty:

- On an interactive terminal, `comb` prompts to run `comb-ditty add ui` and then immediately launches `comb-ui` with your original arguments.
- Non-interactively, `comb` prints `comb-ui is not installed. Run: comb ditty add ui` to stderr and exits non-zero.

### Disambiguating colliding commands (`comb ditty run`)

If two installed ditties both provide `comb-foo`, or you want to invoke a specific ditty's binary directly, use `comb ditty run`:

```shell-session
$ comb ditty run owner-repo/foo/foo --help
$ comb ditty run foo/foo --help   # shorthand when unambiguous
```

`comb ditty run` verifies the binary's SHA-256 against `trust.json` before executing it.

## Ordering and toggles (`ditties.toml`)

Installed ditties are recorded in `${XDG_CONFIG_HOME:-~/.config}/beachcomber/ditties.toml` in **install order**. Later entries have higher precedence over earlier ones:

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/ditties.toml"
# Optional: override the default community repo (disables official NavistAu auto-trust)
# repo = "my-org/beachcomber-cove"

[[ditty]]
id = "cove/github"

# Disable a single Source within this ditty
[ditty.daemon.providers.github.sources.prs]
enabled = false

[[ditty]]
id = "owner-repo/spotify"
# Or disable the whole ditty without uninstalling it
enabled = false
```

You can reorder `[[ditty]]` blocks in `ditties.toml` to change precedence without reinstalling. You can also override the community repository for a single invocation with `BEACHCOMBER_DITTY_REPO`.

## Inspecting ditty layers (`:ditty` facet)

Ditty configs sit cleanly between `defaults/` and your own `config.toml` / `conf.d/` in the `:config` cascade:

```text
:config( :project > :user > :ditty > :default )
```

- When no ditties are installed, `:ditty` is dormant.
- When multiple ditties define the same Source or template leaf, the higher-precedence ditty in `ditties.toml` wins cleanly — colliding Sources never half-merge.
- You can inspect the composite ditty tier or any specific ditty directly:

```shell-session
$ comb get github:ditty.prs
$ comb get github:ditty:cove/github.prs
$ comb get git:config:default.branch
$ comb status --tree
```

See [Facets](../concepts/facets.md#the-config-cascade) for the full `:config` tier breakdown.
