# Start one (25 minutes: the ttl is the timer):
comb put --global --ttl 25m pomo.started 1

# In your prompt or status bar: the bar drains, and is gone once the pomodoro is long over.
comb get pomo.bar
