typeset -g POWERLEVEL9K_COMB_TOOLS_FOREGROUND=147

function prompt_comb_tools() {
  setopt localoptions extendedglob
  local line
  comb let line g --strict tools.prompt || return
  # Colour codes take no columns: mark them %{ %} so p10k measures right.
  line=${line//(#b)($'\e'\[[0-9;]##m)/%\{${match[1]}%\}}
  p10k segment -f 147 -t "$line"
}
