# Shipped Providers, Integrations & Wire Protocol

## Shipped Providers (`defaults/*.toml`)

Run `comb inspect` or `comb get <provider>` to see live fields. Common built-in namespaces:

| Category | Providers | Example keys |
|---|---|---|
| **VCS & GitHub** | `git`, `github` | `git.branch`, `git.dirty`, `git.ahead`, `git.behind`, `git.commit`, `github.stars` |
| **System & Host** | `hostname`, `user`, `uname`, `uptime`, `load`, `battery`, `network`, `ssh`, `sudo`, `gpg` | `hostname.short`, `battery.percent`, `battery.charging`, `load.one`, `network.ip` |
| **Cloud & Infra** | `kubecontext`, `aws`, `gcloud`, `terraform`, `talos`, `docker`, `podman`, `containers` | `kubecontext.context`, `kubecontext.namespace`, `aws.profile`, `containers.running` |
| **Runtimes & Deps** | `tools`, `deps`, `python`, `conda`, `mise`, `asdf`, `direnv` | `tools.rust`, `tools.node`, `python.venv`, `direnv.allowed` |
| **Packages & Auth** | `brew`, `apt`, `dnf`, `pacman`, `apk`, `kerberos`, `op` | `brew.outdated`, `kerberos.principal`, `op.signed_in` |

## Shell & Consumer Integrations

### Fast Shell Integration (0.2–0.5 ms, no process spawn)
Add to `~/.zshrc`, `~/.bashrc`, or `~/.config/fish/config.fish`:
```sh
eval "$(comb init zsh)"   # or: bash | fish
```
After init, `comb_into VAR git.branch .` writes directly into `$VAR` over the shell's persistent socket without forking `comb`.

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
Use `libbeachcomber` (Rust, C, Python, Node.js, Go, Ruby, Lua — see [sdks.md](sdks.md)) or talk NDJSON directly over the Unix socket:
- Push app state: `comb put app.status '"ok"' --ttl 60s` or durable `comb persist app.metric '42' --store history`
- Read time-series: `comb history.j app.metric --since 24h`
- Subscribe to changes: `comb watch app.status` (or `{"op":"watch",...}` on the socket)

## Wire Protocol Summary (NDJSON over Unix Socket)

- **Socket path:** `daemon.socket_path` in config → `$BEACHCOMBER_SOCKET` → `/tmp/beachcomber-<uid>/sock` (`$TMPDIR` and `$XDG_RUNTIME_DIR` are not consulted).
- **Framing:** One JSON object per line (`\n`-delimited).
- **Ops:** `get`, `put`, `memo`, `history`, `refresh`, `watch`, `status`, `layers`, `introspect`, `hello`.
- **Example request/response:**
  ```json
  {"op":"get","keys":["git.branch"],"path":"/path/to/repo"}
  {"ok":true,"data":{"git.branch":"main"},"age_ms":120}
  ```
- Full wire contract: `https://beachcomber.sh/docs/reference/protocol-reference`.
