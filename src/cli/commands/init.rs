use crate::cli::exit::Outcome;
use std::path::PathBuf;

struct DetectedTool {
    name: &'static str,
    snippet: &'static str,
}

pub fn run_init() -> Outcome {
    let home = std::env::var("HOME").unwrap_or_default();
    // Fix 4: use unwrap_or_else to avoid eager allocation.
    let xdg_config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));

    let mut detected: Vec<DetectedTool> = Vec::new();

    // Powerlevel10k
    if PathBuf::from(format!("{home}/.p10k.zsh")).exists() {
        detected.push(DetectedTool {
            name: "Powerlevel10k",
            snippet: r#"# Add to your .p10k.zsh — replace native git segment with beachcomber:
# In prompt_git(), replace git status calls with:
#   local branch=$(comb g git.branch .)
#   local dirty=$(comb g git.dirty .)"#,
        });
    }

    // Starship
    if PathBuf::from(format!("{xdg_config}/starship.toml")).exists()
        || std::env::var("STARSHIP_CONFIG").is_ok()
    {
        detected.push(DetectedTool {
            name: "Starship",
            snippet: r#"# Add to starship.toml:
[custom.git_branch]
command = "comb g git.branch ."
when = true
shell = ["sh"]"#,
        });
    }

    // oh-my-tmux
    if PathBuf::from(format!("{home}/.tmux.conf.local")).exists() {
        detected.push(DetectedTool {
            name: "oh-my-tmux",
            snippet: r##"# Add to .tmux.conf.local:
tmux_conf_theme_status_right="#(comb g git.branch .) | #(comb g load.one) | %R""##,
        });
    }

    // tmux (generic)
    if PathBuf::from(format!("{home}/.tmux.conf")).exists() {
        detected.push(DetectedTool {
            name: "tmux",
            snippet: r##"# Add to .tmux.conf:
set -g status-right "#(comb g git.branch .) #(comb g load.one)""##,
        });
    }

    // Neovim
    if PathBuf::from(format!("{xdg_config}/nvim/init.lua")).exists()
        || PathBuf::from(format!("{xdg_config}/nvim/init.vim")).exists()
    {
        detected.push(DetectedTool {
            name: "Neovim",
            snippet: r#"-- Lua statusline integration (lualine, heirline, etc.):
-- local beachcomber = require('beachcomber')
-- local client = beachcomber.connect()
-- local branch = client:get('git.branch', { cwd = vim.fn.getcwd() })"#,
        });
    }

    // Polybar
    if PathBuf::from(format!("{xdg_config}/polybar/config.ini")).exists()
        || PathBuf::from(format!("{xdg_config}/polybar/config")).exists()
    {
        detected.push(DetectedTool {
            name: "Polybar",
            snippet: r#"# Add to polybar config:
[module/beachcomber-git]
type = custom/script
exec = comb g git.branch .
interval = 2"#,
        });
    }

    // Waybar
    if PathBuf::from(format!("{xdg_config}/waybar/config")).exists()
        || PathBuf::from(format!("{xdg_config}/waybar/config.jsonc")).exists()
    {
        detected.push(DetectedTool {
            name: "Waybar",
            snippet: r#"// Add to waybar config:
"custom/git": {
    "exec": "comb g git.branch .",
    "interval": 2
}"#,
        });
    }

    // Sketchybar
    if PathBuf::from(format!("{xdg_config}/sketchybar/sketchybarrc")).exists()
        || PathBuf::from(format!("{home}/.config/sketchybar/sketchybarrc")).exists()
    {
        detected.push(DetectedTool {
            name: "Sketchybar",
            snippet: r#"# Add to sketchybarrc:
sketchybar --add item git left \
           --set git script="comb g git.branch ." \
           update_freq=2"#,
        });
    }

    // oh-my-zsh
    if PathBuf::from(format!("{home}/.oh-my-zsh")).exists() || std::env::var("ZSH").is_ok() {
        detected.push(DetectedTool {
            name: "Oh My Zsh",
            snippet: r#"# Source the chpwd hook for faster directory switching:
source <(curl -fsSL https://beachcomber.sh/scripts/chpwd.sh)
# Or download and source from a local path."#,
        });
    }

    if detected.is_empty() {
        println!("No supported tools detected.");
        println!();
        println!("beachcomber integrates with: starship, powerlevel10k, oh-my-tmux,");
        println!("tmux, neovim, polybar, waybar, sketchybar, oh-my-zsh, and more.");
        println!();
        println!("See https://beachcomber.sh for integration guides.");
    } else {
        println!(
            "Detected {} tool(s) with beachcomber integration support:",
            detected.len()
        );
        println!();
        for tool in &detected {
            println!("--- {} ---", tool.name);
            println!();
            println!("{}", tool.snippet);
            println!();
        }
        println!("Full integration guides: https://beachcomber.sh");
    }

    Outcome::Done
}

/// `comb init --install [SHELL]`: append `SHELL`'s init line (else
/// `$SHELL`'s) to its rc file, once. A file that already has a `comb init` for
/// that shell is left as it is.
pub fn run_install(shell: Option<&str>) -> Outcome {
    let shell = match shell {
        Some(s) => s.to_string(),
        None => {
            let from_env = std::env::var("SHELL").unwrap_or_default();
            let name = from_env.rsplit('/').next().unwrap_or_default().to_string();
            if !matches!(name.as_str(), "bash" | "zsh" | "fish") {
                crate::cli::report::error(
                    "init",
                    format_args!(
                        "cannot tell your shell from $SHELL ({from_env:?}): name it, \
                         as comb init --install bash|zsh|fish"
                    ),
                );
                return Outcome::Error;
            }
            name
        }
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let (file, line) = install_target(&shell, &home);
    match install(&file, &shell, line) {
        Ok(true) => {
            println!("Added to {}: {line}", file.display());
            println!("Open a new shell to use it, or run that line in this one.");
            Outcome::Done
        }
        Ok(false) => {
            println!(
                "{} already has comb init {shell}: left as it is.",
                file.display()
            );
            Outcome::Done
        }
        Err(e) => {
            crate::cli::report::error(
                "init",
                format_args!("could not write {}: {e}", file.display()),
            );
            Outcome::Error
        }
    }
}

/// The rc file `shell` reads at an interactive start, and the line that
/// loads the wrapper there. bash on macOS: Terminal opens login shells,
/// which read ~/.bash_profile and not ~/.bashrc.
pub fn install_target(shell: &str, home: &str) -> (PathBuf, &'static str) {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match shell {
        "zsh" => (
            PathBuf::from(env("ZDOTDIR").unwrap_or_else(|| home.to_string())).join(".zshrc"),
            r#"eval "$(comb init zsh)""#,
        ),
        "fish" => (
            PathBuf::from(env("XDG_CONFIG_HOME").unwrap_or_else(|| format!("{home}/.config")))
                .join("fish/config.fish"),
            "comb init fish | source",
        ),
        _ => (
            PathBuf::from(home).join(if cfg!(target_os = "macos") {
                ".bash_profile"
            } else {
                ".bashrc"
            }),
            r#"eval "$(comb init bash)""#,
        ),
    }
}

/// Append `line` to `file` (made, with its directory, if not there), unless
/// it already loads `comb init <shell>`. Whether it wrote.
pub fn install(file: &std::path::Path, shell: &str, line: &str) -> std::io::Result<bool> {
    use std::io::Write;
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if text.contains(&format!("comb init {shell}")) {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    let gap = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    write!(
        f,
        "{gap}\n# beachcomber: comb get and eval through the shared resolver\n{line}\n"
    )?;
    Ok(true)
}

/// The `comb` function for `shell` (`bash` or `zsh`), to `eval` in its rc
/// file: `get` and `eval` go to the shared resolver
/// ([`crate::cli::resolver`]) over FIFOs, with builtins only, so a warm call
/// starts no process; anything else, or any failure, runs the binary.
pub fn wrapper(shell: &str) -> String {
    match shell {
        "bash" => BASH.to_string(),
        "fish" => FISH.to_string(),
        _ => ZSH.to_string(),
    }
}

/// Write or refresh `init.{zsh,bash,fish}` in `dir` (`$XDG_CACHE_HOME/beachcomber`).
///
/// Called on daemon startup so shells can source the cached file directly with
/// zero startup forks (`source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh" 2>/dev/null`)
/// and stay up to date automatically across `comb` upgrades.
/// Skips files whose content is already current; writes atomically via temp + rename.
pub fn write_cached_wrappers(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let pid = std::process::id();
    for (filename, content) in [("init.zsh", ZSH), ("init.bash", BASH), ("init.fish", FISH)] {
        let target = dir.join(filename);
        if std::fs::read_to_string(&target).ok().as_deref() == Some(content) {
            continue;
        }
        let tmp = dir.join(format!(".{filename}.{pid}.tmp"));
        std::fs::write(&tmp, content)?;
        std::fs::rename(&tmp, &target)?;
    }
    Ok(())
}

const BASH: &str = r#"# beachcomber: `comb get` / `comb eval` through the shared resolver.
if (( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404 )); then
declare -gA _comb_need
_comb_attach() {
  # This process, not the `$(…)` below: the resolver keeps a shell while it lives.
  local __comb_p __comb_me=$BASHPID
  __comb_p=$(command comb resolver attach --pid "$__comb_me" 2>/dev/null) || return 1
  local IFS=$'\n'
  local -a __comb_f=($__comb_p)
  (( ${#__comb_f[@]} == 10 )) || return 1
  exec {_comb_q}<>"${__comb_f[0]}" {_comb_a}<"${__comb_f[1]}" {_comb_l}<>"${__comb_f[2]}" || return 1
  _comb_rf=${__comb_f[3]} _comb_seen=${__comb_f[4]} _comb_r=${__comb_f[5]}
  IFS=' ' read -ra _comb_n <<< "${__comb_f[6]}"
  IFS=' ' read -ra _comb_n0 <<< "${__comb_f[7]}"
  _comb_learned=${__comb_f[8]}
  _comb_bin=$(type -P comb)
  _comb_need=()
}
_comb_detach() {
  [[ -n ${_comb_q-} ]] && exec {_comb_q}>&- {_comb_a}<&- {_comb_l}>&-
  unset _comb_q _comb_a _comb_l _comb_r
}
# At each prompt, in the shell itself (a `$(comb …)` runs in a subshell,
# which can change nothing here): attach if not attached, the resolver has
# gone or its token was lost (a `$(comb …)` killed while holding it: nothing
# else of this shell runs at its prompt), and take what every shell's
# requests have learned to send, if that changed since this shell read it.
_comb_prompt() {
  local __comb_t __comb_k __comb_v
  if [[ -z ${_comb_q-} ]] || ! kill -0 "$_comb_r" 2>/dev/null \
    || ! IFS= read -r -t 0.01 -n 1 -u "$_comb_l" __comb_t; then
    _comb_detach; _comb_attach || { _comb_detach; return 0; }
  else
    printf x >&"$_comb_l"
  fi
  [[ -f $_comb_learned && $_comb_learned -nt $_comb_seen ]] || return 0
  (( ${#_comb_need[@]} > 512 )) && _comb_need=()
  while IFS= read -r -d '' __comb_k && IFS= read -r -d '' __comb_v; do
    _comb_need[$__comb_k]=$__comb_v
  done < "$_comb_learned"
  : > "$_comb_seen"
  return 0
}
# One request: `decl` and the names, then `declare -p` of them (what a child
# would see of those); or `bash` and every exported variable (`export -p`),
# the exported functions' names (a child sees those too, encoded as only bash
# encodes them: any, and the binary answers) and `_`, the binary's path as
# the shell sets it for a child. Builtins only: `env` would be a protected
# binary on macOS, which strips DYLD_* from what it is given.
_comb_req() {
  local __comb_m=$1 IFS=' '
  shift
  if [[ $__comb_m == full ]]; then
    printf '%s\0' 1 "$_comb_i" "$PWD" "$_comb_o" "$_comb_e" "$#" "$@" bash
    export -p
    printf '\0'
    declare -Fx
    printf '\0%s\0' "$_comb_bin"
  else
    printf '%s\0' 1 "$_comb_i" "$PWD" "$_comb_o" "$_comb_e" "$#" "$@" decl "${_comb_s[*]}"
    declare -p "${_comb_s[@]}" 2>/dev/null
    printf '\0'
  fi
}
# One call through the resolver: 0 with its answer in _comb_code, _comb_out
# and _comb_err; 1 when the binary is to answer instead. $1: `-` to tell the
# resolver whether stdout is a terminal, `0` for a capture (as `$(…)`).
_comb_call() {
  local __comb_tty=$1
  shift
  if [[ -z ${_comb_q-} ]]; then
    _comb_attach || { _comb_detach; _comb_via=binary; return 1; }
  fi
  local __comb_t __comb_m __comb_k="k$*"
  local -a __comb_f
  # The lock's one token: held by another process of this shell, or lost to
  # an interrupted call. Either way this call runs the binary, and a lost
  # token is replaced at the next prompt.
  if ! IFS= read -r -t 0.05 -n 1 -u "$_comb_l" __comb_t; then
    _comb_detach; _comb_via=binary; return 1
  fi
  _comb_o=0 _comb_e=0
  [[ $__comb_tty == - && -t 1 ]] && _comb_o=1
  [[ -t 2 ]] && _comb_e=1
  # What to send: what this request read last time, else what the config
  # reads; a request that needs more says so, and is sent again with more.
  if [[ ${_comb_need[$__comb_k]-} == '*' ]]; then
    __comb_m=full
  elif [[ -n ${_comb_need[$__comb_k]+set} ]]; then
    __comb_m=learned
    # Names hold no glob or space: plain splitting.
    _comb_s=(${_comb_need[$__comb_k]} "${_comb_n0[@]}")
  else
    __comb_m=config
    _comb_s=("${_comb_n[@]}")
  fi
  while :; do
    # A resolver gone (an upgrade, its daemon stopped) reads no more. A
    # small request still fits its FIFO, and the reply's read sees the end;
    # a whole env may not, and would block, so check first.
    if [[ $__comb_m == full ]] && ! kill -0 "$_comb_r" 2>/dev/null; then
      _comb_detach; _comb_via=binary; return 1
    fi
    _comb_i=$BASHPID.$((++_comb_id))
    _comb_req "$__comb_m" "$@" >&"$_comb_q"
    # A byte says a reply is in the reply file: id, code, stdout, stderr,
    # the names it read. One of an earlier, interrupted call is skipped.
    __comb_f=()
    while IFS= read -r -n 1 -u "$_comb_a" __comb_t; do
      mapfile -n 5 -d '' -t __comb_f < "$_comb_rf"
      [[ ${__comb_f[0]-} == "$_comb_i" ]] && break
    done
    [[ ${__comb_f[0]-} == "$_comb_i" && ${__comb_f[1]} == env && $__comb_m != full ]] || break
    if [[ $__comb_m == learned ]]; then
      unset '_comb_need[$__comb_k]'; __comb_m=config; _comb_s=("${_comb_n[@]}")
    else
      __comb_m=full
    fi
  done
  printf x >&"$_comb_l"
  if [[ ${__comb_f[0]-} != "$_comb_i" ]]; then _comb_detach; _comb_via=binary; return 1; fi
  if [[ ${__comb_f[1]} == fallback || ${__comb_f[1]} == env ]]; then _comb_via=binary; return 1; fi
  _comb_need[$__comb_k]=${__comb_f[4]}
  _comb_via=resolver _comb_sent=$__comb_m
  _comb_code=${__comb_f[1]} _comb_out=${__comb_f[2]} _comb_err=${__comb_f[3]}
}
comb() {
  if [[ ${1-} == let && $# -ge 3 ]]; then
    shift
    comb_into "$@"
    return
  fi
  if _comb_call - "$@"; then
    printf '%s' "$_comb_out"
    printf '%s' "$_comb_err" >&2
    return "$_comb_code"
  fi
  command comb "$@"
}
# `comb let VAR ARGS…` (and its alias `comb_into VAR ARGS…`) is
# `VAR=$(comb ARGS…)` without the subshell: the same value (trailing newlines
# dropped), stderr and status.
comb_into() {
  local __comb_v=$1 __comb_o
  shift
  if _comb_call 0 "$@"; then
    __comb_o=$_comb_out
    while [[ $__comb_o == *$'\n' ]]; do __comb_o=${__comb_o%$'\n'}; done
    printf -v "$__comb_v" '%s' "$__comb_o"
    printf '%s' "$_comb_err" >&2
    return "$_comb_code"
  fi
  __comb_o=$(command comb "$@")
  local __comb_c=$?
  printf -v "$__comb_v" '%s' "$__comb_o"
  return $__comb_c
}
_comb_prompt
# First, so prompt code run after it finds the shell attached.
if [[ ${PROMPT_COMMAND@a} == *a* ]]; then
  PROMPT_COMMAND=(_comb_prompt "${PROMPT_COMMAND[@]}")
else
  PROMPT_COMMAND="_comb_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
fi
fi
"#;

const ZSH: &str = r#"# beachcomber: `comb get` / `comb eval` through the shared resolver.
zmodload zsh/parameter zsh/system 2>/dev/null
typeset -gA _comb_need
_comb_attach() {
  # This process, not the `$(…)` below: the resolver keeps a shell while it lives.
  local __comb_p __comb_me=$sysparams[pid]
  __comb_p=$(command comb resolver attach --pid $__comb_me 2>/dev/null) || return 1
  local -a __comb_f
  __comb_f=("${(@f)__comb_p}")
  (( ${#__comb_f} == 10 )) || return 1
  exec {_comb_q}<>"$__comb_f[1]" {_comb_a}<"$__comb_f[2]" {_comb_l}<>"$__comb_f[3]" \
    {_comb_rfd}<"$__comb_f[4]" || return 1
  _comb_seen=$__comb_f[5] _comb_r=$__comb_f[6]
  _comb_n=(${=__comb_f[7]})
  _comb_n0=(${=__comb_f[8]})
  _comb_learned=$__comb_f[9]
  _comb_bin=${commands[comb]}
  _comb_need=()
}
_comb_detach() {
  [[ -n ${_comb_q-} ]] && exec {_comb_q}>&- {_comb_a}<&- {_comb_l}>&- {_comb_rfd}<&-
  unset _comb_q _comb_a _comb_l _comb_r _comb_rfd
}
# At each prompt, in the shell itself (a `$(comb …)` runs in a subshell,
# which can change nothing here): attach if not attached, the resolver has
# gone or its token was lost (a `$(comb …)` killed while holding it: nothing
# else of this shell runs at its prompt), and take what every shell's
# requests have learned to send, if that changed since this shell read it.
_comb_prompt() {
  emulate -L zsh
  local __comb_t __comb_k __comb_v
  if [[ -z ${_comb_q-} ]] || ! kill -0 $_comb_r 2>/dev/null \
    || ! IFS= read -r -t 0.01 -k 1 -u $_comb_l __comb_t; then
    _comb_detach; _comb_attach || { _comb_detach; return 0; }
  else
    printf x >&$_comb_l
  fi
  [[ -f $_comb_learned && $_comb_learned -nt $_comb_seen ]] || return 0
  (( ${#_comb_need} > 512 )) && _comb_need=()
  while IFS= read -r -d '' __comb_k && IFS= read -r -d '' __comb_v; do
    _comb_need[$__comb_k]=$__comb_v
  done < $_comb_learned
  : > $_comb_seen
  return 0
}
# One request, built whole and written in pieces of 8 KB (macOS does not
# wake a FIFO's reader for one write as big as its buffer, 16 KB): `part` and
# NAME=VALUE for each name exported, NAME for each not; or `kv` and every
# exported variable, then `_`, the binary's path as the shell sets it for a
# child. Builtins only: `env` would be a protected binary on macOS, which
# strips DYLD_* from what it is given.
_comb_req() {
  emulate -L zsh
  setopt localoptions nomultibyte
  local __comb_m=$1 __comb_x __comb_r __comb_j
  shift
  __comb_r="1"$'\0'"$_comb_i"$'\0'"$PWD"$'\0'"$_comb_o"$'\0'"$_comb_e"$'\0'"$#"$'\0'
  for __comb_x in "$@"; do __comb_r+="$__comb_x"$'\0'; done
  if [[ $__comb_m == full ]]; then
    __comb_r+="kv"$'\0'
    for __comb_x in ${(k)parameters[(R)*export*]}; do
      __comb_r+="$__comb_x=${(P)__comb_x}"$'\0'
    done
    __comb_r+="_=$_comb_bin"$'\0'
  else
    __comb_r+="part"$'\0'
    for __comb_x in $_comb_s; do
      if [[ ${parameters[$__comb_x]-} == *export* ]]; then
        __comb_r+="$__comb_x=${(P)__comb_x}"$'\0'
      else
        __comb_r+="$__comb_x"$'\0'
      fi
    done
  fi
  __comb_r+=$'\0'
  for ((__comb_j = 1; __comb_j <= ${#__comb_r}; __comb_j += 8192)); do
    print -rn -- "${__comb_r[__comb_j,__comb_j+8191]}"
  done
}
# One call through the resolver: 0 with its answer in _comb_code, _comb_out
# and _comb_err; 1 when the binary is to answer instead. $1: `-` to tell the
# resolver whether stdout is a terminal, `0` for a capture (as `$(…)`).
_comb_call() {
  emulate -L zsh
  local __comb_tty=$1
  shift
  if [[ -z ${_comb_q-} ]]; then
    _comb_attach || { _comb_detach; _comb_via=binary; return 1; }
  fi
  local __comb_t __comb_m __comb_k="k$*" __comb_b __comb_c
  local -a __comb_f
  # The lock's one token: held by another process of this shell, or lost to
  # an interrupted call. Either way this call runs the binary, and a lost
  # token is replaced at the next prompt.
  if ! IFS= read -r -t 0.05 -k 1 -u $_comb_l __comb_t; then
    _comb_detach; _comb_via=binary; return 1
  fi
  _comb_o=0 _comb_e=0
  [[ $__comb_tty == - && -t 1 ]] && _comb_o=1
  [[ -t 2 ]] && _comb_e=1
  # What to send: what this request read last time, else what the config
  # reads; a request that needs more says so, and is sent again with more.
  if [[ ${_comb_need[$__comb_k]-} == '*' ]]; then
    __comb_m=full
  elif (( ${+_comb_need[$__comb_k]} )); then
    __comb_m=learned
    _comb_s=(${=_comb_need[$__comb_k]} $_comb_n0)
  else
    __comb_m=config
    _comb_s=($_comb_n)
  fi
  while :; do
    # A resolver gone (an upgrade, its daemon stopped) reads no more. A
    # small request still fits its FIFO, and the reply's read sees the end;
    # a whole env may not, and would block, so check first.
    if [[ $__comb_m == full ]] && ! kill -0 $_comb_r 2>/dev/null; then
      _comb_detach; _comb_via=binary; return 1
    fi
    _comb_i=$sysparams[pid].$((++_comb_id))
    _comb_req $__comb_m "$@" >&$_comb_q
    # A byte says a reply is in the reply file: id, code, stdout, stderr,
    # the names it read, read in one go. One of an earlier, interrupted call
    # is skipped.
    __comb_f=()
    while IFS= read -r -k 1 -u $_comb_a __comb_t; do
      sysseek -u $_comb_rfd 0
      __comb_b=
      while sysread -i $_comb_rfd __comb_c; do __comb_b+=$__comb_c; done
      __comb_f=("${(@ps:\0:)__comb_b}")
      [[ ${__comb_f[1]-} == "$_comb_i" ]] && break
    done
    [[ ${__comb_f[1]-} == "$_comb_i" && $__comb_f[2] == env && $__comb_m != full ]] || break
    if [[ $__comb_m == learned ]]; then
      unset "_comb_need[$__comb_k]"; __comb_m=config; _comb_s=($_comb_n)
    else
      __comb_m=full
    fi
  done
  printf x >&$_comb_l
  if [[ ${__comb_f[1]-} != "$_comb_i" ]]; then _comb_detach; _comb_via=binary; return 1; fi
  if [[ $__comb_f[2] == fallback || $__comb_f[2] == env ]]; then _comb_via=binary; return 1; fi
  _comb_need[$__comb_k]=$__comb_f[5]
  _comb_via=resolver _comb_sent=$__comb_m
  _comb_code=$__comb_f[2] _comb_out=$__comb_f[3] _comb_err=$__comb_f[4]
}
comb() {
  if [[ ${1-} == let && $# -ge 3 ]]; then
    shift
    comb_into "$@"
    return
  fi
  if _comb_call - "$@"; then
    printf '%s' "$_comb_out"
    printf '%s' "$_comb_err" >&2
    return $_comb_code
  fi
  command comb "$@"
}
# `comb let VAR ARGS…` (and its alias `comb_into VAR ARGS…`) is
# `VAR=$(comb ARGS…)` without the subshell: the same value (trailing newlines
# dropped), stderr and status.
comb_into() {
  local __comb_v=$1 __comb_o
  shift
  if _comb_call 0 "$@"; then
    __comb_o=$_comb_out
    while [[ $__comb_o == *$'\n' ]]; do __comb_o=${__comb_o%$'\n'}; done
    # Assigned where the caller would see `VAR=$(…)`: its own local, if any.
    : ${(P)__comb_v::=$__comb_o}
    printf '%s' "$_comb_err" >&2
    return $_comb_code
  fi
  __comb_o=$(command comb "$@")
  local __comb_c=$?
  : ${(P)__comb_v::=$__comb_o}
  return $__comb_c
}
_comb_prompt
# First, so prompt code run after it finds the shell attached.
precmd_functions=(_comb_prompt ${precmd_functions:#_comb_prompt})
"#;

const FISH: &str = r#"# beachcomber: `comb get` / `comb eval` through the shared resolver.
# fish holds no file open between commands, so each call opens the FIFOs by
# path: a request FIFO no resolver reads would block that open for ever, so a
# call first checks the resolver's heartbeat file was touched lately. A
# command substitution runs a function in this process, so `set x (comb …)`
# forks nothing, and calls never overlap: there is no token to take.
function _comb_attach
    set -l __comb_f (command comb resolver attach --pid $fish_pid 2>/dev/null)
    or return 1
    test (count $__comb_f) -eq 10; or return 1
    set -g _comb_q $__comb_f[1]
    set -g _comb_a $__comb_f[2]
    set -g _comb_rf $__comb_f[4]
    set -g _comb_seen $__comb_f[5]
    set -g _comb_n (string split --no-empty ' ' -- $__comb_f[7])
    set -g _comb_n0 (string split --no-empty ' ' -- $__comb_f[8])
    set -g _comb_learned $__comb_f[9]
    set -g _comb_alive $__comb_f[10]
    for __comb_x in (set -n | string match '__comb_need_*')
        set -e $__comb_x
    end
    return 0
end
function _comb_detach
    set -e _comb_q
end
function _comb_live
    set -q _comb_q; and test -p $_comb_q; and test -f $_comb_alive
    and test (path mtime --relative $_comb_alive) -lt 2
end
# At each prompt: attach if not attached or the resolver has gone, and take
# what every shell's requests have learned to send, if that changed since
# this shell read it.
function _comb_prompt --on-event fish_prompt
    if not _comb_live
        _comb_detach
        _comb_attach; or begin; _comb_detach; return 0; end
    end
    test -f $_comb_learned; and test $_comb_learned -nt $_comb_seen; or return 0
    while read -z __comb_k; and read -z __comb_v
        set -g __comb_need_(string escape --style=var -- $__comb_k) $__comb_v
    end < $_comb_learned
    printf '' > $_comb_seen
end
# The NAME=VALUE (exported) or NAME (not) of each name in $argv, as a child
# sees it: a list joined by `:` for a name ending in PATH, else by space.
function _comb_vars
    for __comb_x in $argv
        if set -qx $__comb_x
            if string match -q -- '*PATH' $__comb_x
                printf '%s=%s\0' $__comb_x (string join : -- $$__comb_x)
            else
                printf '%s=%s\0' $__comb_x "$$__comb_x"
            end
        else
            printf '%s\0' $__comb_x
        end
    end
end
# One call through the resolver: 0 with its answer in _comb_code, _comb_out
# and _comb_err; 1 when the binary is to answer instead.
function _comb_call
    if not _comb_live
        _comb_detach
        _comb_attach; or begin; _comb_detach; set -g _comb_via binary; return 1; end
    end
    set -l __comb_k "k$argv"
    set -l __comb_var __comb_need_(string escape --style=var -- $__comb_k)
    set -l __comb_o 0
    set -l __comb_e 0
    isatty stdout; and set __comb_o 1
    isatty stderr; and set __comb_e 1
    # What to send: what this request read last time, else what the config
    # reads; a request that needs more says so, and is sent again with more.
    set -l __comb_m config
    set -l __comb_s $_comb_n
    if set -q $__comb_var
        if test "$$__comb_var" = '*'
            set __comb_m full
        else
            set __comb_m learned
            set __comb_s (string split --no-empty ' ' -- $$__comb_var) $_comb_n0
        end
    end
    set -l __comb_id
    set -l __comb_f1; set -l __comb_f2; set -l __comb_f3; set -l __comb_f4; set -l __comb_f5
    while true
        set -g _comb_count (math $_comb_count + 1)
        set __comb_id $fish_pid.$_comb_count
        begin
            printf '%s\0' 1 $__comb_id $PWD $__comb_o $__comb_e (count $argv) $argv
            if test $__comb_m = full
                printf 'kv\0'
                _comb_vars (set -nx)
            else
                printf 'part\0'
                _comb_vars $__comb_s
            end
            printf '\0'
        end > $_comb_q
        # A byte says a reply is in the reply file: id, code, stdout, stderr,
        # the names it read. One of an earlier, interrupted call is skipped.
        set __comb_f1
        while read -n 1 __comb_t < $_comb_a
            begin
                read -z __comb_f1; read -z __comb_f2; read -z __comb_f3
                read -z __comb_f4; read -z __comb_f5
            end < $_comb_rf
            test "$__comb_f1" = $__comb_id; and break
        end
        test "$__comb_f1" = $__comb_id; and test "$__comb_f2" = env; and test $__comb_m != full
        or break
        if test $__comb_m = learned
            set -e $__comb_var
            set __comb_m config
            set __comb_s $_comb_n
        else
            set __comb_m full
        end
    end
    if test "$__comb_f1" != "$__comb_id"
        _comb_detach; set -g _comb_via binary; return 1
    end
    if test "$__comb_f2" = fallback; or test "$__comb_f2" = env
        set -g _comb_via binary; return 1
    end
    set -g $__comb_var $__comb_f5
    set -g _comb_via resolver
    set -g _comb_sent $__comb_m
    set -g _comb_code $__comb_f2
    set -g _comb_out $__comb_f3
    set -g _comb_err $__comb_f4
end
function comb --wraps comb
    if _comb_call $argv
        printf '%s' "$_comb_out"
        printf '%s' "$_comb_err" >&2
        return $_comb_code
    end
    command comb $argv
end
set -g _comb_count 0
_comb_prompt
"#;

#[cfg(test)]
mod install_tests {
    use super::install;

    #[test]
    fn the_line_is_added_once_after_what_the_file_has() {
        let dir = tempfile::tempdir().unwrap();
        let rc = dir.path().join("deep/config.fish");
        assert!(
            install(&rc, "fish", "comb init fish | source").unwrap(),
            "made, with its directory"
        );
        assert!(
            !install(&rc, "fish", "comb init fish | source").unwrap(),
            "and only once"
        );
        let zshrc = dir.path().join(".zshrc");
        std::fs::write(&zshrc, "export A=1").unwrap();
        install(&zshrc, "zsh", r#"eval "$(comb init zsh)""#).unwrap();
        assert_eq!(
            std::fs::read_to_string(&zshrc).unwrap(),
            "export A=1\n\n# beachcomber: comb get and eval through the shared resolver\neval \"$(comb init zsh)\"\n"
        );
        std::fs::write(&zshrc, "eval \"$(comb init zsh)\" # mine\n").unwrap();
        assert!(
            !install(&zshrc, "zsh", r#"eval "$(comb init zsh)""#).unwrap(),
            "one written by hand counts"
        );
    }

    #[test]
    fn write_cached_wrappers_creates_and_refreshes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("beachcomber");
        super::write_cached_wrappers(&cache).unwrap();

        assert_eq!(
            std::fs::read_to_string(cache.join("init.zsh")).unwrap(),
            super::wrapper("zsh")
        );
        assert_eq!(
            std::fs::read_to_string(cache.join("init.bash")).unwrap(),
            super::wrapper("bash")
        );
        assert_eq!(
            std::fs::read_to_string(cache.join("init.fish")).unwrap(),
            super::wrapper("fish")
        );

        // Overwrite one file with stale content; a second call refreshes it.
        std::fs::write(cache.join("init.zsh"), "# stale").unwrap();
        super::write_cached_wrappers(&cache).unwrap();
        assert_eq!(
            std::fs::read_to_string(cache.join("init.zsh")).unwrap(),
            super::wrapper("zsh")
        );
    }
}
