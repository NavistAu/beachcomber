---
sidebar_position: 11
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# Shell Helpers

beachcomber ships a cache-warming hook that fires on directory changes. It is not a fallback script — it requires `comb` and is designed to eliminate the one-time cache miss when you `cd` into a new directory.

> If you are looking for the opposite — a shim that makes integrations work _without_ `comb` installed — see the [Polyfill](../../integrating/polyfill.mdx).

## chpwd hook

`scripts/chpwd.sh` is a directory-change hook that refreshes beachcomber whenever you `cd` into a new directory. It triggers background refreshes for `git`, `mise`, `terraform`, `python`, `direnv`, and `asdf` — so by the time you run your first command in a new directory, the cache is already warm. Without this hook, the first query after a `cd` pays the cold-cache synchronous execution cost (see [Troubleshooting → first query is slow](../../getting-started/troubleshooting.md)).

### Install

```sh
mkdir -p "${XDG_CONFIG_HOME:-~/.config}/beachcomber"
curl -fsSL https://beachcomber.sh/scripts/chpwd.sh -o "${XDG_CONFIG_HOME:-~/.config}/beachcomber/chpwd.sh"
```

### Shell setup

<Tabs groupId="shell">
<TabItem value="zsh" label="zsh" default>

Add to `~/.zshrc` (sourcing `chpwd.sh` registers the zsh `chpwd` hook automatically):

```zsh
source "${XDG_CONFIG_HOME:-~/.config}/beachcomber/chpwd.sh"
```

</TabItem>
<TabItem value="bash" label="bash">

Add to `~/.bashrc` (sourcing `chpwd.sh` appends to `PROMPT_COMMAND` automatically):

```bash
source "${XDG_CONFIG_HOME:-~/.config}/beachcomber/chpwd.sh"
```

</TabItem>
<TabItem value="fish" label="fish">

Create `${XDG_CONFIG_HOME:-~/.config}/fish/conf.d/beachcomber-chpwd.fish`:

```fish
function _beachcomber_chpwd --on-variable PWD
    command -q comb; or return
    comb r git $PWD &>/dev/null &
    comb r mise $PWD &>/dev/null &
    comb r terraform $PWD &>/dev/null &
    comb r python $PWD &>/dev/null &
    comb r direnv $PWD &>/dev/null &
    comb r asdf $PWD &>/dev/null &
end
```

</TabItem>
</Tabs>

### Behaviour

The hook is a no-op if `comb` is not installed — the `command -v comb` check at the top of the script exits silently when the binary is missing.

All refreshes run in the background (`&`), so the hook adds no delay to your prompt or directory change. If the daemon is down, the background refresh fails silently; the next foreground `comb g` will surface the error.
