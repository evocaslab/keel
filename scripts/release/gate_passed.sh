#!/usr/bin/env bash
# Exit 0 when the current commit has a full gate pass. Two sources count, and the output names the one used:
#   1. this repo's own record of the tree (scripts/quality/gate.sh passed);
#   2. the CI workflow's run for the push of exactly this commit to main: it runs the same `just q-check`, then fails
#      on any file a fixer changed. A pull request run, another commit or another branch does not count.
# Usage: scripts/release/gate_passed.sh
# Source 2 needs `gh`, signed in, and a clean tree. Anything it cannot read is no pass.
set -euo pipefail

[[ "${1:-}" == -h || "${1:-}" == --help ]] && {
    sed -n '2,7s/^# \{0,1\}//p' "${0}" >&2
    exit 2
}

cd "$(git rev-parse --show-toplevel)"
if scripts/quality/gate.sh passed >/dev/null 2>&1; then
    echo "gate pass: local record"
    exit 0
fi

dirty="$(git status --porcelain)"
if [[ -n "${dirty}" ]]; then
    echo "no gate pass: uncommitted changes" >&2
    exit 1
fi
head="$(git rev-parse HEAD)"
run=""
# The newest run decides: a red re-run must not hide behind an older green one.
if run="$(gh run list --workflow check.yml --branch main --event push --commit "${head}" --limit 1 \
    --json headSha,status,conclusion,url \
    --jq '.[0] // empty | "\(.headSha) \(.status) \(.conclusion) \(.url)"')"; then
    read -r sha status conclusion url <<<"${run}"
    if [[ "${sha}" == "${head}" && "${status}" == completed && "${conclusion}" == success ]]; then
        echo "gate pass: CI on main, ${url}"
        exit 0
    fi
fi
echo "no gate pass for ${head}: no local record, and CI on main is not green for it (${run:-no run read})" >&2
exit 1
