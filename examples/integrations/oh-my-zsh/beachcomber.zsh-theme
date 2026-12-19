# beachcomber.zsh-theme — oh-my-zsh theme backed by beachcomber

_comb_git_info() {
    local branch dirty
    eval "$(comb g.s 'git.{branch, dirty}' 2>/dev/null)"
    [[ -n $branch ]] || return
    local info="%F{blue}${branch}%f"
    [[ $dirty == true ]] && info+="%F{red}*%f"
    echo " ${info}"
}

_comb_kube_info() {
    local ctx=$(comb g -S kubecontext.context 2>/dev/null) && echo " %F{cyan}☸ ${ctx}%f"
}

_comb_battery_info() {
    local pct=$(comb g -S battery.percent 2>/dev/null) && echo " %F{green}${pct}%%%f"
}

PROMPT='%F{green}%~%f$(_comb_git_info) %# '
RPROMPT='$(_comb_kube_info)$(_comb_battery_info)'
