# claude/data-versions

## Added

- Feature `data-version` (`src/data_version.rs`): `DataVersion`, `SharedReads`, the migration
  `20270101000001_keel_data_version.sql`, and the test helpers `assert_covers` and `assert_moves`. HQ item
  `B-270101-data-versions-at-scale`.
- [data-version.md](../data-version.md) with the measured costs and a table of what holds where, the decision
  [D-270101-data-version-counters](../decisions/D-270101-data-version-counters.md), and
  `scripts/quality/bench-data-version.sh`, which measures the costs again.

## Changed

- `scripts/quality/with-postgres.sh` starts the server with `wal_level=logical`, for the replication test.

## Tests

`tests/data_version.rs`, 24 tests on a real PostgreSQL. Tried once by hand, not in the gate: PostgreSQL 14, a streaming
replica and a failover to a copy that missed a write.
