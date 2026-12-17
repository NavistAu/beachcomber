---
sidebar_position: 5
title: Template Library
---

# Template Library

Beachcomber templates use [MiniJinja](https://docs.rs/minijinja/) (Jinja2 syntax). MiniJinja's built-in filters and functions (`default`, `join`, `select`, `round`, `format`, `range`, `dict`, `namespace`, ...) are always available; this page documents the additional filters and functions Beachcomber provides.

## Where templates run

Templates appear in three contexts, which determine which library items are allowed:

- **Client templates** — `[client.providers.*]` template leaves, `comb get -f`, `comb eval`, `comb status` rows, and SDK `get`/`eval` calls.
- **Daemon Sources** — `[daemon.providers.*]` Source expressions and `enabled` checks, executed in the background by the daemon.
- **Provider expressions** — lightweight expressions evaluated on every read (`return` decorators and provider-level expressions). These are restricted to pure items only.

## Core rules

- **Functions live under `_`; bare names are providers.** Call every Beachcomber function through `_`: `_.lup('.git')`, `_.now()`, `_.exec('ls')`, `_.log.warn('no agent')`, `_.fail('gone')`. Any bare identifier in a template always resolves to a provider (or `put` namespace), so `{{ now.x }}` reads a provider named `now` and future library functions can never shadow your providers. Filters stay bare (`'ls' | exec()`, `a | merge(b)`), and MiniJinja's own functions (`range`, `dict`, `namespace`, `debug`) stay bare too. Calling a Beachcomber function without `_` produces an error showing the `_.*` spelling. *(Pre-0.11 configs and stored templates can be rewritten automatically with [`comb migrate`](./cli-commands.md#comb-migrate).)*
- **One name, one form.** Every item is either a filter or a function, with no aliases — except `merge`, `exec`, and `execa`, which support both forms (`_.merge(...)` / `| merge(...)`).
- **Absent in, absent out.** Passing `none` or undefined into any filter returns `undefined` (including MiniJinja built-ins such as `none | upper` or `missing | length`). That lets `| default(x)` fire cleanly and `~` concatenate it as empty text. The only exceptions exist specifically to inspect or render absence: `default`/`d`, `bool`, `tojson`, `pprint`, `safe`, and `escape`/`e`.
- **Empty string counts as absent for parse and path filters.** `'' | fromjson`, `'' | fromini`, `'' | basename`, and `'' | dirname` all return `undefined`.
- **Text filters accept scalars.** Numbers and booleans coerce to their text representation; lists and maps raise an error.
- **Bad input produces a clear error** formatted as `name(): why`, for example: `fg(): unknown colour "nope": use a name (red, bright_red), 0-255 or #rrggbb`.

## Availability tiers

Each item belongs to a tier that controls where it can run:

| Tier | Reads / capabilities | Client templates | Daemon Sources | Provider expressions |
|---|---|---|---|---|
| **Everywhere (pure)** | Its arguments (and `_.os`, read once per process) | Yes | Yes | Yes |
| **Client & Source (clock)** | Render clock, time zone, or randomness (`now`, `strftime`, `fromiso`, `ago`, `spinner`, `rand`, `choice`) | Yes | Yes (including `enabled`) | No |
| **Client & Source (io)** | Files, process table, loopback/Unix sockets, network settings | Yes | Yes | No |
| **Requires exec** | Spawns external processes (`exec`, `execa`) | When `exec` is enabled | Yes | No |
| **Client template only (memo)** | Client leaf memo (`watch`, `ttl`, `cache`) | Yes (pass-through in `-f` / `comb eval`) | No (load error) | No |
| **Daemon Source only** | Network, SQL, secrets, plugins (`url`, `sql`, `secret`, `plugin`, remote `listening`) | No (refused) | Yes | No |

Calling an unavailable item in a provider expression or Source raises a load error naming the item. Note that daemon Source `return` blocks have their own `watch` and `ttl` decorators (which control re-execution schedules); those are distinct from the client template filters documented below.

---

## Data and formatting

### Filters

**`a | merge(b, ...)`** · *Everywhere*  
Deep-merges objects from left to right (later keys win). A `none` leaf removes that key. Absent operands are ignored; if nothing remains, the result is `undefined`.

**`v | pluck(path)`** · *Everywhere*  
Deep lookup using key-path grammar (`a.b[0]`, `[-1]`, `['k.y']`). Returns `undefined` on any miss.

**`obj | map('filter', arg...)`** · *Everywhere*  
Applies a filter to every value of an object while preserving its keys. On a list, behaves as MiniJinja's standard `map`.

**`obj | pick(key, ...)`** · *Everywhere*  
Returns a copy of `obj` containing only the named keys (missing keys are skipped). Errors if `obj` is not an object or a key is not a string.

**`obj | omit(key, ...)`** · *Everywhere*  
Returns a copy of `obj` without the named keys. Same error rules as `pick`.

**`n | clamp(lo, hi)`** · *Everywhere*  
Clamps `n` to `lo..=hi`. Either bound may be `none` for an open bound: `(w - 6) | clamp(0, none)`. Errors if any operand is not a number or if `lo > hi`.

**`v | truthy`** · *Everywhere*  
Coerces bool-like text or numbers to a boolean. Booleans pass through; `true`, `1`, `yes`, `on` (trimmed, case-insensitive) become `true`; `false`, `0`, `no`, `off`, `''` become `false`; numbers are `true` unless zero. Any other string errors. Absent input returns `undefined`.

**`v | fmt(template)`** · *Everywhere*  
Formats a truthy value into `template`, replacing `{}` with `v` — or returns `template` literally when it contains no `{}` (e.g. `git.dirty | fmt('*')`, `git.behind | fmt(' ⇣{}')`). Absent or falsy values (`0`, `""`, `false`, empty list/map) return `undefined` and render nothing.

### Functions

**`_.merge(a, ...)` / `_.merge(list)`** · *Everywhere*  
Function form of `merge`; accepts variadic objects or a single list of objects.

---

## Text, regex, and terminal styling \{#text-and-terminal\}

### Regex filters

Patterns use [Rust `regex` syntax](https://docs.rs/regex/latest/regex/#syntax) with Unicode classes and case folding. Invalid patterns error before inspecting the subject.

**`s | regex_search(pattern)`** · *Everywhere*  
Returns the first match as a list — full match at index `0`, then each capture group (`none` for unmatched groups): `('v22.1.0' | regex_search('(\d+)\.(\d+)'))[1]` is `'22'`. Returns `undefined` if there is no match.

**`s | regex_replace(pattern, repl, count=0)`** · *Everywhere*  
Replaces matches with `repl` — all matches when `count=0`, otherwise the first `count`. Capture groups use `$1` or `${name}` (write `${1}x` so `$1x` is not parsed as group `1x`): `branch | regex_replace('^feat/', '')`.

### Measurement and number formatting filters

**`s | width`** · *Everywhere*  
Display width in terminal columns: `'💭 x' | width` is `4`.

**`s | pad(n, align='left')`** · *Everywhere*  
Pads `s` with spaces to `n` columns (`align` is `'left'`, `'right'`, or `'center'`, with `center` placing the floor of half the gap on the left). Strings already wider than `n` (or negative `n`) are returned unchanged.

**`s | truncate(n, end='…', middle=false)`** · *Everywhere*  
Truncates `s` to `n` terminal columns with `end` counted inside `n`: `'abcdef' | truncate(4)` is `'abc…'`. With `middle=true`, keeps both ends (`'feature/long-name' | truncate(12, middle=true)` → `'featur…-name'`). If `end` is wider than `n`, `end` is dropped; wide characters straddling the cut are dropped whole. Never splits an ANSI/OSC escape sequence.

**`n | ramp(thresholds, values)`** · *Everywhere*  
Returns `values[i]` for the first threshold `t` where `n < t`, otherwise the last value. Thresholds must ascend and `values` must have `len(thresholds) + 1` items: `p | ramp([50, 80], [th.green, th.orange, th.red])`.

**`r | pct(digits=0)`** · *Everywhere*  
Formats a ratio as a percentage (`0.423 | pct` → `'42%'`), rounded as `'%.Nf' | format` (`digits` up to 20).

**`n | compact`** · *Everywhere*  
Formats a number with SI-style suffixes `k M G T P` chosen after rounding: `1234` → `'1.2k'`, `56789` → `'57k'`, `999950` → `'1.0M'`.

**`n | bytes`** · *Everywhere*  
Formats a byte count in 1024-based units `B K M G T P`: `1288490188` → `'1.2G'`. Negative numbers error.

### Styling filters

**`s | fg(colour)`**, **`s | bg(colour)`** · *Everywhere*  
Wraps `s` in a foreground or background ANSI colour sequence (see colour rules below).

**`s | bold`**, **`dim`**, **`italic`**, **`underline`**, **`invert`** · *Everywhere*  
Applies SGR attributes 1, 2, 3, 4, and 7.

Every styling filter closes with a full reset (`\e[0m`), emits nothing for empty text, and nests cleanly: `x | fg(c) | bg(d) | bold`.

### Functions

**`_.hyperlink(url, text)`** · *Everywhere*  
Wraps `text` in an OSC 8 terminal hyperlink to `url`. Absent `text` returns `undefined`; absent `url` returns `text` unlinked; non-string `url` or control characters in `url` error.

**`_.spark(values, lo=none, hi=none)`** · *Everywhere*  
Renders a sparkline of block glyphs (`▁▂▃▄▅▆▇█`), one per number, scaled from `lo` to `hi` (defaulting to the data's min/max): `_.spark([1, 5, 3, 8])` → `'▁▅▃█'`. Out-of-range values clamp to the scale, `none` renders as a space, and equal bounds draw the middle glyph. Absent `values` returns `undefined`; non-numeric lists error.

**`_.icon(name)`** · *Everywhere*  
Returns a single Nerd Fonts glyph by name without the `nf-` prefix (from `glyphnames.json`): `_.icon('dev-git')`, `_.icon('fa-github')`, `_.icon('md-folder')`. Absent `name` returns `undefined`; unknown names error with the bundled Nerd Fonts version.

**`_.file_icon(path)`** · *Everywhere*  
Returns a Nerd Fonts glyph for `path` (using nvim-web-devicons tables), matching exact basename, lowercased basename, then longest extension (`x.test.ts` matches `test.ts` before `ts`), falling back to a plain file glyph. Never errors on unknown filenames; absent or empty `path` returns `undefined`. Returns the uncoloured glyph (`_.file_icon(p) | fg(c)`).

### Display width, colours, and `NO_COLOR`

- **Display width:** `width`, `pad`, `truncate`, and `_.bar` count terminal columns — East Asian wide and emoji characters count as `2`, combining marks as `0`, and ANSI/OSC escape sequences as `0`. There is no character-count variant.
- **Colours:** Accepted formats are named colours (`black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`, plus `bright_*` variants), 256-colour palette indices (`0`–`255`), or 24-bit hex strings (`#rrggbb`). Bare `rrggbb`, `#rgb`, and `rgb()` are rejected. Unknown colours error even if the subject is empty or absent; `none` applies no colour.
- **Colour depth:** Determined from the render environment — `COLORTERM=truecolor|24bit` uses 24-bit, `TERM` containing `256color` uses 256-colour, otherwise 16-colour. Deeper colours map to the nearest colour supported by the terminal. (`comb get` and `comb eval` forward your process environment.)
- **`NO_COLOR`:** When `NO_COLOR` is set to any non-empty value in the render environment, no styling item emits escape sequences (including `_.hyperlink` and `_.bar`).

### Progress bars (`_.bar`) \{#bars\}

**`_.bar(width, part, ..., empty=none, fill_fg=none, text_fg=none, label_fg=none, bold=false)`** · *Everywhere*  
Renders a styled row exactly `width` terminal columns wide, composed of **labels** and **tracks**.

Each positional `part` is either:

- A **label** — a string (drawn with `label_fg` on `empty`) or a mapping `{'label': text, 'fg': colour, 'bg': colour}` (omitted keys inherit defaults; `none` disables that colour).
- A **track** — a mapping containing `value` and optional display keys:

| Track key | Meaning | Default |
|---|---|---|
| `value` | Fill fraction `0`–`1`, a list of `[fraction, colour]` pairs stacked from the start edge, or `none` for no fill | required |
| `colour` | Fill colour (errors if `value` is a stacked list) | required for a numeric `value` |
| `from_right` | Grow fill from the right edge | `false` |
| `marker` | Fraction `0`–`1` placing a single marker column, or `none` | `none` |
| `marker_round` | `'round'` or `'floor'` for converting `marker × track_width` to a column | `'round'` |
| `marker_char` | Single-column marker glyph | `'▏'` |
| `marker_fg` | Foreground colour of the marker | region foreground |
| `text` | Overlay text aligned to the track's first column (truncated/padded to track width) | `''` |
| `text_fg` | Foreground colour for overlay text over the unfilled portion | `bar`'s `text_fg` |

Labels take their own display width and tracks divide the remaining columns equally (floor on earlier tracks: 21 columns across 2 tracks becomes 10 and 11). If labels alone exceed `width`, only the labels render. Fill and marker positions round half away from zero and clamp to the track; wide characters take two columns and remain aligned even if overwritten by a marker. Shared defaults can be splatted with `**style`:

```jinja
{{ _.bar(26,
       {'value': 0.30, 'colour': th.orange, 'from_right': true, 'marker': 0.16, 'text': ' 30%      '},
       '  5H  ',
       {'value': 0.16, 'colour': th.green, 'text': ' 4h12m'},
       empty=th.bar_empty, fill_fg=th.bar_dark_fg, text_fg=th.bar_label_fg, label_fg=th.bar_label_fg, bold=true) }}
```

---

## Hashing and encoding

### Filters

**`v | hash(alg)`** · *Everywhere*  
Returns the lowercase hex digest using `md5`, `sha1`, `sha256`, or `crc32` (8 hex digits): `'beachcomber' | hash('crc32')` → `'48484316'`. Strings hash their UTF-8 bytes; other values hash their canonical key-sorted JSON.

**`s | b64encode`** · *Everywhere*  
Standard base64 with padding: `'hi' | b64encode` → `'aGk='`.

**`s | b64decode`** · *Everywhere*  
Decodes base64 (padding optional) to UTF-8 text. Errors on invalid base64 or non-UTF-8 bytes.

**`v | urlencode`** · *Everywhere*  
MiniJinja's URL encoder: percent-encodes a string, or encodes a mapping as a query string (`{'q': 'a b'}` → `'q=a%20b'`).

---

## Time and durations \{#time-and-durations\}

### Duration grammar

Durations are written as a number of seconds or as a string of whole numbers with units `d`, `h`, `m`, `s`, or `ms`, largest unit first (`'1h30m'`, `'2d3h'`, `'250ms'`). Every CLI flag, config setting, decorator, and filter argument that accepts a duration uses this grammar. `comb status` and `comb check` format durations using `duration`'s defaults (`2d3h`, `2h14m`, `1m18s`, `250ms`, `1s500ms`).

Timestamps are Unix epoch seconds (integer or float for sub-second precision), so standard arithmetic works directly (`_.now() - 3600` is one hour ago). A single client render shares one frozen clock across every `_.now()` call (`comb watch` refreshes the clock on each re-render); a daemon Source uses the clock of its execution.

### Filters

**`d | seconds`** · *Everywhere*  
Converts a duration string to seconds (integer when whole): `'1h30m' | seconds` → `5400`, `'250ms' | seconds` → `0.25`. Non-negative numbers pass through; negative numbers error.

**`n | duration(parts=2, floor='ms')`** · *Everywhere*  
Formats seconds as a compact duration with up to `parts` consecutive units from the largest non-zero unit, dropping trailing zeros and truncating (not rounding) below `floor`: `7500 | duration` → `'2h5m'`, `2530 | duration(floor='m')` → `'42m'`, `292000 | duration` → `'3d9h'`. Zero renders as `'0s'` (`'0m'` with `floor='m'`).

**`t | strftime(fmt, tz=none)`** · *Client & Source*  
Formats epoch timestamp `t` using `strftime` directives (`%F`, `%H:%M`, `%Z`, ...) in `tz`, falling back to `TZ` in the render environment, then the system time zone: `_.now() | strftime('%H:%M')` → `'14:05'`. Errors on unknown directives or zones.

**`s | fromiso`** · *Client & Source*  
Parses an ISO 8601 / RFC 3339 date-time into epoch seconds (`'2026-10-07T03:00:00Z'` and `'2026-10-07T13:00:00+10:00'` both return `1791342000`). Strings without an offset use the render's time zone; date-only strings resolve to midnight; fractional seconds return a float. Empty string is absent; malformed text errors.

**`t | ago(parts=2, floor='s')`** · *Client & Source*  
Relative time between `t` and `_.now()`: `(_.now() - 11520) | ago` → `'3h12m ago'`; future timestamps render as `'in 3h12m'`; deltas smaller than `floor` render as `'now'`.

### Functions

**`_.now()`** · *Client & Source*  
Current render clock in whole Unix epoch seconds.

**`_.spinner(frames, step='1s')`** · *Client & Source*  
Returns `frames[floor(now / step) % len]`, where `frames` is a string (iterated by character) or list and `step` is a duration: `_.spinner('◐◓◑◒')`.

---

## Numbers and randomness \{#numbers-and-chance\}

### Filters

**`n | floor`**, **`n | ceil`** · *Everywhere*  
Greatest integer `<= n` / least integer `>= n` (integers pass through). Errors on non-numbers, NaN, infinity, or values outside 64-bit integer range.

**`seq | choice`** · *Client & Source*  
Picks one element uniformly at random from a list (collecting lazy sequences first) or one character from a string. Empty or absent input returns `undefined`; maps error.

### Functions

**`_.rand()` / `_.rand(lo, hi)`** · *Client & Source*  
With no arguments, returns a float in `[0, 1)`. With two integers, returns an inclusive integer in `[lo, hi]` (`_.rand(1, 6)` rolls a die). If either bound is a float, returns a float in `[lo, hi)` (`lo == hi` returns `lo`). Bounds are positional only and must be finite numbers with `lo <= hi` (integers within 64-bit range).

*(Randomness from `_.rand` and `choice` is non-cryptographic — suitable for status lines, never for secrets or tokens. To hold a random draw across prompts, pair `choice` with [`cache()`](#caching-a-template).)*

---

## Paths, files, and parsing \{#files-and-parsing\}

### Path filters

**`p | basename`** · *Everywhere*  
Last path component (POSIX `basename`): `'/a/b/'` → `'b'`, `'/'` → `'/'`.

**`p | dirname`** · *Everywhere*  
Parent directory (POSIX `dirname`): `'/a/b/c.txt'` → `'/a/b'`, `'c.txt'` → `'.'`.

**`p | expanduser`** · *Everywhere*  
Expands a leading `~` using the render's `HOME`. Errors on `~user` or when `HOME` is unset; `''` returns `undefined`.

**`p | ext`** · *Everywhere*  
File extension without the leading dot: `'a.tar.gz'` → `'gz'`. Returns `undefined` when there is no extension or for dotfiles such as `'.bashrc'`.

**`p | relpath(base)`** · *Everywhere*  
Lexical relative path from `base` to `p` without following symlinks: `'/a/x' | relpath('/a/b')` → `'../x'`. Relative operands resolve against the render directory (errors in provider expressions where no directory exists).

**`p | shorten_path(n=1)`** · *Everywhere*  
Replaces `HOME` with `~`, then shortens every component except the last `n` to its first character (keeping one extra character after a leading `.`): `'/Users/j/ws/beachcomber/docs' | shorten_path(2)` → `'~/w/beachcomber/docs'`. Matches the `PATH` column in `comb status`.

**`p | realpath`** · *Client & Source*  
Canonical absolute path with symlinks resolved (relative to the render directory and `HOME`). Missing paths or `''` return `undefined`; other OS errors include the path.

### File and parsing filters

**`p | read`** · *Client & Source*  
Reads a file as UTF-8 text (relative paths resolve against the render directory; `~` expands `HOME`). Missing files return `undefined`.

**`p | stat`** · *Client & Source*  
Returns `{size, mtime, kind, mode}` for `p` without following a final symlink (`kind` is `'file'`, `'dir'`, `'symlink'`, or `'other'`; `mtime` is epoch seconds; `mode` is numeric permission bits, e.g. `0o640` → `416`). Missing paths or `''` return `undefined`.

**`pattern | glob`** · *Client & Source*  
Expands a shell-style glob to a sorted list of paths (`'*.tf' | glob | length > 0`). `*`, `?`, and `[..]` match within one component; `**` crosses directories; leading `.` must be written explicitly so dotfiles are skipped by default; a trailing `/` matches directories only. Relative patterns return relative paths; no match returns `[]`; invalid patterns error.

**`s | fromjson(strict=true)`** · *Everywhere*  
Parses JSON text into data. With `strict=false`, invalid JSON returns `undefined` and emits a warning visible in `comb get -v` instead of failing.

**`s | fromini`** · *Everywhere*  
Parses INI text into nested objects. Invalid INI errors.

**`s | fromtoml`** · *Everywhere*  
Parses a TOML document into a map (datetimes become strings): `'Cargo.toml' | read | fromtoml | pluck('package.version')`.

**`s | fromyaml`** · *Everywhere*  
Parses a single YAML document into data: `'~/.kube/config' | read | fromyaml | pluck('current-context')`. Empty or comment-only text returns `undefined`; invalid YAML or multi-document streams error.

### Functions

**`_.lup(name, all=, files=, dirs=, follow=, git=, root=)`** · *Client & Source*  
Walks upward from the render directory to find the nearest entry named `name` (e.g. `_.lup('.git')`). Returns `undefined` if not found.

---

## System checks and commands \{#checks\}

Read-only inspections of the local machine (useful for `enabled` checks and Sources), plus controlled command execution.

### Filters

**`name | which`** · *Client & Source*  
Full path of the first executable regular file named `name` on the render's `PATH` (or that literal path if `name` contains `/`), else `undefined`: `'apt' | which`. In daemon runs, each searched directory is tracked as an input so installing a tool later automatically invalidates the cache and re-arms a `_.log.fatal`-stopped Source.

**`pattern | pgrep(regex=false, full=false)`** · *Client & Source*  
Sorted list of PIDs (across all users) matching `pattern`, or `undefined` if none match. Matches the process name as a glob by default (`'OrbStack' | pgrep`, `'com.docker.*' | pgrep`); `regex=true` uses a regex; `full=true` matches the full command line where readable (other users' processes on macOS fall back to name). Kernel process names are capped at 15 bytes on Linux and 32 on macOS.

**`target | listening`** · *Client & Source (loopback/Unix) · Daemon Source only (remote host)*  
Returns `true` if `target` accepts a TCP or Unix connection within 200 ms (connecting and closing immediately without sending data), else `undefined`. Accepted targets: Unix socket path (`'/var/run/docker.sock'`), loopback port (`5432`, tries `127.0.0.1` then `::1`), or `'host:port'` / `'[::1]:5432'`. Remote hosts are network calls and only run in daemon Sources. Invalid targets or out-of-range ports error.

**`cmd | exec(...)`** · *Requires exec*  
Runs `cmd` and returns stdout; fails the render on non-zero exit.

**`cmd | execa(ok=, timeout=, stdin=, sh=)`** · *Requires exec*  
Runs `cmd` and returns `{stdout, stderr, exit_code, signal}` without failing on non-zero exit (`exit_code` is `none` if terminated by a signal, `signal` is `none` otherwise). Passing `ok=[0, 1]` fails any exit code not in the list (or any signal). Timeouts, oversized stdout, and spawn failures always error.

```jinja
{% set r = 'ssh-add -l' | execa() %}
{% if r.exit_code is none or r.exit_code > 1 %}…{% endif %}

{{ ('ssh-add -l' | execa(ok=[0, 1])).stdout }}
```

### Functions and system values

**`_.os`** · *Everywhere*  
Static system info read once per process: `{name, arch, distro, version}` using `uname` spellings (`name`: `'Darwin'`/`'Linux'`; `arch`: `'arm64'`/`'aarch64'`/`'x86_64'`; `distro`: `/etc/os-release` `ID` on Linux, absent on macOS; `version`: macOS `ProductVersion` or Linux `VERSION_ID`). Example: `{{ _.os.name == 'Darwin' }}`.

**`_.net`** · *Client & Source*  
Local network settings, lazily populated per field on first access:
- `interfaces` — map of interface name to `{up, addrs}` (IPv4 and IPv6 strings).
- `route` / `route6` — default IPv4 / IPv6 route `{interface, gateway}` (absent if none; lowest metric on Linux, first non-interface-bound route on macOS).
- `dns` — list of `{servers, domains}` (from `scutil --dns` on macOS; `/etc/resolv.conf` or `systemd-resolved` on Linux).

Example: `{{ _.net.route.interface }}`.

**`_.exec(cmd, ...)`**, **`_.execa(cmd, ...)`** · *Requires exec*  
Function forms of `exec` and `execa`.

---

## Caching and memoisation \{#caching-a-template\}

Piping a client template leaf through `cache()` renders it once per change instead of on every read. The daemon stores the leaf's final output — its **memo** — in `<p>:memo`. Subsequent reads whose `cache()` hash matches a live memo stop immediately and return the memo, skipping everything after `cache()` (especially `exec()`).

```toml
[client.providers.kubecontext]
template.context = '''{{ 'kubectl config current-context 2>/dev/null || true'
  | watch((env.KUBECONFIG or '~/.kube/config') | split(':'))
  | ttl('10m')
  | cache(env.KUBECONFIG)
  | exec() or none }}'''
```

### Filters

**`v | watch(path, ...)`** · *Client template only*  
Passes `v` through while registering file paths whose modification invalidates the memo. Accepts strings or lists (e.g. `| split(':')`); `none` and `''` are ignored; with no arguments, watches `v` itself (`_.lup('.terraform/environment') | watch() | cache() | read`). Existing paths are canonicalised; missing paths are watched for creation.

**`v | ttl(d)`** · *Client template only*  
Passes `v` through while setting the memo's validity duration `d` (whole seconds, minimum `1s`; `'500ms'` errors; `none` sets no TTL). At most one `ttl()` per leaf.

**`v | cache(input, ...)`** · *Client template only*  
Memoisation checkpoint. Hashes its arguments (or `v` if none are given) plus the current metadata stamp of every `watch()` file. On a live hit, short-circuits the leaf and returns the memo; on a miss, passes `v` forward and stores the leaf's final output as the new memo. Must appear after any `watch()` and `ttl()`, at most once per leaf.

### How memos behave

- **Hits and absence:** A memo stores the leaf's final value (after `exec()`, `fromjson`, `or none`, etc.). An empty/absent result is memoised too, so a hit returns a clean miss without re-running the command.
- **Directory scoping:** A memo is stored at the directory of the read that rendered it and serves subdirectories below it (nearest wins). If a leaf errors, nothing is written and any previous memo stays intact.
- **Force refresh:** `comb get -FF` (`--force`) or SDK `force` bypasses the memo and stores a fresh result.
- **Where memos apply:** `comb get`, `comb status`, `comb watch`, and SDK `get`/`watch` all read and write memos. Inline expressions in `comb eval`, `-f`, and SDK `eval` do not store memos of their own (`watch`/`ttl`/`cache` pass through), though any provider fields they read still use their own memos.
- **Expression structure:** A cached leaf must be a single `{{ ... | cache() | ... }}` expression (no surrounding literal text). Placing `cache()` with nothing after it logs a warning because hits would skip no work.

| Memo state | Matching hash | Different hash | Hash invalidated |
|---|---|---|---|
| Within TTL | Return memo | Re-render | Re-render |
| Past TTL | Re-render (or return memo if `--wait 0`) | Re-render | Re-render (or return memo if `--wait 0`) |
| No memo | Re-render | Re-render | Re-render |
| Any, with `-FF` / `--force` | Re-render | Re-render | Re-render |

Non-blocking reads (`--wait 0` / SDK `wait: "0"`) return a past-TTL memo immediately instead of blocking to re-render, matching stale Source records. A hash is invalidated by editing the template, writing under the field, running `comb refresh`, or modifying a watched file.

### Lifecycle and hash details

- **Lifetime:** Reads do not renew a memo's TTL. With `ttl(d)`, the memo is fresh for `d`, stale for another `d`, and evicted at ~`2d`; watched files are actively monitored during the fresh window. Without `ttl()`, files are watched for 12 minutes and the memo follows the provider's `_.decay` ladder (~6 hours at default settings). Even after file watching expires, the reader still checks file stamps on read.
- **Hash inputs:** Covers all `cache(...)` arguments (strings as bytes, other values as key-sorted JSON, absent as distinct from `''`) plus each watched file's device, inode, size, mtime, kind, and symlink metadata (FNV-1a 64 in `<p>:cache.<f>.hash`). Environment variables and the working directory are *not* included automatically — pass them explicitly (e.g. `cache(env.KUBECONFIG)`).
- **Timestamp caveat:** An in-place overwrite to the exact same byte size within the filesystem's timestamp granularity (nanoseconds on APFS/ext4, 1 second on HFS+) can slip past the stamp check until the TTL expires or a file-watch event fires. Atomic rename-over-target writes (as `kubectl` uses) are always detected.

### Caching a shared `var`

A [var](./configuration-reference.md#vars) piped through `cache()` is memoised at `<p>.var.<name>`, so multiple fields parsing the same command share one execution:

```toml
[client.providers.gpg]
var.keyinfo = "{{ \"gpg-connect-agent --no-autostart 'keyinfo --list' /bye\" | ttl('30s') | cache(env.GNUPGHOME) | execa(ok=[0, 1, 2]) }}"
```

### Holding a random draw with `cache()`

Pairing `choice` with `ttl()` and `cache()` holds a random draw until the TTL expires or `comb refresh` shakes it:

```toml
[client.providers.eightball]
template.reading = '''{{ ['It is certain', 'Outlook not so good', 'Ask again later', 'Signs point to yes']
  | ttl('1h') | cache() | choice }}'''
```

Editing the list changes the hash and draws immediately; `comb refresh eightball` drops the hash so the next read draws again.

---

## Persistence and history \{#historical-queries-and-series-filters\}

### Filters

**`v | persist(store?, max_rows?, max_age?, dedupe?)`** · *Client template (with `cache()`) & Daemon Source `result.<field>`*  
Persists values to a named SQLite store (`'default'` when omitted). On client templates, `persist()` requires `cache()` in the same leaf (otherwise a load error). Optional arguments:
- `store` — store name string.
- `max_rows` — row cap integer (`0` = unlimited).
- `max_age` — retention duration (`ms`/`s`/`m`/`h`/`d`/`w`/`y` or `'unlimited'`).
- `dedupe` — boolean; skips writing consecutive identical values when `true`.

Placing a `cache() | persist(...)` gate before `_.history(...)` enables composable rollups whose warm reads never touch SQLite:

```jinja
{%- set _gate = 'key' | ttl('24h') | cache() | persist('history', max_rows=365, max_age='1y', dedupe=false) -%}
```

The series filters below accept either a plain list of numbers (`[87, 88, 90]`) or a list of `{at, value}` history records from `_.history()` (extracting numeric `value` fields automatically):

**`series | values`** · *Everywhere*  
Extracts `[r.value for r in series]` — ready to pipe into `_.spark()`.

**`series | avg`** · *Everywhere*  
Arithmetic mean of numeric values; `undefined` on empty input.

**`series | delta`** · *Everywhere*  
`newest - oldest` across the series; `undefined` when fewer than 2 numeric samples exist.

**`series | rate(per='1h')`** · *Everywhere*  
Linear slope `(newest - oldest) / elapsed_in_unit` over `{at, value}` samples (`undefined` when `< 2` samples or `elapsed == 0`), ideal for `% / hr` battery drain or ETA calculations.

### Functions

**`_.history(key, limit=50, since=none, until=none, store=none, layer=none)`** · *Client & Source*  
Queries persisted samples for `key` on demand from SQLite (never held in RAM) and returns a newest-first list of `{"at": <unix_ms>, "value": <v>}` dicts. `since` and `until` accept relative durations (`'15m'`, `'24h'`, `'7d'`, `'1y'`) or Unix epoch timestamps. `limit` is clamped to `[daemon.limits] max_history_rows` (default `10000`).

---

## External data: HTTP, SQL, secrets, and plugins

All items in this section run **only in daemon Sources** (and are refused in untrusted `.comb.toml` files).

### Functions

**`_.url(address, method='GET', headers={}, body=none, timeout='10s', strict=true, rate=none, jitter=none)`** · *Daemon Source only*  
Performs an HTTP(S) request (`GET`, `POST`, `PUT`, or `PATCH`; `body` requires a non-`GET` method) and returns the response body as UTF-8 text. Response size is capped by `[daemon.limits] max_http_bytes` (default `10 MiB`).
- `strict=false` — returns `undefined` instead of failing on network errors, non-2xx statuses, or non-UTF-8 bodies (invalid arguments still error).
- `rate` — per-host minimum spacing as a rate (`'2/s'`, `'30/m'`, `'60/h'`, `'0.5/s'`) or duration (`'250ms'`, `'1s'`, `'0s'`). Defaults to `[daemon.http] rate`.
- `jitter` — maximum random jitter duration (`'100ms'`) added to each scheduled slot (`0..=jitter`). Defaults to `[daemon.http] jitter`.

**`_.sql(dsn, query, params=[], opts={})`** · *Daemon Source only*  
Runs a strictly read-only parameterised SQL query against `sqlite://`, `postgres://`, `mysql://` (including `mariadb://`), or **`"store:<name>"`** (a read-only alias for `[daemon.persist.stores.<name>]`) and returns a list of row objects keyed by column name.
- Uses `?` positional placeholders across all drivers (rewritten to `$1, $2, ...` for Postgres outside string literals and comments).
- `opts` accepts `timeout` (default `3s`, max `30s`) and `max_rows` (default `500`, max `5000`).
- Write statements (`INSERT`, `UPDATE`, `DELETE`, `DROP`, `ALTER`) are rejected by the database engine (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, `BEGIN READ ONLY`, `START TRANSACTION READ ONLY`), and DSN credentials are redacted from errors.

**`_.secret(name)`** · *Daemon Source only*  
Resolves a scoped secret from `[daemon.secrets]` for `(provider, source)` (falling back to `(provider, *)`) as a plain string for headers or DSNs (`'Bearer ' ~ _.secret('token')`). Secrets are never stored in `:comb`/`:eval` caches, never passed to `env.*` or `_.exec()` children, refused if they would leak into Source output, and scrubbed as `[REDACTED]` in errors and logs.

**`_.plugin(...)`** · *Daemon Source only*  
Invokes a configured Beachcomber plugin from within a daemon Source. Refused in client templates and provider expressions.

---

## Logging and failing

### Functions

**`_.log.debug(msg)`**, **`_.log.info(msg)`**, **`_.log.warn(msg)`** · *Everywhere*  
Writes a log line at that level and renders nothing; execution continues. Non-strings coerce to text. Repeated identical messages from the same `provider.source` origin are deduplicated and reported with `(repeated N times)` when the message changes. Daemon Source logs go to the daemon log; client template logs are currently discarded.

**`_.log.error(msg)`**, **`_.fail(msg)`** · *Everywhere*  
Aborts the render with `msg` (`_.fail` is an alias for `_.log.error`). In a daemon Source, the last good value is kept and retries back off (see [From a command](../custom-providers/from-a-command.md)). In a client template, a single-leaf read fails, a namespace read omits the leaf, and `comb status` displays the error.

**`_.log.fatal(msg)`** · *Everywhere*  
Fails like `_.log.error`, and halts a daemon Source's retries permanently (`comb status` shows `⚠ stop` with `msg`, keeping the last good value). Re-armed by a change to any file the failed run read, a config reload, `comb refresh`, or `comb get -FF` (`--force`).

`_.log` exposes only these five methods (calling anything else errors with the valid list). Put failure guards before the happy path:

```jinja
{% if not env.SSH_AUTH_SOCK %}{{ _.fail('no ssh agent') }}{% endif %}{{ happy_path }}
```
