---
sidebar_position: 10
title: Caching template products
---

# Caching template products

## Why cache a template product

A client template evaluates on every query. If that template runs a shell command (such as `kubectl`), the command would run on every single prompt render.

Piping through `cache()` stores the template's product in the daemon as a memo, so the command runs once and subsequent queries reuse the cached product.

## Without `cache()`

To see the difference, create a custom `time` namespace whose template runs `date +%T` (built-in helpers like `exec()` can be called either as `_.exec('cmd')` or as a pipe filter `'cmd' | exec()`, which lets `cache()` sit directly upstream):

```toml title="${XDG_CONFIG_HOME:-~/.config}/beachcomber/config.toml"
[client.providers.time]
template.every_query = "{{ 'date +%T' | exec() | trim }}"
```

```shell-session
$ comb get time.every_query
05:26:39
$ comb get time.every_query
05:26:41
```

`date` ran on both queries. Each section below adds another field to `[client.providers.time]` to show how `cache()` changes this behaviour.

## Caching a product with `cache()`

Place `cache()` in the pipe immediately before the expensive work you want to skip:

```toml
template.once = "{{ 'date +%T' | cache() | exec() | trim }}"
```

```shell-session
$ comb get time.once
05:26:41
$ comb get time.once
05:26:41
```

The first query ran `date` and stored the product as a memo in the daemon. The second query hit the memo at `cache()` and stopped there — `exec()` never ran.

Everything **before** `cache()` decides whether the memo is still valid. Everything **after** `cache()` is the work skipped on a cache hit.

:::note
`cache()` is an early-exit barrier: on a cache miss, everything after `cache()` runs (`exec()` and `trim`) and the final trimmed product is stored in the memo; on a cache hit, evaluation stops at `cache()` and returns that stored product directly — neither `exec()` nor `trim` runs again. Decorators placed before `cache()` (`ttl()`, `watch()`, and `persist()`) are pass-throughs that configure the cache without exiting early.
:::

### How `cache()` knows a memo still fits

Each time `cache()` is reached, it computes a **hash** and compares it against the hash stored on the memo. Same hash: the memo is reused. Different hash: the work after `cache()` runs and replaces the memo.

The hash is built from:

- **`cache()`'s arguments**, if you pass any (such as `cache(env.STAGE, env.REGION)`).
- **Otherwise, the value piped into `cache()`**, which is usually the command string. When the command embeds another key (such as `git.commit`), a new commit changes the command string and automatically invalidates the memo:

  ```toml
  template.subject = "{{ ('git log -1 --format=%s ' ~ git.commit) | cache() | exec() | trim }}"
  ```

  ```shell-session
  $ comb get time.subject
  init
  $ git commit --allow-empty -m 'fix the login button'
  $ comb get time.subject
  fix the login button
  ```

- **Any files passed to `watch()`** before `cache()` (their size, modification time, and identity).

Nothing else goes into the hash — not your path, and not environment variables unless you pass them to `cache()`. Because comb cannot see which environment variables an external command reads, a command that depends on `$KUBECONFIG` must pass `cache(env.KUBECONFIG)`.

## Expiring and invalidating a memo

A memo with no `ttl()` stays cached while queried and decays after its `watch.ttl` idle window (`12m` by default, plus `decay` backoff steps) or when the daemon restarts. Place expiry and invalidation filters **before** `cache()`.

### After a duration: `ttl()`

`ttl(duration)` keeps the memo valid for `duration`, then recomputes on the next query:

```toml
template.for_5s = "{{ 'date +%T' | ttl('5s') | cache() | exec() | trim }}"
```

```shell-session
$ comb get time.for_5s
05:26:44
$ comb get time.for_5s            # 2 seconds later
05:26:44
$ comb get time.for_5s            # 6 seconds later
05:26:50
```

There is no `poll()` for client templates: only the daemon runs timers, while client templates evaluate locally in your shell or SDK with your environment and path, so they only refresh when queried.

### When a file changes: `watch()`

`watch(path)` invalidates the memo as soon as the watched file changes:

```toml
template.until_touched = "{{ 'date +%T' | watch('~/flag') | cache() | exec() | trim }}"
```

```shell-session
$ comb get time.until_touched
05:26:50
$ touch ~/flag
$ comb get time.until_touched
05:26:51
```

Combine `watch()` and `ttl()` when you can: `watch()` catches expected file edits immediately, and `ttl()` acts as a backstop.

### When an environment variable changes: `cache(env.X)`

Passing environment variables to `cache()` includes them in the hash. Switching to a new combination computes and caches a memo for it, and the daemon keeps a small LRU of alternate hashes per field (`memo.lru = 7` by default, configurable under `[daemon.providers.<p>.cache._]`) so shells alternating `$STAGE` or `$KUBECONFIG` do not thrash:

```toml
template.per_place = "{{ 'date +%T' | cache(env.STAGE, env.REGION) | exec() | trim }}"
```

```shell-session
$ STAGE=dev REGION=au comb get time.per_place
06:20:44
$ STAGE=dev REGION=au comb get time.per_place
06:20:44
$ STAGE=dev REGION=us comb get time.per_place
06:20:46
$ STAGE=dev REGION=au comb get time.per_place
06:20:44
```

### Surviving daemon restarts: `persist()`

By default, a memo lives in daemon memory (`:eval:memo`) and clears when the daemon restarts. Add `| persist()` alongside `cache()` to also store the memo in SQLite (`:eval:memo:persist`) so it survives restarts:

```toml
template.durable = "{{ 'date +%T' | ttl('1h') | persist() | cache() | exec() | trim }}"
```

## Putting all three together

A simplified version of the built-in `kubecontext.context` combines `watch()`, `ttl()`, and `cache(env.KUBECONFIG)`:

```toml
template.context = '''{{ 'kubectl config current-context'
  | watch(env.KUBECONFIG or '~/.kube/config')
  | ttl('10m')
  | cache(env.KUBECONFIG)
  | exec() }}'''
```

`kubectl` runs when the kubeconfig file changes, when `$KUBECONFIG` changes, or at most every 10 minutes. Every other prompt reuses the memo.

## Inspecting a memo

Read the `:cache` facet on a memoised key to inspect its age (`age_ms`), hash, and origin (`memo`):

```shell-session
$ comb get time:cache.once
age_ms  11320
source  memo
…
```

`comb get --force` bypasses the memo and recomputes the product immediately.

Memos are stored in the daemon so every shell shares them. Ad-hoc templates in `comb eval` and `-f` never cache anything — in those, `cache()` is a no-op.

**Next:** [Facets](./facets.md)
