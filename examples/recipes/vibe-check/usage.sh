# In a prompt or status bar.
comb get vibe.face

# Feed it the weather (a cron job, or a Source of your own, would do this).
comb put --global weather.condition '"rain"'

# Try another mood without touching the config; the argument is JSON, here a template.
comb put vibe:template.face '"🥳"'

# And put the configured one back.
comb rm vibe:template:put.face
