-- beachcomber/status.lua — Statusline helpers backed by the beachcomber Lua SDK.
--
-- Designed for Neovim's built-in statusline, lualine.nvim, and heirline.nvim.
-- Under LuaJIT (Neovim), calls go straight through libbeachcomber's C ABI via
-- FFI (~0.3 ms/call, no process spawning).
--
-- Usage:
--   local comb_status = require("beachcomber.status")
--   comb_status.git_branch()   -- "main" or ""
--   comb_status.git_dirty()    -- "*" or ""
--   comb_status.kube()         -- "prod-cluster" or ""
--   comb_status.battery()      -- "87%" or ""
--   comb_status.load()         -- "0.42" or ""

local M = {}

local _opts = {
    exec = true,
    dirty_symbol = "*",
}
local _client = nil

local function get_cwd()
    if _opts.cwd then
        return type(_opts.cwd) == "function" and _opts.cwd() or _opts.cwd
    end
    if vim and vim.fn and vim.fn.getcwd then
        return vim.fn.getcwd()
    end
    return nil
end

--- Configure the shared status client (optional).
--- @param opts table|nil { exec?: boolean, dirty_symbol?: string, cwd?: string|function }
function M.setup(opts)
    if opts then
        for k, v in pairs(opts) do
            _opts[k] = v
        end
    end
    if _client then
        pcall(function() _client:close() end)
        _client = nil
    end
end

--- Return the lazily connected beachcomber client, or nil if unavailable.
function M.client()
    if _client then
        return _client
    end
    local ok, comb = pcall(require, "beachcomber")
    if not ok then
        return nil
    end
    local cok, client = pcall(comb.connect, { exec = _opts.exec })
    if not cok then
        return nil
    end
    _client = client
    return _client
end

--- Read any key as a string (returns "" on miss or error; never throws).
--- @param key string
--- @param opts table|nil
function M.get(key, opts)
    local client = M.client()
    if not client then
        return ""
    end
    local ok, val = pcall(function()
        return client:get(key, opts)
    end)
    if not ok or val == nil then
        return ""
    end
    return tostring(val)
end

--- Build a zero-arg statusline component function for any provider key
--- (built-in, custom provider, or conf.d template).
--- @param key string  e.g. "claude_code.context_pct", "terraform.workspace", "github.stars"
--- @param opts table|nil { cwd?: boolean|string|function, prefix?: string, suffix?: string }
function M.component(key, opts)
    opts = opts or {}
    local prefix = opts.prefix or ""
    local suffix = opts.suffix or ""
    local use_cwd = opts.cwd
    if use_cwd == nil then
        use_cwd = true
    end
    return function()
        local get_opts = nil
        if use_cwd == true then
            get_opts = { cwd = get_cwd() }
        elseif type(use_cwd) == "function" then
            get_opts = { cwd = use_cwd() }
        elseif type(use_cwd) == "string" then
            get_opts = { cwd = use_cwd }
        end
        local val = M.get(key, get_opts)
        if val == "" then
            return ""
        end
        return prefix .. val .. suffix
    end
end

function M.git_branch()
    return M.get("git.branch", { cwd = get_cwd() })
end

function M.git_dirty(symbol)
    local client = M.client()
    if not client then
        return ""
    end
    local ok, val = pcall(function()
        return client:get("git.dirty", { cwd = get_cwd() })
    end)
    if ok and (val == true or val == "true") then
        return symbol or _opts.dirty_symbol
    end
    return ""
end

function M.kube()
    return M.get("kubecontext.context", { cwd = get_cwd() })
end

function M.battery()
    local pct = M.get("battery.percent")
    if pct ~= "" then
        return pct .. "%"
    end
    return ""
end

function M.load()
    return M.get("load.one")
end

--- Ready-to-use built-in statusline expression:
---   vim.o.statusline = '%!v:lua.require("beachcomber.status").statusline()'
function M.statusline()
    local branch = M.git_branch()
    local dirty = M.git_dirty()
    local kube = M.kube()
    local bat = M.battery()

    local left = ""
    if branch ~= "" then
        left = " " .. branch .. dirty .. " "
    end

    local right = ""
    if kube ~= "" then right = right .. " " .. kube end
    if bat ~= "" then right = right .. "  " .. bat end

    return left .. "%=" .. right
end

return M
