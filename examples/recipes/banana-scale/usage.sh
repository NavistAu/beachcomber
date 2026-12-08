setopt prompt_subst
# In your prompt: nothing when you are level with upstream, one banana per 36 unpushed lines or so.
PROMPT='$(comb get banana.line) %~ %# '
