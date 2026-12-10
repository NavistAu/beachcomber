---
sidebar_position: 4
title: Progress Bars and Sparklines
---

# Progress Bars and Sparklines

beachcomber ships template primitives for terminal gauges (`_.bar()`, `ramp()`, `clamp()`) and rolling timeseries (`| persist()`, `_.history()`, `values`, `avg`, `delta`, `rate()`, `_.spark()`). You can build scanline-style dashboards, battery/quota meters, and sparkline trends directly in config templates and consume them from any CLI or SDK caller.

All filter and function signatures below match the [Template Library](../reference/template-library.md).

## Progress bars and gauges

### Single-track bar with colour ramp

`_.bar(width, part, ..., empty=none, fill_fg=none, text_fg=none, label_fg=none, bold=false)` renders a single styled row exactly `width` terminal columns wide. Each positional `part` is either a **label** (plain text or `{'label': text, 'fg': colour, 'bg': colour}`) or a **track** (`{'value': 0..1, 'colour': colour, ...}`).

Combine `_.bar()` with `ramp(thresholds, values)` and `clamp(lo, hi)` to build a threshold-coloured meter:

```toml
[client.providers.gauges]
template.battery = '''{%- set pct = (battery.percent | default(0)) | clamp(0, 100) -%}
{%- set col = pct | ramp([20, 50], ['red', 'yellow', 'green']) -%}
{{ _.bar(20,
     'BAT ',
     {'value': pct / 100, 'colour': col, 'text': ' ' ~ (pct | round | int) ~ '%'},
     empty=236, fill_fg='black', text_fg='white', label_fg='bright_white', bold=true) }}'''
```

- `ramp([20, 50], ['red', 'yellow', 'green'])` picks `'red'` when `pct < 20`, `'yellow'` when `20 <= pct < 50`, and `'green'` at `50` or above. Thresholds ascend and `values` has one more entry than `thresholds`.
- Labels keep their exact display width; tracks share the remaining columns equally.
- Colours accept ANSI names (`green`, `bright_red`), 256-colour indices (`0`–`255`), or 24-bit hex (`#rrggbb`). Output automatically downsamples to the render's `COLORTERM`/`TERM` depth and strips ANSI sequences when `NO_COLOR` is set.

### Segmented (stacked) bars

Pass a list of `[fraction, colour]` pairs as `value` to stack multiple segments from the start edge of a track (omit `colour` when `value` is a list):

```jinja
{{ _.bar(28,
     'MEM ',
     {'value': [[0.45, '#50fa7b'], [0.20, '#f1fa8c'], [0.10, '#ff5555']],
      'text': ' 75% used'},
     empty='#282a36', fill_fg='#1e1f29', text_fg='#f8f8f2', bold=true) }}
```

Each segment `i` ends at `min(round((f0 + ... + fi) * track_width), track_width)`.

### Dual-track scanlines with markers and right-aligned fills

Tracks support `from_right` (fill grows from the right edge) and `marker` (a `0..1` fraction placing a 1-column indicator, defaulting to `'▏'`). You can also share common bar options via `**style`:

```jinja
{%- set style = {
  'empty': 236,
  'fill_fg': 'black',
  'text_fg': 'white',
  'label_fg': 'bright_white',
  'bold': true,
} -%}
{{ _.bar(30,
     {'value': 0.30, 'colour': 'yellow', 'from_right': true,
      'marker': 0.16, 'marker_char': '▏', 'text': ' 30%'},
     '  5H  ',
     {'value': 0.16, 'colour': 'green', 'text': ' 4h12m'},
     **style) }}
```

Track keys at a glance:

| Key | Purpose | Default |
|---|---|---|
| `value` | `0..1` fraction, list of `[fraction, colour]` pairs, or `none` | required |
| `colour` | Fill colour (omit when `value` is a stacked list) | required for scalar `value` |
| `from_right` | Grow fill and measure `marker` from the right edge | `false` |
| `marker` | `0..1` fraction for a single marker column, or `none` | `none` |
| `marker_char` | Single-column marker glyph | `'▏'` |
| `marker_round` | `'round'` or `'floor'` | `'round'` |
| `marker_fg` | Marker foreground colour | region foreground |
| `text` | Overlaid text, clipped and space-padded to track width | `''` |
| `text_fg` | Text foreground over the unfilled region | `bar` `text_fg` |

### Formatting numbers beside bars

Pair `_.bar()` with comb's formatting filters to keep rows aligned:

- `r | pct(digits=0)` — ratio to percentage (`0.423 | pct` → `42%`).
- `n | compact` — SI compact count (`12345 | compact` → `12k`).
- `n | bytes` — 1024-based byte size (`1288490188 | bytes` → `1.2G`).
- `n | duration(parts=2, floor='ms')` — seconds to compact duration (`7500 | duration` → `2h5m`).
- `s | pad(n, align='right')` — display-width padding (ANSI- and wide-character-aware).

## History and sparklines

Drawing a sparkline or rate of change is a four-step pipeline: **capture** samples into SQLite, **query** a window, **transform** the series, and **render** the glyphs.

### 1. Capture metrics with `| persist()`

In a daemon Source, pipe any `result.<field>` through `persist(store?, max_rows?, max_age?, dedupe?)`. Here is the real shipped battery Source from `defaults/battery.toml`:

```toml
[daemon.providers.battery.sources.state]
data = "{{ _.plugin('sys', 'battery') }}"
result.percent = "{{ data.percent | persist('history', max_age='10y', max_rows=0) }}"
result.charging = "{{ data.charging | persist('history', max_age='10y', max_rows=0) }}"
result.status = "{{ data.status | persist('history', max_age='10y', max_rows=0) }}"
result.status_raw = "{{ data.status_raw }}"
result.time_remaining_secs = "{{ data.time_remaining_secs }}"
return = "{{ result | poll('30s', 4) | failback('60s', 3) }}"
```

Only the core fields are persisted; jittery fields (`status_raw`, `time_remaining_secs`) stay in memory.

External tools can also append directly to the history store from the CLI:

```sh
comb persist myapp.latency_ms '42' --store history --global
```

#### Configuring retention

The built-in `history` store (`~/.cache/beachcomber/history.db`) defaults to `max_rows = 1000`, `max_age = "7d"`, and `dedupe = true`. Override those defaults globally under `[daemon.persist.stores.history]`, define custom stores, or override per-field in `| persist(...)`:

```toml
[daemon.persist.stores.history]
max_rows = 2000
max_age = "14d"
dedupe = true
```

- `max_rows = 0` means unlimited rows.
- `max_age` accepts durations (`ms`, `s`, `m`, `h`, `d`, `w`, `y`) or `"unlimited"`.
- `dedupe = true` skips writing consecutive identical values; set `dedupe = false` when every tick (including flat ones) must be recorded.
- Retention always keeps the single latest non-deleted row per `(layer, key, path, source_name)` past `max_age`, so quiet Sources never lose their last known state.

See [`[daemon.persist]` in the Configuration Reference](../reference/configuration-reference.md#daemonpersist-and-daemonpersiststoresname) for Source-level `persist` tables and store options.

### 2. Query samples with `_.history()` and `comb history`

Inside templates, `_.history(key, limit=50, since=none, until=none, store=none, layer=none)` queries SQLite on demand (history is never held in RAM) and returns a **newest-first** list of `{"at": <unix_ms>, "value": <v>}` dicts:

```jinja
{%- set samples = _.history('battery.percent', limit=100, since='6h') -%}
```

From the CLI, inspect the same data with [`comb history`](../reference/cli-commands.md#comb-history-key-path---limit-n---since-duration---until-duration---store-name---layer-layer--p-path---global--f-format):

```sh
comb history battery.percent --since 6h --limit 100
comb history.j myapp.latency_ms --store history --since 24h
```

`limit` defaults to `50` and is capped by `[daemon.limits] max_history_rows` (default `10000`).

### 3. Transform series (`values`, `avg`, `delta`, `rate`)

Four series filters operate directly on `_.history()` output (or plain lists of numbers):

| Filter | Result |
|---|---|
| `series \| values` | Extracts `[r.value for r in series]` |
| `series \| avg` | Arithmetic mean of numeric values (absent on empty) |
| `series \| delta` | `newest - oldest` across the series (absent when `< 2` samples) |
| `series \| rate(per='1h')` | Linear slope `(newest - oldest) / elapsed_in_unit` over `{at, value}` dicts (absent when `< 2` samples or zero elapsed time) |

The shipped `battery` client templates in `defaults/battery.toml` use `delta` and `rate('1h')` to compute charge direction, drain rate, and fallback ETA:

```toml
[client.providers.battery]
template.rate_per_hour = "{{ (_.history('battery.percent', since='30m') | rate('1h')) if comb.battery.percent is number }}"
```

### 4. Render sparklines with `_.spark()`

`_.spark(values, lo=none, hi=none)` turns a list of numbers into block glyphs (`▁▂▃▄▅▆▇█`), scaled from `lo` to `hi` (auto-scaled to the list's min and max when `none`).

Because `_.history()` returns samples **newest-first**, reverse the values before passing them to `_.spark()` so time flows left-to-right:

```toml
[client.providers.battery]
template.spark_6h = '''{%- set vals = _.history('battery.percent', limit=48, since='6h') | values | reverse | list -%}
{%- if vals | length > 1 -%}
{{ _.spark(vals, lo=0, hi=100) | fg(battery.percent | default(0) | ramp([20, 50], ['red', 'yellow', 'green'])) }}
{%- endif -%}'''
```

- Pass fixed `lo=0, hi=100` for bounded metrics like percentages so a flat 95%–98% curve does not look like a cliff.
- Leave `lo` and `hi` unset for unbounded metrics (latency, load, star counts) so the sparkline auto-scales to the visible window.
- `none` entries render as spaces; out-of-range values are clamped to the scale.

## Daily-gate pseudo-rollups for long-term trends

Keeping raw high-frequency samples for a full year bloats SQLite and slows down range queries. Instead, let raw samples age out quickly and persist a **memoised rollup** once per day.

This is the pattern shipped in `defaults/github.toml`:

```toml
[daemon.providers.github.sources.stars]
# Raw hourly samples kept for only 7 days
result.stars = "{{ data.stargazers_count | persist('history', max_age='7d') }}"
return = "{{ result | poll('1h', 4) | failback('10m', 3) | nearest }}"

[client.providers.github]
# 1. Daily delta: gated behind a 24h memo and persisted for 1 year (up to 365 snapshots)
template.stars_delta_1d = '''{%- set _gate = 'github.stars_delta_1d' | ttl('24h') | cache() | persist('history', max_rows=365, max_age='1y', dedupe=false) -%}{{ _.history('github.stars', since='24h') | delta }}'''

# 2. 30-day delta: sums the persisted daily memos from layer='eval:memo'
template.stars_delta_30d = '''{%- set _gate = 'github.stars_delta_30d' | ttl('24h') | cache() | persist('history', max_rows=365, max_age='1y', dedupe=false) -%}
{%- set vals = _.history('github.stars_delta_1d', limit=60, since='30d', store='history', layer='eval:memo') | values | select('number') | list -%}
{%- set s = namespace(total=0) -%}
{%- for v in vals -%}{%- set s.total = s.total + v -%}{%- endfor -%}
{{ s.total if vals | length > 0 }}'''
```

Why this works so well:

1. **Zero SQLite reads on warm hits.** Placing `cache()` on a stable string key (`'github.stars_delta_1d'`) *before* `_.history(...)` means warm reads hit the daemon's in-memory memo and short-circuit without touching SQLite or busting the 24-hour TTL when intra-day values change.
2. **Every day is recorded.** Setting `dedupe=false` ensures a day with a `0` delta is still appended as its own snapshot.
3. **Composable rollups.** Higher-level templates (30-day sums, yearly sparklines) query the daily snapshots with `layer='eval:memo'` long after the 7-day raw samples have been pruned:

```jinja
{%- set daily = _.history('github.stars_delta_1d', limit=30, since='30d', store='history', layer='eval:memo') | values | reverse | list -%}
{{ _.spark(daily) | fg('cyan') }}
```

Inspect the persisted rollup snapshots from the CLI with:

```sh
comb history github.stars_delta_1d --store history --layer eval:memo --since 30d
```
