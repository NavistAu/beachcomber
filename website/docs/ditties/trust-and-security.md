---
sidebar_position: 2
title: Trust and security
---

# Trust and security

Ditties can ship configs with acting calls (`_.exec()`, `_.url()`, `_.plugin()`), native libraries (`.so`/`.dylib`), and standalone executables (`comb-<name>`). `comb-ditty` integrates directly with beachcomber's [trust model](../concepts/trust.md) so nothing runs without review and checksum verification.

## Unified review on `add` and `update`

When you run `comb ditty add` or `comb ditty update`:

1. `comb-ditty` downloads all referenced assets into a staging directory.
2. Every compiled asset (`[[plugins]]` and `[[bins]]`) is verified against its 64-character `sha256` declared in `ditty.toml`. Any mismatch aborts the install before touching your config or bin directories.
3. Unless auto-trusted or covered by an author trust entry (non-bin updates only), `comb-ditty` displays a single unified review table covering:
   - **Configs:** acting lines flagged with `!` (using the same review renderer as `comb trust`).
   - **Plugins:** target path, file size, `sha256`, `source` URL, and exported C symbols (`nm`).
   - **Bins:** binary name, target triple, file size, `sha256`, and `source` URL.
4. Confirming in an interactive terminal records approvals in `trust.json` and moves the staged files atomically into place. Non-interactive runs without prior trust fail cleanly — `comb-ditty` never approves untrusted assets silently.

## Execution-time verification

- **Configs:** Acting lines in `${XDG_CONFIG_HOME:-~/.config}/beachcomber/ditties/` are trust-gated on every daemon load and live reload, matching `.comb.toml`.
- **Plugins:** Installed under `${XDG_CONFIG_HOME:-~/.config}/beachcomber/plugins/` and verified by hash before `dlopen`.
- **Managed binaries:** Stored per-ditty under `${XDG_DATA_HOME:-~/.local/share}/beachcomber/ditties/<repo-slug>/<path...>/bin/` and symlinked into `${XDG_DATA_HOME:-~/.local/share}/beachcomber/bin/`. Before `exec`ing any managed binary — via `comb <name>` or `comb ditty run` — `comb` re-verifies its SHA-256 against `trust.json` and refuses to run it if missing or modified on disk.

## The `--allow-bin` gate

Non-official ditties that declare `[[bins]]` are refused unless you explicitly pass `--allow-bin`:

```shell-session
$ comb ditty add owner/some-tool --allow-bin
$ comb ditty update some-tool --allow-bin
```

- `--allow-bin` is required even if you have trusted the ditty's author.
- `--force` only permits reinstalling the *same* ditty and **never** bypasses trust prompts or `--allow-bin`.

## Official `NavistAu` auto-trust

Official first-party ditties (such as `comb/ui` and `comb/showcase`) install without `--allow-bin` or a manual trust prompt, under strict pinning rules:

- `author` must be exactly `"https://github.com/NavistAu"`.
- The manifest must be fetched from the unmodified built-in `NavistAu/beachcomber-cove` (`main`) repository.
- Every compiled asset URL (`[[plugins]]` and `[[bins]]`) must be under `https://github.com/NavistAu/beachcomber/releases/download/` with no path traversal.
- SHA-256 verification still runs on every download and before `exec`.

Overriding the repository via `ditties.toml` (`repo = "..."`) or `BEACHCOMBER_DITTY_REPO` **always** disables official auto-trust. Any non-official repository or local path claiming `author = "https://github.com/NavistAu"` is rejected.

## Author trust (`ditty-authors.json`)

When you trust an author, future **config and plugin** installs/updates from that author skip interactive re-approval (SHA-256 verification still runs). **Bins** still require `--allow-bin` and explicit review.

Author approvals are stored in `${XDG_CONFIG_HOME:-~/.config}/beachcomber/ditty-authors.json` using canonical HTTPS author URLs, optionally narrowed to a specific `--repo` and/or `--path` prefix (matched on whole path segments, so `--path comb` covers `comb/ui` but never `combo`). Manage them with `comb ditty trust` / `comb ditty untrust` (or `comb trust --author`):

```shell-session
# Trust an author across all repositories and paths (interactive terminal)
$ comb ditty trust https://github.com/alice

# Scope trust to a specific repository and/or subpath prefix
$ comb ditty trust https://github.com/alice --repo NavistAu/beachcomber-cove --path themes

# List all trusted ditty authors
$ comb ditty trust --list

# Revoke author trust (must match the trusted --repo / --path scope)
$ comb ditty untrust https://github.com/alice --repo NavistAu/beachcomber-cove --path themes
```

## Platform target rules & collisions

- **Linux ABI safety:** `[[plugins]]` strictly require an exact target triple match (`x86_64-unknown-linux-gnu` vs `musl`) so `dlopen` never loads a mismatched libc ABI. `[[bins]]` on Linux `*-unknown-linux-gnu` may fall back to a static `*-unknown-linux-musl` binary when no `gnu` artifact is published.
- **Bin collisions:** If another installed ditty already provides `comb-<cmd>`, the new binary is still installed in its own ditty directory, `comb-ditty` prints a warning, and you can invoke it via `comb ditty run <repo>/<subpath...>/<cmd>`. Official `NavistAu` ditties always win top-level symlinks.
- **Redirect stubs & lifecycle flags:** A manifest declaring `moved_to` is refused by `comb ditty add` with the replacement command; `comb ditty update` prints a migration notice and leaves the existing installation untouched rather than deleting or overwriting it. `deprecated` and `archived` entries still go through normal trust and SHA-256 verification if installed.
- **Plugin & unmanaged file collisions:** Installing a plugin filename already owned by another installed ditty or an unmanaged user file in `plugins/` is refused with a warning naming the owner.
- **Provider / Source collisions:** If a newly installed ditty defines a Source or template leaf already defined by another ditty, `comb-ditty` warns on install and points you to `ditties.toml` order and `comb status --tree`.
