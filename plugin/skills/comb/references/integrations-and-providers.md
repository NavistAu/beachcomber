# Shipped Providers, Integrations & Wire Protocol

## Shipped Providers (`defaults/*.toml`)

Run `comb inspect` or `comb get <provider>` to see live fields. Common built-in namespaces:

| Category | Providers | Example keys |
|---|---|---|
| **VCS & GitHub** | `git`, `github` | `git.branch`, `git.upstream_branch`, `git.dirty`, `git.ahead`, `git.behind`, `git.commit`, `github.stars` |
| **System & Host** | `hostname`, `user`, `uname`, `uptime`, `load`, `battery`, `network`, `ssh`, `sudo`, `gpg` | `hostname.short`, `battery.percent`, `battery.charging`, `battery.time_remaining_estimated_secs`, `load.one`, `network.ip` |
| **Cloud & Infra** | `kubecontext`, `aws`, `gcloud`, `terraform`, `talos`, `docker`, `podman`, `containers` | `kubecontext.context`, `kubecontext.namespace`, `aws.profile`, `containers.running`, `docker.compose.running` |
| **Runtimes & Deps** | `tools`, `deps`, `python`, `conda`, `mise`, `asdf`, `direnv` | `tools.all`, `tools.count`, `tools.languages`, `tools.prompt`, `deps.count`, `deps.prompt`, `python.venv`, `direnv.allowed` |
| **Packages & Auth** | `brew`, `apt`, `dnf`, `pacman`, `apk`, `kerberos`, `op` | `brew.outdated`, `kerberos.principal`, `op.signed_in` |

## Shell & Consumer Integrations

### Fast Shell Integration (0.2–0.5 ms, no process spawn)
The daemon writes cached init scripts on startup to `$XDG_CACHE_HOME/beachcomber/init.<shell>`. Source directly (or `eval "$(comb init zsh)"`; note `comb init --install` was removed in 0.14):
```sh
source "${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh"   # or init.bash
# fish: comb init fish | source
```
After init, `comb let VAR g git.branch .` (or `comb_into VAR git.branch .`) writes directly into `$VAR` over the shell's persistent resolver without forking a subshell.

### First-Party Integration Plugins
- **Zsh (`beachcomber.plugin.zsh`):** Root plugin entrypoint for Oh My Zsh, Znap, Zinit, Antidote, and Sheldon.
- **Neovim (`plugin/beachcomber.lua`):** Native plugin and LuaJIT FFI status module for `lualine`, `heirline`, and custom statuslines.
- **tmux (`beachcomber.tmux`):** TPM plugin using `comb watch` subscribers to populate `@comb_*` user options with zero redraw forks.
- **Extensions & TUI:** `comb-ditty` (`comb ditty add/rm/list/update/search/run`) manages community provider/template ditties (loaded in `:config:ditty`); `comb-ui` (`comb ui` / `combtop`) provides a live interactive TUI over protocol `2.3` passive events.

### Shell Fallback (graceful degradation when `comb` is not installed)
```sh
source <(curl -fsSL https://beachcomber.sh/scripts/polyfill.sh)
```

### Starship (`~/.config/starship.toml`)
```toml
[custom.git_branch]
command = "comb g git.branch ."
when = "true"
format = "[$output]($style) "
```

### tmux (`~/.tmux.conf`)
```tmux
set -g status-right "#(comb e '{{ battery.percent }}% | {{ hostname.short }}')"
```

### TUIs & Apps (Reactive KV Backend)
Use `libbeachcomber` (Rust, C, Python, Node.js, Go, Ruby, Lua, PHP — see [sdks.md](sdks.md)) or talk NDJSON directly over the Unix socket:
- Push app state: `comb put app.status ok --ttl 60s` or durable `comb persist app.metric 42 -P history`
- Read time-series: `comb history.j app.metric --since 24h`
- Subscribe or wait on state: `comb watch app.status --until ready --timeout 30s` (or `{"op":"watch",...}` / `{"op":"events"}` on the socket)

## Wire Protocol Summary (NDJSON over Unix Socket, Protocol `2.3`)

- **Socket path:** `daemon.socket_path` in config → `$BEACHCOMBER_SOCKET` → `/tmp/beachcomber-<uid>/sock` (`$TMPDIR` and `$XDG_RUNTIME_DIR` are not consulted).
- **Framing:** One JSON object per line (`\n`-delimited).
- **Ops:** `get` (supports `fresh`, `force`, `physical`, `passive`, `log`), `put` (supports `store`), `memo` (`lru`, `render_ms`, persist fields), `history`, `refresh`, `watch`, `events` (passive daemon event stream for TUIs), `status` (includes `run_ms`, `p95_ms`, `slow`), `layers`, `introspect`, `hello`.
- **Example request/response:**
  ```json
  {"op":"get","keys":["git.branch"],"path":"/path/to/repo"}
  {"ok":true,"data":{"git.branch":"main"},"age_ms":120}
  ```
- Full wire contract: `https://beachcomber.sh/docs/reference/protocol-reference`.
