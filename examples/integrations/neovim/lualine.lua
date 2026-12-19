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
