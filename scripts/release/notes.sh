#!/usr/bin/env bash
# Release notes: print the CHANGELOG.md section of a tag, plus a compare link to the previous version tag.
# Usage: scripts/release/notes.sh <tag> [<changelog>]
#   <tag>        e.g. v1.2.3; the section heading is "## [1.2.3]" or "## 1.2.3", with or without a link or date
#   <changelog>  default: CHANGELOG.md
# Fails when the section is missing or empty. The compare link needs GITHUB_REPOSITORY and the tags in the clone.
set -euo pipefail

usage() {
    sed -n '3,6s/^# \{0,1\}//p' "${0}" >&2
    exit 2
}

[[ "${1:-}" == -h || "${1:-}" == --help || -z "${1:-}" ]] && usage

tag="${1}"
changelog="${2:-CHANGELOG.md}"

notes="$(awk -v ver="${tag#v}" '
    /^## / {
        if (in_section) exit
        line = $0
        sub(/^## /, "", line)
        sub(/[[:space:](].*$/, "", line)
        if (line == ver || line == "[" ver "]") in_section = 1
        next
    }
    in_section && /^\[[^]]+\]:[[:space:]]/ { exit }
    in_section && /^[[:space:]]*$/ {
        if (started) blanks = blanks "\n"
        next
    }
    in_section {
        printf "%s%s\n", blanks, $0
        blanks = ""
        started = 1
    }
' "${changelog}")"

if [[ -z "${notes}" ]]; then
    echo "release-notes: ${changelog} has no non-empty section for ${tag#v}" >&2
    exit 1
fi
printf '%s\n' "${notes}"

if [[ -n "${GITHUB_REPOSITORY:-}" ]] && git rev-parse -q --verify "refs/tags/${tag}" >/dev/null; then
    previous="$(git tag --merged "${tag}" --list 'v*' --sort=-v:refname | grep -vxF "${tag}" | head -n 1 || true)"
    if [[ -n "${previous}" ]]; then
        printf '\nFull Changelog: https://github.com/%s/compare/%s...%s\n' "${GITHUB_REPOSITORY}" "${previous}" "${tag}"
    fi
fi
