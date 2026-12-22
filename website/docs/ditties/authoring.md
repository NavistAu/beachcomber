---
sidebar_position: 3
title: Authoring and contributing
---

# Authoring and contributing

A ditty is a directory containing a `ditty.toml` manifest and any `.toml` config files it references.

## Scaffolding a new ditty (`comb ditty init`)

Use `comb ditty init` to scaffold a starter ditty directory with a valid `ditty.toml` and provider config:

```shell-session
$ comb ditty init my-ditty --author your-name --description "My custom provider"
```

Pass `--dir <DIR>` to create `<DIR>/<name>` instead of `./<name>`. `comb ditty init` refuses to overwrite an existing `ditty.toml`, and the generated `<name>.toml` is a valid pure-MiniJinja Source that passes `comb check config` out of the box.

## Manifest format (`ditty.toml`)

```toml title="ditty.toml"
name = "ui"
version = "0.15.0"
description = "Live TUI (combtop) for watching the beachcomber engine"
author = "NavistAu"
source = "https://github.com/NavistAu/beachcomber"

# Optional: config files relative to this ditty directory
configs = ["ui.toml"]

# Optional: native C-ABI plugin libraries (requires `source` above)
[[plugins]]
name = "example"
[plugins.targets."aarch64-apple-darwin"]
url = "https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/libexample-aarch64-apple-darwin.dylib"
sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

# Optional: external `comb-<name>` binaries (requires `source` above)
[[bins]]
name = "comb-ui"
[bins.targets."aarch64-apple-darwin"]
url = "https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/comb-ui-aarch64-apple-darwin"
sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
```

### Validation rules

`comb-ditty` validates every manifest before staging or installing:

- **`name`:** lowercase ASCII alphanumeric with `-` or `_`, starting with a letter or digit. Flat name in the community repo.
- **`version` and `author`:** non-empty, no control characters (`version` cannot contain whitespace; `author` cannot contain `/` or `\`).
- **`configs`:** relative `.toml` file paths inside the ditty directory. Absolute paths, `.` / `..` traversal, backslashes, and duplicates are rejected.
- **`source`:** must be a valid `https://` URL when present, and is **required** whenever `[[plugins]]` or `[[bins]]` is non-empty.
- **`[[plugins]]`:** lowercase identifier `name`; at least one target entry with a valid target triple, `https://` URL, and 64-character hex `sha256`.
- **`[[bins]]`:** `name` must start with `comb-`, use a lowercase identifier suffix, and must not shadow any built-in `comb` subcommand, short alias, or `comb-ditty`. Every target entry requires an `https://` URL and 64-character hex `sha256`.

### Supported target triples

- macOS: `aarch64-apple-darwin`, `x86_64-apple-darwin`
- Linux: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`

Compiled release assets in v1 are raw compiled binaries or shared libraries; `sha256` is always verified against the downloaded bytes before staging or installation.

## Validating locally (`comb ditty check`)

Run `comb ditty check` to validate a single ditty directory or an entire multi-ditty repository before opening a pull request:

```shell-session
# Validate a single ditty directory (defaults to '.')
$ comb ditty check ./my-ditty

# Validate all ditties in a cove repository (supports <name>/ and <topic>/<name>/)
$ comb ditty check

# Validate official NavistAu ditties (checks NavistAu release URL prefix)
$ comb ditty check --official
```

`comb ditty check` verifies `ditty.toml` schema rules, config file existence, traversal/basename-collision safety, TOML syntax, top-level config tables (`daemon`/`client` only), HTTPS URLs, and 64-character hex SHA-256 digests. In repository mode it also rejects duplicate ditty names across subdirectories.

## Testing locally

Install directly from your working directory during development:

```shell-session
# Config-only ditty
$ comb ditty add ./my-ditty

# Reinstall after editing local files
$ comb ditty add ./my-ditty --force

# Ditty with a binary
$ comb ditty add ./my-tool --allow-bin --force
```

Local installs are stored under the `local` repo slug (`local/<name>`) and inspected like any other ditty:

```shell-session
$ comb ditty list
$ comb get myprovider:ditty:local/my-ditty
$ comb check config --origins
```

## Generating and verifying `index.toml` (`comb ditty index`)

Multi-ditty repositories (including `NavistAu/beachcomber-cove`) expose a root `index.toml` consumed by `comb ditty search`:

```shell-session
# Generate (or regenerate) index.toml in the current repository
$ comb ditty index

# CI drift check: exits non-zero with a diff if index.toml is missing or out of date
$ comb ditty index --check
```

## Contributing to `NavistAu/beachcomber-cove`

The default community repository is [`NavistAu/beachcomber-cove`](https://github.com/NavistAu/beachcomber-cove). Pull requests are welcome:

1. Scaffold a ditty with `comb ditty init <name> --author <your-handle>` (or create `<name>/ditty.toml` and any `.toml` config files).
2. Do **not** commit compiled binaries or `.so`/`.dylib` libraries into the repository — host compiled artifacts on your own GitHub Releases (or HTTPS release host) and reference them by URL and `sha256` in `ditty.toml`.
3. Include `source` pointing to the public source repository whenever you declare `[[plugins]]` or `[[bins]]`.
4. Run `comb ditty check` and `comb ditty index --check` locally, then open a pull request. CI validates the manifest and verifies `index.toml` so `comb ditty search` picks it up automatically.
