# Proposal: `comb io`, put stdin and get a render in one call

Status: implemented on develop, 2026-11-23 (`comb put -`, `comb io` /
`get --stdin` with `{field}` keys, a 1 MiB / 1 s stdin bound, equal-put
renewal; every client read loads config only when it must). The lenient
parse is in progress; rendering plugins remain future scope. r1 proposed client-side input definitions and
moving scanline's layout into comb; a comb-design review and the operator's
direction cut it to this. Origin: claude-comb's statusline
(`~/ws/claude/plugins/publishable/claude-comb/docs/spec.md`, phase 2).

## The problem

Some hosts start a fresh process for every call, hand it a blob on stdin and
display what it prints: Claude Code's statusline (every second per session,
as `/bin/sh -c <command>`, so a shell function cannot be the client), tmux
status scripts, prompt hooks. Each call wants two things:

1. **In**: the blob carries state found nowhere else (Claude Code's
   prompt-cache expiry, rate limits, vim mode), which other consumers want.
2. **Out**: a render of current state, including what just came in.

Today that is two `comb` processes (put, then get) or a renderer that links
libbeachcomber and does both.

## The idea: stdin is a put

Nothing about the input needs new machinery. The blob is put as it is, and
everything computed from it is an ordinary client template over the put,
which is already how comb layers state on pushed data (DEC-261007074623: a
template enriches a put value, reading it with `comb.*`).

```
comb io <put key> <get key> [get's flags]
comb get <get key> --stdin <put key>          # the same operation
```

1. Read stdin (bounded: a size cap and a timeout, so a host that never
   closes it cannot hang the call).
2. Put it, parsed as JSON, at `<put key>`. The key may be filled from the
   blob: `claude_statusline.{session_id}`, where `{…}` names a top-level
   field (or a template expression, if a field path is not enough). One put,
   global unless `--path`/the put's own flags say otherwise.
3. Resolve `<get key>` on the same connection, with the input bound into the
   render context as `input` (absent on an ordinary `get`: absent in, absent
   out). `<get key>` may be filled from the blob the same way.
4. Print it as `comb get` would.

Both spellings are one implementation. "One way to do each thing"
(DEC-0002) is about not having several code paths for one operation, not
about one spelling per operation.

`comb put <key> -` (data from stdin) is the building block and useful on its
own.

### Freshness

The put completes before the read starts (a connection serves one request
at a time, and the put's write lands before its reply), and the resolver's
fetches are made after it, so templates reading `comb.<provider>` see this
call's input. Caveats to document:

- A `| cache()` memo is dropped only by a write at or under its own leaf, so
  a front template that memoises would render stale; the front templates
  here must not memoise.
- A stale Source read by the output waits up to its `budget` (50 ms
  default); a statusline wants `--wait 0` or Sources that are kept warm.

### Cost

Measured (hyperfine, minimums, this Mac): `/usr/bin/true` 1.3 ms, `comb
--version` 3.7 ms, `comb get` 5.6-6.2 ms. The socket request is a fraction
of a millisecond; the rest is loading the binary (about 2.4 ms) and loading
config (about 2 ms, some 35 TOML files) before connecting. `io` needs none of
the config: the daemon holds the templates and Sources, and the put and get
keys are on the command line. Skipping the config load on this path should
put `io` near `comb --version` plus the requests: about 4 ms, against 17.8 ms
for today's cold `claude-scanline` render. To be measured, with the
template work of a real statusline added.

## The pattern: Sources compute fields, templates select

As `aws` selects the profile in effect (by the caller's environment) from
what `aws_profiles` computed, one `claude` provider has Sources whose `result`
lines compute per-session fields, and templates that select the caller's
session. Nothing raw goes into the tree except what arrives by put:

| Provider | Kind | From |
|---|---|---|
| `claude` | client templates | the caller's session, selected from its own Sources and from `claude_statusline` |
| `claude`, Source `sessions` | daemon Source | `~/.claude/sessions/<pid>.json`: per-session fields (status, cwd, pane, ...) |
| `claude`, Source `settings` | daemon Source | a mod's file: the engine's settings merge, per session |
| `claude_statusline` | puts by `comb io` | the statusline's stdin, by session id: the only raw data in the tree, because it arrives by put |

```toml
[client.providers.claude]
template.cache  = "{{ comb.claude_statusline[input.session_id or env.CLAUDE_CODE_SESSION_ID].prompt_cache }}"
template.status = "{{ comb.claude.sessions[input.session_id or env.CLAUDE_CODE_SESSION_ID].status }}"
template.statusline = "{{ ... the rendered statusline ... }}"
```

Inside a Claude session every process has `CLAUDE_CODE_SESSION_ID`, so
`comb get claude.cache` from its shell, hooks or tools answers for that
session with no argument; in `io`, `input` supplies it; a consumer outside a
session (pulse, tmux) names the session through `--env` or reads the back
directly. Consumers subscribe to the front keys: a library `watch` re-renders
on a notify of what the template read and emits only when the rendered value
changes, so the raw blob changing every call (its cost fields tick every
second) costs subscribers a re-render of microseconds and no emission.

The statusline call becomes:

```
comb io claude_statusline.{session_id} claude.statusline
```

## What a put costs, and equal puts

A put is an in-memory update. It touches disk only with `--persist`. Its
cost is downstream: it notifies the namespace's watchers
(`src/cache/put.rs`, `write_static`) and drops memos under the node; with
`--persist` it rewrites the whole persist file (`src/persist.rs`, `record`:
`changed` is set whenever the put is persisted), even when the value is the
same.

Proposed: **an equal put is a renewal.** When the value equals what stands
at the address, the put renews the ttl and replies `PutWritten`, and skips
the notify, the memo drop and the persist write. This mirrors a Source
record rewritten with the schedule it already carries, which only moves its
clock (`src/cache/storage.rs`); a Source's own unchanged write still
notifies today and gets the same rule. Worth having regardless of `io`.

No projection on the way in: with puts cheap and subscribers quiet, `pick`
before the put buys nothing worth the configuration.

## Rendering engines: future scope

scanline's layout (a flex layout over HTML/CSS, its bars and spans) stays in
scanline. A general rendering engine is a candidate for a plugin, not comb's
core; plugins run in the daemon today and are behind trust, so a rendering
plugin needs either client-side plugin loading or daemon-side rendering.
That is a separate design; nothing here depends on it. The statusline can be
a `claude.statusline` template over `_.bar` and friends, or `claude-scanline`
can keep rendering, fed by the same backs.

## Questions for review

- The key-from-blob syntax: `{field}` placeholders, a dotted field path, or
  a template expression.
- Whether `io` lives in libbeachcomber beside `get` (so the CLI is a thin
  layer and an SDK could expose it) or only in the CLI.
- Bounds on stdin: size cap and timeout defaults.
- Whether `get --stdin` should infer nothing and require the put key, as
  above.

## Also proposed: a lenient JSON parse

A Source that reads many files (Claude Code's session registry: one JSON
file per session) fails whole when one is malformed, and every entry freezes
on the last good value. A lenient parse that yields nothing for bad text and
raises a log line keeps the failure where comb already shows hidden failures,
in a read's `-v`/`-vv`/`-vvv` metadata, while the other entries stay current.
Spelling open: `fromjson(strict=false)`, or `_.log.warn` plus an existing
filter if that composes.

## Roadmap placement

- Now: equal-put renewal, `comb put <key> -`, `comb io`, the lenient parse.
- Later: rendering plugins (a general renderer such as scanline's), with the
  client-side vs daemon-side question above settled first.
