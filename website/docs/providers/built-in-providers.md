---
sidebar_position: 1
title: Overview
---

# Built-in Providers

beachcomber ships 35 providers organised by category. Pick a category from the sidebar or jump straight to a provider below.

## Reading this page

- **Scope.** A *global* namespace has one answer for the whole machine, whatever directory you ask from. A
  *directory* namespace answers for the project around the directory you ask from (the repository, the Python
  project, …), so `comb g git.branch` gives a different answer in each repository and nothing outside one.
- **Cached or rendered.** Most namespaces are computed by the daemon and cached. A few are templates your own shell
  renders on each read, from its environment, so they follow `export AWS_PROFILE=…` at once. See
  [One tree of values](../concepts/one-tree-of-values.md).
- **Absent fields.** A field with no value is left out, never `""`. `comb g` prints nothing for it and `comb g.j`
  prints `null`.


## At a glance

| Namespace | Tells you | Scope | Needs |
|---|---|---|---|
| [`hostname`](./system.md#hostname) | Machine name | global | — |
| [`user`](./system.md#user) | Login name and uid | global | — |
| [`uname`](./system.md#uname) | Kernel and architecture | global | — |
| [`load`](./system.md#load) | Load averages | global | — |
| [`uptime`](./system.md#uptime) | Time since boot | global | — |
| [`battery`](./system.md#battery) | Charge and charging state | global | a battery |
| [`network`](./system.md#network) | Interface, addresses, VPN, Wi-Fi | global | Linux SSID: `nmcli` or `iw` |
| [`sudo`](./system.md#sudo) | Whether sudo is cached | global | Linux only, in practice |
| [`git`](./git.md) | Branch, status, divergence | directory | `git` |
| [`python`](./development-tools.md#python) | Virtualenv and interpreter version | directory | — |
| [`mise`](./development-tools.md#mise) | Tool versions mise has in effect | directory | `mise` |
| [`tools`](./development-tools.md#tools) | Project languages, tool versions, and optional freshness/EOL/CVE info | directory | — (uses `mise`/version files/`PATH`) |
| [`deps`](./development-tools.md#deps) *(opt-in)* | Outdated dependencies and CVE counts across project ecosystems | directory | ecosystem CLIs (`npm`, `cargo-outdated`, etc.) |
| [`asdf`](./development-tools.md#asdf) | Tool versions from `.tool-versions` | directory | — |
| [`direnv`](./development-tools.md#direnv) | Whether the `.envrc` is allowed | directory | — |
| [`terraform`](./development-tools.md#terraform) | Selected workspace | directory | — |
| [`aws`](./cloud.md#aws), [`aws_profiles`](./cloud.md#aws_profiles) | Profile and region in effect; every profile's region | global | — |
| [`gcloud`](./cloud.md#gcloud), [`gcloud_configs`](./cloud.md#gcloud_configs) | Project and account in effect; every configuration | global | — |
| [`kubecontext`](./cloud.md#kubecontext) | kubectl context and namespace | global | `kubectl` |
| [`talos`](./cloud.md#talos) | talosctl context | global | `talosctl` |
| [`docker`](./containers.md#docker), [`podman`](./containers.md#podman) | Context, whether the engine answers, running containers | global | `docker` / `podman` |
| [`containers`](./containers.md) | Whichever engine is running, for themes written for everyone | global | either |
| [`brew`](./package-managers.md), [`apt`](./package-managers.md), [`dnf`](./package-managers.md), [`pacman`](./package-managers.md), [`apk`](./package-managers.md) | Outdated packages, from what the manager already knows | global | the manager |
| [`conda`](./shell-environment.md#conda) | Active conda environment | global | — |
| [`op`](./shell-environment.md#op) | Whether a 1Password service-account token is set | global | — |
| [`ssh`](./shell-environment.md#ssh) | Whether your ssh agent answers, and the keys it holds | global | `ssh-add` |
| [`gpg`](./shell-environment.md#gpg) | Whether gpg-agent runs, and how many keys have a cached passphrase | global | `gpg-connect-agent` |
| [`kerberos`](./shell-environment.md#kerberos) | Whether you hold a valid Kerberos ticket | global | `klist` |
| [`github`](./opt-in.md#github) *(opt-in)* | Repository star count and 1d/7d/30d deltas | directory | network (`api.github.com`) |

"Needs" is what must be installed for the namespace to have values. A tool the daemon runs (`git`, `mise`) must be on
the daemon's `PATH`, which is the `PATH` of the shell that started it. A tool a template runs (`kubectl`, `talosctl`)
must be on your shell's `PATH`.
