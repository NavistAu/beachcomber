#!/bin/sh
# claude-comb SessionStart: install the comb drop-in and prune dead sessions' settings files.
# Never fails the session: every step is best effort and the script always exits 0.

root=${PLUGIN_ROOT:-${CLAUDE_PLUGIN_ROOT:-${CODEX_PLUGIN_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}}}
data=${PLUGIN_DATA:-${CLAUDE_PLUGIN_DATA:-$HOME/.claude/plugins/data/claude-comb}}
claude_dir=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
conf=${XDG_CONFIG_HOME:-$HOME/.config}/beachcomber/conf.d
state=$claude_dir/state/claude-comb

mkdir -p "$data" "$conf" "$state" 2>/dev/null || exit 0

# The set of Claude config dirs seen, so one profile's install never drops another's.
# shortcut: the drop-in is written for the first dir in the set only; a second profile needs the
# Sources repeated per dir, when someone runs one.
dirs=$data/config-dirs
grep -qxF "$claude_dir" "$dirs" 2>/dev/null || echo "$claude_dir" >> "$dirs"
primary=$(head -n 1 "$dirs")

want=$(sed -e "s|@CLAUDE_DIR@|$primary|g" -e "s|@STATE_DIR@|$primary/state/claude-comb|g" "$root/comb/claude.toml")
target=$conf/40-claude-comb.toml
if [ "$want" != "$(cat "$target" 2>/dev/null)" ]; then
  printf '%s\n' "$want" > "$target.tmp" && mv -f "$target.tmp" "$target"
fi

# Prune settings files whose pid is no longer a running process (they are ignored anyway).
for f in "$state"/*.settings.json; do
  [ -e "$f" ] || continue
  pid=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)
  [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null && rm -f "$f"
done

# The statusline facts are a put now (0.3.0); remove the per-session files scanline used to write.
for f in "$state"/*.json; do
  case $f in *.settings.json) ;; *) [ -e "$f" ] && rm -f "$f" ;; esac
done
exit 0
