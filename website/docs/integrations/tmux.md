---
sidebar_position: 2
---

# tmux

tmux status bars normally fork a shell on every `status-interval` for each `#(command)` token. With beachcomber you can either push global keys into tmux options via long-lived `comb watch` subscribers (zero forks per refresh) or read cached values with `comb g` / `comb e`.

## TPM plugin (recommended)

The repository ships [`beachcomber.tmux`](https://github.com/NavistAu/beachcomber/blob/main/beachcomber.tmux) at its root, so [TPM](https://github.com/tmux-plugins/tpm) can install it directly. It works with **any** [built-in provider](../providers/built-in-providers.md), [custom provider](../custom-providers/overview.md), or `conf.d` template key — nothing is hardcoded:

- **`#{comb:<key>}`** — any global key (e.g. `#{comb:battery.percent}`, `#{comb:kubecontext.context}`, `#{comb:claude_code.cost}`). Rewritten to a tmux user option (`#{@comb_*}`) updated by a long-lived `comb watch <key>` subscriber — **zero forks** per `status-interval`, only started for keys actually used in your status bar, and cleaned up automatically on config reload.
- **`#{comb_pane:<key>}`** — any directory-scoped key (e.g. `#{comb_pane:git.branch}`, `#{comb_pane:terraform.workspace}`, `#{comb_pane:tmux.right}`). Resolved against the active pane's `#{pane_current_path}`.

```tmux
# ~/.tmux.conf
set -g status-left '[#S] #{comb:hostname.short} | '
set -g status-right '#{comb_pane:git.branch} | load:#{comb:load.one} | bat:#{comb:battery.percent}%% | #{comb:kubecontext.context}'

set -g @plugin 'NavistAu/beachcomber'
run '~/.tmux/plugins/tpm/tpm'
```

Press `prefix + I` to install (or without TPM, clone the repo and add `run-shell /path/to/beachcomber/beachcomber.tmux` after your `status-left`/`status-right` lines). Reload anytime with `tmux source-file ~/.tmux.conf`.

### Showing custom providers or formatted segments

Any custom provider you define (for example, a Claude Code session provider or a `conf.d` template that combines multiple fields) plugs in with the same syntax:

```tmux
# Custom provider fields (global or pane-scoped)
set -g status-right '#{comb_pane:git.branch} | #{comb:claude_code.context_pct}%% | #{comb:kubecontext.context}'
```

For multi-field segments with custom formatting or colours, define a template in `~/.config/beachcomber/conf.d/tmux.toml` (e.g. `[client.providers.tmux]` with `template.right = ...`) and reference `#{comb_pane:tmux.right}` (or `#{comb:tmux.right}` if it only uses global providers).

## Plain tmux setup (without TPM)

If you prefer raw `#()` commands in `~/.tmux.conf`, there is one tmux-specific gotcha: **`#()` runs in the tmux server process, not inside any pane.** Always pass `"#{pane_current_path}"` for directory-scoped providers (`git`, `terraform`, etc.):

```tmux
# ~/.tmux.conf
set -g status-interval 5
set -g status-left '[#S] #(comb g hostname.short) | '

# One `comb e` call renders multiple providers in a single subprocess
set -g status-right '#(comb e "{{ [git.branch, load.one | fmt(\"load:{}\"), battery.percent | fmt(\"bat:{}%\"), kubecontext.context] | select | join(\" | \") }}" -p "#{pane_current_path}")'
set -g status-right-length 120
```

Absent fields are filtered out by `| select`, so no dangling `|` separators appear. For cleaner configs (and reuse across panes), move the expression into `[client.providers.tmux]` (`template.right = ...`) in `~/.config/beachcomber/conf.d/tmux.toml` and call `#(comb g tmux.right "#{pane_current_path}")`.

Reload with `tmux source-file ~/.tmux.conf`.

## oh-my-tmux

[oh-my-tmux](https://github.com/gpakosz/.tmux) is a popular tmux configuration framework. It ships with its own opinionated status bar and theme system. There are two levels of integration — a simple approach that adds beachcomber queries alongside the existing oh-my-tmux features, and a deep integration that replaces oh-my-tmux's built-in data sources entirely.

### Background: how oh-my-tmux works internally

Before choosing an approach, it helps to understand what oh-my-tmux does under the hood. The `.tmux.conf` file is both a tmux config and an embedded shell script — all lines prefixed with `# ` are actually shell code. When tmux evaluates a format string like `#{battery_percentage}`, oh-my-tmux has already rewritten it during theme application into something like:

```
#(cut -c3- "$TMUX_CONF" | sh -s _battery_info)
```

This strips the `# ` prefix from the entire `.tmux.conf` file, pipes the result into `sh`, and calls the named function. Every format string evaluation forks a new shell, and every one of those shells unconditionally runs `_uname_s=$(uname -s)` to detect the platform — even if the function being called doesn't need it.

With a `status-interval` of 30 seconds and several panes, oh-my-tmux's built-in variables like `#{battery_status}`, `#{battery_bar}`, `#{battery_percentage}`, `#{username}`, and `#{hostname}` collectively spawn hundreds of subprocesses per minute. Each battery query forks `pmset` on macOS. Each username/hostname query walks the pane's process tree.

beachcomber eliminates the data-gathering cost: the daemon pre-caches battery, hostname, and user data in the background, and each `comb g` call returns from cache in microseconds.

### How oh-my-tmux handles customization

oh-my-tmux is designed so that you never edit `.tmux.conf` directly. All user customization goes into `.tmux.conf.local`. oh-my-tmux sources this file after applying its own config, so anything you set there overrides the defaults without touching the framework files.

### Simple approach: add beachcomber queries

The quickest integration is to add `comb g` calls directly into the oh-my-tmux status variables. Find the `tmux_conf_theme_status_left` and `tmux_conf_theme_status_right` lines in your `.tmux.conf.local` and add beachcomber queries using `#()` format strings:

```tmux
# ~/.tmux.conf.local

tmux_conf_theme_status_left=' #S | #(comb g hostname.short) '

# One `comb e` call instead of four separate `#(comb g ...)` subprocesses
tmux_conf_theme_status_right=' #(comb e "{{ [git.branch, load.one | fmt(\"load {}\"), battery.percent | fmt(\"bat {}%\"), kubecontext.context] | select | join(\" | \") }}" -p "#{pane_current_path}") | %R '
```

This works alongside oh-my-tmux's built-in variables. The beachcomber queries return from cache nearly instantly; the built-in variables continue to fork as before.

### Deep integration: replace oh-my-tmux's data sources

The deep integration replaces oh-my-tmux's built-in `#{battery_*}`, `#{username}`, and `#{hostname}` variables with custom functions that read from beachcomber. This eliminates the subprocess storm at its source.

oh-my-tmux supports custom variables through POSIX shell functions defined in the `# EOF` section of `.tmux.conf.local`. A function named `foo` is referenced as `#{foo}` in the status string. oh-my-tmux's theme engine rewrites `#{foo}` into `#(cut -c3- "$TMUX_CONF_LOCAL" | sh -s foo)` — a shell fork that calls your function.

#### Step 1: Replace battery

oh-my-tmux's battery display uses three built-in variables: `#{battery_status}` (charging arrow), `#{battery_bar}` (gradient bar), and `#{battery_percentage}`. Behind the scenes, `_battery_info` runs a background polling loop that calls `pmset -g batt` on macOS, and `_battery_status` runs on every status refresh with another `pmset` call.

The key insight: oh-my-tmux's battery code path only activates if `#{battery_*}` tokens appear in the status string. Remove them and the entire battery subprocess machinery is disabled. Replace them with a single custom function that queries beachcomber and delegates rendering to oh-my-tmux's own `_bar()` function:

```tmux
# ~/.tmux.conf.local — status_right
# Comment out the original and add the beachcomber version:

# original:
# tmux_conf_theme_status_right=" #{prefix}#{mouse}#{pairing}#{synchronized}#{?battery_status,#{battery_status},}#{?battery_bar, #{battery_bar},}#{?battery_percentage, #{battery_percentage},} , %R , %d %b | #{username}#{root} | #{hostname} "

# beachcomber battery:
tmux_conf_theme_status_right=" #{prefix}#{mouse}#{pairing}#{synchronized}#{comb_battery} , %R , %d %b | #{username}#{root} | #{hostname} "
```

Then define the `comb_battery` function in the `# EOF` section at the bottom of `.tmux.conf.local`:

```sh
# # /!\ do not remove the following line
# EOF
#
# comb_battery() {
#   percent="" charging=""
#   eval "$(comb g.s -S 'battery.{percent, charging}' 2>/dev/null)" || return
#
#   # status symbol
#   if [ "$charging" = "true" ]; then
#     status="↑"
#   else
#     status="↓"
#   fi
#
#   # compute charge as 0-1 float for oh-my-tmux's _bar renderer
#   charge=$(awk "BEGIN { printf \"%.2f\", $percent / 100 }")
#
#   # render the gradient bar using oh-my-tmux's built-in _bar() function
#   # args: palette, empty_symbol, full_symbol, length, charge, client_width
#   bar=$(cut -c3- "$TMUX_CONF" | sh -s _bar \
#     "gradient" "◻" "◼" "auto" "$charge" \
#     "$("$TMUX_PROGRAM" display -p '#{client_width}')")
#
#   printf '%s %s %s%%' "$status" "$bar" "$percent"
# }
#
# "$@"
# # /!\ do not remove the previous line
```

The `comb_battery` function fetches both battery fields in a single `comb g.s -S` call (exiting early if battery data is unavailable). It then calls `_bar()` through oh-my-tmux's own shell payload to render the gradient bar identically to the original. The result is visually identical, but no `pmset` subprocess is ever forked.

Note the `_bar()` call: `cut -c3- "$TMUX_CONF" | sh -s _bar ...` invokes the function from the main `.tmux.conf`. The `_bar` function is a pure renderer — it takes a charge float and outputs tmux colour escape sequences. It does not query any system state.

If you want a simpler display without the gradient bar, you can skip the `_bar()` call entirely:

```sh
#   printf '%s %s%%' "$status" "$percent"
```

#### Step 2: Replace username and hostname

oh-my-tmux's `#{username}` and `#{hostname}` are not simple lookups — they walk the pane's process tree to detect SSH sessions and display the **remote** username and hostname when you are SSHed into another machine. This is genuinely useful and beachcomber cannot replicate it because the daemon only knows about the local system.

The solution is a hybrid approach: use beachcomber for local panes and fall back to oh-my-tmux's SSH-aware resolver for remote sessions. A `pgrep` check on the pane's child processes detects SSH sessions cheaply.

Update the status string to use custom functions instead of the built-in variables:

```tmux
# beachcomber battery + username + hostname:
tmux_conf_theme_status_right=" #{prefix}#{mouse}#{pairing}#{synchronized}#{comb_battery} , %R , %d %b | #{comb_username #{pane_pid} #{b:pane_tty} #D}#{root} | #{comb_hostname #{pane_pid} #{b:pane_tty} #h #D} "
```

The `#{pane_pid}`, `#{b:pane_tty}`, `#h`, and `#D` tokens are expanded by tmux before the function runs. They provide the pane's process ID, TTY, short hostname, and unique pane identifier — the same arguments oh-my-tmux passes to its own `_username` and `_hostname` functions.

Add the functions in the `# EOF` section:

```sh
# comb_username() {
#   # args: pane_pid, pane_tty, pane_id
#   if pgrep -P "$1" -q ssh mosh mosh-client 2>/dev/null; then
#     # SSH session — fall back to oh-my-tmux's process tree resolver
#     cut -c3- "$TMUX_CONF" | sh -s _username "$1" "$2" false "$3"
#   else
#     # Local session — read from beachcomber cache (-S exits non-zero on miss)
#     comb g -S user.name 2>/dev/null || \
#       cut -c3- "$TMUX_CONF" | sh -s _username "$1" "$2" false "$3"
#   fi
# }
#
# comb_hostname() {
#   # args: pane_pid, pane_tty, h_or_H, pane_id
#   if pgrep -P "$1" -q ssh mosh mosh-client 2>/dev/null; then
#     # SSH session — fall back to oh-my-tmux's process tree resolver
#     cut -c3- "$TMUX_CONF" | sh -s _hostname "$1" "$2" false false "$3" "$4"
#   else
#     # Local session — read from beachcomber cache (-S exits non-zero on miss)
#     comb g -S hostname.short 2>/dev/null || \
#       cut -c3- "$TMUX_CONF" | sh -s _hostname "$1" "$2" false false "$3" "$4"
#   fi
# }
```

For local panes, the `comb g` call returns from cache and the function exits immediately — no process tree walking, no `uname` side effect. For SSH panes, the full oh-my-tmux resolver runs as before, correctly displaying the remote username and hostname.

#### Step 3: Reload

After all changes, reload the configuration:

```sh
tmux source-file ~/.tmux.conf
```

You must source the main `.tmux.conf`, not just `.tmux.conf.local` — oh-my-tmux's `_apply_configuration` function is what processes custom variables and wires them into the status bar format strings.

#### What this eliminates

With the deep integration, a typical oh-my-tmux setup with 10 panes and a 30-second status interval goes from forking roughly 500+ subprocesses per minute down to a handful of lightweight `comb g` calls that return from cache. The battery provider polling (`pmset -g batt`) and the platform detection (`uname -s`) are the most expensive operations eliminated.

The `#{root}` variable is left unchanged — it is a simple check that oh-my-tmux handles cheaply.

### Reverting

All changes are in `.tmux.conf.local`. To revert to the original oh-my-tmux behaviour:

1. Uncomment the original `tmux_conf_theme_status_right` line
2. Comment out or delete the beachcomber version
3. The custom functions in the `# EOF` section are inert when not referenced — you can leave them in place

No changes to `.tmux.conf` are required at any point.

## Troubleshooting

- **Status bar not updating:** check `tmux show -g status-interval`. If set to a large value or 0, reduce it: `tmux set -g status-interval 5`.
- **Rooted providers empty in tmux:** `#()` runs in the tmux server process, not a pane. Verify tmux is expanding the path variable: `tmux display-message -p '#{pane_current_path}'`. The output should be the pane's working directory.
- **oh-my-tmux changes not taking effect:** after editing `.tmux.conf.local`, run `tmux source-file ~/.tmux.conf` — oh-my-tmux re-reads the local file as part of sourcing the main config. Sourcing only `.tmux.conf.local` will not trigger the custom variable wiring.
- **Custom functions not rendering:** oh-my-tmux's custom variable parser rejects function names starting with `_`. Use names like `comb_battery`, not `_comb_battery`.
- **Battery bar not rendering:** the `_bar()` call requires `$TMUX_CONF` to be set (oh-my-tmux sets this automatically). If you see the status and percentage but no bar, check that the `cut -c3-` path is correct.
- **SSH username/hostname showing local values:** verify `pgrep -P <pane_pid> ssh` detects the SSH process. If your SSH session is nested deeper in the process tree, the `pgrep -P` check may not find it and the function will use the local cache. The fallback (`|| cut -c3- ...`) ensures graceful degradation.

See the [Troubleshooting](../getting-started/troubleshooting.md) guide for general diagnostics.
