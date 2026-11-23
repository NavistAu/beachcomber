# Proposal: a general rendering plugin, run in the daemon

Status: parked, 2026-11-23. The operator shelved it on these numbers: a
host that runs the statusline as a command still spawns one process per
render either way (`comb io` instead of `claude-scanline`), so the plugin
only lightens it, from about 10 ms to about 7 ms of CPU per render, while
comb's core would gain plugin-host machinery and a renderer crash would take
down the daemon. The statusline's refresh interval (1 s to 15 s) was the
lever that mattered. Revisit if a second renderer user appears or the host
gains a non-spawning statusline. Origin: claude-comb's phase 3
(`~/ws/claude/plugins/publishable/claude-comb/docs/spec.md:291-301`) and the
"Rendering engines" section of `docs/proposals/io.md:135`. Decided by the
operator: the renderer runs in the daemon as a plugin, behind plugin trust;
a render is one `comb io` call; it is general (a layout is config, scanline's
is one user); rendering stays out of comb's core.

## The problem

Claude Code runs the statusline command every second per session. Today that
is `claude-scanline`, 17.8 ms cold: it reads stdin, collects facts (git,
transcript, caches), puts them to comb, renders each widget's comb template
through a linked libbeachcomber, lays out `layout.html`/`style.css` with taffy
and prints the rows (`scanline src/main.rs:128-246`). `comb io` costs about
4 ms. The goal is the statusline as `comb io 'claude_statusline.{session_id}'
claude.statusline`, with the layout engine loaded once, in the daemon.

## What stands in the way today

| Fact | Where |
|---|---|
| The key `io` reads is a client template, rendered in the `comb` process; `_.plugin()` there is refused | `libbeachcomber/src/library/mod.rs:322-327` |
| `_.plugin()` runs only in a Source's lines. A Source is cached per directory, and sees neither `input` nor the caller's env | `src/engine.rs:180-202`; configuration reference, Source lines |
| A symbol is JSON in, JSON out. It cannot read comb | `src/engine.rs:26-33`, `src/boundaries/library.rs:79-107` |
| Widgets need their solved width (`env.SCANLINE_WIDTH`), which is known only after the flex solve | `libbeachcomber/tests/fixtures/scanline/10-scanline.toml:5-8`, `:98`, `:204` |
| git is read at the *activity locus*, a directory found from the transcript, not at the cwd | `scanline src/collect.rs:163-274` |
| Claude Code's stdin carries no width. scanline reads `$COLUMNS`, minus a 4-column inset | `scanline src/stdin.rs:4-60`, `src/layout.rs:453-507` |
| One lock per library, held for the whole call | `src/boundaries/library.rs:50-76`; plugins.md:88 |

So comb resolving "the keys the layout names" and passing values in cannot
serve scanline's layout. Which values a widget needs depends on its width,
known only after the solve, and on the locus, known only after the
transcript is read. The renderer has to read comb itself, partway through
its own work.

## The design

### 1. The boundary: one call, widgets resolved inside it

```
comb io (client)                      daemon
 put stdin ──────────────────────────► claude_statusline.<sid>
 get claude.statusline
   client template: _.plugin('scanline', 'statusline', {...}) ─► call op
                                        └► libscanline statusline(args)
                                             ├ host.request(get git @locus) ◄► read path
                                             ├ host.request(get scanline.model …)
                                             └ returns "row1\nrow2"
 prints the rows ◄──────────────────────────────────────────────┘
```

Beachcomber gains two general pieces. Neither knows about rendering.

- **A client template's `_.plugin()` runs in the daemon.** The client sends
  `{"op":"call","name":…,"symbol":…,"args":[…]}` on the connection it already
  holds. The daemon makes the call on the blocking pool under `[daemon]
  timeout`, as a Source's call is made, and replies with the JSON. It is the
  same spelling, the same ABI and the same library set, so a client template
  and a Source call a plugin the same way (DEC-0002). The env does not cross
  the socket: the template passes what the plugin needs as arguments, so
  DEC-261007070314 holds.
- **A host interface for plugins (ABI extension, optional).** A library may
  export `int comb_init(const comb_host *host)`. comb calls it once after
  loading and before any symbol, with `{abi, request}`.
  `request(const char *json)` takes one protocol request (`get`, `memo` or
  `put`) and returns the daemon's response, exactly as the socket would. It
  works only on the thread of a call comb is making into that library. Its
  reads are that call's reads: demand recorded, the request's `wait` or the
  budget applied. The return value of `comb_init` carries flags; bit 0 means
  reentrant, so comb takes no lock (as for compiled-in plugins,
  `src/plugin/mod.rs:121-131`). Libraries without `comb_init` behave as today.

With `request`, the plugin uses libbeachcomber's own resolver over a `Fetch`
that calls the host (`libbeachcomber/src/resolve.rs:178-190`). That is the
seam scanline's `Templates` already fills over a socket. Widgets therefore
resolve **inside** the call. Widget templates stay comb client templates (the
drop-in), rendered by the plugin with the solved width in env, at whatever
directory the plugin chooses.

The plugin receives:

| Arg | From | Notes |
|---|---|---|
| `layout`, `style` | `'<path>' \| read` in the front template | the text, not a path; absent means the built-in default |
| `width` | `env.COLUMNS \| int` | `statusline` takes off Claude Code's 4-column inset; `render` uses it as given |
| `env` | `env \| pick('TERM','COLORTERM','NO_COLOR','HOME')` | colour depth, and the env widget templates render with |
| `input` | `input` | the io blob, bound as `input` in widget templates |
| `dir` | optional | where widget reads address; `statusline` computes the locus itself |

It returns the rows joined by `\n`, as a JSON string. `comb io` prints it,
and Claude Code counts lines as rows.

There are two symbols in one library. `render` is the general engine: layout,
style and `<widget src="p.f">` read as comb keys. `statusline` is scanline's:
collect, locus and inset, then `render`. A tmux bar or a prompt calls
`render`.

### 2. Configuring a layout

A layout is not a provider. It is arguments to the call, in the front
template, which scanline's drop-in ships:

```toml
[client.providers.claude]
template.statusline = '''{{ _.plugin('scanline', 'statusline', {
  'layout': '~/.config/claude-scanline/layout.html' | read,
  'style':  '~/.config/claude-scanline/style.css' | read,
  'width':  env.COLUMNS | int,
  'env':    env | pick('TERM', 'COLORTERM', 'NO_COLOR', 'HOME'),
  'input':  input }) }}'''
```

The user's `layout.html` and `style.css` work unchanged, and so do their
widget sources (`scanline.*`, and `claude_sandbox.mark`, which already isn't
scanline's). Nothing needs watching. The client reads two files per call
(microseconds), so an edit shows on the next render. The plugin memoises the
parsed layout by a hash of the text. Widget templates are comb config, so
comb's reload and excision apply to them (DEC-261123071611). A tmux user
writes the same call with other text and other widget keys.

### 3. Width and colour

Width comes from the client's own env, read by the front template. The thin
client adds nothing, and the stdin blob is untouched. If `COLUMNS` is unset
the renderer uses 80. scanline's further probes (stderr, then `/dev/tty`,
`src/layout.rs:463-490`) are lost, because the `comb` client has no tty
probe. Claude Code always sets `COLUMNS`. Colour depth comes from `TERM` and
`COLORTERM`, as the drop-in already expects (`10-scanline.toml:5-8`). Height
is the layout's row count. No host gives one.

### 4. Caching and cost

| Kept across calls (plugin memory) | Per call |
|---|---|
| parsed markup and stylesheet, by text hash | widget reads (stored values; Sources kept warm by the demand) |
| scanline's `config.toml`, by mtime | widget template renders at their solved widths |
| transcript offsets (today in XDG cache files, unchanged) | cascade, solve (at most 2 passes), paint |

The rendered line is never memoised: the clock, spinner and input change it
every call. No front template takes `| cache()` (io.md, Freshness). The
statusline command passes `--wait 0`, so a stale Source never holds a render.

Budget: the `render` symbol ≤ 2 ms p50 on the user's layout at width 200, and
`comb io` end to end ≤ 8 ms p50 against 17.8 ms today. A criterion bench in
scanline measures the first, hyperfine the second. Both are a gate for
migration step 3. Renders queue on the library lock unless `statusline` is
reentrant. At one render per session per second, that is fine below about
2 ms.

### 5. Trust and failure

Trust stays where it is (plugins.md:80): a library on `[daemon.plugin]
path`, or named by an absolute path. One addition: `[daemon.plugin] call =
["scanline"]` lists the libraries a client template may call, empty by
default. Without the list, any put template or `comb eval` could reach any
symbol with any arguments. A symbol written for a Source's fixed arguments
might abort the daemon on input it never expected. `sys` and `git` stay
Source-only.

What a failure shows, so that an error costs what it breaks:

| Failure | Shows |
|---|---|
| a widget template fails or renders empty | that widget collapses (or its native paints, §6); `-v` line; the rest renders |
| `layout`/`style` does not parse | one marker row from the plugin, as today: `claude-scanline (your layout.html): …` (`src/main.rs:229-239`) |
| library missing, not in `call`, NULL, timeout | the leaf fails, so `comb io` prints nothing; `comb status` warns and `comb get -v` says why |
| a panic in the plugin | caught at each symbol (`catch_unwind`), answered as NULL |

### 6. The `claude-scanline` binary and natives

The binary keeps working, unchanged, until step 5. Then its statusline and
`refresh` modes are retired. `render bar|spark|span` duplicates comb's
`_.bar`/`_.spark` (`comb eval`). `eject` becomes a command of the scanline
Claude plugin that copies the shipped defaults. No offline renderer is kept:
`comb io` starts a daemon that is not running, and during migration the
statusline command can be flipped back.

Natives today are the floor for when comb is missing or a template fails
(scanline CLAUDE.md, §3.1). In the daemon comb is never unavailable, so that
role shrinks to template failures. Two natives carry layout behaviour that
templates cannot express: `session_bar` stretches full height, and the
coupled pairs (`cache_hit`/`cache_churn`, `claude_changes`/`git_changes`)
each measure `max(own, sibling)`. Keep those natives in the plugin, and drop
the rest once their templates have held through step 4.

### 7. Migration

Each step ships alone and keeps the statusline working.

| Step | Repo | Change | Statusline |
|---|---|---|---|
| 0 | beachcomber | `call` op and client `_.plugin`, `[daemon.plugin] call`, `comb_init`/`request`, the reentrant flag; a test plugin in the suite doing a host read, a NULL and a panic; docs and DEC | unchanged |
| 1 | scanline | the crate also builds `libscanline` (cdylib) exporting `render` and `statusline`: `main.rs` without stdin, stdout, `std::env` and the tty, with `Fetch` over `request` | unchanged (binary) |
| 2 | scanline | the drop-in gains `claude.statusline` (§2); install puts the dylib at a versioned path and adds it to `call`; golden tests compare the binary with `comb io` | the operator flips the command; reversible |
| 3 | claude-comb | `statusLine` becomes `comb io --wait 0 'claude_statusline.{session_id}' claude.statusline`; spec phase 3 marked done | via comb |
| 4 | scanline (+ claude-comb) | facts move into comb, one at a time: `refresh` sources become Sources (`url`/`exec`); transcript facts (locus, colour, tool, agents) become a Source over live sessions calling `_.plugin('scanline','activity',…)`; `scanline.*` templates read those and `claude.live`; `statusline` thins toward `render` | via comb |
| 5 | scanline | binary retired (§6); materialise is replaced by a static drop-in (colours overridden in a later drop-in, as excision already supports) | via comb |

Step 1 must fix what assumes a process of its own. `cache::spawn_refresh`
re-runs `current_exe()` (`src/cache.rs:79-93`), which in the daemon is
`comb`, so it would run `comb refresh credits`. `Templates::new` takes
`std::env::vars()` (`src/main.rs:183`) and `terminal_width()` reads
`$COLUMNS` (`src/layout.rs:455`), and both would get the daemon's values. In
step 2, `publish_statusline` (`src/main.rs:243-246`) is dropped, because io
already made that put. The bridge file for the GSD compaction hook
(`src/collect.rs:40`) is written from the daemon until step 4. After that the
hook should read `comb get claude.context`.

## Risks

- **A render bug can stop every prompt.** A caught panic is fine. An abort,
  a stack overflow on a deep layout, or OOM takes down the daemon that serves
  every shell, tmux bar and statusline, which is the cost DEC-261123071611
  removed for config. Mitigation: `catch_unwind` at every symbol, limits on
  nesting depth and on layout text size. The residual risk is the operator's
  to accept (Q5).
- **Two libbeachcombers.** Widget templates render under the plugin's linked
  libbeachcomber, not the daemon's, so a function added to or changed in comb
  can render differently in the statusline than in `comb get`. Mitigation:
  `comb_init` gets comb's version in `host`, and the plugin refuses
  (non-zero) on a minor it was not built against, so the call fails visibly
  and does not drift. scanline pins libbeachcomber to comb's minor.
- **Lock and deadlock.** A non-reentrant library holds its lock across host
  reads. A read that runs a Source calling the same library (the step 4
  `activity` Source) would wait on that lock until the Source timed out.
  `statusline` must be reentrant before step 4 lands.
- **Upgrades.** A library stays loaded for the daemon's life (plugins.md:77).
  On macOS, overwriting a mapped, signed dylib in place kills the process.
  Install to a versioned path and point the drop-in at it; the next daemon
  start loads it.
- **`_.exec()` in a widget template** would spawn from the daemon on every
  render. The plugin renders with exec off; a widget that needs a command
  reads a Source.

## Questions for the operator

1. **Host reads (ABI extension) or pre-resolved values?** Recommend host
   reads. Pre-resolution cannot know widget widths or the locus (above), and
   it would put a list of keys into config by hand.
2. **An allowlist for client-callable libraries (`[daemon.plugin] call`)?**
   Recommend yes, empty by default. It is the only new trust surface.
3. **Who defines `claude.statusline`?** Recommend scanline's drop-in. Your
   spelling is kept, and claude-comb stays independent of any renderer.
4. **A failed call prints nothing.** Recommend accepting this. The plugin
   answers a marker row for everything it can see, and a library comb cannot
   call is shown by `comb status`/`comb check`. The alternative, an
   `--on-error` text for `io`, is a flag for one host.
5. **Accept that an abort in the renderer stops the daemon?** Recommend
   accepting it, with the mitigations above. The alternative, a renderer
   process the daemon supervises, gives back the cost this design removes.
6. **Natives.** Recommend keeping only `session_bar` and the coupled pairs,
   until the layout engine can express those behaviours itself (for example a
   shared-measure property in CSS).
7. **The binary.** Recommend retiring it after one release of overlap:
   `eject` becomes a plugin command, `render *` becomes `comb eval`.
8. **Where the general engine lives.** Recommend scanline's repo, as the
   `render` symbol of `libscanline`, until a second user needs it on its own.
   The widget width keeps the name `SCANLINE_WIDTH` until then.
