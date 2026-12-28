# claude/fill-261228-adopt-dossier-0-8-0

Closes `B-261228-adopt-dossier-0-8-0` (HQ backlog).

## What changed

- The `dossier` hooks and the README's `dossier registry` command move from 0.7.0 to 0.8.0.
- Nothing else to adopt: no local code or workaround here is replaced by 0.8.0. The README `install` and `badges`
  blocks are not opted in; this README writes that text by hand.

## Tests

`dossier check --skip boundaries` of 0.8.0 and the gate (`just q-check`).
