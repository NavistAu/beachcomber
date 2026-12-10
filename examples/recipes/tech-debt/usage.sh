# In your prompt or status bar. The count follows the repository from any subdirectory; the trend is kept per
# directory you read it from, so read from the repository's root:
comb get debt.line -p "$(git rev-parse --show-toplevel)"
