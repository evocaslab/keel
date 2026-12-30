# claude/drop-copied-scripts

Part of `B-261223-drop-copied-scripts-keel` (HQ backlog).

## What changed

- Deleted the copied HQ scripts nothing needs: session launch (`scripts/claude/`), `backlog.py` with its hook,
  `questions.sh` and `actions.sh`.
- Recipe names stay: `cc-*` and the backlog ones print `n/a`; questions and actions call `gh` directly.
- Kept: `scripts/docs/chores.py`, called by `just docs-chores` with `docs/CHORES.md`.

## Tests

The CI gate; no crate code changed.
