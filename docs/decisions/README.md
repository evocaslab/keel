# Decisions

Decisions that are costly to reverse or easy to forget the reason for. One file per decision:
`D-YYMMDD-<slug>.md` with front matter (`id`, `status`: proposed, accepted, superseded by `<id>`; `date`,
`reopen_when`), then `Context`, `Drivers`, `Considered options`, `Decision`, `Consequences`, `Confirmation` and
`Sources`.

A decision is never edited away: a later one supersedes it and says so.

- [D-261130-prefixed-package-name](D-261130-prefixed-package-name.md): package `evocaslab-keel`, import name `keel`.
- [D-261223-blob-store](D-261223-blob-store.md): the blob store is a keel feature, S3 behind a second one.
- [D-261225-idempotency-postgres-store](D-261225-idempotency-postgres-store.md): the handler marks the key in its own
  transaction (`PostgresStore::done_in`).
