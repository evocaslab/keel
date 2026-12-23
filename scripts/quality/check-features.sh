#!/usr/bin/env bash
# Each Cargo feature must compile alone: `cargo check --lib` with no default features and only that feature.
#
# Usage: scripts/quality/check-features.sh [Cargo.toml ...]   (default: ./Cargo.toml)
#   Clippy, doc and tests run with --all-features, and this crate's dev-dependencies turn every feature on, so a
#   feature that misses its own `dep:` or sibling-feature entry still passes them. Only a per-feature check fails.
#   Reads the `[features]` table of each manifest (one `name = [...]` per line); `default` is skipped.
#   Exit 1 when any feature fails to compile alone.
set -euo pipefail

manifests=("$@")
if [[ ${#manifests[@]} -eq 0 ]]; then
    manifests=(Cargo.toml)
fi

failed=0
for manifest in "${manifests[@]}"; do
    features="$(awk '
        /^\[/ { in_features = ($0 == "[features]"); next }
        in_features && /^[A-Za-z0-9_-]+[[:space:]]*=/ { name = $1; sub(/[[:space:]]*=.*/, "", name); if (name != "default") print name }
    ' "${manifest}")"
    for feature in ${features}; do
        echo "check ${manifest}: feature ${feature} alone"
        if ! cargo check --lib --locked --manifest-path "${manifest}" --no-default-features --features "${feature}"; then
            echo "FAILED: ${manifest} feature ${feature} does not compile alone" >&2
            failed=1
        fi
    done
done
exit "${failed}"
