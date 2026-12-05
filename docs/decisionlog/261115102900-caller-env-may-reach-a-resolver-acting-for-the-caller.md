---
id: "DEC-261115102900"
title: "The caller's env may reach a resolver acting for the caller, never the daemon"
status: accepted
date: 2026-11-15
y-statement: >-
  In the context of shell reads that pay ~4.6 ms of process start for a ~0.04 ms
  read, facing templates only a client can render with the caller's env, we
  decided for one shared per-user resolver process that receives the referenced
  env with each request, and against rendering in the daemon or a resolver per
  shell, to achieve sub-millisecond reads with identical answers and no process
  per shell, accepting env on a local pipe and a second long-lived process.
decision-makers: [Joshua Hogendorn]
tags: [resolution, templates, env, performance, shell]
supersedes: []
---

# The caller's env may reach a resolver acting for the caller, never the daemon

## Context and Problem Statement

`comb get` costs 4.7 ms, almost all of it process start. Templates (23 of 33 shipped files) are rendered by the
client with the caller's env (`DEC-261007070314`), so a shell cannot read the socket directly. Something already
running must render for the shell.

## Decision Drivers

* Answers identical to the binary's, `cache()` unchanged.
* No process per shell.
* The reasons env was kept from the daemon still hold: a global cache polluted by per-shell entries, two shells in
  one directory colliding, daemon-held env going stale, `exec()` children reading the renderer's own env, and one
  template seeing different envs depending on where it renders.

## Considered Options

* A shared per-user resolver, env sent per request
* The daemon renders with env sent per request
* A resolver process per shell (coproc)

## Decision Outcome

Chosen option: "a shared per-user resolver", because it is a client in every sense the earlier decision cares about:
it renders with the request's env and directory, stores no env and no render, and memos through the daemon's `memo`
op as `comb` does. The daemon keeps its rule: its own env, never a caller's.

### Consequences

* Good, because a warm read is a pipe round trip (0.03-0.17 ms measured) with no process.
* Good, because `DEC-261007070314` stands; this narrows where a "client" may run, not where rendering happens.
* Bad, because the caller's env crosses a local pipe; mitigated by sending only referenced names, except where
  `exec()` or a computed `env[...]` needs it all.
* Bad, because a second long-lived process to start, supervise and keep version-compatible.

## More Information

Design: `docs/superpowers/specs/2026-11-15-shell-resolver-design.md`. History of the env reasons: sessions of
2026-06-15, 2026-09-22, 2026-09-23, 2026-10-06/07.
