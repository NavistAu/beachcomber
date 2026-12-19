function prompt_comb_git() {
  local branch ahead behind staged unstaged untracked
  eval "$(comb g.s 'git.{branch, ahead, behind, staged, unstaged, untracked}')"
  [[ -n $branch ]] || return

  local res="$branch"
  (( behind ))    && res+=" ⇣$behind"
  (( ahead ))     && res+=" ⇡$ahead"
  (( staged ))    && res+=" +$staged"
  (( unstaged ))  && res+=" !$unstaged"
  (( untracked )) && res+=" ?$untracked"

  p10k segment -f 76 -t "$res"
}
