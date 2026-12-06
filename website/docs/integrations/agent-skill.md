---
sidebar_position: 12
title: AI Coding Agents (Skill)
---

# AI Coding Agents (`comb` Skill)

beachcomber ships a standard [Agent Skill](https://agentskills.io) directly in the repository at `skills/comb/`. Installing it gives AI coding agents (Claude Code, Antigravity, Codex, OpenCode, and other Agent Skills-compatible harnesses) an accurate, version-synced mental model of `comb` — including the hierarchical facet model, CLI flags, provider authoring, SDK quickstarts, and safety guardrails.

## Install

### Via the Skills CLI

```sh
npx skills add NavistAu/beachcomber
```

### Manual symlink or copy

Clone the repository (or use an existing checkout) and link `skills/comb` into your agent harness's skills directory:

```sh
# Universal / Antigravity / Codex / OpenCode
mkdir -p ~/.agents/skills
ln -s /path/to/beachcomber/skills/comb ~/.agents/skills/comb

# Claude Code
mkdir -p ~/.claude/skills
ln -s /path/to/beachcomber/skills/comb ~/.claude/skills/comb
```

## What the skill provides

The skill uses progressive disclosure so agents load a compact core guide first and pull in detailed references only when needed:

| File | Loaded when |
|---|---|
| `skills/comb/SKILL.md` | Always on activation — core mental model, hierarchical facet cascade, everyday CLI cheatsheet, and agent safety rules |
| `skills/comb/references/cli-and-debugging.md` | Using CLI flags, `-f` output formats, `comb get -vv` provenance traces, `comb check`, `comb status`, or isolated `--socket` testing |
| `skills/comb/references/facets-and-resolution.md` | Addressing `:final`, `:eval`, `:comb`, `:template`, `:cache`, `:template._.macro.*`, non-destructive `put`/`persist`, or directory cascades |
| `skills/comb/references/authoring-providers.md` | Writing daemon Sources (`root`/`data`/`result`/`return`), `poll`/`watch`/`ttl`/`nearest`, `_.exec`/`_.url`/`_.sql`/`_.secret`, templates, or `.comb.toml` |
| `skills/comb/references/sdks.md` | Integrating `comb` from Python, Node.js/TypeScript, Go, Ruby, or Lua |

## Built-in safety rules

The skill instructs agents to follow safe operational habits automatically:

- Use `comb kill` (never `pkill` / `killall`), and use `--socket <tmp>` for isolated test daemons.
- Pass valid JSON to `comb put` and `comb persist` (`'"hello"'`, not `hello`).
- Diagnose unexpected values with `comb get -vv <key>` before guessing.
- Run `comb check config` after editing `config.toml`, `conf.d/*.toml`, or `.comb.toml`.
- Keep credentials out of TOML files by using `_.secret(...)` or `shuhi`.
- Respect `.comb.toml` trust boundaries instead of auto-trusting unreviewed repository files.
