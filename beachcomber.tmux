#!/usr/bin/env sh
# beachcomber.tmux — TPM plugin for beachcomber (https://beachcomber.sh)
#
# Install with TPM (~/.tmux.conf):
#   set -g @plugin 'NavistAu/beachcomber'
#
# Or run directly after setting status-left / status-right:
#   run-shell /path/to/beachcomber/beachcomber.tmux
#
# Works with ANY built-in provider, custom provider, or conf.d template key:
#   #{comb:<key>}       Global key — pushed via a long-lived `comb watch <key>`
#                       subscriber into a tmux user option (zero forks per
#                       status-interval). Example: #{comb:battery.percent},
#                       #{comb:kubecontext.context}, #{comb:claude_code.cost}
#
#   #{comb_pane:<key>}  Pane-rooted key — resolved for the active pane's
#                       #{pane_current_path}. Example: #{comb_pane:git.branch},
#                       #{comb_pane:tmux.right}, #{comb_pane:terraform.workspace}

command -v comb >/dev/null 2>&1 || exit 0
command -v tmux >/dev/null 2>&1 || exit 0

server_pid=$(tmux display-message -p '#{pid}' 2>/dev/null) || exit 0
pid_file="${TMPDIR:-/tmp}/beachcomber-tmux-${server_pid}.pids"

# Clean up any watchers from a previous config reload.
if [ -f "$pid_file" ]; then
    while IFS= read -r pid; do
        [ -n "$pid" ] || continue
        pkill -P "$pid" 2>/dev/null
        kill "$pid" 2>/dev/null
    done < "$pid_file"
    rm -f "$pid_file"
fi

start_watcher() {
    opt="$1"
    key="$2"
    tmux set -gq "$opt" ""
    (
        comb watch "$key" 2>/dev/null | while IFS= read -r val; do
            tmux set -gq "$opt" "$val" || exit 0
        done
    ) </dev/null >/dev/null 2>&1 &
    printf '%s\n' "$!" >> "$pid_file"
}

# Extract all unique keys matching #{<prefix>:<key>} from stdin.
extract_keys() {
    awk -v prefix="$1" '
        {
            s = $0
            pat = "#{" prefix ":"
            plen = length(pat)
            while ((i = index(s, pat)) > 0) {
                rest = substr(s, i + plen)
                j = index(rest, "}")
                if (j == 0) break
                key = substr(rest, 1, j - 1)
                if (key != "" && !seen[key]++) print key
                s = substr(rest, j + 1)
            }
        }
    '
}

# Replace literal token $1 with replacement $2 in a string passed via stdin.
replace_token() {
    awk -v tok="$1" -v rep="$2" '
        {
            out = ""
            s = $0
            while ((i = index(s, tok)) > 0) {
                out = out substr(s, 1, i - 1) rep
                s = substr(s, i + length(tok))
            }
            print out s
        }
    '
}

# Sanitize a key (e.g. "battery.percent") into a safe tmux option name ("@comb_battery_percent").
key_to_opt() {
    printf '@comb_%s' "$1" | tr -c 'A-Za-z0-9_' '_' | sed 's/_$//'
}

status_left=$(tmux show-option -gqv status-left)
status_right=$(tmux show-option -gqv status-right)
combined="${status_left}
${status_right}"

# 1. Global keys: #{comb:<key>} -> #{@comb_<key>} backed by `comb watch <key>`
for key in $(printf '%s\n' "$combined" | extract_keys "comb"); do
    opt=$(key_to_opt "$key")
    start_watcher "$opt" "$key"
    status_left=$(printf '%s\n' "$status_left" | replace_token "#{comb:${key}}" "#{${opt}}")
    status_right=$(printf '%s\n' "$status_right" | replace_token "#{comb:${key}}" "#{${opt}}")
done

# 2. Pane-rooted keys: #{comb_pane:<key>} -> #(comb g <key> "#{pane_current_path}")
for key in $(printf '%s\n' "$combined" | extract_keys "comb_pane"); do
    rep="#(comb g ${key} \"#{pane_current_path}\")"
    status_left=$(printf '%s\n' "$status_left" | replace_token "#{comb_pane:${key}}" "$rep")
    status_right=$(printf '%s\n' "$status_right" | replace_token "#{comb_pane:${key}}" "$rep")
done

tmux set-option -gq status-left "$status_left"
tmux set-option -gq status-right "$status_right"
