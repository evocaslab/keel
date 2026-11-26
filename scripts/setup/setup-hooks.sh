#!/usr/bin/env bash
# Sync the project environment (prek is a dev dependency) and install the git hooks from .pre-commit-config.yaml.
# Usage: scripts/setup/setup-hooks.sh   (safe to rerun; --overwrite replaces hooks left by pre-commit)
# Needs uv. markdownlint (a hook) needs Node.js on PATH. Runs on Linux and macOS (bash 3.2).
set -euo pipefail

cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
uv sync --all-packages --all-groups
uv run prek --version
uv run prek install --overwrite
