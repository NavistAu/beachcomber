---
title: Recipes
sidebar_position: 0
slug: /recipes
---

# Recipes

Small, self-contained configurations that each demonstrate a specific comb feature. Every recipe lives in
[`examples/recipes/`](https://github.com/NavistAu/beachcomber/tree/main/examples/recipes) and is verified by automated
tests, so every example on these pages runs as written.

New to comb's Sources? Start with [Quote of the day](./quote-of-the-day.mdx).

## From the web

- [**Quote of the day**](./quote-of-the-day.mdx) — `“Success is not the result of making money…” — Earl Nightingale`. Minimal HTTP Source polled hourly; start here.
- [**Local weather**](./weather.mdx) — `21.3° ▁▅█ (avg 19.4°)`. Polls Open-Meteo, renders a 24-hour sparkline from history, and falls back to persisted disk data across restarts and outages.
- [**Next One Piece episode**](./one-piece.mdx) — `Episode 1181 airs in 2d3h`. Hourly GraphQL POST with a client-side countdown rendered on every read.
- [**ISS pass**](./iss-pass.mdx) — `🛰 look NW in 3h12m, up to 58.7°`. Next station pass using an API key from a secrets file, stopping the Source on auth errors.
- [**Hacker News top story**](./hacker-news.mdx) — spinner while loading, then the top story as a terminal link. Composes one Source from another without blocking the prompt.
- [**Home Assistant**](./home-assistant.mdx) — `🔒 2 lights on`. Serves the last good value when a token is revoked and surfaces the HTTP 401 in `comb get -v`.
- [**Office thermostat wars**](./thermostat-wars.mdx) — `18° ▅█▁ -3° today, 3 moves, last by Dana`. Persists setpoint history for a sparkline and uses `comb watch` for change alerts.
- [**Business pulse**](./business-pulse.mdx) — `📈 3 signups · 2 orders today`. Runs read-only SQL against a database using a DSN from `_.secret()`.

## From this machine

- [**Today's Wordle**](./wordle.mdx) — `Wordle #1998`. Fetches the daily puzzle JSON; the prompt masks the answer while `comb get` can still read the full field.
- [**Now playing**](./now-playing.mdx) — `Eiffel 65 — Blue`. Shares one cached command across multiple fields and skips execution when the player is closed.
- [**Dev server up?**](./dev-server.mdx) — `▲ localhost:3000` once the port responds, or a spinner while starting. Uses two client-template checks with no Source.
- [**Coffee-shop detector**](./coffee-shop.mdx) — 🏠, ☕, or 🔒☕ derived from the default gateway, DNS resolvers, and VPN interfaces.
- [**Pomodoro**](./pomodoro.mdx) — draining 25-minute progress bar built from `comb put --ttl` and the `:cache` facet, with no background timer.
- [**Tech-debt meter**](./tech-debt.mdx) — `9 TODO ▁█`. Memoised `rg` count with a daily history gate and sparkline.
- [**Shell-history stats**](./shell-history.mdx) — `⌨ 6 commands, git status the favourite, 33% failed`. Queries atuin's SQLite database read-only in place.
- [**Worst battery day this month**](./worst-battery-day.mdx) — `🪫 worst day this month: 2026-12-05, down to 12%`. Runs SQL directly over comb's built-in `history` store.
- [**node_modules, in black holes**](./node-modules-mass.mdx) — `shop 1.4.0  1.0G of node_modules, a black hole 3.2 am across`. Measures `node_modules` size per package root.
- [**Rust target/, in blue whales**](./rust-target-whales.mdx) — `0.3.1  3.2M t of target/, 21k blue whales 🐳`. Watches `target/` so the Source reruns after builds instead of on a timer.
- [**The Norway problem**](./norway-problem.mdx) — comb reads `["GB","NO","SE"]`; PyYAML reads `['GB', False, 'SE']`. Compares YAML 1.2 and YAML 1.1 parsing on the same file.
- [**Banana scale**](./banana-scale.mdx) — `🍌🍌🍌🍌🍌`. Converts unpushed diff line counts into a visual bar.
- [**Claude odometer**](./claude-odometer.mdx) — `$12.50 today · 2.0M tokens · 160k tokens/$ · $3.5/h`. Persists usage history and queries it for daily totals and rates.
- [**Presentation mode**](./presentation-mode.mdx) — blanks cloud prompt segments while screen-sharing using `:final` overrides cleared with `comb rm`.
- [**Vibe check**](./vibe-check.mdx) — `💀`. Combines weather, day of week, git status, battery, and system load via a macro library and runtime template overrides.
- [**Werewolf mode**](./werewolf-mode.mdx) — `🌕` in the prompt and a `pre-push` hook that blocks pushes on a full moon, computed by a 20-line C plugin.

## Deploy guards

- [**Mercury Retrograde**](./mercury-retrograde.mdx) — `Mercury is in retrograde. Push refused.` A `pre-push` hook using `comb --strict` exit codes and a temporary TTL override.
- [**Don't deploy on Friday**](./dont-deploy-on-friday.mdx) — `Not pushing to main after 15:00 Thursday (Australia/Sydney time).` Reads the team's timezone and cutoff from the repo's `.comb.toml`.
- [**Deploy freeze**](./deploy-freeze.mdx) — `Deploy freeze: Holiday freeze.` A repo-local Source reading a freeze calendar, disabled until the file is trusted.
- [**Magic 8-Ball**](./magic-8-ball.mdx) — `Outlook not so good.` Draws once an hour, shared across all terminals, with manual refresh support.
- [**Deploy confidence gauge**](./deploy-confidence.mdx) — `pushing at 10% confidence. Ballsy.` Computes a 0–100 score for a non-blocking hook and a physical servo gauge.

## Case study

- [**Claude Code, as comb sees it**](./claude-code.mdx) — three independent programs sharing one state tree without calling each other.
