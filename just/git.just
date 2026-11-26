# Git housekeeping for agent branches and worktrees.

# Delete agent branches merged into origin/main (local + origin; skips main and worktree branches); --dry-run to preview
[group('git')]
[positional-arguments]
git-cleanup *args:
    scripts/git/cleanup-branches.sh "$@"
