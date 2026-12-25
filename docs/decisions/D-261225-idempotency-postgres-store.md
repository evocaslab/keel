---
id: D-261225-idempotency-postgres-store
status: accepted
date: 2026-12-25
reopen_when: a second database is needed, an app cannot use sqlx, or a caller fills the table in practice
---

# `PostgresStore`: the handler marks the key in its own transaction

## Context

`Store::begin` takes a key before the handler runs and `complete` keeps the answer after it. A crash between the
handler's commit and `complete` must not let a repeat do the work twice, and keel must not own the app's transaction.

## Drivers

- the key and the thing it protects commit together, or neither does
- `Store` stays free of database types
- the app owns its database and migrations (the `library-owned-tables` practice)

## Considered options

| Option | Fits the drivers | Cost | Hard to undo |
| --- | --- | --- | --- |
| **the store's own `done_in(&mut PgConnection, &Claim)`, called by the handler** (chosen) | all | one call per route | no |
| a transaction type on the `Store` trait | no: database types in the trait | every store and handler | yes: a public trait |
| the layer opens the transaction and puts it into the request | no: keel owns the transaction, which ends with the caller | a shared, locked transaction | yes |
| no transaction: only the lease | no: a crash leaves the outcome unknown | none | no |

## Decision

The handler takes the `Claim` from the request's extensions and calls `PostgresStore::done_in` in its transaction; no
row matched is an error, so the work rolls back. `commits_with_work` says that every route does so.

Also decided:

- sqlx, behind the feature `idempotency-postgres`, without a TLS backend (the app picks it).
- The row is found by a SHA-256 of caller, method, path and key: a 2 KiB path would not fit a btree entry as it is.
- Times come from the injected `Clock`, as in `MemoryStore`, so tests need no waiting. Instances must agree on time.
- No bound per caller: it would need a count on every `begin`. The app limits the request rate.

## Consequences

- Good: keys survive a restart and are shared by instances; a committed request is never run again within its
  lifetime.
- Bad: keel's tests need a PostgreSQL (Docker); an app has a table to migrate, purge and back up.

## Confirmation

`tests/idempotency_postgres.rs`, on a real PostgreSQL in the gate: the behaviour of `MemoryStore` that applies to a
database (not its bounds), a restart between the two calls, a crash before and after the commit.

## Sources

- IETF httpapi, the `Idempotency-Key` HTTP header field (draft),
  <https://datatracker.ietf.org/doc/draft-ietf-httpapi-idempotency-key-header/>.
- PostgreSQL, `INSERT ... ON CONFLICT`, <https://www.postgresql.org/docs/18/sql-insert.html>.
