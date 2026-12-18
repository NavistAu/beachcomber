---
sidebar_position: 1
title: Guides
---

# Guides

Task-focused walkthroughs with working examples you can copy and adapt.

| Goal | Guide |
|---|---|
| Learn everyday CLI commands (`get`, `status`, `watch`, `put`) | [Command Tour](./common-commands.md) |
| Write Jinja expressions with comb's filters and functions | [Template functions](./template-functions.md) |
| Run a command or script and cache its output | [Cache command output](./from-a-command.md) |
| Read and parse local files (`package.json`, `Cargo.toml`, etc.) | [Read and parse files](./from-files.md) |
| Fetch and cache JSON/text from an HTTP API | [Cache an API response](./from-an-http-api.md) |
| Push state from your own scripts or apps | [Store your own values](./data-you-push.md) |
| Compose existing providers into a custom template provider | [Template providers](./template-namespaces.md) |
| Retune, override, or disable a built-in provider | [Change a built-in provider](./change-a-shipped-provider.md) |
| Render progress bars and sparklines in prompts or TUIs | [Progress bars and sparklines](./progress-bars-and-sparklines.md) |
| Call native C/Rust shared libraries inside the daemon | [Shared-library plugins](./plugins.md) |
| Tune shell prompts, TUIs, and Sources for lowest latency | [Tuning for speed](./tuning-for-speed.md) |

**Choosing the cheapest source:** prefer pushing values you already have (`comb put`/`persist`) → reading local files (`| read`) → HTTP APIs (`_.url()`) → spawning commands (`_.exec()`).
