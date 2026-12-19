---
sidebar_position: 7
title: Store your own values
---

# Data you push with `comb put`

When a program already knows a value (a deploy script, a build, a long-running job), have it write the value into comb
with `comb put`. No configuration is needed: the first `put` to a name creates the provider. Readers get the value the
same way as any other, `comb get <provider>.<field>`.

## Write and read

```sh
cd ~/app
comb put deploy '{"env":"staging","build":412}'
comb get deploy
```

```
build  412
env    staging
```

The data is JSON. At the provider's root it must be an object; below it, any JSON value:

```sh
comb put deploy '[1,2]'
```

```
error: deploy: put data at the root must be an object
```

## From stdin

A program that prints JSON can feed `put` directly: `-` for the data reads it from stdin.

```sh
some-tool --json | comb put --global tool -
```

The read is bounded, so a host that never closes stdin cannot hang the call: at most 1 MB, and EOF within 1 second, or
the put fails and says which bound it hit.

Some hosts hand a fresh process a blob on stdin every second and show what it prints: Claude Code's statusline, a
status-bar script. `comb io` puts the blob and reads a render of it in one call, the key filled from the blob:

```sh
comb io 'claude_statusline.{session_id}' claude.statusline
```

The blob is put at `claude_statusline.<its session_id>`, global, and then `claude.statusline` is read: an ordinary client
template, which reads what was put as `comb.claude_statusline` and the blob itself as `input`
(`{{ input.session_id }}`). `comb get claude.statusline --stdin 'claude_statusline.{session_id}'` is the same call. See
[`comb io`](../reference/cli-commands.mdx#comb-io).

## Where a value applies

A `put` is stored at a directory: the current one, or the one `--path`/a trailing path argument names. It answers for
that directory and every directory below it. `--global` writes the global entry, `~`, which is the fallback for every
directory:

```sh
comb put --global deploy.env '"prod"'

cd ~            && comb get deploy.env     # prod
cd ~/app/src    && comb get deploy.env     # staging: ~/app's put is nearer
```

The nearer directory wins, field by field. [The cascade](../concepts/cascade.md) explains how values fall up the
directory chain.

## Change and remove

A `put` replaces the node it addresses, so `comb put deploy.env '"qa"'` changes one field and leaves `build`. `null`
removes a node:

```sh
cd ~/app
comb put deploy.build null
comb get deploy -f json
```

```json
{
  "env": "staging"
}
```

## Values that expire

`--ttl` gives a value a lifetime: it is live for that long, kept (stale) for as long again, then removed. Reads don't renew it; each `put` does,
which suits a heartbeat:

```sh
comb put --global --ttl 3s job '{"state":"running"}'
comb get job.state        # running
sleep 15
comb get job.state        # (nothing: the value has expired)
```

The ttl is whole seconds, at least `1s`.

A put that repeats the value already there, with the same ttl, only renews it: watchers are not woken, a template's
cached result stays, and a `comb persist` write is not flushed to disk again. A heartbeat or a statusline can put every
second at no cost to what watches it.

## Over a Source's value

A `put` may also write to a provider that has Sources. It is a layer over what the Source returned at that directory:
the put wins there, and removing it shows the Source's value again.

```sh
comb get kv.version                          # 1.2.3, from the Source
comb put --global kv.version '"9.9.9"'
comb get kv.version                          # 9.9.9
comb put --global kv.version null
comb get kv.version                          # 1.2.3
```

## Keeping a value across a restart

`comb persist` writes a durable `:persist` entry to the bundled SQLite store (`$XDG_CACHE_HOME/beachcomber/persist.db`
by default, or a named store via `--store <name>`) and replays it when the daemon starts. A persisted entry with a
`--ttl` comes back with the time it has left, and not at all once that has run out:

```sh
comb persist --global editor '{"theme":"dark"}'
comb kill && comb get editor.theme      # dark: the daemon that started replayed it
```

Providers expose their storage layers as [facets](../concepts/facets.md) using `:` syntax (`<provider>:<facet>`). An
ephemeral `comb put` writes to `:put`, which shadows `:persist` without deleting it; removing the `:put` layer
(`comb rm editor:put`) exposes `:persist` again, while `comb rm editor` (or `comb rm editor:persist`) removes the
persisted entry. `comb get editor:cache.theme.persist` is `true` while the answering layer is `:persist`.

This is best effort, not a guarantee. The default database lives in the cache directory, which the system or you may
clear at any time, so use it for convenience rather than data you cannot recreate.

## Lifetime

Puts live in the daemon's memory. They last until they expire or are removed, or the daemon stops; entries written with
`comb persist` are replayed when the daemon starts. Write them from the program that owns the value each time it changes,
not once at login.

From code, the SDKs have the same operation (`put`); see [Libraries and SDKs](../ecosystem/overview.md). Every flag is
under [`comb p`](../reference/cli-commands.mdx#comb-put-p), [`comb persist`](../reference/cli-commands.mdx#comb-persist), and
[`comb rm`](../reference/cli-commands.mdx#comb-rm) in [CLI Commands](../reference/cli-commands.mdx).
