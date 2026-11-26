#!/usr/bin/env bash
# The repo's gate as a background job with an unmistakable result line (practices/prepared-commands.md).
#
# Usage: gate-bg.sh run [log]      run `just q-check` here, write its output and a final `EXIT=<code>` line to the log
#                                  (start it with run_in_background; a wrapper exit is not the gate's result)
#        gate-bg.sh result [log]   one line: PASS, FAIL <hooks that failed>, or RUNNING; exit 0 only on PASS
# The default log is $TMPDIR/gate-<repo folder>.log.
set -euo pipefail

name=$(basename "$(git rev-parse --show-toplevel)")
log="${2:-${TMPDIR:-/tmp}/gate-${name}.log}"

case "${1:-}" in
run)
    : >"${log}"
    code=0
    just q-check >>"${log}" 2>&1 || code=$?
    printf 'EXIT=%s\n' "${code}" >>"${log}"
    ;;
result)
    if ! last=$(grep -E '^EXIT=' "${log}" 2>/dev/null | tail -n1) || [[ -z "${last}" ]]; then
        printf 'RUNNING (no EXIT line in %s yet)\n' "${log}"
        exit 1
    fi
    if [[ "${last}" == 'EXIT=0' ]]; then
        printf 'PASS (%s)\n' "${log}"
    else
        failed=$(grep -E '\.\.\.*Failed$' "${log}" | sed -E 's/\.{2,}.*$//' | paste -sd, - || true)
        printf 'FAIL %s [%s] (%s)\n' "${last}" "${failed:-see log}" "${log}"
        exit 1
    fi
    ;;
*)
    sed -n '2,8p' "${BASH_SOURCE[0]}" >&2
    exit 2
    ;;
esac
