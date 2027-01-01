#!/usr/bin/env bash
# Check the feature boundaries of Cargo.toml: each optional dependency is used only in the modules its feature gates,
# so a consumer that turns a feature off never needs that crate.
#
# Usage: scripts/docs/boundaries.sh
#
#   reqwest                     src/http.rs (`client`), src/telemetry.rs (`otlp`), cloudflare (`cloudflare-access`)
#   axum                        src/error.rs, src/guard.rs, src/health.rs (`axum`), proxy_identity (`proxy-identity`),
#                               src/delivery.rs (`delivery`), idempotency (`idempotency`)
#   serde                       the three `axum` files, cloudflare (`cloudflare-access`)
#   tokio                       src/shutdown.rs (`shutdown`), cloudflare (its tests only, a dev-dependency),
#                               idempotency
#   tracing                     the `axum` files, src/telemetry.rs (`telemetry`), proxy_identity, delivery, idempotency
#   tracing_subscriber, getrandom src/telemetry.rs (feature `telemetry`)
#   "proxy_identity" is src/proxy_identity.rs and src/proxy_identity/cloudflare.rs; "cloudflare" is the latter.
#   "idempotency" is src/idempotency.rs and src/idempotency/postgres.rs (`idempotency-postgres`).
#   src/data_version.rs (`data-version`) uses sqlx and tokio.
#   src/overload.rs (`overload`) also uses axum, tokio, tracing and, alone, http_body.
#   src/entity.rs (`entity`) alone uses unicode_normalization.
#   src/catch_panic.rs (`catch-panic`) uses axum; src/baseline.rs (`baseline-test`) uses axum, tokio and serde_json.
#
# One line per problem, then exit 1; prints "ok: ..." and exits 0 when clean. Run by the gate (stage `boundaries`)
# and by `dossier check` (boundaries).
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
            if [[ "${file}" == "${allowed}" ]]; then
                ok=1
            fi
        done
        if [[ "${ok}" -eq 0 ]]; then
            echo "boundary: ${file} uses ${crate} (allowed only in: $*)"
            problems=$((problems + 1))
        fi
    done
}

proxy=src/proxy_identity.rs
cloudflare=src/proxy_identity/cloudflare.rs
delivery=src/delivery.rs
idempotency=(src/idempotency.rs src/idempotency/postgres.rs)
check reqwest src/http.rs src/telemetry.rs "${cloudflare}"
overload=src/overload.rs
check axum src/error.rs src/guard.rs src/health.rs "${proxy}" "${cloudflare}" "${delivery}" "${idempotency[@]}" "${overload}" src/catch_panic.rs src/baseline.rs
check serde src/error.rs src/guard.rs src/health.rs "${cloudflare}"
check tokio src/data_version.rs src/shutdown.rs "${cloudflare}" "${idempotency[@]}" "${overload}" src/baseline.rs
check tracing src/error.rs src/guard.rs src/health.rs src/telemetry.rs "${proxy}" "${delivery}" "${idempotency[@]}" "${overload}"
check http_body "${overload}"
check tracing_subscriber src/telemetry.rs
check getrandom src/telemetry.rs
check sqlx src/data_version.rs src/idempotency/postgres.rs src/demo_data.rs
check unicode_normalization src/entity.rs
check sha2 "${delivery}" "${idempotency[@]}" src/demo_data.rs

if [[ "${problems}" -gt 0 ]]; then
    echo "${problems} boundary problem(s)" >&2
    exit 1
fi
echo "ok: every optional dependency stays in the modules its feature gates"
