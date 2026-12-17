---
sidebar_position: 4
title: Development tools
---

# Development tools

## python

The Python project around the directory: the nearest directory with a `pyproject.toml` or a virtualenv (`.venv`,
`venv`, `.virtualenv` or `env` holding a `pyvenv.cfg`). Reruns when the virtualenv or `pyproject.toml` changes.

```shell-session
$ comb g.j python
{
  "venv": true,
  "venv_local_name": ".venv",
  "venv_name": ".venv",
  "venv_version": "3.12.4",
  "version": {
    "full": "3.12.4",
    "major": 3,
    "minor": 12,
    "patch": 4
  }
}
```

| Field | Meaning | Example |
|---|---|---|
| `venv` | Whether the project has a virtualenv | `true` |
| `venv_local_name` | That virtualenv's directory name | `.venv` |
| `venv_version` | The Python version its `pyvenv.cfg` records | `3.12.4` |
| `version` | Rendered `{full, major, minor, patch}`: the first of `$PYENV_VERSION`, `$MISE_PYTHON_VERSION`, `mise.python`, `asdf.python`, `venv_version` | `{"full": "3.12.4", "major": 3, "minor": 12, "patch": 4}` |
| `venv_name` | Rendered: `venv_local_name`, else the last part of `$VIRTUAL_ENV` | `.venv` |

`version` and `venv_name` are rendered in your shell, so they work outside a project too: with
`VIRTUAL_ENV=/opt/envs/tools` set, `comb g python.venv_name` is `tools`.

## mise

The tools [mise](https://mise.jdx.dev) sets for a directory. At a project, the nearest directory with a `mise.toml` or
`.mise.toml`, it holds only the tools that project's own mise files set, as `mise ls --current` reports them there —
project-local overrides only, omitting tools inherited from your global config. Anywhere else it reads `~`, which holds every tool mise
resolves there, the global ones. The nearest instance answers alone, so a project never shows the global tools beside
its own. Reruns when a mise file there, or mise's global config directory, changes. Needs `mise` on the daemon's
`PATH`; without it the provider is off.

```shell-session
$ comb g.j mise
{
  "cargo:cargo-nextest": "0.9.140",
  "rust": "1.95.0"
}
```

There is one field per tool, named as mise names it: `comb g mise.rust`. A name holding a `.` or `/` (such as
`go:golang.org/x/tools/gopls`) is quoted in brackets: `comb g 'mise["go:golang.org/x/tools/gopls"]'`. For the tools a
prompt should show, read [`tools`](#tools).

## tools

The languages a project uses and the versions of their tools, for a prompt. The project is the nearest directory,
walking up, holding a marker; its markers name its languages, and each language brings its tools:

| Marker | Language | Tools |
|---|---|---|
| `Cargo.toml` | rust | rust, cargo |
| `package.json` | node | node, npm |
| `go.mod` | go | go |
| `pyproject.toml`, `requirements.txt`, `setup.py` | python | python, and uv with a `uv.lock` |
| `Gemfile` | ruby | ruby |
| `composer.json` | php | php |
| `pom.xml`, `build.gradle`, `build.gradle.kts` | java | java |

A nested project is its own: in a repository's `website/` holding a `package.json`, `tools` is node's, not the
repository's rust. Each tool's version is tried in order:

1. **`mise`** (`mise ls --current --json`, when `mise` is on `PATH`)
2. **`asdf`** (nearest `.tool-versions`, `~/.tool-versions`, or `~/.config/asdf/tool-versions`; maps `nodejs` → `node`, `golang` → `go`)
3. **`proto`** (nearest `.prototools` or `~/.proto/.prototools`)
4. **Language-specific version sources:** `rust-toolchain.toml` / `rust-toolchain` (`rustup`), `package.json` `volta` and `packageManager` (`corepack`), `.nvmrc` / `~/.nvm/alias/default` (`nvm`), `.node-version` (`fnm` / `nodenv`), `.python-version` / `~/.pyenv/version` (`pyenv` / `uv`), `.venv/pyvenv.cfg` (`venv`), `.ruby-version` / `~/.rbenv/version` (`rbenv` / `rvm` / `chruby`), `.go-version` / `~/.goenv/version` (`goenv`) and `go.mod` `toolchain`, `.sdkmanrc` (`sdkman`), `.java-version` / `~/.jenv/version` (`jenv`), and `.php-version` / `~/.phpenv/version` (`phpenv`). Global manager files (`~/.pyenv/version`, `~/.rbenv/version`, etc.) are only consulted when that manager is on `PATH`.
5. **`PATH`** fallback: the binary's version command (`rustc --version`, `npm --version`, `go version`, `java -version`, etc.).

`cargo`, which `mise` and `rustup` install with `rust`, inherits `rust`'s version when not listed separately. A tool with no version found is left out. Reruns when a marker, `uv.lock`, or a version file changes, and every 10 minutes while read.

| Field | Value |
|---|---|
| `all` | `{tool: {lang, via, parent?, version, latest?, outdated?, eol?, eol_past?, eol_soon?, cve?}}` — merges detected tools with freshness metadata when enabled; `version`, `latest`, and `outdated` all share `{full, major, minor, patch}` (`major`, `minor`, `patch` are ints). Absent when no tools are detected. |
| `count` | `{total}` when freshness is disabled; `{total, outdated, eol, eol_soon, cve}` when freshness is enabled (`eol` counts `eol_past == true`, `eol_soon` counts `eol_soon == true`, `cve` sums `cve`). |
| `languages.detected` | marker languages detected in the project, in the table's order |
| `languages.dominant` | top language name from `languages.share` (`tools.sources.share`), or absent if no recognized source files |
| `languages.extras` | secondary languages with `share >= 0.05`, descending by share (excluding `dominant`) |
| `languages.share` | `{lang: fraction}` (`0.0..=1.0`, rounded to 3 decimals) by tracked file count in the nearest git repository (`tools.sources.share`, local-only; docs and config/lockfiles skipped) |

`tools.sources.share` runs inside git repositories (watching `.git/index`, polled daily) with no network calls.

`tools.sources.freshness` is **disabled by default** because it queries `endoflife.date` and `api.osv.dev` over HTTPS. Enable it in your config:

```toml
[daemon.providers.tools.sources.freshness]
enabled = true
```

Per-tool API misses or non-2xx responses omit only the missing metadata (`cve`, `eol`, `latest`) without failing the rest of the Source. `eol_soon` defaults to warning within 180 days (~6 months) of a tool's EOL date; override the threshold with `var.eol_warn_days` under `[client.providers.tools]`.

`tools.prompt` is the one to put in a prompt. It shows one of the styles under `tools.style`, the emoji style with
major.minor versions by default. `comb get tools.style` shows every style at once:

| Template | Each tool as |
|---|---|
| `style.glyph.<part>` | its Nerd Fonts glyph and version |
| `style.colour.<part>` | its glyph in its colour, and version |
| `style.emoji.<part>` | its emoji, else its glyph in colour (node has no emoji), and version |
| `style.label.<part>` | its name and version |

`<part>` is `full` (the whole version), `minor` (major.minor) or `major`. To change the prompt, point it at another
style. A put takes effect on the next read, and without `--global` holds for one directory and below:

```shell-session
$ comb put --global tools:template.prompt '"{{ tools.style.label.full }}"'
```

A tool that comes with its language, such as cargo with rust, is shown only when its version differs from the
language's. Each is absent where there are no tools. The glyphs, colours and emoji are the vars `glyph`, `colour` and
`emoji`, maps by tool name; a var in your config replaces one. The colours are GitHub's language colours lightened to
7:1 contrast on a `#151515` background:

```toml
[client.providers.tools]
var.colour = "{{ {'rust': '#ffb380', 'node': '#9fdf8a'} }}"
```

Every style is one macro, `tools:macro.show`, for a style of your own:
`{% from 'tools:macro.show' import show %}{{ show(tools.all, 'colour', 'minor', glyph, colour, emoji) or none }}`.

```shell-session
$ comb g tools.prompt
🦀 1.95
$ comb g tools.style.label.minor website
node 24.22 npm 11.19
```

## deps

*(Opt-in, disabled by default)* Project dependency outdated & CVE aggregator for the nearest directory holding a
supported manifest. Ships disabled (`enabled = false`) in `defaults/deps.toml` because checking registries and
advisory databases makes network requests and can be slow. Enable it in `config.toml`:

```toml
[daemon.providers.deps]
enabled = true
```

Each detected ecosystem runs only the native CLIs that are present on the daemon's `PATH`; missing tools or
malformed output are skipped without failing the rest of the Source. Reruns when a lockfile changes (`Cargo.lock`,
`package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `uv.lock`, `go.sum`, `Gemfile.lock`, `composer.lock`) and daily
while read.

| Ecosystem | Manifest(s) | Outdated tool | CVE / audit tool |
|---|---|---|---|
| `cargo` | `Cargo.toml` | `cargo-outdated` (`cargo outdated --root-deps-only --format json`) | `cargo-audit` (`cargo audit --json`) |
| `npm` | `package.json` | `npm` (`npm outdated --json`) | `npm` (`npm audit --json`) |
| `python` | `pyproject.toml`, `requirements.txt` | `pip` (`pip list --outdated --format=json`) | `pip-audit` (`pip-audit --format=json`) |
| `go` | `go.mod` | `go` (`go list -u -m all`) | `govulncheck` (`govulncheck -json ./...`) |
| `ruby` | `Gemfile` | `bundle` (`bundle outdated --parseable`) | `bundle-audit` (`bundle-audit check --format json`) |
| `php` | `composer.json` | `composer` (`composer outdated --direct --format=json`) | `composer` (`composer audit --format=json`) |

| Field | Value |
|---|---|
| `all` | `{ecosystem: {outdated?: {count, packages: [{name, current, latest}]}, cve?: count}}` — every detected ecosystem appears as a key (with `{}` if neither tool is on `PATH`) |
| `count` | `{ecosystems, outdated, cve}` — totals across all detected/checked ecosystems (`count.ecosystems == all \| length`) |
| `prompt` | compact prompt segment (e.g. `📦 3 outdated · 1 CVE`), omitting zero parts and absent when both `count.outdated` and `count.cve` are `0` |

```shell-session
$ comb g.j deps
{
  "all": {
    "cargo": { "outdated": { "count": 1, "packages": [...] }, "cve": 0 },
    "npm":   { "outdated": { "count": 2, "packages": [...] }, "cve": 1 }
  },
  "count": { "ecosystems": 2, "outdated": 3, "cve": 1 },
  "prompt": "📦 3 outdated · 1 CVE"
}
```

## asdf

The tools set in `.tool-versions`: the nearest one above the directory, then the global `~/.tool-versions` (else
`~/.config/asdf/tool-versions`) for any tool the project does not set. One field per tool, holding its first version.
Reads the file itself; asdf does not need to be installed.

```shell-session
$ cat ~/.tool-versions
nodejs 18.0.0
terraform 1.7.0
$ cat ~/tv/.tool-versions
nodejs 20.11.0
ruby 3.3.0
$ comb g.j asdf ~/tv/sub
{
  "nodejs": "20.11.0",
  "ruby": "3.3.0",
  "terraform": "1.7.0"
}
```

## direnv

Whether [direnv](https://direnv.net) allows the nearest `.envrc` above the directory. It reads direnv's own allow and
deny records under `$XDG_DATA_HOME/direnv` (by default `~/.local/share/direnv`), so it needs no process; an edit to the
`.envrc`, or `direnv allow`/`direnv deny`, shows on the next read. Absent outside a directory with an `.envrc`.

| Field | Meaning | Example |
|---|---|---|
| `status` | `allowed`, `blocked` (not yet allowed, or edited since) or `denied` | `blocked` |
| `allowed` | Whether `status` is `allowed` | `false` |

## terraform

The workspace selected in the nearest directory holding `.terraform`. Absent outside one.

| Field | Meaning | Example |
|---|---|---|
| `workspace` | `$TF_WORKSPACE` when your shell sets it, else the workspace in `.terraform/environment`, else `default` | `staging` |

```shell-session
$ comb g terraform.workspace
staging
$ TF_WORKSPACE=prod comb g terraform.workspace
prod
```
