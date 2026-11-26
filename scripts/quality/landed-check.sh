#!/usr/bin/env bash
# Did the work really land? A machine check for the coordinator after an agent reports "landed".
#
# Usage: scripts/quality/landed-check.sh <commit-or-branch>...
#   Run from any worktree of the repo. Per argument it checks that the commit is an ancestor of origin's default
#   branch and notes a leftover branch or worktree (not an error). Once, it checks that the primary checkout is on the
#   default branch, free of tracked changes and level with origin, and lists gate processes still running.
#   Exit 1 if any check failed.
set -euo pipefail

if [[ $# -eq 0 ]]; then
    sed -n '2,7p' "$0" >&2
    exit 2
fi

git fetch -q origin
default="$(git symbolic-ref --quiet --short refs/remotes/origin/HEAD 2>/dev/null || echo origin/main)"
default="${default#origin/}"
common="$(git rev-parse --path-format=absolute --git-common-dir)"
primary="$(dirname "${common}")"
failed=0

fail() {
    echo "FAIL  $*"
    failed=1
}
ok() { echo "ok    $*"; }
note() { echo "note  $*"; }

for ref in "$@"; do
    if ! git rev-parse --verify -q "${ref}^{commit}" >/dev/null; then
        fail "${ref}: not a commit or branch known here"
        continue
    fi
    if git merge-base --is-ancestor "${ref}" "origin/${default}"; then
        ok "${ref}: ancestor of origin/${default}"
    else
        fail "${ref}: NOT an ancestor of origin/${default}"
    fi
    if git show-ref --verify -q "refs/heads/${ref}"; then
        if git worktree list --porcelain | grep -qx "branch refs/heads/${ref}"; then
            note "${ref}: a worktree is still on this branch"
        else
            note "${ref}: local branch still exists"
        fi
    fi
    if git show-ref --verify -q "refs/remotes/origin/${ref}"; then
        note "${ref}: remote branch still exists"
    fi
done

branch="$(git -C "${primary}" rev-parse --abbrev-ref HEAD)"
if [[ "${branch}" == "${default}" ]]; then
    ok "primary checkout is on ${default}"
else
    fail "primary checkout is on ${branch}, not ${default}"
fi
if [[ -z "$(git -C "${primary}" status --porcelain --untracked-files=no)" ]]; then
    ok "primary checkout has no tracked changes"
else
    fail "primary checkout has uncommitted tracked changes"
fi
if [[ "$(git -C "${primary}" rev-parse HEAD)" == "$(git rev-parse "origin/${default}")" ]]; then
    ok "${default} is level with origin/${default}"
else
    fail "${default} differs from origin/${default} (ahead or behind)"
fi

running="$(pgrep -af 'q-check|gate\.sh|heavy-lock\.sh' | grep -v "$$" | grep -v pgrep || true)"
if [[ -n "${running}" ]]; then
    note "gate processes still running (not necessarily yours):"
    while IFS= read -r line; do
        echo "      ${line:0:140}"
    done <<<"${running}"
fi

exit "${failed}"
