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
