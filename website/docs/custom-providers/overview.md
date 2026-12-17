---
sidebar_position: 1
title: Overview
---

# Guides

Each guide here solves one job, with a complete example you can paste in and adapt. They build on
[How comb works](../concepts/values-and-names.md), so read that first if sources, puts and templates are new.
[A value's life](../concepts/a-values-life.md) explains how a value is kept current.

## Pick the guide for your value

| I want to… | Guide |
|---|---|
| learn the everyday CLI commands (`get`, `status`, `watch`, `put`) | [Command Tour](./common-commands.md) |
| shape, colour, or compute text with comb's own functions | [Template functions](./template-functions.md) |
| show the output of a command or script | [From a command](./from-a-command.md) |
| read something from a file, like a version in `package.json` | [From files](./from-files.md) |
| fetch something from a web API | [From an HTTP API](./from-an-http-api.md) |
| push data another program already knows, like a deploy status | [Data you push](./data-you-push.md) |
| define a fixed value, or one composed from other values | [Template namespaces](./template-namespaces.md) |
| retune, override, or disable a built-in provider | [Change a built-in provider](./change-a-shipped-provider.md) |
| call native code cheaply inside the daemon | [Shared-library plugins](./plugins.md) |
| squeeze latency out of shell prompts, TUIs, or custom Sources | [Tuning for speed](./tuning-for-speed.md) |

## The cheapest way first

If more than one guide fits, pick the one that does the least work per update: reading a file costs least, then a web
request, then running a command. A program that already knows the value and puts it costs nothing to keep fresh.
