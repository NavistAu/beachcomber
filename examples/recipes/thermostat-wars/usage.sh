# In a status bar or prompt: the setpoint, its day, and who touched it last.
comb get thermostat.line

# Or a push alert the moment somebody moves it (the daemon polls every minute):
# (watch sends the current value first, so the first line is skipped.)
comb watch thermostat.setpoint | { read -r _; while read -r sp; do notify-send "Office thermostat" "now ${sp}°"; done; }
