#!/usr/bin/env bash
# Before tagging: cargo-semver-checks against the previous release tag catches an accidental API break
# (HQ practices/shared-libraries.md). The first release has no baseline and is skipped.
# Usage: scripts/release/pre-tag.sh <version>
set -euo pipefail

[[ -n "${1:-}" ]] || {
    echo "Usage: $0 <version>" >&2
    exit 2
}
previous="$(git tag --list 'v*' --sort=-v:refname | head -n 1)"
if [[ -z "${previous}" ]]; then
    echo "semver-checks: no previous tag, nothing to compare (first release)"
    exit 0
fi
command -v cargo-semver-checks >/dev/null || {
    echo "semver-checks: cargo-semver-checks missing; install with: cargo install --locked cargo-semver-checks" >&2
    exit 1
}
cargo semver-checks --baseline-rev "${previous}"
