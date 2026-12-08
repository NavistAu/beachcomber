---
description: Set up the Claude Code status line from comb, or feed an existing one into comb.
---

Set up claude-comb's status line. Change nothing until the user approves.

The built-in line needs only comb. Its command is exactly:

    comb io --global --ttl 5m 'claude_statusline.{session_id}' claude.statusline

1. Read `~/.claude/settings.json` (it may not exist). If it has a `statusLine`, show it to the user.
2. Ask which they want:
   - **Built-in** (no statusline yet, or they want it replaced). Show this and, on approval, merge it
     into `~/.claude/settings.json`, keeping every other key. Say that it replaces the existing
     `statusLine` shown above, if there is one.

         "statusLine": {
           "type": "command",
           "command": "comb io --global --ttl 5m 'claude_statusline.{session_id}' claude.statusline",
           "refreshInterval": 15
         }

   - **Keep their own renderer, feed comb as well.** The wrapper runs any statusline command and puts
     its input to comb on the way. The plugin's path changes every version, so first copy the wrapper
     (with approval) to a stable place:

         mkdir -p ~/.local/bin && cp "$(command -v claude-comb-statusline)" ~/.local/bin/   # the plugin's bin/ is on PATH

     then set `statusLine.command` to `~/.local/bin/claude-comb-statusline -- <their existing command>`
     (an absolute path if `~` is not expanded for them), keeping their `type` and `refreshInterval`.
     If their command is not a statusline script (it is already scanline), say that scanline feeds
     comb itself and nothing is needed.
3. Check the result: `comb get claude.statusline` from this session's shell prints the line once the
   status line has rendered once (within 15 s); `comb get claude_statusline` (from any shell) lists the
   sessions that have fed it. If `comb` is missing, point them at https://beachcomber.sh.
