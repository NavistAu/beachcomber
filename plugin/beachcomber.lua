-- plugin/beachcomber.lua — Neovim plugin entrypoint for beachcomber (https://beachcomber.sh)
--
-- Registers the bundled Lua SDK (`sdks/lua`) on `package.path` so
-- `require("beachcomber")` and `require("beachcomber.status")` work out of the
-- box with lazy.nvim, mini.deps, vim.pack, packer, or vim-plug.

if vim.g.loaded_beachcomber then
    return
end
vim.g.loaded_beachcomber = 1

local source = debug.getinfo(1, "S").source:sub(2)
local root = vim.fn.fnamemodify(source, ":p:h:h")
local sdk = root .. "/sdks/lua"

if not package.path:find(sdk .. "/?.lua", 1, true) then
    package.path = string.format("%s/?.lua;%s/?/init.lua;%s", sdk, sdk, package.path)
end
