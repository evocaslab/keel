# Machine setup helpers (scripts/setup/). New machine: `bash scripts/setup/setup-just.sh`, then `just setup-all`.

# Set up this machine: just + completion, project environment + git hooks, repo shortcut, then the check
[group('setup')]
setup-all: setup-just setup-hooks setup-shortcuts setup-check

# Report tools, logins, git setup, hooks and services (read-only; fails when a required item is missing)
[group('setup')]
setup-check:
    scripts/setup/setup-check.sh

# Install or upgrade `just` for this user (uv tool) plus shell completion for the shell you run it from (or the one named); without just: bash scripts/setup/setup-just.sh
[group('setup')]
[positional-arguments]
setup-just *shell:
    scripts/setup/setup-just.sh "$@"

# Sync the uv environment and install the prek git hooks (.pre-commit-config.yaml; markdownlint needs Node.js)
[group('setup')]
setup-hooks:
    scripts/setup/setup-hooks.sh

# Add a ~/<repo> link and a command named after the repo that runs these recipes from anywhere; optional other command name
[group('setup')]
[positional-arguments]
setup-shortcuts *cmd:
    scripts/setup/setup-shortcuts.sh "$@"

# Upgrade uv, every uv tool (just, ...) and the prek hook revisions (review and commit the config change)
[group('setup')]
setup-upgrade:
    scripts/setup/setup-upgrade.sh

# Move every uv pin (pyproject, uv-pre-commit hook, uv_build backends) to one version, upgrade this machine's uv, relock
[group('setup')]
[positional-arguments]
setup-uv-bump version:
    scripts/setup/uv-bump.sh "$@"
