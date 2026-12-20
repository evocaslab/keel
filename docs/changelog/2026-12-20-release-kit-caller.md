# claude/release-kit-caller: the release calls the shared reusable workflow

HQ backlog item B-261128-release-kit-reusable-workflows.

- `release.yml` calls `rust-lib-release.yml` of evocaslab/.github, pinned by commit SHA. Triggers, environment
  `crates-io`, the `PUBLISH_CRATES` condition and the release notes from `CHANGELOG.md` (now
  `scripts/release/notes.sh`) are unchanged.
- New: fmt, clippy, tests and `cargo package` run before anything is released; the GitHub release is created after the
  publish job, so a failed publish leaves no release.
- Tests: the verify commands and `notes.sh` ran locally. Skipped: no release run (only a pushed tag exercises it).
