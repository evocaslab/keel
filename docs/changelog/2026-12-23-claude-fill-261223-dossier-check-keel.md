# claude/fill-261223-dossier-check-keel

Closes `B-261223-dossier-check-keel` (HQ backlog): the full `dossier check` passes.

- README.md links its own files relatively, so every dossier part is within two links of it.
- crates.io now shows the generated `README.registry.md` (absolute links to the version's tag).
- The gate runs `dossier reachable` and `dossier registry`.
