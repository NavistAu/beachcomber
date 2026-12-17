# beachcomber.plugin.zsh — zsh plugin for beachcomber (https://beachcomber.sh)
#
# Works with Znap, Oh My Zsh, Zinit, Antidote, Sheldon, or direct sourcing:
#   znap source NavistAu/beachcomber
#   zinit light NavistAu/beachcomber
#   plugins=(... beachcomber)   # cloned into ${ZSH_CUSTOM:-~/.oh-my-zsh/custom}/plugins/beachcomber
#
# Loads the daemon-managed zero-fork `comb` wrapper (`comb` + `comb let`) when
# available, and defines helper functions for themes and prompts.

() {
    local init_file="${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh"
    if [[ -r $init_file ]]; then
        source "$init_file"
    elif (( $+commands[comb] )); then
        eval "$(command comb init zsh 2>/dev/null)"
    fi
}

# Prompt/theme helpers (backed by the zero-fork `comb` wrapper above)
comb_git_branch()      { comb g git.branch 2>/dev/null; }
comb_git_dirty()       { comb g git.dirty 2>/dev/null; }
comb_kube_context()    { comb g kubecontext.context 2>/dev/null; }
comb_battery_percent() { comb g battery.percent 2>/dev/null; }
comb_network_ssid()    { comb g network.ssid 2>/dev/null; }
comb_load()            { comb g load.one 2>/dev/null; }
comb_gcloud_project()  { comb g gcloud.project 2>/dev/null; }
comb_aws_profile()     { comb g aws.profile 2>/dev/null; }
