# Proposal: `comb io`, data in and a render out in one call

Status: draft for discussion, 2026-11-23. Origin: claude-comb's statusline work
(`~/ws/claude/plugins/publishable/claude-comb/docs/spec.md`, phase 2).

## The problem

Some hosts hand a program a blob on stdin and display whatever it prints,
starting a fresh process every time: Claude Code's statusline (every second
per session, as `/bin/sh -c <command>`), tmux status scripts, prompt hooks.
Two things are wanted from each call:

1. **In**: the blob carries state that exists nowhere else (Claude Code's
   prompt-cache expiry, rate limits, vim mode). It should land in comb, split
   into fields, so other consumers can read it.
2. **Out**: a rendering of current state, including what just came in.

Today that takes either two `comb` calls (put, then get), a renderer that
links libbeachcomber and does both (scanline: about 13 ms above the shell's
floor per render, mostly cold start, config parsing and layout), or a
long-running server with a thin client.

Measured on an M-series Mac (hyperfine, 300 runs; `/bin/sh -c :` is the
floor at 4.6 ms):

| per-call command | mean |
|---|---|
| `claude-scanline` cold full render | 17.8 ms |
| one `comb get` or `comb put` | about 5 ms |
| a minimal compiled client to a running renderer | 6.0 ms |

`comb` is already a thin client: about 0.7 ms above spawning any process.
One `comb` call that does both directions costs what a thin client costs,
with no new daemon.

## The command

```
comb io <provider[.source]> <key> [get's flags]
```

- `<provider[.source]>` names the definition that knows how to take this
  stdin apart.
- `<key>` is what to print, exactly as `comb get <key>` would: format flags,
  `--path`/`--global`, `--strict`, facets.

The same operation as a flag on `get`, for those who think of it as a read
with an input:

```
comb get <key> --stdin <provider[.source]>
```

Open choice: one verb, or both spellings over one implementation. `io` says
that the call writes; a `get` that writes is a surprise. `get --stdin` reuses
every `get` flag and its documentation without restating them.

## Defining the input side

An input definition is a Source whose data is the call's stdin rather than a
command or a file. Proposed shape (names open):

```toml
[client.providers.claude_live.inputs.statusline]
data = "{{ stdin | fromjson }}"
key  = "{{ data.session_id }}"               # where under the provider to store
result.cache   = "{{ data.prompt_cache }}"
result.limits  = "{{ data.rate_limits }}"
result.vim     = "{{ data.vim }}"
scope = "global"                              # or a path template
ttl   = "1h"                                  # optional, put semantics
```

- It runs in the client, because the client has the stdin and the client is
  where templates render (the daemon never renders). Its `result.*` lines are
  rendered there, then stored as one put of the whole node: one request,
  atomic for readers, every field renewed together.
- **Write only on change**: the client compares against the node's `:put`
  facet (one read) and skips the put when nothing differs, so a host calling
  every second costs a read and no writes while idle, and watchers are not
  woken.
- `key` lets one input definition serve many instances (one node per Claude
  session).

Helpers the input side wants, for taking a large object apart sanely:

- `spread`/`flatten`: an object's nested keys into fields under a prefix.
- `pick` and `_.merge` exist; `omit` (drop keys) for "everything but".
- A non-throwing parse (`fromjson(strict=false)` or `tryjson`) so a bad blob
  stores nothing and the render still happens.

## Then the output side

After the put, the client resolves `<key>` against the state including that
put, as `comb get` does. Freshness is the point of one call: the render sees
this call's input, with no frame lag. Since the put went over the same
connection before the read, ordering is already guaranteed; anything the
output reads from Sources is as fresh as it always is.

## Rendering helpers: where scanline goes

scanline's rendering already half-lives in comb: its widgets are comb
templates, and its bar renderer became `_.bar`. What remains in scanline
proper is:

- a flex layout over markup and CSS (`layout.html`, `style.css`, taffy);
- `spark` and `span` renderers;
- a statusline payload derived from stdin (the input side above).

As client-side template functions (`_.layout(markup, css, widgets)`,
`_.spark`, `_.span`), the statusline becomes a template, and the Claude Code
statusline command becomes:

```
comb io claude_live.statusline claude_live.statusline_rendered
```

scanline then reduces to configuration (layout, CSS, widget templates) and
these helpers live in comb's template library. They must stay client-side:
the daemon never renders, and a plugin runs in the daemon.

Cost to check: the template render plus layout inside one `comb` process.
With templates fetched from the daemon (no config parsing per call), the
estimate is well under today's 17.8 ms, but it is an estimate until measured.

## Questions for review

- Is "input definitions" a new kind under `[client.providers.<p>]`, or a
  Source variant, and how does `comb check config` validate one?
- Are puts from an input distinguishable (a facet, a provenance field) so
  `:put` debugging shows where they came from?
- Does the change-only comparison belong in the client, or should `put` gain
  an "if different" mode server-side, saving the read?
- Should `_.layout` and friends be in comb's core library, or a client-side
  plugin mechanism (today `_.plugin` is daemon-only)?
- Name: `io` vs `get --stdin`.
