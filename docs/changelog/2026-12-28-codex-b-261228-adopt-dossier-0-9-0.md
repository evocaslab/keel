# codex-b-261228-adopt-dossier-0-9-0

Closes `B-261228-adopt-dossier-0-9-0` (HQ backlog).

## What changed

Updated the three Dossier hooks and the registry README command from 0.8.2 to 0.9.0.
The first hook install now compiles the Rust CLI. Keel uses only the CLI, so the removal
of the Python API requires no code changes.

## Tests

The existing hooks check reachability, the registry README and the generated badges.
The caller runs the hooks and gate outside the offline sandbox.
