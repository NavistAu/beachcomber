---
sidebar_position: 3
title: Template functions
---

# Template functions

Templates use [MiniJinja](https://docs.rs/minijinja/) (Jinja2 syntax), so all standard [MiniJinja built-in filters](https://docs.rs/minijinja/latest/minijinja/filters/index.html) (`upper`, `default`, `join`, `round`, ...) and [built-in functions](https://docs.rs/minijinja/latest/minijinja/functions/index.html) (`range`, `dict`, `namespace`, ...) work out of the box.

This guide walks through the extra helpers Beachcomber adds by task with runnable `comb eval` examples. For the complete signature and availability reference, see the [Template Library](../reference/template-library.mdx).

## Where helpers can run

Pure formatting and data helpers run everywhere. Helpers that touch files, spawn commands, hit the network, or cache results are scoped by where they execute:

| Helper group | Client templates (`config.toml`, `-f`, `comb eval`) | Daemon Sources (`[daemon.providers.*.sources.*]`) |
|---|---|---|
| Files & paths (`read`, `_.lup`, `stat`) | Yes | Yes |
| Commands (`_.exec`, `_.execa`) | Yes via CLI (opt-in in SDKs) | Yes |
| Network, SQL, secrets, plugins (`_.url`, `_.sql`, `_.secret`, `_.plugin`) | No | Yes |
| Client caching (`cache`, `watch`, `ttl`) | Yes (in `[client.providers.*]` leaves) | No (Sources use `return` decorators instead) |

Anything that spawns a command or fetches a URL is slower than reading memory. In a daemon Source it runs on a background schedule; in a client template it runs on every read unless you [cache it](../concepts/cache.md).

## Find and read files

`lup` looks for a file going up from where you are, the same way the cascade does, and gives its path. `read` reads
a file, and `fromjson`, `fromtoml`, `fromyaml` and `fromini` turn its text into values:

```shell-session
$ cd ~/code/shop/web
$ comb eval "{{ _.lup('package.json') }}"
/home/you/code/shop/package.json
$ comb eval "{{ (_.lup('package.json') | read | fromjson).version }}"
1.5.0
$ comb eval "{{ _.lup('package.json') | dirname | basename }}"
shop
```

A file that isn't there reads as nothing, not an error. `stat` gives a file's size, kind and modification time without
reading it.

## Run a command

`exec` runs a command and gives what it printed. Give it a string to run through the shell, or a list to run directly
with no shell involved:

```shell-session
$ comb eval "{{ _.exec('uname -s') | trim }}"
Darwin
$ comb eval "{{ _.exec(['echo', 'hi']) | trim }}"
hi
```

`_.exec()` strips a single trailing newline automatically; add `| trim` when a command prints extra leading or trailing
whitespace. A command that fails is an error you'll see, and `or` does not catch it. If failing is normal, make the
command succeed (`'cmd 2>/dev/null || true'`) and add `or 'fallback'` for its empty output.

## Fetch from the web

`url` fetches a URL and gives the response body. It runs only in a source, so it runs once and is kept, and never
holds up a prompt. [From an HTTP API](./from-an-http-api.md) has a full example with headers and authentication.

## Shape text

```shell-session
$ comb eval "{{ '~/code/shop/web/src' | shorten_path }}"
~/c/s/w/src
$ comb eval "{{ 'feature/login-page' | truncate(10) }}"
feature/l…
$ comb eval "{{ git.branch | pad(8) }}|"
main    |
```

`truncate` and `pad` count terminal columns, so wide characters and emoji line up.

## Colour and style

`fg` and `bg` set the text and background colour, by name (`red`, `bright_blue`), number (0 to 255) or `#rrggbb`.
`bold`, `dim`, `italic` and `underline` set the style:

<pre className="terminal"><span className="terminal-prompt">$ </span>comb eval "&#123;&#123; git.branch | fg('cyan') &#125;&#125; &#123;&#123; 'dirty' | fg('red') | bold &#125;&#125;"{'\n'}<span className="terminal-cyan">main</span> <b className="terminal-red">dirty</b></pre>

The colour depth follows your terminal (`COLORTERM`, then `TERM`), and `--color never` or `NO_COLOR` turns colour off.

## Numbers, sizes and time

```shell-session
$ comb eval "{{ 3725 | duration }}"
1h2m
$ comb eval "{{ (_.now() - 11520) | ago }}"
3h12m ago
$ comb eval "{{ _.now() | strftime('%H:%M') }}"
09:41
$ comb eval "{{ 1288490188 | bytes }} {{ 56789 | compact }}"
1.2G 57k
$ comb eval "{{ 3.7 | floor }} {{ 3.2 | ceil }} {{ _.rand(1, 6) }} {{ ['heads', 'tails'] | choice }}"
3 4 5 tails
```

`ramp` picks a word, icon or colour by where a number falls, which is handy for a battery or a load average:

```shell-session
$ comb eval "{{ battery.percent | ramp([20, 50], ['low', 'mid', 'high']) }}"
high
```

## Booleans and structured text

Build JSON with `tojson`, not by joining strings: `{{ {'branch': git.branch} | tojson }}` quotes and escapes for you,
and a hand-joined `'{"branch": "' ~ git.branch ~ '"}'` breaks on the first quote. The same goes for TOML and shell text.

Test a boolean as a boolean: `{% if git.dirty %}` or `git.dirty is true`, never `git.dirty ~ '' == 'true'`. Booleans
render as `True` or `False` (and `none` as `None`) when coerced to text (`~`, `string`, `join`), so comparing against
`'true'` will not match.

To read a bool-like string, such as an environment variable or a command's output, use `truthy`:

```shell-session
$ DEBUG=Yes comb eval "{% if env.DEBUG | truthy %}debug{% endif %}"
debug
```

It reads `true`, `1`, `yes` and `on` as true and `false`, `0`, `no`, `off` and empty as false, in any case, and any
other text is an error. A missing value stays missing.

## Icons and bars

`icon` gives a [Nerd Fonts](https://www.nerdfonts.com/cheat-sheet) glyph by name, and `file_icon` the glyph for a
kind of file. You need a Nerd Font in your terminal to see them:

```text
{{ _.icon('dev-git') }} {{ git.branch }}
{{ _.file_icon('package.json') }} {{ pkg.version }}
```

`bar` draws a fixed-width bar, for things like a battery or disk usage (see
[Progress Bars and Sparklines](./progress-bars-and-sparklines.md) for stacked tracks, markers, and
sparklines):

```text
{{ _.bar(10, {'value': battery.percent / 100, 'colour': 'green'}) }}
```

## When a value is missing

A missing value is `undefined` (absent, not `""`), and comb filters pass absence through as `undefined`, so a template
doesn't break when something isn't there. Say what to show instead with `or`, or with `default`:

```shell-session
$ comb eval "{{ kubecontext.context or 'no cluster' }}"
no cluster
$ comb eval "{{ missing.thing | default('none set') }}"
none set
```

## Keeping an answer

`cache`, `watch` and `ttl` keep a template's answer so a command in it doesn't run on every read.
[Caching a template with cache()](../concepts/cache.md) explains them.
