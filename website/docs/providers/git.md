---
sidebar_position: 3
title: Git
---

# Git

## git

The repository around the directory you ask from: the nearest `.git` above it, including a linked worktree or a
submodule. Outside a repository there are no `git` fields, and a nested repository shows only its own values. The
compiled-in `git` plugin reads `HEAD` and the refs straight from `.git`, and runs `git` for the rest. Each group of
fields reruns only when the files it depends on change (the working tree, the index or the refs), with polling as a
backstop.

```shell-session
$ comb g git
ahead                  1
behind                 0
branch                 feature/login
branch_default         main
branch_parent          main
commit                 21520f4
commit_summary         Fix login redirect
conflicted             0
detached               false
dirty                  true
last_commit_age_secs   5
last_commit_timestamp  1793740680
lines_added            1
lines_added_default    2
lines_added_parent     2
lines_removed          0
lines_removed_default  0
lines_removed_parent   0
lines_staged_added     1
lines_staged_removed   0
push_ahead             1
push_behind            0
staged                 1
stash                  1
state                  clean
tag                    v0.1.0
unstaged               1
untracked              1
upstream               origin/feature/login
```

**Branch and commit**

| Field | Meaning | Example |
|---|---|---|
| `branch` | Current branch; absent on a detached HEAD | `feature/login` |
| `detached` | Whether HEAD is detached | `false` |
| `commit` | Short hash of HEAD; absent before the first commit | `21520f4` |
| `commit_summary` | First line of HEAD's commit message | `Fix login redirect` |
| `last_commit_timestamp` | When HEAD was committed, in Unix seconds | `1793740680` |
| `last_commit_age_secs` | Seconds since HEAD was committed, worked out from `last_commit_timestamp` as you read it | `3420` |
| `tag` | Nearest tag reachable from HEAD; absent when none | `v0.1.0` |

**Working tree**

| Field | Meaning | Example |
|---|---|---|
| `dirty` | Whether anything is staged, changed, untracked or conflicted | `true` |
| `staged` | Files staged | `1` |
| `unstaged` | Tracked files changed but not staged | `1` |
| `untracked` | Untracked files | `1` |
| `conflicted` | Files with merge conflicts | `0` |
| `lines_added` | Lines added in unstaged changes | `1` |
| `lines_removed` | Lines removed in unstaged changes | `0` |
| `lines_staged_added` | Lines added in staged changes | `1` |
| `lines_staged_removed` | Lines removed in staged changes | `0` |
| `stash` | Stash entries | `1` |

**Remotes**

| Field | Meaning | Example |
|---|---|---|
| `upstream` | The branch's upstream; absent when it has none | `origin/feature/login` |
| `upstream_branch` | The upstream branch name without the remote prefix; absent without an upstream | `feature/login` |
| `ahead` | Commits ahead of the upstream; absent without one | `1` |
| `behind` | Commits behind the upstream; absent without one | `0` |
| `push_ahead` | Commits ahead of the branch on the push remote (`branch.<name>.pushRemote`, else `remote.pushDefault`); absent when neither is set | `1` |
| `push_behind` | Commits behind it | `0` |

**Operation in progress**

| Field | Meaning | Example |
|---|---|---|
| `state` | `clean`, `merge`, `rebase`, `cherry-pick`, `bisect` or `revert` | `rebase` |
| `state_step` | Current step of a rebase; absent otherwise | `2` |
| `state_total` | Total steps of a rebase; absent otherwise | `5` |

**Lineage**: how far this branch has moved from the branch it came from and from the default branch. These count
committed changes since the merge base, not the working tree, and are absent on a detached HEAD.

| Field | Meaning | Example |
|---|---|---|
| `branch_parent` | The branch this one was created from, per its reflog; else the default branch | `main` |
| `lines_added_parent` | Lines added since leaving `branch_parent` | `2` |
| `lines_removed_parent` | Lines removed since leaving `branch_parent` | `0` |
| `branch_default` | The default branch: `origin/HEAD`'s, else a local `main` or `master`; absent when none is found | `main` |
| `lines_added_default` | Lines added since diverging from `branch_default` | `2` |
| `lines_removed_default` | Lines removed since diverging from `branch_default` | `0` |

When the default branch comes from `origin/HEAD`, the comparison is with `origin/<name>`, so a checkout on the default
branch still counts what it has not pushed.
