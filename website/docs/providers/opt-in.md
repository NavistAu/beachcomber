---
sidebar_position: 9
title: Opt-in providers
---

# Opt-in providers

## github

Repository star counts and composable daily/weekly/monthly pseudo-rollups for git repositories whose `.git/config`
references a `github.com` remote. Ships disabled (`enabled = false`) in `defaults/github.toml` because it queries
`api.github.com`. Enable it in `config.toml`:

```toml
[daemon.providers.github]
enabled = true
```

| Field | Meaning | Example |
|---|---|---|
| `stars` | Current repository star count, polled hourly and [persisted](../reference/template-library.mdx) to `history` for 7 days | `1420` |
| `stars_delta_1d` | 24h star delta from `github.stars` history, [memoised](../concepts/cache.md) 24h and persisted 1y (`max_rows=365`) | `12` |
| `stars_delta_7d` | 7d star delta from `github.stars` history, memoised 24h and persisted 1y (`max_rows=365`) | `85` |
| `stars_delta_30d` | 30d star delta rolled up from persisted `stars_delta_1d` memos, memoised 24h and persisted 1y | `310` |
