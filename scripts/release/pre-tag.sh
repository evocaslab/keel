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
# A package renamed since the baseline tag cannot be compared by cargo-semver-checks: skip once, with the reason.
current_name="$(sed -n 's/^name = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
previous_name="$(git show "${previous}:Cargo.toml" | sed -n 's/^name = "\(.*\)"$/\1/p' | head -n 1)"
if [[ "${current_name}" != "${previous_name}" ]]; then
    echo "semver-checks: package renamed since ${previous} (${previous_name} -> ${current_name}); skipped"
    exit 0
fi
cargo semver-checks --baseline-rev "${previous}"
