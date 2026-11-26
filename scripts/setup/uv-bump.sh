#!/usr/bin/env bash
# Move every uv pin of the repo to one version, then upgrade this machine's uv and relock.
# Pins: root pyproject `required-version` (CI follows it), the uv-pre-commit hook, and the uv_build backend
# of every workspace member.
# Usage: scripts/setup/uv-bump.sh <version, e.g. 0.13.5>   (other machines: `uv self update`; uv names the needed version)
# Runs on Linux and macOS (bash 3.2).
set -euo pipefail

version="${1:?usage: uv-bump.sh <version, e.g. 0.13.5>}"
[[ "${version}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Not a version: ${version}" >&2; exit 1; }
IFS=. read -r major minor _ <<<"${version}"
next_minor="${major}.$((minor + 1)).0"
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

# perl -pi behaves the same on Linux and macOS (unlike sed -i).
perl -pi -e "s/^required-version = \".*\"/required-version = \">=${version}\"/" pyproject.toml
perl -0pi -e "s/(astral-sh\/uv-pre-commit\n\s+rev: )\S+/\${1}${version}/" .pre-commit-config.yaml
for file in packages/*/pyproject.toml; do
    perl -pi -e "s/\"uv_build>=[^\"]*\"/\"uv_build>=${version},<${next_minor}\"/" "${file}"
done

uv self update "${version}"
uv lock
git status --short
