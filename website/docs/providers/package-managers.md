---
sidebar_position: 7
title: Package managers
---

# Package managers

`brew`, `apt`, `dnf`, `pacman` and `apk` each answer from what the manager already knows: nothing is fetched and
nothing needs `sudo`. Each is off where its tool is not on the daemon's `PATH` (`enabled.template`), and polled hourly.
`brew`, `apt` and `apk` also run again when their package lists or installed-package database change.

| Field | Meaning | Example |
|---|---|---|
| `count` | Outdated packages | `4` |
| `packages` | Their names: `'openssl' in apt.packages` | `["openssl", "curl"]` |
| `checked` | When the package lists were last refreshed, epoch seconds from their files' mtimes; absent when none is found | `1794328194` |

| Provider | Command | Lists dated by |
|---|---|---|
| `brew` | `brew outdated --quiet` with `HOMEBREW_NO_AUTO_UPDATE=1` (brew would otherwise update itself first) | `<brew --repository>/.git/FETCH_HEAD` |
| `apt` | `apt list --upgradable` | newest `Packages`/`Release` file in `/var/lib/apt/lists` |
| `dnf` | `dnf check-update --cacheonly` (exit 100 means updates) | newest `repomd.xml` in dnf's cache |
| `pacman` | `checkupdates --nosync` (pacman-contrib) | `sync/*.db` of its own copy, `${CHECKUPDATES_DB:-${TMPDIR:-/tmp}/checkup-db-$UID}` |
| `apk` | `apk version -l '<'` | `APKINDEX.*` in `/var/cache/apk` or `/etc/apk/cache` |

A manager that fails (no cache yet, a lock) has no fields, not a count of 0.

Refreshing the lists is an action that uses the network, so it is opt-in: `brew`, `dnf` and `pacman` each have a
`refresh` Source that ships **disabled** (`enabled = false`), and runs daily when you switch it on in your configuration:

```toml
[daemon.providers.brew.sources.refresh]
enabled = true
```

`brew.refresh` runs `brew update --quiet`, `dnf.refresh` `dnf makecache --refresh` (as the daemon's user, so it fills
that user's own cache), `pacman.refresh` a plain `checkupdates`, which syncs the copy `pacman` reads. Each adds one
field to its provider, `at`, when it last ran. `apt` and `apk` have none, because `apt update` and `apk update` need
root.

> **Note:** Output parsing for `apt`, `apk`, `dnf`, and `pacman` is verified against recorded fixture output rather than live distribution installs; please report an issue if your package manager version formats output differently.
