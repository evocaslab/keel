# claude/keel-due-chores-261223

## Changed

- `uv lock --upgrade` (transitive Python tooling packages only; no floor in `pyproject.toml` moved).
- Hook revisions: `uv-pre-commit` 0.13.16. `reuse-tool` stays pinned by commit. `shellcheck-py` stays at
  v0.11.0.1-1: v0.12.0.1 adds findings (SC2311, SC2337, SC2338) in shell scripts that needs their own change.
- The November changelog files are folded into `2026-11-archive.md`.
- Backlog review: keel's tasks live in HQ's backlog, which lists no open keel item. No maintainer question is open.

## Skipped

- The machine-wide part of `just setup-upgrade` (`uv self update`, `uv tool upgrade --all`): it changes tools other
  running sessions use.

## Tests

`just q-check`.
