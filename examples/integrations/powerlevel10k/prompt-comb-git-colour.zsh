function prompt_comb_git() {
  local branch ahead behind staged unstaged untracked
  eval "$(comb g.s 'git.{branch, ahead, behind, staged, unstaged, untracked}')"
  [[ -n $branch ]] || return

  local res="%76F$branch"
  (( behind ))    && res+=" %76F⇣$behind"
  (( ahead ))     && res+=" %76F⇡$ahead"
  (( staged ))    && res+=" %178F+$staged"
  (( unstaged ))  && res+=" %178F!$unstaged"
  (( untracked )) && res+=" %39F?$untracked"

  p10k segment -t "$res"
}
