# Interactive TUI demo for comb-ui (combtop). Render it from the root of a beachcomber checkout
# with `comb` and `comb-ui` built and on PATH (https://github.com/charmbracelet/vhs):
#
#   vhs docs/assets/comb-ui.tape
#
# Uses a private socket so any daemon you already run is left untouched.

Output docs/assets/comb-ui.gif

Set Shell zsh
Set FontSize 16
Set Width 1420
Set Height 700
Set Padding 20
Set TypingSpeed 45ms
Set CursorBlink false
# Every colour clears 7:1 against the background (WCAG AAA).
Set Theme { "name": "beachcomber", "background": "#0d1117", "foreground": "#e6edf3", "cursor": "#7fe9ff", "selection": "#264f78", "black": "#a0a9b4", "red": "#ffa198", "green": "#7ee787", "yellow": "#f2cc60", "blue": "#a5d6ff", "magenta": "#d2a8ff", "cyan": "#7fe9ff", "white": "#e6edf3", "brightBlack": "#a0a9b4", "brightRed": "#ffa198", "brightGreen": "#7ee787", "brightYellow": "#f2cc60", "brightBlue": "#a5d6ff", "brightMagenta": "#d2a8ff", "brightCyan": "#7fe9ff", "brightWhite": "#ffffff" }

Hide
Type "export BEACHCOMBER_SOCKET=${BEACHCOMBER_SOCKET:-/tmp/comb-ui-demo-$UID.sock}; PROMPT='%F{cyan}beachcomber%f $ '; PROMPT_EOL_MARK=''; setopt interactive_comments" Enter
# Warm a few providers so combtop opens onto a populated live cache
Type "comb g git battery hostname . >/dev/null && clear" Enter
Sleep 1.5s
Show

Type "comb ui" Sleep 400ms Enter
Sleep 2s

# Expand provider in default tree view and inspect a leaf inline
Enter
Sleep 1.2s
Type "j" Sleep 350ms
Enter
Sleep 1.6s

# Cycle through views: tree -> sourced -> flat -> tree
Type "v" Sleep 1.3s
Type "v" Sleep 1.3s
Type "v" Sleep 1s

# Filter live to git rows
Type "/" Sleep 300ms
Type "provider=git" Sleep 400ms Enter
Sleep 1.5s
Escape
Sleep 800ms

# Show help & glyph legend modal briefly, then quit
Type "?" Sleep 2s
Escape
Sleep 500ms
Type "q"
Sleep 800ms

Hide
Type "comb k >/dev/null 2>&1" Enter
