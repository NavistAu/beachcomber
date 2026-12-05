---
id: "DEC-261123071611"
title: "What does a configuration error cost?"
status: accepted
date: 2026-11-23
y-statement: >-
  In the context of one daemon serving every prompt, tmux bar and statusline
  on the machine, facing one bad template in one generated drop-in stopping
  all of them, we decided for excising the unit each error names and running
  the rest, and against refusing to start on any error, to achieve an error
  that costs exactly what it breaks, accepting that a broken configuration
  runs and must be made visible instead of stopping.
decision-makers: [Joshua Hogendorn]
tags: [config, errors, reload, availability]
supersedes: []
---

# What does a configuration error cost?

## Context and Problem Statement

The rule was: every configuration error at once, and the daemon refuses to
start on any of them (CHANGELOG, "a mistyped setting is an error, not the
default configuration"; "every config error before it starts a daemon"). A
running daemon kept its whole configuration on a reload that had any error,
and a client refused to spawn a daemon over one. It replaced a worse rule (a
file that did not parse was skipped with a log line, so `comb check config`
passed while the daemon ran without it): errors became visible, and fatal.

Fatal turned out to be the wrong price. A generated drop-in,
`conf.d/10-scanline.toml`, carried two templates, `template.cache_hit` and
`template.cache_churn`, calling `now()` after comb's functions moved under
`_` (`now() is now _.now()`). The daemon refused to start, so the shell
prompt, tmux and every Claude Code statusline lost comb, for two leaves of
one provider nobody was looking at.

## Decision Drivers

* An error should cost what it breaks, not the machine.
* Nothing that did not check out may run: a broken unit is out, never half
  applied.
* What is out must be impossible to miss for someone looking, and quiet for
  a prompt that is not.
* Start, reload and `comb check config` agree on what an error costs.

## Considered Options

* Excise the unit each error names, run the rest
* Refuse to start on any error (the old rule)
* Skip a whole file with any error in it

## Decision Outcome

Chosen option: "excise the unit". Every error already names its file and the
table at fault (`config(<file>): [table] key: …`); the unit it names is taken
out of that file's layer and the configuration composed and loaded again,
until what is left loads (`src/config/excise.rs`):

* a file that cannot be read, parsed or migrated: the file;
* a Source, whatever in it is wrong (a `_` prototype is a Source too);
* otherwise the key or table named: one client template leaf, one macro
  library, one var, one provider line, one `[daemon]` key (its default
  applies; the watchdog's two keys go together).

A dependent is not excised with what it depends on: a template reading
`comb.<p>` of an excised Source reads it absent, a `sources.<s>()` call of
one fails where it is made, an import of an excised library fails at render,
as each would for something never configured. Cascading would make one error
cost everything downstream of it, which is the cost this decision removes. A
Source inheriting from an excised prototype loses what it inherited, and is
excised for its own resulting error: the prototype is part of its definition,
not something it reads.

Reload: a unit that breaks keeps its last good definition, the one at the
same place in the same file in the configuration in force (a file that stops
parsing keeps its last layer); a unit with none, new or already broken, is
excised; good units apply; a fixed unit comes back. The definitions are
grafted at the TOML level, so one mechanism serves every kind of unit.
A daemon restart (a `[daemon]` key changed) has no last good, so a unit still
broken then is excised.

What still refuses:

* an error that names no file: it cannot be located, so nothing can be
  excised for it;
* a `[daemon] socket_path` with an error: clients read it from the files
  themselves (`Config::socket_only`), so a daemon on the default socket in
  its place would serve where they do not look, or take another daemon's;
* a `defaults/` directory the daemon cannot write (unchanged; not a
  configuration error, the install is broken).

A `put` of a template or library is still refused when it does not check
out: a put is one command, answered, and refusing it costs nothing else.

Visible: the daemon logs each error with what it cost, `comb check config`
fails naming each, `comb get -v` of an excised key says why (a plain `get`
stays the miss it is), and `comb status` warns with the count.

### Consequences

* Good, because one bad leaf costs one leaf: the incident's drop-in now costs
  `scanline.cache_hit` and `scanline.cache_churn`.
* Good, because an edit mid-typing on a live daemon keeps what was working.
* Bad, because a configuration with errors runs, and someone not looking
  does not learn of them from comb stopping.
* Bad, because the unit is read from the error's text. It fails safe: an
  error naming its file but nothing smaller in it excises the whole file (on
  a reload, keeps its last layer), and one naming no file is a refusal. A test
  build panics on either, so every error the suite makes must name its
  `[table] key`, and a new error site that does not fails a test.
* Neutral, because `comb check config --origins` and `-vv` show the
  configuration in force, without what was excised.
