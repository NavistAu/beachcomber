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
