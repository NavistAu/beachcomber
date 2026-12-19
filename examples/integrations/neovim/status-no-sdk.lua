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
