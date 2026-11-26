# ARCHITECTURE.md stub and its check

HQ backlog item B-261028-template-architecture-stub; also the gate-guards landing (merged `feat/gate-guards`).

## Changed

- `ARCHITECTURE.md`: review date, empty context and container diagrams in the HQ palette, codemap and invariants.
- `scripts/docs/check_architecture.py` and the `architecture` gate stage (`just q-architecture`): review date,
  `accTitle`/`accDescr`, palette `classDef`s only, every flowchart box classed. A repo without the page passes.
- AGENTS.md: binding line to keep the page current, link to the HQ page.
- `q-integrity` skips the type-hatch checker and its test fixtures (they contain the marker text as data).
