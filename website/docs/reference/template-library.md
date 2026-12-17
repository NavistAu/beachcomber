---
sidebar_position: 5
title: Template Library
---

# Template Library

The filters and functions a template can call. Templates are jinja (minijinja), in a client template leaf, `-f`,
`comb eval`, a `status` row, an SDK `get`/`eval`, and a Source's lines. minijinja's builtins (`default`, `join`,
`select`, `round`, `format`, ...) are there as well; this page is the library comb adds.

## Functions are called through `_`; a bare name is a provider

Every function on this page is called through `_`: `_.lup('.git')`, `_.now()`, `_.exec('ls')`,
`_.log.warn('no agent')`, `_.fail('gone')`. A bare name in a template is always a provider (or a namespace a `put`
made), so a provider named like a function reads as itself: `{{ now.x }}` reads a provider `now`, and no function comb
adds later can take a name over. Filters have names of their own and stay bare: `'ls' | exec()`, `a | merge(b)`.
minijinja's own functions (`range`, `dict`, `namespace`, `debug`) stay bare too.

A call by the bare name (`lup('.git')`) is an error that names the new spelling: `lup() is now _.lup()`. Config
files and stored template puts written before 0.11.0 are rewritten for you: see
[`comb migrate`](./cli-commands.md#comb-migrate). A template inside your own code (an SDK `get` or `eval`) is yours
to edit.

## Rules for every item

- **One name, one form.** An item is a filter or a function, with no alias. `merge`, `exec` and `execa` keep both
  forms: the function through `_`, the filter bare.
- **Absent in, absent out.** Given `none` or undefined, every filter returns *undefined*. `| default(x)` then fires
  without a second argument, and `~` joins it as nothing. This covers minijinja's builtins too (`none | upper`,
  `missing | length`). The exceptions exist to handle absence or to render it: `default`/`d`, `bool`, `tojson`,
  `pprint`, `safe` and `escape`/`e`.
- **Empty is absent for the parse and path filters.** `'' | fromjson`, `'' | fromini`, `'' | basename` and
  `'' | dirname` are undefined.
- **Text filters take a string.** A number or a bool is its text; a list or a map is an error. minijinja's built-ins
  (`upper`, `lower`, ...) take any value's text.
- **Bad input is an error the user sees**, written `name(): why`, for example
  `fg(): unknown colour "nope": use a name (red, bright_red), 0-255 or #rrggbb`.

## Where each item runs

Each item has a tier, and the tier says where it is available.

| tier | reads | client | Source lines | provider lines, `return` decorators |
|---|---|---|---|---|
| pure | its arguments (and `_.os`, read once per process) | yes | yes | yes |
| clock (`now`, `strftime`, `fromiso`, `ago`, `spinner`, `rand`, `choice`) | the render's clock, time zone or randomness | yes | yes, and in `enabled` checks | no |
| io | files, the process table, sockets, the network's settings | yes | yes | no |
| exec (`exec`, `execa`) | processes | when `exec` is allowed | yes | no |
| memo | the template leaf being rendered | a template leaf; in `-f` and `comb eval` they pass their input through | no: a load error | no |
| daemon | the network, plugins, secrets, SQL | refused: `_.url() runs only in a Source's lines` (same for `plugin`, `secret`, `sql`) | yes | no |

One io item reaches past this machine: `'host:port' | listening` for a host other than loopback is the network, and
runs only where `_.url()` does, in a Source's lines (elsewhere: `listening(): a host other than this one is the
network, which runs only in a Source's lines`). A Unix socket or a loopback port is a read, allowed wherever io is.

A provider's lines run on every read, so they use the pure items only. An item that is not available there is a load
error that names it. The memo items are a client template's: on a Source's lines they are a load error
(`cache(): a client template's filter; a Source's records are the daemon's`). A Source's `return` has decorators also
called `watch` and `ttl`, which say when the Source runs again; they are other items, and this page calls the client's
"the filter".

## Items

### Data

| item | meaning |
|---|---|
| `a \| merge(b, ...)`, `_.merge(a, ...)`, `_.merge(list)` | deep merge, later wins; a `none` leaf removes; an absent operand adds nothing, and with nothing left the result is undefined |
| `v \| pluck(path)` | deep get by path in the key grammar (`a.b[0]`, `[-1]`, `['k.y']`); any miss is undefined |
| `obj \| map('filter', arg...)` | applies a filter to each value of an object and keeps the keys; on a list it is jinja's `map` |
| `obj \| pick(key, ...)` | the object with only the named keys; a key it lacks is skipped; not an object, or a key that is not text, is an error |
| `obj \| omit(key, ...)` | the object without the named keys; errors as `pick` |
| `n \| clamp(lo, hi)` | `n` held to `lo..=hi`; a `none` bound is open (`(w - 6) \| clamp(0, none)`); a bound or subject that is not a number, or `lo` above `hi`, is an error |
| `v \| truthy` | bool-like text or number as a bool: a bool is itself; `true`, `1`, `yes`, `on` (trimmed, any case) are true, and `false`, `0`, `no`, `off`, `''` false; a number is true unless zero. Any other text is an error naming the value and these forms. An absent subject is undefined |
| `v \| fmt(template)` | format a truthy value into `template`, replacing `{}` with `v` (or returning `template` as-is when it has no `{}`, e.g. `git.dirty \| fmt('*')`). Absent or falsy (`0`, `""`, `false`, empty list/map) is undefined and renders nothing |

### Time and durations

A duration is a number of seconds or text in the one grammar: whole numbers each with a unit `d`, `h`, `m`, `s` or
`ms`, largest first (`'1h30m'`, `'2d3h'`, `'250ms'`). Every flag, setting, decorator and keyword argument that takes a
duration reads this grammar.

| item | meaning |
|---|---|
| `d \| seconds` | a duration as seconds, a whole number when it is one: `'1h30m' \| seconds` is `5400`, `'250ms' \| seconds` is `0.25`; a number passes through, a negative one is an error |
| `n \| duration(parts=2, floor='ms')` | seconds as a compact duration: `parts` consecutive units from the largest non-zero one, trailing zero parts dropped, none smaller than `floor`. `7500 \| duration` is `2h5m`, `2530 \| duration(floor='m')` is `42m`, `292000 \| duration` is `3d9h`. What the floor cuts is dropped, not rounded. Zero is `0s` (`0m` with `floor='m'`) |

A time is a number of seconds since the Unix epoch, an integer or a float when there is a fraction; arithmetic is the
offset (`_.now() - 3600` is an hour ago). The items below read the render's clock or a time zone, so they are on the
client and in a Source's lines, and not on a provider's lines. A client render has one clock for the whole resolution:
every `_.now()` in it is the same value, and a `comb watch` takes a fresh one for each re-resolve. A Source's lines have
the clock of the run they render in, so a stored value is frozen until the next run.

| item | meaning |
|---|---|
| `_.now()` | the clock, in whole epoch seconds |
| `t \| strftime(fmt, tz=none)` | `t` formatted with `strftime` directives (`%F`, `%H:%M`, `%Z`, ...) in a zone: `tz=`, else the render's `TZ`, else the system's. `_.now() \| strftime('%H:%M')` is `14:05`. An unknown directive or zone is an error |
| `s \| fromiso` | an ISO 8601 / RFC 3339 date-time as epoch seconds. `'2026-10-07T03:00:00Z'` and `'2026-10-07T13:00:00+10:00'` are `1791342000`. With no offset it is a time in the render's zone, and a date alone is its midnight. A fraction gives a float. `''` is absent; any other text that is not a date-time is an error |
| `t \| ago(parts=2, floor='s')` | the distance from `t` to `_.now()`: `(_.now() - 11520) \| ago` is `3h12m ago`, a future time is `in 3h12m`, and under the floor it is `now` |
| `_.spinner(frames, step='1s')` | the frame for the clock: `frames[floor(now / step) % len]`. `frames` is a string (its characters) or a list; `step` is a duration. `_.spinner('◐◓◑◒')` |

`comb status`, `comb check` and every other place comb shows a duration use the same form, `duration` at its defaults:
`2d3h`, `2h14m`, `1m18s`, `250ms`, `1s500ms`.

### Numbers and chance

An int is an integer value; `6.0` is a float. `rand` and `choice` read randomness, so they are clock items: on the
client, in a Source's lines and in `enabled` checks, not on a provider's lines. `floor` and `ceil` are pure.

| item | meaning |
|---|---|
| `_.rand()` | a float in `[0, 1)` |
| `_.rand(lo, hi)` | both ints: an int in `[lo, hi]`, inclusive, so `_.rand(1, 6)` is a die. Either a float: a float in `[lo, hi)`. `lo == hi` is that value (`lo` for floats). The bounds are positional only. `lo` above `hi`, one bound alone, a bound that is not a number (`none` included), not finite, or an int beyond 64 bits is an error: `rand(): lo 5 is above hi 1`, `rand(): give no bounds or both`, `rand(): lo is not a number: "x"`, `rand(): lo is not finite`, `rand(): lo is out of range` |
| `seq \| choice` | one member of a list (a lazy sequence is collected first), or one character of a string, each equally likely. Empty or absent is undefined; a map is an error, `choice(): not a list or a string` |
| `n \| floor` | the greatest int `<= n`; an int passes through. A float that is NaN, infinite or outside 64 bits is an error, `floor(): out of range`; text is `floor(): not a number: "x"` |
| `n \| ceil` | the least int `>= n`; otherwise as `floor` |

**A draw that holds.** Under `cache()` a draw is stored as the leaf's memo, so `ttl()` says how long it holds and
`comb refresh` draws again: a Magic 8-Ball.

```toml
[client.providers.eightball]
template.reading = '''{{ ['It is certain', 'Outlook not so good', 'Ask again later', 'Signs point to yes']
  | ttl('1h') | cache() | choice }}'''
```

- The memo hashes the list (the `cache()` input), so editing the answers draws afresh; the draw itself is the leaf's
  value and is served for the hour.
- `comb refresh eightball` drops the hash, so the next read draws again: a shake.
- Terminals share the memo, so they agree. A memo is stored at the directory of the read that rendered it and serves
  the directories below it, so terminals in unrelated directories each draw their own until one is stored above them.
- Two cold reads at the same moment each draw; the later write becomes the memo, and the other terminal shows a draw
  that is then replaced.
- In `comb eval` and `-f`, `cache()` in the text passes through, so every render draws. Reading a field whose own
  template caches still uses that leaf's memo.

The draws are statistically fine for picking a status line. They are not cryptographic: never use them for a secret,
a token or a password.

### Hashing and encoding

| item | meaning |
|---|---|
| `v \| hash(alg)` | the lowercase hex digest; `alg` is `md5`, `sha1`, `sha256` or `crc32` (eight hex digits): `'beachcomber' \| hash('crc32')` is `48484316`. A string is hashed as its bytes, anything else as its JSON with keys sorted |
| `s \| b64encode` | standard base64 with padding: `'hi'` is `aGk=` |
| `s \| b64decode` | the UTF-8 text a base64 string holds (padding optional); text that is not base64, or whose bytes are not UTF-8, is an error |
| `v \| urlencode` | minijinja's: percent-encodes a string, or an object as a query string (`{'q': 'a b'}` is `q=a%20b`) |

### Paths

| item | meaning |
|---|---|
| `p \| basename` | the last component, as POSIX `basename`: `'/a/b/'` is `b`, `'/'` is `/` |
| `p \| dirname` | all but the last component, as POSIX `dirname`: `'/a/b/c.txt'` is `/a/b`, `'c.txt'` is `.` |
| `p \| expanduser` | a leading `~` written as the render's `HOME`; `~user`, or `~` with no `HOME`, is an error; `''` is undefined |
| `p \| ext` | the last component's extension without its dot: `'a.tar.gz'` is `gz`; none, or a dotfile such as `.bashrc`, is undefined |
| `p \| relpath(base)` | `p` relative to `base`, worked out from the text alone (symlinks are not followed): `'/a/x' \| relpath('/a/b')` is `../x`, the same place is `.`. A relative operand is against the render's directory, and is an error where there is none (a provider's lines) |
| `p \| shorten_path(n=1)` | home written as `~`, then every component but the last `n` cut to its first character (a leading `.` keeps the next one): `'/Users/j/ws/beachcomber/docs' \| shorten_path(2)` is `~/w/beachcomber/docs`. The `~` rule is the one `comb status` uses for its PATH column |

### Files and parsing

| item | meaning |
|---|---|
| `p \| read` | the file's text; a missing file is undefined. A relative path is against the render's directory and `~` is the render's `HOME` |
| `_.lup(name, all=, files=, dirs=, follow=, git=, root=)` | the nearest path called `name` at or above the render's directory; a miss is undefined |
| `s \| fromjson(strict=)`, `s \| fromini` | text to data; text that is not JSON or INI is an error. `fromjson(strict=false)` makes bad JSON undefined instead and raises a warning (the error and the text's start) that `comb get -v` shows |
| `_.exec(cmd, ...)`, `cmd \| exec()` | runs a command |
| `_.execa(cmd, ok=, ...)`, `cmd \| execa()` | runs a command as `_.exec()` does (`timeout=`, `stdin=`, `sh=`) and returns `{stdout, stderr, exit_code, signal}` for any exit, a signal included: `exit_code` is none when a signal ended it, `signal` is none otherwise. `ok=[0, 1]` fails an exit code not in the list, or any signal, as `_.exec()` fails. A timeout, oversized stdout or spawn error always fails. `{% set r = 'ssh-add -l' \| execa() %}{% if r.exit_code is none or r.exit_code > 1 %}…{% endif %}`; `('ssh-add -l' \| execa(ok=[0, 1])).stdout` |
| `p \| realpath` | the absolute path with symlinks followed, against the render's directory and `HOME`; a path that is not there, or `''`, is undefined; any other error names the path. It reads the filesystem, so it is not on a provider's lines |
| `s \| fromtoml` | a TOML document as a map (a datetime is its text): `'Cargo.toml' \| read \| fromtoml \| pluck('package.version')`; `''` is undefined, text that is not TOML is an error |
| `s \| fromyaml` | one YAML document as data: `'~/.kube/config' \| read \| fromyaml \| pluck('current-context')`; `''`, or text holding only comments, is undefined; text that is not YAML, or more than one document, is an error |
| `s \| regex_search(pattern)` | the first match as a list, the whole match then each group (a group that took no part is `none`): `('v22.1.0' \| regex_search('(\d+)\.(\d+)'))[1]` is `22`. No match is undefined |
| `s \| regex_replace(pattern, repl, count=0)` | matches replaced by `repl`, all of them when `count` is 0, else the first `count`; `$1` and `${name}` are groups (write `${1}x`, since `$1x` names a group `1x`): `branch \| regex_replace('^feat/', '')` |
| `pattern \| glob` | the paths a shell would expand `pattern` to, sorted: `'*.tf' \| glob \| length > 0`. `*`, `?` and `[..]` stay within a component, `**` as a whole component crosses directories, and a leading `.` must be written (so `*` and `**` pass over dotfiles and hidden directories). A relative pattern is against the render's directory and gives relative paths, `~` is the render's `HOME`, and an absolute pattern gives absolute paths; a trailing `/` keeps directories only. No match is `[]`; an invalid pattern is an error. It reads the filesystem, so it is not on a provider's lines |
| `p \| stat` | `{size, mtime, kind, mode}` of the file `p` names; a path that is not there (or `''`) is undefined. `kind` is `file`, `dir`, `symlink` or `other`, and a final symlink is described, not followed. `mtime` is epoch seconds, a whole number unless the filesystem keeps a fraction; `mode` is the permission bits as a number (`0o640` is `416`). Any other OS error names the path. It reads the filesystem, so it is not on a provider's lines |

Patterns use [Rust `regex` syntax](https://docs.rs/regex/latest/regex/#syntax), with Unicode classes and case folding; an invalid
pattern is an error, found before the subject is looked at.

### Checks

Reads of the machine, for an `enabled` line (does this provider apply, is its daemon running) or a Source's. None acts
on anything.

| item | meaning |
|---|---|
| `_.os` | `{name, arch, distro, version}` in `uname`'s spellings: `name` is `Darwin` or `Linux`, `arch` as `uname -m` gives it (`arm64` on an Apple Silicon Mac, `aarch64` on Linux ARM, `x86_64`). `distro` is `/etc/os-release`'s `ID` (`ubuntu`), absent on macOS; `version` is macOS's `ProductVersion` (`15.7`) or os-release's `VERSION_ID`. Read once per process, so it is pure: `{{ _.os.name == 'Darwin' }}` |
| `name \| which` | the full path of the first `name` on the render's `PATH` that you may execute (a regular file), else undefined: `'apt' \| which`. A name holding a `/` is that path, against the render's directory. In a daemon run each directory searched is an input, so a tool installed later is a change (and re-arms a Source `_.log.fatal` stopped) |
| `pattern \| pgrep(regex=false, full=false)` | the pids of the processes, of any user, whose name matches, ascending; none matching is undefined. `pattern` is a glob on the whole name (no wildcard is the exact name: `'OrbStack' \| pgrep`, `'com.docker.*' \| pgrep`); `regex=true` searches with a regex instead; `full=true` matches the command line (argv joined by spaces) in place of the name, where it can be read (another user's process on macOS is matched by its name). The name is the kernel's: at most 15 bytes on Linux (`comm`), 32 on macOS |
| `target \| listening` | true when something accepts a connection to `target`, else undefined. A path (it holds a `/`) is a Unix socket (`'/var/run/docker.sock' \| listening`); a port, a number or digits, is loopback, 127.0.0.1 then ::1 (`5432 \| listening`); `'host:5432'` or `'[::1]:5432'` is that host. It connects and closes, sending nothing, within 200ms. Loopback and Unix sockets are reads, allowed wherever io is; any other host is the network, a Source's lines only (above). Text that is none of these, or a port outside 1-65535, is an error |
| `_.net` | the network's settings, each part read when first used in a render: `interfaces`, a map of name to `{up, addrs}` (its IPv4 and IPv6 addresses, as text); `route`, the IPv4 default route `{interface, gateway}`, and `route6` the IPv6 one, each absent when there is none (of several, the one of least metric on Linux, the first not bound to one interface on macOS); `dns`, a list of resolvers `{servers, domains}`. On macOS `dns` is `scutil --dns`'s resolvers that name a server, `domains` their `domain` and `search domain`s; on Linux it is `/etc/resolv.conf`'s `nameserver`s and `domain`/`search`, or systemd-resolved's own file when the only server is its stub `127.0.0.53`. `{{ _.net.route.interface }}` |

### Text and terminal

| item | meaning |
|---|---|
| `s \| width` | display width in terminal columns: `'💭 x' \| width` is `4` |
| `s \| pad(n, align='left')` | padded with spaces to `n` columns; `align` is `left`, `right` or `center` (`center` puts the floor of half the gap on the left); wider text, or a negative `n`, is returned unchanged |
| `s \| truncate(n, end='…', middle=false)` | cut to `n` columns with `end` counted inside `n`: `'abcdef' \| truncate(4)` is `abc…`, and `middle=true` keeps both ends (`'feature/long-name' \| truncate(12, middle=true)` → `featur…-name`); an `end` wider than `n` is dropped, and a wide character that would straddle the cut is dropped whole |
| `s \| fg(colour)`, `s \| bg(colour)` | the text in a foreground or background colour (below) |
| `s \| bold`, `dim`, `italic`, `underline`, `invert` | SGR attributes 1, 2, 3, 4 and 7 |
| `_.hyperlink(url, text)` | `text` as an OSC 8 terminal link to `url`; absent `text` is undefined, an absent `url` leaves the text unlinked, and a `url` that is not a string or holds a control character is an error |
| `n \| ramp(thresholds, values)` | `values[i]` for the first threshold `t` with `n < t`, else the last value; thresholds ascend and `values` is one longer (`p \| ramp([50, 80], [th.green, th.orange, th.red])`) |
| `r \| pct(digits=0)` | a ratio as a percentage, rounded as `'%.Nf' \| format` does: `0.423` is `42%` (`digits` up to 20) |
| `n \| compact` | `1234` is `1.2k`, `56789` is `57k`; units `k M G T P`, chosen after rounding (`999950` is `1.0M`) |
| `n \| bytes` | a size in 1024 steps: `1288490188` is `1.2G`; units `B K M G T P`; a negative size is an error |
| `_.spark(values, lo=none, hi=none)` | a row of block glyphs (`▁▂▃▄▅▆▇█`), one per number, scaled from `lo` to `hi` (the data's own minimum and maximum when `none`): `_.spark([1, 5, 3, 8])` is `▁▅▃█`. A value outside the scale is held to it, a `none` value is a space, and equal ends draw the middle glyph. A `values` that is absent is undefined; one that is not a list of numbers is an error |
| `_.icon(name)` | the Nerd Fonts glyph called `name`, as one character: `_.icon('dev-git')`, `_.icon('fa-github')`, `_.icon('md-folder')`. Names are Nerd Fonts' own without the `nf-` prefix (the full table of `glyphnames.json`, version in the error below); an absent `name` is undefined and an unknown one is an error, `_.icon(): unknown glyph 'x' (Nerd Fonts 3.5.1)` |
| `_.file_icon(path)` | the glyph for a file, by basename (exact, then lowercased), then by extension (the longest first, so `x.test.ts` is a test file before it is a `.ts` one), else a plain file glyph; it never errors on an unknown file. An absent or empty `path` is undefined. Glyph only: colour is yours (`_.file_icon(p) \| fg(c)`). Tables are nvim-web-devicons' |

**Display width.** Wherever an item measures text it counts terminal columns: East Asian wide and emoji-presentation
characters are 2, combining marks are 0, and escape sequences (CSI such as colours, and OSC such as `hyperlink`) are 0.
`truncate` never cuts an escape sequence and keeps every one, so a reset or a link closer after the cut survives. There
is no character-count variant.

Every styling filter closes with a full reset (`\e[0m`), emits nothing for empty text, and nests as it is written:
`x | fg(c) | bg(d) | bold`.

**Colours.** A colour is one of:

- a name: `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`, and each with a `bright_` prefix
  (`bright_red`);
- an integer 0-255, an index in the 256-colour palette;
- a string `#rrggbb`, 24-bit.

Nothing else parses: not a bare `rrggbb`, not `#rgb`, not `rgb()`. An unknown colour is an error
(`fg(): unknown colour "nope": ...`), checked before the text, so an empty or absent subject does not hide a typo. A
colour of `none` applies no colour.

**Depth.** The colour is drawn at the depth the render's terminal variables say: a `COLORTERM` of `truecolor` or
`24bit` is 24-bit, else a `TERM` containing `256color` is 256 colours, else 16. A colour deeper than the terminal is
mapped to the nearest one it has. A caller that wants 24-bit colour passes `COLORTERM` (and `TERM`) in the render's
environment; `comb eval` and `comb get` pass the process environment. Without them the render is 16-colour.

### Logging and failing

| item | meaning |
|---|---|
| `_.log.debug(msg)`, `_.log.info(msg)`, `_.log.warn(msg)` | writes a line at that level and renders nothing; the render goes on. A non-string is written as its text. A line an origin repeats on every run is written when it first appears or changes, then counted: a different line follows `msg (repeated N times)`. A render with no origin is not counted |
| `_.log.error(msg)`, `_.fail(msg)` | fails the render with `msg`, as a failed `_.exec()` does. `_.fail(msg)` is `_.log.error(msg)` |
| `_.log.fatal(msg)` | fails as `_.log.error`, and stops a daemon Source's retries: no poll, watch or read runs that instance again, and `comb status` shows it stopped (`⚠ stop`) with `msg`. Reads keep the last good value. It never expires; it is re-armed by a change to a file the failed run read, a configuration reload, `comb refresh` of a key the Source serves, or `comb get --force` on one |

`_.log` has these five methods; another (`_.log.critical`) is an error that lists them. Put the failure check first and the
happy path last:

```jinja
{% if not env.SSH_AUTH_SOCK %}{{ _.fail('no ssh agent') }}{% endif %}{{ happy path }}
```

A Source's run that fails keeps its last good value and backs off (see "When the command fails" in
[From a command](../custom-providers/from-a-command.md)); the daemon log has `WARN Source 'p.s' failed: p.s: data: no
ssh agent`. In a client template a single-leaf read fails, a namespace read omits the leaf, and `comb status` shows the
error as the value. The `debug`, `info` and `warn` lines go to the daemon log, at the origin `provider.source`; on the
client they go nowhere yet.

### Caching a template

A leaf piped through `cache()` renders once per change rather than once per read. The daemon holds its value, the
leaf's **memo**, in the `<p>:memo` facet; a read whose `cache()` finds a live memo under the same hash stops there and
answers with it, so whatever follows `cache()` in the leaf, an `_.exec()` above all, does not run.

```toml
[client.providers.kubecontext]
template.context = '''{{ 'kubectl config current-context 2>/dev/null || true'
  | watch((env.KUBECONFIG or '~/.kube/config') | split(':'))
  | ttl('10m')
  | cache(env.KUBECONFIG)
  | exec() or none }}'''
```

| item | meaning |
|---|---|
| `v \| watch(path, ...)` | `v`, with each path recorded as a file whose change invalidates the memo. A path is a string or a list of them (`\| split(':')` splits a colon list); `none` and `''` add nothing; with no argument the path is `v` (`_.lup('.terraform/environment') \| watch() \| cache() \| read`). `~` is the render's `HOME` and a relative path is against the render's directory, as `read` reads one; a path that is there is canonicalised, one that is not is kept as written, and its appearing is a change |
| `v \| ttl(d)` | `v`, with `d` recorded as how long the memo is valid: one duration of whole seconds, at least `1s`, as `put --ttl` takes (`'500ms'` is an error); `none` records nothing. A second `ttl()` in one leaf is an error |
| `v \| cache(input, ...)` | the read. It hashes its inputs, `v` when it is given none, and each file `watch()` recorded as it is now. A memo stored under that hash and within its ttl ends the render with the memo's value; otherwise `v` passes on and the leaf renders, and its final output is stored as the new memo |
| `v \| persist(store?, max_rows?, max_age?, dedupe?)` | opts a memoised client template (`\| cache(...) \| persist(...)`) or a daemon Source `result.<field>` into persisting to a named SQLite store (`default` when omitted). On client templates, `persist()` requires `cache()` (otherwise a load error). Accepts optional `store` (string), `max_rows` (int, `0` = unlimited), `max_age` (duration `ms`/`s`/`m`/`h`/`d`/`w`/`y` or `'unlimited'`), and `dedupe` (bool). Placing a stable `cache()` + `persist()` gate before `_.history(...)` (`{%- set _gate = 'key' \| ttl('24h') \| cache() \| persist('history', max_rows=365, max_age='1y', dedupe=false) -%}`) enables composable pseudo-rollups whose warm reads never touch SQLite |

What a read does:

- **A hit** is the memo's value, what followed `_.exec()` included (`or none`, `| fromjson`): the stored value is the
  leaf's final output. A memo may record absence: a leaf that rendered nothing is remembered as nothing, and a hit on it
  is a miss of the key (`null` is never stored).
- **A miss** renders the leaf, hands the value to whoever asked, then writes the memo back at the read's directory, with
  the hash and what `watch()` and `ttl()` recorded. A memo serves the directories below the one it was stored at, the
  nearest winning, as every static record does. A leaf that fails stores nothing, and its old memo stays.
- `--force` (`comb get --force`, an SDK's `force`) renders past the memo and stores a new one.
- `watch()` and `ttl()` come before `cache()` in the leaf (after it they are an error, since the hash is already
  taken), and a leaf has one `cache()`.
- **Every surface reads and writes memos alike**: `comb get`, `comb status`, `comb watch` and every SDK's `get` and
  `watch`. `comb eval`, `-f` and an SDK's `eval` store nothing of their own text: there `cache()`, `watch()` and `ttl()`
  pass their input through. A field such a text reads whose template caches is read as any read of it is.

**When a memo answers.**

| the memo the read finds | under the read's hash | under another hash | its hash dropped |
|---|---|---|---|
| within its ttl | the memo | render | render |
| past its ttl | render; the memo for a reader that waits nothing | render | render; the memo for a reader that waits nothing |
| none | render | render | render |
| any, with `--force` | render | render | render |

A reader that waits nothing is one asked for `--wait 0` (an SDK's `wait: "0"`): it takes a memo past its ttl as it
takes a Source's stale record, rather than run anything, and a reader that waits renders it. A memo within its ttl
whose hash was dropped was invalidated (an edit of the template, a data write under the field, a `refresh`, a watched
file's change), so every reader renders it.

**How long a memo lives.** Each memo has a lifecycle of its own from its write, and nothing a read does renews it.
With `ttl(d)` it is valid for `d`, when the daemon drops its hash, then stale for `d` more, and is evicted at about
`2d`; the files
`watch()` recorded are watched for those first `d`, and a change to one drops the hash at once. With no `ttl()` its
files are watched for twelve minutes, and the memo is kept down its provider's `_.decay` ladder (about six hours at the
default four steps) before it is evicted and the next read renders it afresh. Once its files are no longer watched,
the reader's own stamp check (below) still sees one that changed.

**What the hash covers.** The inputs: each a string as its text, anything else as its JSON with keys sorted, an absent
one as itself (so `cache(none)` and `cache('')` differ). Then each watched file's stamp, as its device, inode, size,
modification time and kind, a symlink's own inode and time too: a file that changed, appeared or went is a different
hash at the next read, whether or not the daemon has heard of it. Nothing else: not the directory, and not the
environment unless an input names it, which is why the example passes `cache(env.KUBECONFIG)`. A command that reads a
variable no input names cannot tell when it changed. The hash is FNV-1a 64 over those parts
(`libbeachcomber::validity`), written as sixteen hex digits in `<p>:cache.<f>.hash`.

**Where it can be wrong.** The reader checks the files' stamps, without the daemon's racy-window rule: a rewrite of a
watched file in place, to the same size, within the filesystem's timestamp resolution of the memo's write (nanoseconds
on APFS and ext4, a second on HFS+) can go unseen until the ttl passes or the daemon's file event drops the memo's hash.
Tools that rewrite a config by renaming over it (kubectl does) are always seen.

A cached leaf is one expression, after statements or not: `ctx: {{ … | cache() | exec() }}` is a load error (`a cached
leaf is one expression: {{ … | cache() | … }}`), on a seed and on a `put` to `:template`. A `cache()` with nothing after
it in its tag is a warning (`cache() with nothing after it stores a value already computed`): it is legal, and hits
skip nothing.

**A cached var.** A [var](./configuration-reference.md#vars) piped through `cache()` is memoised by the same rules,
as one leaf at `<p>.var.<name>`: its memo is `<p>:memo.var.<name>`, its hash `<p>:cache.var.<name>.hash`, and an edit of
the var drops it. One cached var serves every leaf that reads it, so a command that several fields parse runs once
per change, not once per field:

```toml
[client.providers.gpg]
var.keyinfo = "{{ \"gpg-connect-agent --no-autostart 'keyinfo --list' /bye\" | ttl('30s') | cache(env.GNUPGHOME) | execa(ok=[0, 1, 2]) }}"
```

### Bars

`_.bar(width, part, ..., empty=none, fill_fg=none, text_fg=none, label_fg=none, bold=false)` is one styled row exactly
`width` terminal columns wide, made of **labels** and **tracks**, in a single call. Each positional `part` after the
width is one of:

- a **label**: text, drawn `label_fg` on `empty`, or a mapping `{'label': text, 'fg': colour, 'bg': colour}`. A key left
  out takes the `bar` default; a key given as `none` applies no colour of that kind;
- a **track**: a mapping with `value`, below.

Labels take their own display width and the tracks share the rest equally (never below 0), the earlier tracks taking the
floor: 20 columns left over between two tracks are 10 and 10, and 21 are 10 and 11. A row whose labels are wider than
`width` is just its labels.

| track key | meaning | default |
|---|---|---|
| `value` | the fill as a fraction 0-1 of the track; a list of `[fraction, colour]` pairs stacked from the start edge; or `none` for no fill | required |
| `colour` | the fill colour; with a list `value` it is an error | required for a number |
| `from_right` | the fill grows from the right edge | `false` |
| `marker` | a fraction 0-1 locating one marker column, or `none` | `none` |
| `marker_round` | `'round'` or `'floor'`: how `marker` times the track width becomes whole columns | `'round'` |
| `marker_char` | the marker glyph, one column wide | `'▏'` |
| `marker_fg` | the marker's foreground | the foreground of its region |
| `text` | text over the track from its first column, cut at the track's width and padded with spaces to it | `''` |
| `text_fg` | the text's foreground over the unfilled part | the `bar` `text_fg` |

For a track `W` columns wide, rounding half away from zero: the fill is `clamp(round(value x W), 0, W)` columns from the
left (the right with `from_right`); a stacked value ends segment `i` at `min(round((f0 + ... + fi) x W), W)`; the marker
column is `round(marker x W)`, counted from the right with `from_right` and clamped into the track.

Each column is its own styled run, nested as `c | fg(..) | bg(..) | bold` nests: a filled column is `fill_fg` on its
fill colour; an unfilled column holding a character is `text_fg` on `empty`; an unfilled space is `empty` alone, with no
foreground and not bold. A label is one run. `bold` applies to all but the unfilled spaces. A wide character takes two
columns as one run. A marker that lands on a wide character keeps the row its width: it replaces the character and a
space keeps the other column. With colour off the row is its characters only. Pass shared style in a mapping with `**`:
`_.bar(w, track, **style)`.

```jinja
{{ _.bar(26,
       {'value': 0.30, 'colour': th.orange, 'from_right': true, 'marker': 0.16, 'text': ' 30%      '},
       '  5H  ',
       {'value': 0.16, 'colour': th.green, 'text': ' 4h12m'},
       empty=th.bar_empty, fill_fg=th.bar_dark_fg, text_fg=th.bar_label_fg, label_fg=th.bar_label_fg, bold=true) }}
```

With `NO_COLOR` set to something in the render's environment, no item emits an escape sequence, `hyperlink` included.

### Historical queries and series filters

Available in both daemon Sources and client templates:

- **`_.history(key, limit=50, since=none, until=none, store=none, layer=none)`** — pulls persisted samples for `key` on demand from SQLite (never held in RAM) and returns a newest-first list of `{"at": <unix_ms>, "value": <v>}` dicts. `since` and `until` accept relative durations (`'15m'`, `'24h'`, `'7d'`, `'1y'`) or Unix epoch timestamps. `limit` is clamped to `[daemon.limits] max_history_rows` (default `10000`).

The series filters below accept either a list of numbers (`[87, 88, 90]`) or a list of `{at, value}` history records (extracting numeric `value` entries automatically):

| filter | meaning |
|---|---|
| `series \| values` | extracts `[r.value for r in series]` — pipes directly into `_.spark()` |
| `series \| avg` | arithmetic mean of numeric values; absent on empty |
| `series \| delta` | `newest - oldest` across the series (absent when fewer than 2 numeric samples exist) |
| `series \| rate(per='1h')` | linear slope `(newest - oldest) / elapsed_in_unit` over `{at, value}` samples (absent when `< 2` samples or `elapsed == 0`), ideal for `% / hr` battery drain and ETA |

### Daemon-only functions (`_.url`, `_.secret`, `_.sql`)

Available inside daemon Sources (and refused in untrusted `.comb.toml` files):

- **`_.url(address, method='GET', headers={}, body=none, timeout='10s', strict=true, rate=none, jitter=none)`** — performs an HTTP(S) request (`GET`, `POST`, `PUT`, or `PATCH`; `body` requires a non-`GET` method) and returns the response body as UTF-8 text. Response size is capped by `[daemon.limits] max_http_bytes` (default `10 MiB`).
  - `strict=false` — returns `undefined` instead of failing the render on network errors, non-2xx HTTP statuses, or non-UTF-8 bodies (invalid arguments such as bad URLs, methods, `rate=`, or `jitter=` still error).
  - `rate` — optional per-host minimum request spacing, as a rate (`'2/s'`, `'30/m'`, `'60/h'`, `'0.5/s'`) or a duration (`'250ms'`, `'1s'`, `'0s'`). Falls back to `[daemon.http] rate` when omitted or `none`.
  - `jitter` — optional maximum random jitter duration (`'100ms'`, `'150ms'`) added to each scheduled per-host slot (`0..=jitter`). Falls back to `[daemon.http] jitter` when omitted or `none`.
- **`_.secret(name)`** — resolves a scoped secret from `[daemon.secrets]` for the calling `(provider, source)` (falling back to provider-wide `(provider, *)`). Returns a plain string for interpolation (e.g. `'Bearer ' ~ _.secret('token')` or passing a DSN to `_.sql`). Secrets are never stored in `:comb`/`:eval` caches, never exposed via `env.*` or `_.exec()` children, refused if they would leak into a Source's output, and scrubbed as `[REDACTED]` in error messages and logs.
- **`_.sql(dsn, query, params=[], opts={})`** — runs a strictly read-only parameterized SQL query against `sqlite://`, `postgres://`, `mysql://` (including `mariadb://`), or **`"store:<name>"`** (a read-only alias resolving to the named `[daemon.persist.stores.<name>]` SQLite database) and returns a list of row objects keyed by column name. Uses `?` positional placeholders across all drivers (rewritten to `$1, $2, ...` for Postgres outside string literals and comments). `opts` accepts `timeout` (default `3s`, max `30s`) and `max_rows` (default `500`, max `5000`). Mutations (`INSERT`, `UPDATE`, `DELETE`, `DROP`, `ALTER`) are rejected by the database engine (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, `BEGIN READ ONLY`, `START TRANSACTION READ ONLY`), and DSN credentials are redacted from errors.
