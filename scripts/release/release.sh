#!/usr/bin/env bash
# Cut a release of a library repo: tag = manifest version, green gate, CHANGELOG section, annotated tag.
# (HQ practices/shared-libraries.md rule 4, releases-and-versions.md).
# Usage: scripts/release/release.sh <version> [push]
#   <version>  e.g. 1.2.0, no "v"; must equal the version in Cargo.toml / package.json
#   push       also push main and the tag to origin (without it the tag stays local)
# Steps: release-check (clean main, tag free, tag = manifest), a gate pass (gate_passed.sh), a CHANGELOG.md
# section "## [<version>]" and its compare links, the optional scripts/release/pre-tag.sh (the Rust variant runs
# cargo-semver-checks), then `git tag -a v<version>`. Tags are never moved or deleted: a bad release is superseded by
# the next patch.
set -euo pipefail

usage() {
    sed -n '3,9s/^# \{0,1\}//p' "${0}" >&2
    exit 2
}

[[ "${1:-}" == -h || "${1:-}" == --help || -z "${1:-}" ]] && usage

version="${1}"
push="${2:-}"
[[ "${push}" == "" || "${push}" == push ]] || usage
if [[ ! "${version}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "release: '${version}' is not a SemVer version like 1.2.0" >&2
    exit 2
fi
tag="v${version}"

cd "$(git rev-parse --show-toplevel)"
scripts/release/check.sh "${tag}"
scripts/release/gate_passed.sh
escaped_version="${version//./\\.}"
if ! grep -Eq "^## \[${escaped_version}\]" CHANGELOG.md; then
    echo "release: CHANGELOG.md has no '## [${version}]' section" >&2
    exit 1
fi
if grep -Eq '^\[[^]]+\]:[[:space:]]' CHANGELOG.md; then
    escaped_tag="v${escaped_version}"
    if ! grep -Eq "^\[${escaped_version}\]:[[:space:]].*${escaped_tag}([[:space:]]|$)" CHANGELOG.md; then
        echo "release: CHANGELOG.md has no '[${version}]:' link for ${tag}" >&2
        exit 1
    fi
    if grep -Eq '^\[Unreleased\]:[[:space:]]' CHANGELOG.md &&
        ! grep -Eq "^\[Unreleased\]:[[:space:]].*${escaped_tag}\.\.\.HEAD([[:space:]]|$)" CHANGELOG.md; then
        echo "release: CHANGELOG.md '[Unreleased]:' link does not compare ${tag}...HEAD" >&2
        exit 1
    fi
fi
if [[ -x scripts/release/pre-tag.sh ]]; then
    scripts/release/pre-tag.sh "${version}"
fi

git tag -a "${tag}" -m "Release ${tag}"
echo "release: created tag ${tag} on $(git rev-parse --short HEAD)"
if [[ "${push}" == push ]]; then
    git push origin main "${tag}"
    echo "release: pushed main and ${tag}"
else
    echo "release: not pushed; the tag exists now, so push it with: git push origin main ${tag}"
fi
