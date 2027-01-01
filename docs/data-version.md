# Data versions (`keel::data_version`, feature `data-version`)

A page that polls mostly finds nothing new. A **version** is a short text that is another one after every committed
write, so the service can say "no changes" (`304`) after one small query, before it reads and writes out the answer.
This part makes that text from PostgreSQL, for small and for large tables.

```rust,ignore
// Once, in the app's state. At most one query in 100 ms for each version, for all pollers together.
let versions = SharedReads::new(pool.clone(), Duration::from_millis(100));

static ITEMS: DataVersion = DataVersion::computed(&["item", "item_note"]);

async fn items(/* ... */) -> Result<Response, AppError> {
    let version = versions.read(&ITEMS).await?; // before the rows
    VersionTag::of_view(caller, &view, &[&version])
        .or_read(&headers, async || read_items(&pool).await)
        .await
}
```

## Which way

| Rows in the tables of the answer | Use | In the app's migrations |
| --- | --- | --- |
| up to about 10,000 | `DataVersion::computed(&["item", "item_note"])` | nothing |
| more, or polled very often | `DataVersion::counted("items")` | `SCHEMA`, and one call for each table |
| more, and each tenant reads its own rows | `DataVersion::counted_for("items", tenant)` | the same, with the tenant's column |

**Computed** hashes the place and the transaction number (`ctid`, `xmin`) of every row of the tables. It reads them all
each time. Writers pay nothing.

**Counted** adds up a few counter rows. Triggers raise them in the transaction that writes, so the count and the data
commit together.

### Set up the counters

1. Copy [the migration](../migrations/postgres/20270101000001_keel_data_version.sql) (also `data_version::SCHEMA`) into
   the app's migrations. It makes the table `keel_data_version` and its functions. It needs PostgreSQL 14.
2. In a migration of the app, name each table that the answer reads:

   ```sql
   select keel_data_version_watch('items', 'item', 'tenant_id');
   select keel_data_version_watch('items', 'item_kind'); -- no tenant: a write here moves every tenant's version
   ```

3. Give the role that writes `select, insert, update` on `keel_data_version`. Without it the write fails.

`'items'` is the **source**: a name for the tables of one version. The third argument is the **part**: the column
whose value says to which slice of the source a row belongs. A write moves the parts of the rows it touches; a row that
changes its tenant moves both, a row without one moves all. `TRUNCATE` names no rows, so it moves all parts.

The part column is an integer, a `uuid`, a `text` or a `varchar`; other types are refused, because one value can have
two spellings. `counted_for` takes the text that PostgreSQL has for the value. **Another spelling of the same id (a UUID
in upper case) finds no counter and never sees a change.** Watching asks for a lock that stops writes to the table for
a moment.

To stop: `drop trigger keel_version_items_insert on item`, and the same for `_update`, `_delete` and `_truncate`.
Never delete rows of `keel_data_version`: a version is their sum, and an old one could come back.

**Upgrades.** A release that changes the functions ships one more migration file with `create or replace function`. The
triggers call the function by its name in one place, so the tables are not watched again unless the release says so.

### How many counter rows

Not a setting. A writer takes any counter row that no other open transaction holds, and makes a new one when it finds none. So there are about as many rows as there were writers at a time, one for a quiet tenant, and

- a writer never waits for another one at the counters, however long that one stays open;
- two transactions that write several sources in different orders do not deadlock at the counters.

Under `REPEATABLE READ` and `SERIALIZABLE` a write fails with a serialization error (40001) when another transaction
moved the same counter since the snapshot. Such an app retries already; with counters it retries more often. Measure
before you use them there.

## Many pollers

`SharedReads::read` gives a version from a query that **began after the call**. Everybody who waits for the same version
at that time shares it.

- **What it adds is waiting, not age.** A caller waits until the running query is done and the pause (`every`, counted
  from its start) is over, and then for its own query: with 100 ms and a query of 2 ms, about 102 ms at most. A lone
  caller does not wait.
- **A person always sees their own write.** Their next read starts after their commit, so its query sees it. That holds
  for a write on another instance, in another tab or in `psql`, and nothing has to be cleared after a write.
- **The load does not grow with the pollers**: for each version and each process, at most one query at a time and one in
  each `every`.
- A failed query fails for all who shared it. A caller that leaves stops nobody. A query that hangs holds up
  the callers of that version: set a `statement_timeout`.
- Do not hold a connection of the pool while you wait: the query needs one.

## Rules for the caller

- **Read the version before the rows, from the same server.** A write in between costs one more full answer. In the
  other order the new version names the old rows, and the change is hidden until the next one.
- **Name every table.** A table that is missing hides its writes; the test below finds it.
- **Add what is not in the tables** as one more text in `of_view`: the date, a file, a setting.
- Compare versions only for equality.

## Tests for the app

```rust,ignore
// Fails when the answer reads a table that the version does not cover.
ITEMS.assert_covers(&mut connection, async |connection| read_items(connection).await).await;

// Fails when this write does not move the version at its commit, or moves it when it is rolled back.
ITEMS.assert_moves(&pool, async |connection| add_note(connection, "x").await).await;
```

`assert_covers` has no list to keep. It runs the answer in a transaction and asks PostgreSQL what was read: the locks
that a statement takes on every table it names, kept to the end of the transaction, and the counts of scans. So it finds
a table behind a view, in a function, and one that the plan never came to because the test data had no row. What is
covered it takes from the list of `computed`, or from the triggers that are in the database (a disabled or a missing one
counts as not covered).

It cannot see what does not run: a query behind a filter that the test does not use, a branch of a function that was not
taken, a function called for no row, and work on another connection. Call it for each shape of the answer. An answer that
takes its own connection from a pool has to be tested one level below, where it is given one.

## What it costs

Measured on 2027-01-01 with [bench-data-version.sh](../scripts/quality/bench-data-version.sh): PostgreSQL 18, 4 CPUs,
rows of about 300 bytes, on a machine that did other work too. The data was in memory and each commit waited 2 ms, in
place of a disk, so compare the lines with each other and measure the absolute numbers on your own disk.

| Read one version | Median of 21 |
| --- | --- |
| computed, 5,000 rows | 2.4 ms |
| computed, 100,000 rows | 25 ms |
| computed, 1,000,000 rows | 165 ms |
| counted, 1 counter row for the part and 1 for all parts | 0.12 ms |
| counted, 16 and 16 | 0.15 ms |

Writers that each update a random row of 1,000,000, one row in a transaction; updates a second, the median of seven runs
of 4 seconds (lowest and highest):

| Counters | 1 writer | 16 writers | Counter rows for a part, at most |
| --- | --- | --- | --- |
| none, as with `computed` | 423 (410 to 428) | 6,591 (6,361 to 6,673) | |
| forced to one row: keel's function without `skip locked` | 392 (379 to 399) | 402 (393 to 414) | 1 |
| as keel makes them | 392 (379 to 402) | 6,178 (6,127 to 6,324) | 17 with 16 writers |
| as keel makes them, 50 parts | 364 (346 to 377) | 5,849 (5,734 to 5,913) | 5 with 16 writers |

So the counters cost 16 writers about 6 % of their updates, and 11 % with parts. One row for all would cost 94 %: its
writers go one at a time, each for as long as a commit takes.

## What holds where

**Tested** means a test in [tests/data_version.rs](../tests/data_version.rs), on PostgreSQL 18. **By hand** means tried
once on 2027-01-01, on 14 and 18. **Docs** means that the PostgreSQL manual says so and nobody tried it here.

| Case | Computed | Counted | How we know |
| --- | --- | --- | --- |
| insert, update, same-value update, delete, `ON CONFLICT`, `MERGE`, cascade of a foreign key | moves | moves | tested |
| `TRUNCATE`, `COPY` | moves | moves, `TRUNCATE` for every part | tested |
| rollback, `VACUUM (FREEZE)` | stays | stays | tested |
| a commit that comes late | moves | moves | tested |
| partitions: writes to the parent or to a partition, a row that changes its partition | moves | moves | tested |
| a partition attached or detached | moves | **stays: call `keel_data_version_touch`** | tested; dropped: docs |
| a new partition | moves | **watch the table again**, for writes that name the partition | tested |
| a load with the triggers off (`session_replication_role`, `pg_restore --disable-triggers`) | moves | **stays: call `keel_data_version_touch`** | the setting: tested; `pg_restore`: docs |
| `VACUUM FULL`, `CLUSTER` | can move with no change, which costs one full answer | stays | `VACUUM FULL`: tested; `CLUSTER`: docs |
| a refreshed materialized view | moves | has no triggers: use `computed` | tested |
| a streaming replica | follows, with texts of its own | follows, with texts of its own | by hand |
| a logical replica (subscriber) | moves | **only when `keel_data_version` is published in the same publication, and nothing is watched there** | tested |
| restore of a server, failover, point-in-time recovery: the same counters and transaction numbers with other data | another text, from the start time of the server | the same | failover to a copy that missed a write: by hand; the others follow from the restart |
| one dropped and restored `keel_data_version` | does not apply | another text | tested |
| restore of single tables into a running server | moves | moves when the triggers fire, else `touch` | docs |

`select keel_data_version_touch('items')` moves the version of every part. Call it in the transaction of the change.

Not covered:

- **Replicas behind one address.** Each server has its own texts, so a client that moves between them gets full answers.
  And a version from one server with rows from a slower one hides a change: read both from the same server.
- **A crash that loses commits** (`synchronous_commit = off`, `fsync = off`) without a restart of the main server
  process: numbers that a client saw can come back with other data.
- **Foreign tables** in either way, and **inheritance without partitions** with counters: watch each table by itself.
  `assert_covers` names a table that was read and has no triggers.
- **Row-level security**: `computed` sees the rows that the role of the connection sees. Read the rows as the same role.
- Other databases. `ctid` and `xmin` exist only in PostgreSQL.
- A hash can in theory be the same for two states of the tables; the chance is about one in 2^64 for each change.

Why it is built this way: [the decision](decisions/D-270101-data-version-counters.md).
