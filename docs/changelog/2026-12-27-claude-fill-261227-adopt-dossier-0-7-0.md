# claude/fill-261227-adopt-dossier-0-7-0

Closes `B-261227-adopt-dossier-0-7-0` (HQ backlog).

## What changed

- The `dossier` hooks and the README's `dossier registry` command move from 0.5.0 to 0.7.0.
- Nothing else to adopt: no local code or workaround here is replaced by 0.6.0 or 0.7.0. The new README blocks
  (`readme:` in `dossier.yaml`) are not opted in; this README's install and command text is written by hand.

## Tests

`dossier check --skip boundaries` of 0.7.0 (0 fail, 0 unknown) and the gate (`just q-check`).
