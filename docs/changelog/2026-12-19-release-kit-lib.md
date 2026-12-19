# claude/release-kit-lib: the release calls the shared reusable workflow

HQ backlog item B-261128-release-kit-reusable-workflows.

- `release.yml` calls `rust-lib-release.yml` of evocaslab/.github, pinned by commit SHA. Triggers, environment
  `crates-io` and the `PUBLISH_CRATES` condition are unchanged.
- New: fmt, clippy, tests and `cargo package` run before anything is released; the GitHub release is created after the
  publish job, so a failed publish leaves no release.
- Tests: the verify commands ran locally and passed. Skipped: no release run (only a pushed tag exercises it).
