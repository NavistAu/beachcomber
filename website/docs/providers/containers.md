---
sidebar_position: 6
title: Containers
---

# Containers

## docker

Read in your shell, as `kubecontext` is, because the answer follows `$DOCKER_CONTEXT`, `$DOCKER_HOST` and
`$DOCKER_CONFIG`, which the daemon would see only as they were when it started. Each command runs once per read and is
remembered for 30 seconds. Needs `docker` on your shell's `PATH`; every field is absent without it.

| Field | Meaning | Example |
|---|---|---|
| `context` | `docker context show` | `orbstack` |
| `running` | `docker ps -q` answered (2 second limit); `false` when the engine is down | `true` |
| `count` | Running containers; absent unless `running` | `3` |
| `compose.file` | Nearest compose file (`compose.yaml`, `compose.yml`, `docker-compose.yaml`, `docker-compose.yml`), absent outside a compose project | `/path/to/compose.yaml` |
| `compose.project` | Compose project name (`$COMPOSE_PROJECT_NAME`, top-level `name:` in compose file, or directory name) | `myapp` |
| `compose.running` | `true` when at least one project service is running, `false` when compose is up with none running; absent outside a compose project | `true` |
| `compose.count` | Running services in the current compose project | `2` |
| `compose.total` | Total containers in the current compose project (`ps --all`) | `3` |
| `compose.unhealthy` | Count of unhealthy containers in the project; absent when `0` (so `{% if docker.compose.unhealthy %}` stays quiet when healthy) | `1` |
| `compose.healthy` | `true` when running and `unhealthy` is absent | `true` |
| `compose.services` | Map of service name → `{state, health, status}` | `{"db": {"state": "running", "health": "healthy", ...}}` |

A `ps` that hangs past the limit fails the read of `count` and `running`, as any failed command in a template does. Outside a compose project, `compose.*` runs no `docker` commands.

## podman

The same fields (including `compose.*`), from `podman`, using only its own CLI. `context` is `$CONTAINER_CONNECTION`, else the default of
`podman system connection list` (a Podman machine on macOS has one); absent when there is none, as with the local
socket on Linux.

> **Note:** Podman support is implemented against Podman's CLI documentation and has not yet been tested against a live Podman install; please report an issue if your Podman version formats output differently.

## containers

A template over both, for themes and plugins written for everyone: `engine` (`podman` or `docker`, the first that is
running, podman first; absent when none is), `running` (absent when neither tool is installed), `count` (summed;
absent unless one is running), and `compose.*` (delegating to `podman.compose.*` when active, else `docker.compose.*`, without invoking `docker ps` outside compose projects).
