---
sidebar_position: 5
title: Cloud
---

# Cloud

The cloud namespaces come in pairs. `aws_profiles` and `gcloud_configs` are cached by the daemon: every profile or
configuration on the machine, whatever your shell has selected. `aws` and `gcloud` are rendered in your shell and pick
the one your environment selects, so two shells with different `AWS_PROFILE` each see their own. Neither needs the
cloud CLI installed.

## aws

The AWS profile and region in effect in your shell.

| Field | Meaning | Example |
|---|---|---|
| `profile` | `$AWS_PROFILE`, else `$AWS_VAULT`, else `$AWS_DEFAULT_PROFILE`, else `default` | `work-prod` |
| `region` | `$AWS_REGION`, else `$AWS_DEFAULT_REGION`, else that profile's region from `aws_profiles` | `eu-west-1` |
| `expiration` | When the session's credentials expire: `$AWS_CREDENTIAL_EXPIRATION`, else `$AWS_SESSION_EXPIRATION` | `2026-11-06T04:00:00Z` |

```shell-session
$ comb g aws
profile  default
region   us-east-1
$ AWS_PROFILE=work-prod comb g aws
profile  work-prod
region   eu-west-1
```

## aws_profiles

Every profile in the AWS config file (`$AWS_CONFIG_FILE`, else `~/.aws/config`), each with its region. A profile with
no region is left out. Watches the file, and polls it every minute.

```shell-session
$ comb g.j aws_profiles
{
  "default": {
    "region": "us-east-1"
  },
  "work-prod": {
    "region": "eu-west-1"
  }
}
```

## gcloud

The Google Cloud project and account in effect in your shell.

| Field | Meaning | Example |
|---|---|---|
| `project` | `$CLOUDSDK_CORE_PROJECT`, else the selected configuration's project | `acme-prod` |
| `account` | The selected configuration's account | `jane@example.com` |

The selected configuration is `$CLOUDSDK_ACTIVE_CONFIG_NAME`, else gcloud's active one.

```shell-session
$ comb g gcloud.project
acme-prod
$ CLOUDSDK_ACTIVE_CONFIG_NAME=default comb g gcloud.project
my-sandbox
```

## gcloud_configs

Every gcloud configuration, from gcloud's config directory (`$CLOUDSDK_CONFIG`, else `~/.config/gcloud`): the active
one's name, and each configuration's project and account keyed by its name. Polled every minute.

```shell-session
$ comb g.j gcloud_configs
{
  "active_config": "work",
  "default": {
    "account": "jane@example.com",
    "project": "my-sandbox"
  },
  "work": {
    "account": "jane@example.com",
    "project": "acme-prod"
  }
}
```

## kubecontext

The kubectl context in effect in your shell, from `kubectl config`. Rendered in your shell, so it honours your
`$KUBECONFIG`. The command's answer is remembered, and run again when `$KUBECONFIG` or a kubeconfig file changes, or
after 10 minutes. Needs `kubectl`.

| Field | Meaning | Example |
|---|---|---|
| `context` | Current context; absent when none is set or `kubectl` is not installed | `dev-cluster` |
| `namespace` | The context's namespace, `default` when it sets none; absent without a context | `web` |

## talos

The [talosctl](https://www.talos.dev) context in effect, from `talosctl config info`. Remembered and rerun as
`kubecontext` is, on `$TALOSCONFIG` or `~/.talos/config`. Needs `talosctl`.

| Field | Meaning | Example |
|---|---|---|
| `context` | Current context; absent when none is set or `talosctl` is not installed | `homelab` |

`kubecontext` and `talos` run a command, so they render only where a template may run commands: `comb get`,
`comb eval`, `comb watch` and `comb status`, and an SDK client created with its `exec` option on (off by default).
Elsewhere the field is the error `exec() is disabled in this context`. Each starts by checking the tool is on your
shell's `PATH` (`'kubectl' | which`) and is absent without it, spawning nothing.
