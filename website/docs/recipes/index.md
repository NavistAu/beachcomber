---
title: Recipes
sidebar_position: 0
slug: /recipes
---

# Recipes

Small configurations that each do one fun thing, and show a part of comb while they do it. Every recipe's files live
in [`examples/recipes/`](https://github.com/NavistAu/beachcomber/tree/develop/examples/recipes), and a test runs each
one, so the text on these pages is the text that works.

New to comb's Sources? Start with [Quote of the day](./quote-of-the-day.mdx).

## From the web

- [**Quote of the day**](./quote-of-the-day.mdx) — `“Success is not the result of making money…” — Earl Nightingale`. The smallest Source; start here.
- [**Local weather**](./weather.mdx) — `21.3° ▁▅█ (avg 19.4°)`. Open-meteo, a day of history as a sparkline, and an answer that survives a restart with the network off.
- [**Next One Piece episode**](./one-piece.mdx) — `Episode 1181 airs in 2d3h`. A GraphQL POST an hour apart, the countdown rendered on every read.
- [**ISS pass**](./iss-pass.mdx) — `🛰 look NW in 3h12m, up to 58.7°`. The next station pass, with the API key in a secrets file and a bad key stopping the Source.
- [**Hacker News top story**](./hacker-news.mdx) — a spinner, then the top story as a link. One Source calling another, and a prompt that never blocks.
- [**Home Assistant**](./home-assistant.mdx) — `🔒 2 lights on`. A revoked token keeps the last answer, and `comb get -v` names the 401.
- [**Office thermostat wars**](./thermostat-wars.mdx) — `18° ▅█▁ -3° today, 3 moves, last by Dana`. Setpoint history, a sparkline and a `comb watch` alert.
- [**Business pulse**](./business-pulse.mdx) — `📈 3 signups · 2 orders today`. Read-only SQL against the database, with the DSN from `_.secret()`.

## From this machine

- [**Today's Wordle**](./wordle.mdx) — `Wordle #1998`. The answer is one `comb get` away. We're not your mum.
- [**Now playing**](./now-playing.mdx) — `Eiffel 65 — Blue`. One cached command feeds every field, and it is skipped while the app is closed.
- [**Dev server up?**](./dev-server.mdx) — `▲ localhost:3000` once the port answers, a spinner while it starts. Two checks in a client template, no Source.
- [**Coffee-shop detector**](./coffee-shop.mdx) — 🏠, ☕ or 🔒☕ from the gateway, resolvers and VPN interfaces.
- [**Pomodoro**](./pomodoro.mdx) — a bar that drains over 25 minutes. A put's ttl and the `:cache` facet, no timer.
- [**Tech-debt meter**](./tech-debt.mdx) — `9 TODO ▁█`. A memoised `rg` count, a daily history gate, and a sparkline.
- [**Shell-history stats**](./shell-history.mdx) — `⌨ 6 commands, git status the favourite, 33% failed`. atuin's database, read as it is.
- [**Worst battery day this month**](./worst-battery-day.mdx) — `🪫 worst day this month: 2026-12-05, down to 12%`. SQL over the history comb already keeps.
- [**node_modules, in black holes**](./node-modules-mass.mdx) — `shop 1.4.0  1.0G of node_modules, a black hole 3.2 am across`.
- [**Rust target/, in blue whales**](./rust-target-whales.mdx) — `0.3.1  3.2M t of target/, 21k blue whales 🐳`. It reruns when `target/` changes, not on a timer.
- [**The Norway problem**](./norway-problem.mdx) — comb reads `["GB","NO","SE"]`; PyYAML reads `['GB', False, 'SE']`. One YAML file, two parsers.
- [**Banana scale**](./banana-scale.mdx) — `🍌🍌🍌🍌🍌`. Unpushed lines, printed on A4 and laid end to end.
- [**Claude odometer**](./claude-odometer.mdx) — `$12.50 today · 2.0M tokens · 160k tokens/$ · $3.5/h`. A Source that keeps history, then asks it questions.
- [**Presentation mode**](./presentation-mode.mdx) — your cloud prompt segments go blank while you share your screen. An override above every layer, lifted with `comb rm`.
- [**Vibe check**](./vibe-check.mdx) — `💀`. Monday, rain, a dirty repo and a low battery.
- [**Werewolf mode**](./werewolf-mode.mdx) — `🌕` in the prompt, and a pre-push hook that stays home on a full moon. A 20-line C plugin does the arithmetic.

## Deploy guards

- [**Mercury Retrograde**](./mercury-retrograde.mdx) — `Mercury is in retrograde. Push refused.` A pre-push hook on `comb --strict` exit codes, with an override that lapses on its own.
- [**Don't deploy on Friday**](./dont-deploy-on-friday.mdx) — `Not pushing to main after 15:00 Thursday (Australia/Sydney time).` The repo's `.comb.toml` holds the team's zone and cutoff.
- [**Deploy freeze**](./deploy-freeze.mdx) — `Deploy freeze: Holiday freeze.` A Source in the repo reads the freeze calendar, off until you trust the file.
- [**Magic 8-Ball**](./magic-8-ball.mdx) — `Outlook not so good.` One draw an hour, the same in every terminal, until you shake it.
- [**Deploy confidence gauge**](./deploy-confidence.mdx) — `pushing at 10% confidence. Ballsy.` A 0-100 score, a hook that only comments, and a servo that points at it.

## Case study

- [**Claude Code, as comb sees it**](./claude-code.mdx) — three programs that never call each other, sharing one state tree.
