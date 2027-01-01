---
id: D-270101-data-version-counters
status: accepted
date: 2027-01-01
reopen_when: an app that writes under REPEATABLE READ needs counters, or a second database is needed
---

# Data versions: a writer takes a free counter row, a reader never gets an older answer than its call

## Context

An app that answers "no changes" before the work needs a version that moves with every commit. Each app wrote its own
query. A hash over `xmin` and `ctid` scans the tables on every poll, so large tables need counters that the writing
transaction raises. And many pollers of one scope should not each run the query.

## Drivers

- a change is never hidden: not a late commit, not a person's own write, not after a restore
- writers do not pay with waiting or deadlocks for what readers save
- the app owns its database and migrations (the `library-owned-tables` practice); a small public API

## Considered options

How a writer picks its counter row:

| Option | Waits | Rows | Problem |
| --- | --- | --- | --- |
| one row for each scope | every writer of the scope, until the other commits | 1 | a queue; two transactions that write two scopes in opposite order deadlock |
| a fixed number, by `pg_backend_pid() % 16` | writers that share a row | up to 16 for each scope, however quiet | the same, less often, and so found later |
| **any row that is free (`FOR UPDATE SKIP LOCKED`), else a new one** (chosen) | none | about as many as writers at a time | none of the above; under `REPEATABLE READ` more serialization failures |

How pollers share a query:

| Option | Own write | Price |
| --- | --- | --- |
| keep the version for a short time | hidden for that time, unless each writer clears it on every instance | a stale time to choose |
| join the query that runs | hidden when the query began before the commit | none |
| **join the next query to begin** (chosen) | always seen | the caller waits for the running query and the next one |

How the SQL reaches the app: one migration file (`SCHEMA`) with the table and functions, as for `idempotency-postgres`,
and one call of `keel_data_version_watch` for each table in the app's own migration. Not chosen: making triggers from
Rust at start (the app owns its schema changes and their locks), and text made by a generator (each app would hold a
copy that a fix does not reach).

## Decision

As marked. The number of slots is therefore not a setting: it follows the writers. `DataVersion` is one type for the
computed and the counted way, so an app can change its mind without touching its routes. The text holds the start time
of the server, because a restore or a failover brings back counters, `xmin` and `ctid` with other data.

## Consequences

- Good: no wait, no deadlock, no stale time, no clearing; an upgrade of the functions reaches every watched table.
- Bad: a caller waits up to two queries and the named pause; each restart of the server, and each replica a client moves
  between, costs full answers; a `REPEATABLE READ` writer must retry more often.

## Confirmation

`tests/data_version.rs` on a real PostgreSQL; `scripts/quality/bench-data-version.sh` for the costs;
[data-version.md](../data-version.md) says which statements are tested.

## Sources

- PostgreSQL 18, `SELECT`, the locking clause and `SKIP LOCKED`: <https://www.postgresql.org/docs/18/sql-select.html>.
- PostgreSQL 18, `CREATE TRIGGER`, statement triggers and partitions: <https://www.postgresql.org/docs/18/sql-createtrigger.html>.
- PostgreSQL 18, logical replication, which triggers fire:
  <https://www.postgresql.org/docs/18/logical-replication-architecture.html>.
