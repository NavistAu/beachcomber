---
sidebar_position: 5
title: Template Library
---

import { ItemTable, Item, SubTable, SubRow } from '@site/src/components/TemplateRef';

# Template Library

Beachcomber templates use [MiniJinja](https://docs.rs/minijinja/) (Jinja2 syntax). All standard [MiniJinja built-in filters](https://docs.rs/minijinja/latest/minijinja/filters/index.html) (`default`, `join`, `select`, `round`, `format`, ...) and [built-in functions](https://docs.rs/minijinja/latest/minijinja/functions/index.html) (`range`, `dict`, `namespace`, ...) are always available; this page documents the additional library Beachcomber adds.

## Reading the tables

Each table marks where an item can run across three columns:

- **Client** — `[client.providers.*]` template leaves, `comb get -f`, `comb eval`, `comb status` rows, and SDK `get`/`eval` calls.
- **Source** — `[daemon.providers.<p>.sources.<s>]` (`root`, `data`, `result`, and `enabled`). Runs in the background on a poll/watch schedule, so IO, processes, clock/randomness, HTTP, SQL, secrets, and plugins are allowed.
- **Provider** — `[daemon.providers.<p>]` combining expressions (`template`, `data`, `result` / `result.<field>`, and `return`) that shape already-cached Source values synchronously on every read. Restricted to pure items so reads stay in the tens of microseconds.

`✓` means available, `—` means unavailable (load error or refusal), and a short label (`exec`, `leaf`, `loopback`) notes a condition.

## Core rules

- **Functions live under `_`; bare names are providers.** Call every Beachcomber function through `_`: `_.lup('.git')`, `_.now()`, `_.exec('ls')`, `_.log.warn('no agent')`, `_.fail('gone')`. Any bare identifier resolves to a provider (or `put` namespace), so `{{ now.x }}` reads a provider named `now`. Filters stay bare (`'ls' | exec()`, `a | merge(b)`), as do MiniJinja's own functions (`range`, `dict`, `namespace`, `debug`). *(Pre-0.11 configs can be updated automatically with [`comb migrate`](./cli-commands.md#comb-migrate).)*
- **One name, one form.** Every item is either a filter or a function, with no aliases — except `merge`, `exec`, and `execa`, which support both forms.
- **Absent in, absent out.** Passing `none` or undefined into any filter returns `undefined` (including MiniJinja built-ins like `none | upper`). Only `default`/`d`, `bool`, `tojson`, `pprint`, `safe`, and `escape`/`e` inspect or render absence.
- **Empty string counts as absent** for parse and path filters (`'' | fromjson`, `'' | fromini`, `'' | basename`, `'' | dirname` → `undefined`).
- **Text filters accept scalars** (numbers and booleans coerce to text; lists and maps error). Bad input errors as `name(): why`.

---

## Data and formatting

### Filters

<ItemTable>
  <Item sig="a | merge(b, ...)" client source provider>

Deep-merges objects left to right (later keys win). A `none` leaf removes that key. Absent operands are ignored; if nothing remains, returns `undefined`.

  </Item>
  <Item sig="v | pluck(path)" client source provider>

Deep lookup using key-path grammar (`a.b[0]`, `[-1]`, `['k.y']`). Returns `undefined` on any miss.

  </Item>
  <Item sig="obj | map('filter', arg...)" client source provider>

Applies a filter to every value of an object while preserving its keys. On a list, behaves as MiniJinja's standard `map`.

  </Item>
  <Item sig="obj | pick(key, ...)" client source provider>

Returns a copy of `obj` containing only the named keys (missing keys are skipped). Errors if `obj` is not an object or a key is not a string.

  </Item>
  <Item sig="obj | omit(key, ...)" client source provider>

Returns a copy of `obj` without the named keys. Same error rules as `pick`.

  </Item>
  <Item sig="n | clamp(lo, hi)" client source provider>

Clamps `n` to `lo..=hi`. Either bound may be `none` for an open bound: `(w - 6) | clamp(0, none)`. Errors if any operand is not a number or `lo > hi`.

  </Item>
  <Item sig="v | truthy" client source provider>

Coerces bool-like text or numbers to a boolean: `true`/`1`/`yes`/`on` (trimmed, any case) → `true`; `false`/`0`/`no`/`off`/`''` → `false`; numbers are `true` unless zero. Other strings error; absent returns `undefined`.

  </Item>
  <Item sig="v | fmt(template)" client source provider>

Formats a truthy value into `template`, replacing `{}` with `v` — or returns `template` literally when it has no `{}` (e.g. `git.dirty | fmt('*')`, `git.behind | fmt(' ⇣{}')`). Absent or falsy values (`0`, `""`, `false`, empty list/map) return `undefined` and render nothing.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.merge(a, ...) / _.merge(list)" client source provider>

Function form of `merge`; accepts variadic objects or a single list of objects.

  </Item>
</ItemTable>

---

## Text, regex, and terminal styling \{#text-and-terminal\}

### Regex filters

Patterns use [Rust `regex` syntax](https://docs.rs/regex/latest/regex/#syntax) with Unicode classes and case folding. Invalid patterns error before inspecting the subject.

<ItemTable>
  <Item sig="s | regex_search(pattern)" client source provider>

Returns the first match as a list — full match at `[0]`, then each capture group (`none` if unmatched): `('v22.1.0' | regex_search('(\d+)\.(\d+)'))[1]` → `'22'`. Returns `undefined` on no match.

  </Item>
  <Item sig="s | regex_replace(pattern, repl, count=0)" client source provider>

Replaces matches with `repl` — all matches when `count=0`, otherwise the first `count`. Capture groups use `$1` or `${name}` (write `${1}x` so `$1x` is not parsed as group `1x`): `branch | regex_replace('^feat/', '')`.

  </Item>
</ItemTable>

### Measurement and number formatting filters

<ItemTable>
  <Item sig="s | width" client source provider>

Display width in terminal columns: `'💭 x' | width` → `4`.

  </Item>
  <Item sig="s | pad(n, align='left')" client source provider>

Pads `s` with spaces to `n` columns (`align`: `'left'`, `'right'`, or `'center'`, with `center` putting the floor of half the gap on the left). Strings already wider than `n` (or negative `n`) return unchanged.

  </Item>
  <Item sig="s | truncate(n, end='…', middle=false)" client source provider>

Truncates `s` to `n` terminal columns with `end` counted inside `n`: `'abcdef' | truncate(4)` → `'abc…'`. With `middle=true`, keeps both ends (`'feature/long-name' | truncate(12, middle=true)` → `'featur…-name'`). Drops `end` if wider than `n`; drops wide characters straddling the cut whole; never splits ANSI/OSC escape sequences.

  </Item>
  <Item sig="n | ramp(thresholds, values)" client source provider>

Returns `values[i]` for the first threshold `t` where `n < t`, else the last value. Thresholds must ascend and `values` must have `len(thresholds) + 1` items: `p | ramp([50, 80], [th.green, th.orange, th.red])`.

  </Item>
  <Item sig="r | pct(digits=0)" client source provider>

Formats a ratio as a percentage (`0.423 | pct` → `'42%'`), rounded as `'%.Nf' | format` (`digits` up to 20).

  </Item>
  <Item sig="n | compact" client source provider>

Formats a number with suffixes `k M G T P` chosen after rounding: `1234` → `'1.2k'`, `56789` → `'57k'`, `999950` → `'1.0M'`.

  </Item>
  <Item sig="n | bytes" client source provider>

Formats a byte count in 1024-based units `B K M G T P`: `1288490188` → `'1.2G'`. Negative numbers error.

  </Item>
</ItemTable>

### Styling filters

Every styling filter closes with a full reset (`\e[0m`), emits nothing for empty text, and nests cleanly (`x | fg(c) | bg(d) | bold`).

<ItemTable>
  <Item sig="s | fg(colour), s | bg(colour)" client source provider>

Wraps `s` in a foreground or background ANSI colour sequence (see colour rules below).

  </Item>
  <Item sig="s | bold, dim, italic, underline, invert" client source provider>

Applies SGR attributes 1, 2, 3, 4, and 7.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.hyperlink(url, text)" client source provider>

Wraps `text` in an OSC 8 terminal hyperlink to `url`. Absent `text` returns `undefined`; absent `url` returns `text` unlinked; non-string `url` or control characters in `url` error.

  </Item>
  <Item sig="_.icon(name)" client source provider>

Returns a single Nerd Fonts glyph by name without the `nf-` prefix: `_.icon('dev-git')`, `_.icon('fa-github')`, `_.icon('md-folder')`. Unknown names error with the bundled Nerd Fonts version.

  </Item>
  <Item sig="_.file_icon(path)" client source provider>

Returns an uncoloured Nerd Fonts glyph for `path` (via nvim-web-devicons tables), matching exact basename, lowercased basename, then longest extension (`x.test.ts` matches `test.ts` before `ts`), falling back to a plain file glyph. Never errors on unknown filenames; absent/empty `path` returns `undefined`.

  </Item>
</ItemTable>

### Display width, colours, and `NO_COLOR`

- **Display width:** `width`, `pad`, `truncate`, and `_.bar` count terminal columns (wide/emoji = `2`, combining marks and ANSI/OSC escapes = `0`).
- **Colours:** Named colours (`black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`, plus `bright_*`), 256-colour indices (`0`–`255`), or 24-bit hex (`#rrggbb`). Bare `rrggbb`, `#rgb`, and `rgb()` error; `none` applies no colour.
- **Colour depth:** `COLORTERM=truecolor|24bit` → 24-bit; `TERM` containing `256color` → 256-colour; otherwise 16-colour (deeper colours map to nearest supported).
- **`NO_COLOR`:** When `NO_COLOR` is non-empty in the render environment, no styling item emits escape sequences (`_.hyperlink` and `_.bar` included).

---

## Widgets

### Progress bars (`_.bar`) \{#bars\}

<ItemTable>
  <Item sig="_.bar(width, part, ..., empty=none, fill_fg=none, text_fg=none, label_fg=none, bold=false)" client source provider>

Renders a styled row exactly `width` terminal columns wide, composed of **labels** (string or `{'label': text, 'fg': colour, 'bg': colour}`) and **tracks** (mappings with `value`, below). Labels take their own width; tracks split the remaining columns equally (floor on earlier tracks). Shared defaults can be splatted with `**style`.

<SubTable headers={['Track key', 'Meaning', 'Default']}>
  <SubRow name="value" def="required">Fill fraction `0`–`1`, stacked list of `[fraction, colour]` pairs, or `none`</SubRow>
  <SubRow name="colour" def="required (numeric)">Fill colour (errors if `value` is a stacked list)</SubRow>
  <SubRow name="from_right" def="false">Grow fill from the right edge</SubRow>
  <SubRow name="marker" def="none">Fraction `0`–`1` placing a single marker column, or `none`</SubRow>
  <SubRow name="marker_round" def="'round'">`'round'` or `'floor'` for converting `marker × track_width` to a column</SubRow>
  <SubRow name="marker_char" def="'▏'">Single-column marker glyph</SubRow>
  <SubRow name="marker_fg" def="region fg">Foreground colour of the marker</SubRow>
  <SubRow name="text" def="''">Overlay text aligned to the track's start (truncated/padded to track width)</SubRow>
  <SubRow name="text_fg" def="bar text_fg">Foreground colour for overlay text over the unfilled portion</SubRow>
</SubTable>

  </Item>
</ItemTable>

```jinja
{{ _.bar(26,
       {'value': 0.30, 'colour': th.orange, 'from_right': true, 'marker': 0.16, 'text': ' 30%      '},
       '  5H  ',
       {'value': 0.16, 'colour': th.green, 'text': ' 4h12m'},
       empty=th.bar_empty, fill_fg=th.bar_dark_fg, text_fg=th.bar_label_fg, label_fg=th.bar_label_fg, bold=true) }}
```

### Sparklines (`_.spark`)

<ItemTable>
  <Item sig="_.spark(values, lo=none, hi=none)" client source provider>

Renders a sparkline of block glyphs (`▁▂▃▄▅▆▇█`), one per number, scaled from `lo` to `hi` (defaulting to the data's min/max): `_.spark([1, 5, 3, 8])` → `'▁▅▃█'`. Out-of-range values clamp, `none` renders as a space, and equal bounds draw the middle glyph.

  </Item>
</ItemTable>

---

## Hashing and encoding

### Filters

<ItemTable>
  <Item sig="v | hash(alg)" client source provider>

Lowercase hex digest using `md5`, `sha1`, `sha256`, or `crc32` (8 hex digits): `'beachcomber' | hash('crc32')` → `'48484316'`. Strings hash UTF-8 bytes; other values hash key-sorted JSON.

  </Item>
  <Item sig="s | b64encode" client source provider>

Standard base64 with padding: `'hi' | b64encode` → `'aGk='`.

  </Item>
  <Item sig="s | b64decode" client source provider>

Decodes base64 (padding optional) to UTF-8 text. Errors on invalid base64 or non-UTF-8 bytes.

  </Item>
  <Item sig="v | urlencode" client source provider>

MiniJinja's URL encoder: percent-encodes a string, or encodes a mapping as a query string (`{'q': 'a b'}` → `'q=a%20b'`).

  </Item>
</ItemTable>

---

## Time and durations \{#time-and-durations\}

Durations are written as a number of seconds or whole numbers with units `d`, `h`, `m`, `s`, or `ms`, largest first (`'1h30m'`, `'2d3h'`, `'250ms'`). Timestamps are Unix epoch seconds (integer or float), and a single render shares one frozen clock across every `_.now()` call.

### Filters

<ItemTable>
  <Item sig="d | seconds" client source provider>

Converts a duration string to seconds (integer when whole): `'1h30m' | seconds` → `5400`, `'250ms' | seconds` → `0.25`. Non-negative numbers pass through; negative numbers error.

  </Item>
  <Item sig="n | duration(parts=2, floor='ms')" client source provider>

Formats seconds as a compact duration with up to `parts` consecutive units from the largest non-zero unit, dropping trailing zeros and truncating below `floor`: `7500 | duration` → `'2h5m'`, `2530 | duration(floor='m')` → `'42m'`. Zero renders as `'0s'` (`'0m'` with `floor='m'`).

  </Item>
  <Item sig="t | strftime(fmt, tz=none)" client source>

Formats epoch timestamp `t` using `strftime` directives (`%F`, `%H:%M`, `%Z`, ...) in `tz`, else `TZ` from the render environment, else the system time zone: `_.now() | strftime('%H:%M')` → `'14:05'`.

  </Item>
  <Item sig="s | fromiso" client source>

Parses an ISO 8601 / RFC 3339 date-time into epoch seconds (`'2026-10-07T03:00:00Z'` → `1791342000`). Strings without an offset use the render's time zone; date-only strings resolve to midnight; fractional seconds return a float. Empty string is absent; malformed text errors.

  </Item>
  <Item sig="t | ago(parts=2, floor='s')" client source>

Relative time between `t` and `_.now()`: `(_.now() - 11520) | ago` → `'3h12m ago'`; future timestamps render as `'in 3h12m'`; deltas below `floor` render as `'now'`.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.now()" client source>

Current render clock in whole Unix epoch seconds.

  </Item>
  <Item sig="_.spinner(frames, step='1s')" client source>

Returns `frames[floor(now / step) % len]`, where `frames` is a string (iterated by character) or list and `step` is a duration: `_.spinner('◐◓◑◒')`.

  </Item>
</ItemTable>

---

## Numbers and randomness \{#numbers-and-chance\}

Randomness from `_.rand` and `choice` is non-cryptographic (suitable for status lines, never for secrets or tokens). To hold a random draw across prompts, pair `choice` with [`cache()`](../concepts/cache.md).

### Filters

<ItemTable>
  <Item sig="n | floor, n | ceil" client source provider>

Greatest integer `<= n` / least integer `>= n` (integers pass through). Errors on non-numbers, NaN, infinity, or values outside 64-bit integer range.

  </Item>
  <Item sig="seq | choice" client source>

Picks one element uniformly at random from a list (collecting lazy sequences first) or one character from a string. Empty or absent returns `undefined`; maps error.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.rand() / _.rand(lo, hi)" client source>

With no arguments, returns a float in `[0, 1)`. With two integers, returns an inclusive integer in `[lo, hi]` (`_.rand(1, 6)` rolls a die). If either bound is a float, returns a float in `[lo, hi)` (`lo == hi` returns `lo`). Bounds are positional only and must be finite numbers with `lo <= hi`.

  </Item>
</ItemTable>

---

## Paths, files, and parsing \{#files-and-parsing\}

### Path filters

<ItemTable>
  <Item sig="p | basename" client source provider>

Last path component (POSIX `basename`): `'/a/b/'` → `'b'`, `'/'` → `'/'`.

  </Item>
  <Item sig="p | dirname" client source provider>

Parent directory (POSIX `dirname`): `'/a/b/c.txt'` → `'/a/b'`, `'c.txt'` → `'.'`.

  </Item>
  <Item sig="p | expanduser" client source provider>

Expands a leading `~` using the render's `HOME`. Errors on `~user` or unset `HOME`; `''` returns `undefined`.

  </Item>
  <Item sig="p | ext" client source provider>

File extension without the leading dot: `'a.tar.gz'` → `'gz'`. Returns `undefined` when absent or for dotfiles such as `'.bashrc'`.

  </Item>
  <Item sig="p | relpath(base)" client source provider>

Lexical relative path from `base` to `p` without following symlinks: `'/a/x' | relpath('/a/b')` → `'../x'`. Relative operands resolve against the render directory (errors in provider expressions).

  </Item>
  <Item sig="p | shorten_path(n=1)" client source provider>

Replaces `HOME` with `~`, then shortens every component except the last `n` to its first character (keeping one extra character after a leading `.`): `'/Users/j/ws/beachcomber/docs' | shorten_path(2)` → `'~/w/beachcomber/docs'`.

  </Item>
  <Item sig="p | realpath" client source>

Canonical absolute path with symlinks resolved (relative to render directory and `HOME`). Missing paths or `''` return `undefined`.

  </Item>
</ItemTable>

### File and parsing filters

<ItemTable>
  <Item sig="p | read" client source>

Reads a file as UTF-8 text (relative to render directory; `~` expands `HOME`). Missing files return `undefined`.

  </Item>
  <Item sig="p | stat" client source>

Returns `{size, mtime, kind, mode}` for `p` without following a final symlink (`kind`: `'file'`, `'dir'`, `'symlink'`, `'other'`; `mtime`: epoch seconds; `mode`: numeric permission bits, e.g. `0o640` → `416`). Missing paths or `''` return `undefined`.

  </Item>
  <Item sig="pattern | glob" client source>

Expands a shell-style glob to a sorted list of paths (`'*.tf' | glob | length > 0`). `*`, `?`, `[..]` match one component; `**` crosses directories; dotfiles require a leading `.`; trailing `/` matches directories only. No match returns `[]`; invalid patterns error.

  </Item>
  <Item sig="s | fromjson(strict=true)" client source provider>

Parses JSON text into data. With `strict=false`, invalid JSON returns `undefined` and emits a warning visible in `comb get -v`.

  </Item>
  <Item sig="s | fromini" client source provider>

Parses INI text into nested objects. Invalid INI errors.

  </Item>
  <Item sig="s | fromtoml" client source provider>

Parses a TOML document into a map (datetimes become strings): `'Cargo.toml' | read | fromtoml | pluck('package.version')`.

  </Item>
  <Item sig="s | fromyaml" client source provider>

Parses a single YAML document into data: `'~/.kube/config' | read | fromyaml | pluck('current-context')`. Empty or comment-only text returns `undefined`; invalid YAML or multi-document streams error.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.lup(name, all=, files=, dirs=, follow=, git=, root=)" client source>

Walks upward from the render directory to find the nearest entry named `name` (e.g. `_.lup('.git')`). Returns `undefined` if not found.

  </Item>
</ItemTable>

---

## System checks and commands \{#checks\}

### Filters

<ItemTable>
  <Item sig="name | which" client source>

Full path of the first executable regular file named `name` on the render's `PATH` (or that literal path if `name` contains `/`), else `undefined`. In daemon runs, each searched directory is tracked so newly installed tools invalidate the cache and re-arm `_.log.fatal`-stopped Sources.

  </Item>
  <Item sig="pattern | pgrep(regex=false, full=false)" client source>

Sorted list of matching PIDs across all users, or `undefined` if none match. Matches process names as a glob by default (`'OrbStack' | pgrep`, `'com.docker.*' | pgrep`); `regex=true` uses a regex; `full=true` matches the full command line where readable.

  </Item>
  <Item sig="target | listening" client="loopback" source>

Returns `true` if `target` accepts a connection within 200 ms (connects and closes without sending data), else `undefined`. Accepts Unix socket paths (`'/var/run/docker.sock'`), loopback ports (`5432`), or `'host:port'` / `'[::1]:5432'`. Remote hosts are network calls and run only in daemon Sources.

  </Item>
  <Item sig="cmd | exec(timeout=, stdin=, sh=)" client="exec" source>

Runs `cmd` and returns stdout; fails the render on non-zero exit.

  </Item>
  <Item sig="cmd | execa(ok=, timeout=, stdin=, sh=)" client="exec" source>

Runs `cmd` and returns `{stdout, stderr, exit_code, signal}` without failing on non-zero exit (`exit_code` is `none` if killed by a signal). Passing `ok=[0, 1]` fails exit codes outside the list or any signal. Timeouts, oversized stdout, and spawn failures always error.

  </Item>
</ItemTable>

### Functions and values

<ItemTable>
  <Item sig="_.os" client source provider>

Static OS info read once per process: `{name, arch, distro, version}` using `uname` spellings (`name`: `'Darwin'`/`'Linux'`; `arch`: `'arm64'`/`'aarch64'`/`'x86_64'`; `distro`: `/etc/os-release` `ID` on Linux; `version`: macOS `ProductVersion` or Linux `VERSION_ID`).

  </Item>
  <Item sig="_.net" client source>

Local network settings, lazily populated per field on first access: `interfaces` (map of name to `{up, addrs}`), `route` / `route6` (`{interface, gateway}`), and `dns` (list of `{servers, domains}` from `scutil --dns` on macOS or `/etc/resolv.conf` / `systemd-resolved` on Linux).

  </Item>
  <Item sig="_.exec(cmd, ...), _.execa(cmd, ...)" client="exec" source>

Function forms of `exec` and `execa`.

  </Item>
</ItemTable>

---

## Caching and memoisation \{#caching-a-template\}

For how template memos, hash invalidation, TTLs, and `watch()` work in practice, see [Caching a template with `cache()`](../concepts/cache.md). In `comb eval` and `-f`, these filters pass their input through without storing a memo; in daemon Sources, use `return` decorators instead.

### Filters

<ItemTable>
  <Item sig="v | watch(path, ...)" client="leaf">

Passes `v` through while registering file paths (strings or lists, e.g. `| split(':')`) whose modification invalidates the memo. With no arguments, watches `v` itself (`_.lup('.terraform/environment') | watch() | cache() | read`). Must appear before `cache()`.

  </Item>
  <Item sig="v | ttl(d)" client="leaf">

Passes `v` through while setting the memo's validity duration `d` (whole seconds, minimum `1s`; `none` sets no TTL). At most one `ttl()` per leaf, before `cache()`.

  </Item>
  <Item sig="v | cache(input, ...)" client="leaf">

Memoisation checkpoint (at most one per leaf, as a single `{{ ... | cache() | ... }}` expression). Hashes its arguments (or `v` if none are given) plus all `watch()` file stamps. On a live hit, returns the stored memo and skips everything after `cache()`; on a miss, renders the rest of the leaf and stores the final output in `<p>:memo`. Bypassed by `comb get -FF` (`--force`).

  </Item>
</ItemTable>

---

## Persistence and history \{#historical-queries-and-series-filters\}

### Filters

<ItemTable>
  <Item sig="v | persist(store?, max_rows?, max_age?, dedupe?)" client="with cache()" source>

Persists values to a named SQLite store (`'default'` when omitted). On client templates, requires `cache()` in the same leaf; on daemon Sources, applies to `result.<field>`. Accepts `store` (string), `max_rows` (int, `0` = unlimited), `max_age` (duration or `'unlimited'`), and `dedupe` (bool).

  </Item>
  <Item sig="series | values" client source provider>

Extracts `[r.value for r in series]` from `_.history()` records (or passes numeric lists through) — ready to pipe into `_.spark()`.

  </Item>
  <Item sig="series | avg" client source provider>

Arithmetic mean of numeric values in a list or `_.history()` series; `undefined` on empty input.

  </Item>
  <Item sig="series | delta" client source provider>

`newest - oldest` across a numeric list or `_.history()` series; `undefined` when fewer than 2 numeric samples exist.

  </Item>
  <Item sig="series | rate(per='1h')" client source provider>

Linear slope `(newest - oldest) / elapsed_in_unit` over `{at, value}` history samples (`undefined` when `< 2` samples or `elapsed == 0`), ideal for `% / hr` battery drain or ETA calculations.

  </Item>
</ItemTable>

### Functions

<ItemTable>
  <Item sig="_.history(key, limit=50, since=none, until=none, store=none, layer=none)" client source>

Queries persisted samples for `key` on demand from SQLite (never held in RAM) and returns a newest-first list of `{"at": <unix_ms>, "value": <v>}` dicts. `since` and `until` accept relative durations (`'15m'`, `'24h'`, `'7d'`, `'1y'`) or Unix epoch timestamps; `limit` is clamped to `[daemon.limits] max_history_rows` (default `10000`).

  </Item>
</ItemTable>

---

## HTTP, SQL, and secrets \{#external-data-http-sql-secrets-and-plugins\}

Refused in client templates and untrusted `.comb.toml` files.

### Functions

<ItemTable>
  <Item sig="_.url(address, method='GET', headers={}, body=none, timeout='10s', strict=true, rate=none, jitter=none)" source>

Performs an HTTP(S) request (`GET`, `POST`, `PUT`, or `PATCH`; `body` requires non-`GET`) and returns the body as UTF-8 text (capped by `[daemon.limits] max_http_bytes`, default `10 MiB`). `strict=false` returns `undefined` on network/HTTP/UTF-8 errors instead of failing. `rate` (`'2/s'`, `'250ms'`) and `jitter` (`'100ms'`) override `[daemon.http]` per-host pacing.

  </Item>
  <Item sig="_.sql(dsn, query, params=[], opts={})" source>

Runs a strictly read-only parameterised SQL query against `sqlite://`, `postgres://`, `mysql://` (`mariadb://`), or `"store:<name>"` (read-only alias for `[daemon.persist.stores.<name>]`) and returns a list of row objects. Uses `?` placeholders across all drivers (rewritten to `$1, $2, ...` for Postgres). `opts` accepts `timeout` (default `3s`, max `30s`) and `max_rows` (default `500`, max `5000`). Write statements are rejected by the engine; DSN credentials are redacted from errors.

  </Item>
  <Item sig="_.secret(name)" source>

Resolves a scoped secret from `[daemon.secrets]` for `(provider, source)` (falling back to `(provider, *)`) as a plain string for headers or DSNs (`'Bearer ' ~ _.secret('token')`). Never stored in `:comb`/`:eval` caches, never passed to `env.*` or `_.exec()`, refused if leaked into Source output, and scrubbed as `[REDACTED]` in errors and logs.

  </Item>
</ItemTable>

---

## Plugins

### Functions

<ItemTable>
  <Item sig="_.plugin(...)" source>

Invokes a configured Beachcomber plugin from within a daemon Source. Refused in client templates, provider expressions, and untrusted `.comb.toml` files.

  </Item>
</ItemTable>

---

## Logging and failing \{#logging-and-failing\}

`_.log` exposes only the five methods below (other names error with the valid list). Put failure guards before the happy path: `{% if not env.SSH_AUTH_SOCK %}{{ _.fail('no ssh agent') }}{% endif %}{{ happy_path }}`.

### Functions

<ItemTable>
  <Item sig="_.log.debug(msg), _.log.info(msg), _.log.warn(msg)" client source provider>

Writes a log line at that level and renders nothing; execution continues. Repeated identical messages from the same `provider.source` origin are deduplicated and reported with `(repeated N times)` when the message changes. Daemon Source logs go to the daemon log; client template logs are currently discarded.

  </Item>
  <Item sig="_.log.error(msg), _.fail(msg)" client source provider>

Aborts the render with `msg` (`_.fail` is an alias for `_.log.error`). In a daemon Source, keeps the last good value and backs off (see [From a command](../custom-providers/from-a-command.md)); in a client template, fails single-leaf reads and omits the leaf from namespace reads.

  </Item>
  <Item sig="_.log.fatal(msg)" client source provider>

Fails like `_.log.error`, and halts a daemon Source's retries permanently (`comb status` shows `⚠ stop` with `msg`, keeping the last good value). Re-armed by a change to any file the failed run read, a config reload, `comb refresh`, or `comb get -FF` (`--force`).

  </Item>
</ItemTable>
