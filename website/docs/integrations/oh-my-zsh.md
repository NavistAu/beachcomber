---
sidebar_position: 5
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# Oh My Zsh

## Introduction

oh-my-zsh themes set `PROMPT` and `RPROMPT` using shell functions. Most themes shell out to git on every prompt. beachcomber replaces those subprocesses with cached reads.

## Prerequisites

- beachcomber installed and daemon running
- oh-my-zsh installed

## Option 1: Custom theme

The cleanest approach — create a custom theme that uses beachcomber for all dynamic data.

1. Create `~/.oh-my-zsh/custom/themes/beachcomber.zsh-theme`
2. Add the following content to the file:

```zsh
# beachcomber.zsh-theme — oh-my-zsh theme backed by beachcomber

_comb_git_info() {
    local branch dirty
    eval "$(comb g.s 'git.{branch, dirty}' 2>/dev/null)"
    [[ -n $branch ]] || return
    local info="%F{blue}${branch}%f"
    [[ $dirty == true ]] && info+="%F{red}*%f"
    echo " ${info}"
}

_comb_kube_info() {
    local ctx=$(comb g -S kubecontext.context 2>/dev/null) && echo " %F{cyan}☸ ${ctx}%f"
}

_comb_battery_info() {
    local pct=$(comb g -S battery.percent 2>/dev/null) && echo " %F{green}${pct}%%%f"
}

PROMPT='%F{green}%~%f$(_comb_git_info) %# '
RPROMPT='$(_comb_kube_info)$(_comb_battery_info)'
```

3. Set the theme in `~/.zshrc`: `ZSH_THEME="beachcomber"`
4. Reload: `source ~/.zshrc`

*(To eliminate the ~4.4 ms process spawn per segment, source `${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh` and use `comb let` — see [Faster shell calls](./shell/fast-shell.md) and [Tuning for speed](../custom-providers/tuning-for-speed.md).)*

## Option 2: Plugin (Oh My Zsh, Znap, Zinit, Antidote, Sheldon)

The repository ships [`beachcomber.plugin.zsh`](https://github.com/NavistAu/beachcomber/blob/main/beachcomber.plugin.zsh) at its root, so any zsh plugin manager can install it directly. Loading the plugin:

1. Sources `${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh` for zero-fork `comb` and `comb let` calls (falling back to `comb init zsh` if the cache file has not been written yet).
2. Exposes shorthand helpers (`comb_git_branch`, `comb_git_dirty`, `comb_kube_context`, `comb_battery_percent`, `comb_network_ssid`, `comb_load`, `comb_gcloud_project`, `comb_aws_profile`) — and because step 1 loads the zero-fork `comb` wrapper, **any** other [built-in](../providers/built-in-providers.md) or [custom provider](../custom-providers/overview.md) key (e.g. `comb g terraform.workspace` or `comb let ctx g claude_code.context_pct`) is just as fast.

<Tabs groupId="zsh-plugin-manager">
<TabItem value="omz" label="Oh My Zsh" default>

```sh
git clone https://github.com/NavistAu/beachcomber.git \
  "${ZSH_CUSTOM:-$HOME/.oh-my-zsh/custom}/plugins/beachcomber"
```

Then enable it in `~/.zshrc` (before `source $ZSH/oh-my-zsh.sh`):

```zsh
plugins=(... beachcomber)
```

</TabItem>
<TabItem value="znap" label="Znap">

```zsh
# ~/.zshrc
znap source NavistAu/beachcomber
```

</TabItem>
<TabItem value="zinit" label="Zinit">

```zsh
# ~/.zshrc
zinit light NavistAu/beachcomber
```

</TabItem>
<TabItem value="antidote" label="Antidote">

```text
# ~/.zsh_plugins.txt
NavistAu/beachcomber
```

</TabItem>
<TabItem value="sheldon" label="Sheldon">

```toml
# ~/.config/sheldon/plugins.toml
[plugins.beachcomber]
github = "NavistAu/beachcomber"
```

</TabItem>
</Tabs>

## Testing

```sh
# Verify beachcomber is returning data
comb g git.branch
comb s
```

## Troubleshooting

- **Theme not found:** ensure the file is at exactly `~/.oh-my-zsh/custom/themes/beachcomber.zsh-theme` (not inside a subdirectory).
- **Plugin not loading:** `plugins=(beachcomber)` must appear in `~/.zshrc` before the `source $ZSH/oh-my-zsh.sh` line.

See the [Troubleshooting](../getting-started/troubleshooting.md) guide for general diagnostics.
