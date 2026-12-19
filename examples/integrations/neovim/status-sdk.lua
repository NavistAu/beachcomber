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
