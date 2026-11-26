#!/usr/bin/env bash
# Release check: the version tag matches the version in the manifest (HQ practices/releases-and-versions.md).
# Usage: scripts/release/check.sh [<tag>] [<manifest>]
#   <tag>       the tag to cut, e.g. v1.2.3 (default: "v" + the version in the manifest)
#   <manifest>  the file holding the version: Cargo.toml, package.json or a pyproject.toml (default: Cargo.toml or
#               package.json when present, else packages/example/pyproject.toml; point it at the released package)
# Fails on: a dirty tree, a branch other than main, a tag that already exists, a tag that differs from
# "v<version>". Add the gate (`just q-check`) and smoke checks here once the repo has a release.
set -euo pipefail

usage() {
    sed -n '3,7s/^# \{0,1\}//p' "${0}" >&2
    exit 2
}

[[ "${1:-}" == -h || "${1:-}" == --help ]] && usage

default_file=packages/example/pyproject.toml
[[ -f Cargo.toml ]] && default_file=Cargo.toml
[[ -f package.json ]] && default_file=package.json
file="${2:-${default_file}}"
[[ -f "${file}" ]] || {
    echo "release-check: ${file} not found" >&2
    exit 1
}

if [[ "${file}" == *.json ]]; then
    version="$(sed -n 's/^  "version": "\(.*\)",\{0,1\}$/\1/p' "${file}" | head -n 1)"
else
    version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "${file}" | head -n 1)"
fi
[[ -n "${version}" ]] || {
    echo "release-check: no static version in ${file}" >&2
    exit 1
}
tag="${1:-v${version}}"

if [[ "${tag}" != "v${version}" ]]; then
    echo "release-check: tag ${tag} does not equal v${version} from ${file}" >&2
    exit 1
fi
if [[ -n "$(git status --porcelain)" ]]; then
    echo "release-check: the working tree is not clean" >&2
    exit 1
fi
branch="$(git rev-parse --abbrev-ref HEAD)"
if [[ "${branch}" != main ]]; then
    echo "release-check: on ${branch}, release from main" >&2
    exit 1
fi
if git rev-parse -q --verify "refs/tags/${tag}" >/dev/null; then
    echo "release-check: tag ${tag} already exists" >&2
    exit 1
fi
echo "release-check: ok, ${tag} matches ${file}"
