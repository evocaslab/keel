#!/usr/bin/env bash
# Check the feature boundaries of Cargo.toml: each optional dependency is used only in the modules its feature gates,
# so a consumer that turns a feature off never needs that crate.
#
# Usage: scripts/docs/boundaries.sh
#
#   reqwest                     src/http.rs (feature `client`)
#   axum, serde                 src/error.rs, src/guard.rs, src/health.rs (feature `axum`)
#   tokio                       src/shutdown.rs (feature `shutdown`)
#   tracing                     src/error.rs, src/guard.rs, src/health.rs, src/telemetry.rs (`axum`, `telemetry`)
#   tracing_subscriber, getrandom src/telemetry.rs (feature `telemetry`)
#
# One line per problem, then exit 1; prints "ok: ..." and exits 0 when clean. Run by `dossier check` (boundaries).
# No network, no build: text matching over src/, comment lines skipped.
set -euo pipefail

cd "$(dirname "$0")/../.."
problems=0

# check CRATE ALLOWED_FILE...: every file in src/ that uses `CRATE::` outside a comment must be in the allowed list.
check() {
    local crate="$1" file allowed ok
    shift
    for file in $(grep -rlE "^[^/]*\\b${crate}::" src || true); do
        ok=0
        for allowed in "$@"; do
            if [[ "${file}" = "${allowed}" ]]; then
                ok=1
            fi
        done
        if [[ "${ok}" -eq 0 ]]; then
            echo "boundary: ${file} uses ${crate} (allowed only in: $*)"
            problems=$((problems + 1))
        fi
    done
}

check reqwest src/http.rs
check axum src/error.rs src/guard.rs src/health.rs
check serde src/error.rs src/guard.rs src/health.rs
check tokio src/shutdown.rs
check tracing src/error.rs src/guard.rs src/health.rs src/telemetry.rs
check tracing_subscriber src/telemetry.rs
check getrandom src/telemetry.rs

if [[ "${problems}" -gt 0 ]]; then
    echo "${problems} boundary problem(s)" >&2
    exit 1
fi
echo "ok: every optional dependency stays in the modules its feature gates"
