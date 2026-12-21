---
sidebar_position: 3
title: Authoring and contributing
---

# Authoring and contributing

A ditty is a directory containing a `ditty.toml` manifest and any `.toml` config files it references.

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

## Contributing to `NavistAu/beachcomber-cove`

The default community repository is [`NavistAu/beachcomber-cove`](https://github.com/NavistAu/beachcomber-cove). Pull requests are welcome:

1. Create a top-level directory `<name>/` containing `ditty.toml` and any `.toml` config files.
2. Do **not** commit compiled binaries or `.so`/`.dylib` libraries into the repository — host compiled artifacts on your own GitHub Releases (or HTTPS release host) and reference them by URL and `sha256` in `ditty.toml`.
3. Include `source` pointing to the public source repository whenever you declare `[[plugins]]` or `[[bins]]`.
4. Open a pull request. CI validates the manifest and regenerates the root `index.toml` on merge so `comb ditty search` picks it up automatically.
