---
sidebar_position: 10
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# Neovim

## Introduction

Neovim statuslines re-evaluate on every redraw. Traditional approaches — running `git branch`, parsing `kubectl config current-context`, or reading battery files — add latency on each redraw cycle. beachcomber eliminates that cost: cached data is returned in microseconds over a persistent Unix socket connection.

The Lua SDK has two transports. Under LuaJIT — which neovim always ships — it uses `ffi` to call straight into the shared `libbeachcomber` C library (~0.3 ms per call), so no external dependencies are required inside neovim. Under PUC Lua 5.1–5.4, which has no `ffi`, it falls back to shelling out to the `comb` binary (~5 ms per call). `client:transport()` reports which one is active.

## Install as a Neovim plugin (recommended)

The repository ships a Neovim plugin entrypoint (`plugin/beachcomber.lua`) and the bundled `beachcomber.status` helper module backed by the LuaJIT FFI SDK (~0.3 ms per read, no LuaRocks required).

<Tabs groupId="nvim-plugin-manager">
<TabItem value="lazy" label="lazy.nvim" default>

```lua
{ "NavistAu/beachcomber" }
```

</TabItem>
<TabItem value="mini" label="mini.deps">

```lua
MiniDeps.add("NavistAu/beachcomber")
```

</TabItem>
<TabItem value="vimpack" label="vim.pack">

```lua
vim.pack.add({ "https://github.com/NavistAu/beachcomber" })
```

</TabItem>
<TabItem value="packer" label="packer.nvim">

```lua
use("NavistAu/beachcomber")
```

</TabItem>
<TabItem value="vimplug" label="vim-plug">

```vim
Plug 'NavistAu/beachcomber'
```

</TabItem>
</Tabs>

Once installed, `require("beachcomber.status")` exposes ready-to-use helpers (`git_branch`, `git_dirty`, `kube`, `battery`, `load`, `statusline`) **plus `component(key, opts)` for any built-in provider, custom provider, or `conf.d` template key** — all backed by one lazily connected FFI client:

```lua
local comb_status = require("beachcomber.status")

-- Built-in statusline (one line):
vim.o.statusline = '%!v:lua.require("beachcomber.status").statusline()'

-- Any other built-in or custom provider key (returns a zero-arg function for lualine/heirline):
local claude_ctx = comb_status.component("claude_code.context_pct", { prefix = "ctx ", suffix = "%" })
local tf_ws      = comb_status.component("terraform.workspace", { prefix = "tf:" })
local gh_stars   = comb_status.component("github.stars", { prefix = "★ " })
```

Pass `comb_status` helpers or `comb_status.component(...)` directly into [lualine.nvim](#lualinenvim) or [heirline.nvim](#heirlinenvim) below.

*(Prefer LuaRocks instead of a Neovim plugin manager? Run `luarocks install libbeachcomber` — both `beachcomber` and `beachcomber.status` are included in the rock.)*

## Prerequisites

- The beachcomber daemon must be running. Verify with `comb s` from a terminal.

## Without the SDK

If you do not want to install the Lua SDK, you can call the `comb` binary directly using `vim.fn.system()`. This starts a shell and a `comb` process on each call, about 5 ms or more, where the SDK takes about 0.3 ms: fine for a statusline that refreshes now and then, not for one redrawn on every keystroke. (`comb init` does not help here: `vim.fn.system()` runs a non-interactive shell, which never loads it.)

```lua
-- lua/beachcomber-status.lua (no SDK required)
-- comb g returns plain text by default. g = get, no suffix needed.
local M = {}

local function comb_get(key, path)
    local cmd = path
        and string.format('comb g -S %s %s', key, vim.fn.shellescape(path))
        or  string.format('comb g -S %s', key)
    local result = vim.fn.system(cmd)
    if vim.v.shell_error ~= 0 then
        return ''
    end
    return vim.trim(result)
end

function M.git_branch() return comb_get('git.branch', vim.fn.getcwd()) end
function M.git_dirty()
    return comb_get('git.dirty', vim.fn.getcwd()) == 'true' and '*' or ''
end
function M.battery()
    local pct = comb_get('battery.percent')
    return pct ~= '' and pct .. '%' or ''
end
function M.kube() return comb_get('kubecontext.context') end

return M
```

This module has the same interface as the SDK-based version below, so lualine and heirline examples work with either.

## With the Lua SDK

Inside neovim the SDK binds `libbeachcomber` through LuaJIT's `ffi` — no process forking, sub-millisecond calls. This is the recommended approach if you can install the SDK.

The SDK exposes a single `connect()` call that returns a persistent client. Call `client:get(key, { cwd = ... })` to read a value: it returns what `comb get` prints in that directory, or `nil` on a miss. `cwd` is the working directory, and rooted providers like `git` need it; without one the read addresses the global entry. A template-backed key such as `kubecontext.context` is rendered the way `comb get` renders it; `kubecontext` calls `kubectl` through `_.exec()`, so connect with `exec = true`.

Create a helper module so the same client is reused across your config:

```lua
-- lua/beachcomber-status.lua
local comb = require('beachcomber')
local client = comb.connect({ exec = true })

local M = {}

function M.git_branch()
    return client:get('git.branch', { cwd = vim.fn.getcwd() }) or ''
end

function M.git_dirty()
    if client:get('git.dirty', { cwd = vim.fn.getcwd() }) == true then
        return '*'
    end
    return ''
end

function M.battery()
    local percent = client:get('battery.percent')
    if percent then
        return percent .. '%'
    end
    return ''
end

function M.kube()
    -- a template, not a cached field: get renders it (kubectl via exec())
    return client:get('kubecontext.context', { cwd = vim.fn.getcwd() }) or ''
end

return M
```

To use it with the built-in statusline, set `vim.o.statusline` to call your module functions. Because `vim.o.statusline` evaluates `%{}` expressions, use a small wrapper via `statusline` option with `%!` or set it from a function:

```lua
-- In init.lua or a status module
local comb_status = require('beachcomber-status')

local function build_statusline()
    local branch = comb_status.git_branch()
    local dirty = comb_status.git_dirty()
    local kube = comb_status.kube()
    local bat = comb_status.battery()

    local left = ''
    if branch ~= '' then
        left = ' ' .. branch .. dirty .. ' '
    end

    local right = ''
    if kube ~= '' then right = right .. ' ' .. kube end
    if bat ~= '' then right = right .. '  ' .. bat end

    return left .. '%=' .. right
end

-- Expose the function at a module level so %! can reach it
comb_status.statusline = build_statusline
vim.o.statusline = '%!v:lua.require("beachcomber-status").statusline()'
```

## lualine.nvim

lualine accepts plain Lua functions as components. Any function that returns a string can be used directly. Pass the helper module functions as component values:

```lua
local comb_status = require('beachcomber.status')

require('lualine').setup({
    sections = {
        lualine_a = { 'mode' },
        lualine_b = {
            { comb_status.git_branch, icon = '' },
            { comb_status.git_dirty, color = { fg = '#ff6666' } },
        },
        lualine_c = { 'filename' },
        lualine_x = {
            { comb_status.kube, icon = '☸', cond = function() return comb_status.kube() ~= '' end },
        },
        lualine_y = { 'filetype' },
        lualine_z = {
            { comb_status.battery, icon = '', cond = function() return comb_status.battery() ~= '' end },
        },
    },
})
```

lualine calls each component function on every statusline redraw. Because beachcomber returns cached data over a persistent Unix socket connection, this is effectively free — no process spawning, no filesystem reads on the hot path.

The `cond` field suppresses a component entirely when its value is empty, which avoids rendering a bare icon with no content.

## heirline.nvim

heirline is lower-level than lualine. Components are Lua tables with `provider`, `condition`, and `hl` fields. The `provider` function returns the string to render; `condition` controls whether the component is included at all.

```lua
local comb_status = require('beachcomber.status')

local GitBranch = {
    condition = function() return comb_status.git_branch() ~= '' end,
    provider = function() return ' ' .. comb_status.git_branch() .. comb_status.git_dirty() .. ' ' end,
    hl = { fg = '#7aa2f7', bold = true },
}

local KubeContext = {
    condition = function() return comb_status.kube() ~= '' end,
    provider = function() return '☸ ' .. comb_status.kube() .. ' ' end,
    hl = { fg = '#7dcfff' },
}

local Battery = {
    condition = function() return comb_status.battery() ~= '' end,
    provider = function() return ' ' .. comb_status.battery() .. ' ' end,
    hl = { fg = '#9ece6a' },
}

require('heirline').setup({
    statusline = {
        GitBranch,
        { provider = '%=' },  -- center spacer
        KubeContext,
        Battery,
    },
})
```

Note that `condition` and `provider` are both called on each redraw cycle. Calling `comb_status.git_branch()` twice per component (once in `condition`, once in `provider`) is fine — the SDK returns cached data from memory on the second call within the same redraw.

If you want to avoid the double call, cache the value locally inside a surrounding component table using heirline's `init` hook:

```lua
local GitBranch = {
    init = function(self)
        self.branch = comb_status.git_branch()
        self.dirty = comb_status.git_dirty()
    end,
    condition = function(self) return self.branch ~= '' end,
    provider = function(self) return ' ' .. self.branch .. self.dirty .. ' ' end,
    hl = { fg = '#7aa2f7', bold = true },
}
```

## Troubleshooting

- **SDK not found:** if `require('beachcomber')` fails, the SDK is not on neovim's `package.path`. Check `:lua print(package.path)` and ensure the SDK's location is included.
- **Verify from neovim command line:** `:lua print(require('beachcomber').connect():get('git.branch', { cwd = vim.fn.getcwd() }))` should print the branch name. If it prints `nil`, the daemon is not running or the socket cannot be found.
- **Without the SDK:** the `vim.fn.system()` approach has no dependency to troubleshoot — if `comb g git.branch .` works in your terminal, it works in neovim.

See the [Troubleshooting](../getting-started/troubleshooting.md) guide for general diagnostics.
