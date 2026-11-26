#!/usr/bin/env bash
# Upgrade uv itself, every uv tool (just, ...) and the prek hook revisions.
# Usage: scripts/setup/setup-upgrade.sh   (hook revisions change .pre-commit-config.yaml: review and commit it)
# Python dependencies are not touched here: see docs/CHORES.md. Runs on Linux and macOS (bash 3.2).
set -euo pipefail

cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
# Only a standalone uv (the install script) can update itself; a package-manager uv says so and we go on.
uv self update || echo "uv self update unavailable; upgrade uv with the tool that installed it" >&2
uv tool upgrade --all
uv run prek autoupdate
git diff --stat -- .pre-commit-config.yaml
