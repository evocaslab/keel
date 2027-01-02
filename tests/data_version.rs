//! `data_version` against a real PostgreSQL: what moves a version, what does not, and what the shared read promises.
//!
//! `just q-test` starts the server (`scripts/quality/with-postgres.sh`); `KEEL_TEST_DATABASE_URL` names another one.
//! Each test has a database of its own.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use futures_util::FutureExt as _;
use keel::data_version::{DataVersion, Error, SCHEMA, SharedReads};
use keel::delivery::{Caller, VersionTag, View};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection, PgPool};

/// The app of these tests: items of tenants, and a table of kinds that all tenants share.
const APP: &str = "
    create table kind (id int primary key, name text not null);
    create table item (id int primary key, tenant int, kind int references kind on delete cascade, title text);
    create view item_view as select item.id, title, name from item join kind on kind.id = item.kind;
    create table unrelated (id int primary key);
    insert into kind values (1, 'book'), (2, 'pen');
    insert into item values (1, 10, 1, 'a'), (2, 10, 2, 'b'), (3, 20, 1, 'c');
    insert into unrelated values (1);
";
/// What the app writes in its own migration.
const WATCH: &str = "
    select keel_data_version_watch('items', 'item', 'tenant');
    select keel_data_version_watch('items', 'kind');
";
const COMPUTED: DataVersion = DataVersion::computed(&["item", "kind"]);
const COUNTED: DataVersion = DataVersion::counted("items");

fn tenant(id: i32) -> DataVersion {
    DataVersion::counted_for("items", &id.to_string())
}

struct Database {
    server: PgConnectOptions,
    name: String,
    pool: PgPool,
}

impl Database {
    /// With the app's tables, all watched.
    async fn new() -> Self {
        let database = Self::empty().await;
        database.run(SCHEMA).await;
        database.run(APP).await;
        database.run(WATCH).await;
        database
    }

    async fn empty() -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let url = std::env::var("KEEL_TEST_DATABASE_URL").expect(
            "KEEL_TEST_DATABASE_URL is not set: run `just q-test`, which starts a PostgreSQL in Docker",
        );
        let server: PgConnectOptions = url.parse().expect("a database URL");
        let name = format!(
            "v_{}_{}",
            std::process::id(),
            NUMBER.fetch_add(1, Ordering::Relaxed),
        );
        let mut admin = PgConnection::connect_with(&server)
            .await
            .expect("the server");
        execute(&mut admin, &format!("create database {name}")).await;
        // A writer that waits for another one fails its test; without a limit it would hang the run.
        let options = server
            .clone()
            .database(&name)
            .options([("lock_timeout", "10s")]);
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .connect_with(options)
            .await
            .expect("the database");
        Self { server, name, pool }
    }

    async fn run(&self, sql: &str) {
        let mut connection = self.pool.acquire().await.expect("a connection");
        execute(&mut connection, sql).await;
    }

    async fn read(&self, version: &DataVersion) -> String {
        let mut connection = self.pool.acquire().await.expect("a connection");
        version.read(&mut connection).await.expect("a version")
    }

    async fn number(&self, sql: &str) -> i64 {
        sqlx::query_scalar(AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await
            .expect("a number")
    }

    /// Waits until `sql` is true, for work of the server that says nothing when it is done.
    async fn until(&self, sql: &str) {
        let asked = Instant::now();
        while !sqlx::query_scalar::<_, bool>(AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await
            .expect("a condition")
        {
            assert!(asked.elapsed() < Duration::from_secs(20), "never: {sql}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// A server named by `KEEL_TEST_DATABASE_URL` outlives the run, so each test removes its database, also when it fails.
impl Drop for Database {
    fn drop(&mut self) {
        let server = self.server.clone();
        let sql = format!("drop database {} with (force)", self.name);
        // A thread of its own: a destructor cannot await, and the test's runtime is busy running it.
        let dropped = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime")
                .block_on(async {
                    let mut admin = PgConnection::connect_with(&server)
                        .await
                        .expect("the server");
                    execute(&mut admin, &sql).await;
                });
        })
        .join();
        assert!(
            std::thread::panicking() || dropped.is_ok(),
            "the test database {} was not dropped",
            self.name
        );
    }
}

async fn execute(connection: &mut PgConnection, sql: &str) {
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(connection)
        .await
        .unwrap_or_else(|cause| panic!("{sql}: {cause}"));
}

/// The message of the panic of `work`.
async fn panic_of(work: impl Future) -> String {
    let Err(panic) = std::panic::AssertUnwindSafe(work).catch_unwind().await else {
        panic!("it did not fail");
    };
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .expect("a text")
}

/// For both ways: each write moves the version at its commit, not before, and not when it is rolled back.
#[tokio::test]
async fn every_committed_write_moves_the_version_and_a_rollback_does_not() {
    let database = Database::new().await;
    for version in [COMPUTED, COUNTED, tenant(10)] {
        for write in [
            "insert into item values (4, 10, 1, 'd')",
            "update item set title = 'new' where id = 4",
            "update item set title = title where id = 4",
            "delete from item where id = 4",
            "insert into item values (1, 10, 1, 'x') on conflict (id) do update set title = excluded.title",
            "merge into item using (values (2)) as v (id) on item.id = v.id when matched then update set title = 'm'",
            "copy item (id, tenant, title) from program 'echo 5,10,e' with (format csv)",
            "delete from item where id = 5",
            // By the foreign key, in the other table.
            "insert into kind values (3, 'cup'); insert into item values (6, 10, 3, 'f')",
            "delete from kind where id = 3",
            "truncate item",
            "insert into item values (1, 10, 1, 'a'), (2, 10, 2, 'b'), (3, 20, 1, 'c')",
        ] {
            println!("{version:?}: {write}");
            version
                .assert_moves(&database.pool, async |connection| {
                    execute(connection, write).await;
                })
                .await;
        }
    }
}

/// A began first and commits last. `max(updated_at)` and a sequence miss A; this must not.
#[tokio::test]
async fn a_write_that_commits_late_moves_the_version() {
    let database = Database::new().await;
    for version in [COMPUTED, COUNTED, tenant(10)] {
        let mut early = database.pool.begin().await.expect("a transaction");
        execute(&mut early, "update item set title = 'late' where id = 1").await;
        database
            .run("update item set title = 'quick' where id = 2")
            .await;
        let between = database.read(&version).await;
        early.commit().await.expect("a commit");
        assert_ne!(between, database.read(&version).await, "{version:?}");
    }
}

#[tokio::test]
async fn an_unchanged_read_vacuum_and_other_tables_leave_the_version() {
    let database = Database::new().await;
    for version in [COMPUTED, COUNTED, tenant(10)] {
        let before = database.read(&version).await;
        database.run("vacuum (freeze, analyze)").await;
        database.run("update unrelated set id = 2").await;
        // The text must not depend on settings of the session.
        let mut other = database.pool.acquire().await.expect("a connection");
        execute(&mut other, "set time zone 'Asia/Tokyo'").await;
        execute(&mut other, "set extra_float_digits = 0").await;
        assert_eq!(before, version.read(&mut other).await.expect("a version"));
        other.close().await.expect("closed");
        assert_eq!(before, database.read(&version).await, "{version:?}");
    }
}

/// The scope comes from the rows: old and new part of a moved row, every part for a row without one.
#[tokio::test]
async fn a_write_moves_the_parts_of_its_rows_only() {
    let database = Database::new().await;
    for (write, ten, twenty) in [
        ("update item set title = 'x' where id = 1", true, false),
        ("update item set tenant = 20 where id = 1", true, true),
        ("update item set tenant = 10 where id = 1", true, true),
        ("update item set title = 'y'", true, true),
        ("update item set title = 'z' where id = 99", false, false),
        ("insert into item values (7, null, 1, 'all')", true, true),
        ("delete from item where id = 7", true, true),
        ("update kind set name = 'tome' where id = 1", true, true),
        ("delete from item where tenant = 20", false, true),
        ("truncate item", true, true),
    ] {
        let before = (
            database.read(&tenant(10)).await,
            database.read(&tenant(20)).await,
        );
        let all = database.read(&COUNTED).await;
        database.run(write).await;
        assert_eq!(
            ten,
            before.0 != database.read(&tenant(10)).await,
            "10: {write}"
        );
        assert_eq!(
            twenty,
            before.1 != database.read(&tenant(20)).await,
            "20: {write}"
        );
        assert_eq!(
            ten || twenty,
            all != database.read(&COUNTED).await,
            "all: {write}"
        );
    }
    // The same count, and still two texts: one person can belong to both.
    assert_ne!(
        database.read(&tenant(30)).await,
        database.read(&tenant(40)).await
    );
}

#[tokio::test]
async fn a_version_that_could_never_move_is_an_error() {
    let database = Database::new().await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    for wrong in [
        DataVersion::counted("itmes"),
        DataVersion::counted_for("itmes", "10"),
    ] {
        let found = wrong.read(&mut connection).await;
        assert!(
            matches!(found, Err(Error::NotWatched("itmes"))),
            "{found:?}"
        );
    }
    let found = DataVersion::computed(&[]).read(&mut connection).await;
    assert!(matches!(found, Err(Error::NoTables)), "{found:?}");
    let found = DataVersion::computed(&["nothing"])
        .read(&mut connection)
        .await;
    assert!(matches!(found, Err(Error::Database(_))), "{found:?}");
    // A part column whose values have more than one text, and one that is not there.
    for wrong in [
        "create table price (amount numeric); select keel_data_version_watch('prices', 'price', 'amount')",
        "select keel_data_version_watch('items', 'item', 'tenannt')",
        "select keel_data_version_touch('itmes')",
    ] {
        let refused = sqlx::raw_sql(wrong).execute(&mut *connection).await;
        assert!(refused.is_err(), "{wrong}");
    }
}

/// Two open transactions on the same sources, in opposite order: one shared counter row would block, then deadlock.
#[tokio::test]
async fn writers_do_not_wait_for_each_other() {
    let database = Database::new().await;
    database
        .run("create table note (id int); select keel_data_version_watch('notes', 'note')")
        .await;
    let notes = DataVersion::counted("notes");
    let before = (database.read(&COUNTED).await, database.read(&notes).await);
    let mut one = database.pool.begin().await.expect("a transaction");
    let mut two = database.pool.begin().await.expect("a transaction");
    for transaction in [&mut one, &mut two] {
        execute(transaction, "set local lock_timeout = '2s'").await;
    }
    execute(&mut one, "insert into kind values (11, 'one')").await;
    execute(&mut two, "insert into note values (2)").await;
    execute(&mut one, "insert into note values (1)").await;
    execute(&mut two, "insert into kind values (12, 'two')").await;
    one.commit().await.expect("a commit");
    let between = (database.read(&COUNTED).await, database.read(&notes).await);
    two.commit().await.expect("a commit");
    let after = (database.read(&COUNTED).await, database.read(&notes).await);
    assert!(before.0 != between.0 && before.1 != between.1);
    assert!(between.0 != after.0 && between.1 != after.1);
}

/// About as many counter rows as writers at a time, not one per write; and no count is lost. A few more are made
/// when a writer does not yet see the row that another one has just added.
#[tokio::test]
async fn parallel_writers_lose_no_count_and_few_rows_are_made() {
    let database = Database::new().await;
    let count = "select sum(n)::int8 from keel_data_version where source = 'items' and part = ''";
    let before = database.number(count).await;
    let writers = (0..10).map(|writer| {
        let pool = database.pool.clone();
        tokio::spawn(async move {
            let mut connection = pool.acquire().await.expect("a connection");
            for _ in 0..50 {
                execute(
                    &mut connection,
                    &format!("update kind set name = '{writer}' where id = 1"),
                )
                .await;
            }
        })
    });
    for writer in futures_util::future::join_all(writers).await {
        writer.expect("a writer");
    }
    assert_eq!(before + 500, database.number(count).await);
    let rows = database
        .number("select count(*) from keel_data_version where source = 'items' and part = ''")
        .await;
    assert!(rows <= 20, "{rows} counter rows for 10 writers");
}

/// Above READ COMMITTED a counter that another transaction moved since the snapshot fails the writer: it must retry.
#[tokio::test]
async fn repeatable_read_writers_can_get_a_serialization_failure() {
    let database = Database::new().await;
    let mut writer = database.pool.begin().await.expect("a transaction");
    execute(
        &mut writer,
        "set transaction isolation level repeatable read; select count(*) from kind",
    )
    .await;
    database
        .run("update kind set name = 'x' where id = 1")
        .await;
    let found = sqlx::query("update kind set name = 'y' where id = 2")
        .execute(&mut *writer)
        .await;
    let code = found
        .err()
        .and_then(|e| e.as_database_error()?.code().map(String::from));
    assert_eq!(code.as_deref(), Some("40001"));
}

#[tokio::test]
async fn partitions_are_covered_and_a_change_of_partitions_needs_a_touch() {
    let database = Database::new().await;
    database
        .run(
            "create table log (id int, tenant int, body text) partition by list (tenant);
             create table log_10 partition of log for values in (10);
             create table log_20 partition of log for values in (20);
             insert into log values (1, 10, 'a'), (1, 20, 'b');
             select keel_data_version_watch('logs', 'log', 'tenant')",
        )
        .await;
    let computed = DataVersion::computed(&["log"]);
    let counted = DataVersion::counted("logs");
    let ten = DataVersion::counted_for("logs", "10");
    for version in [&computed, &counted, &ten] {
        for write in [
            "insert into log values (2, 10, 'c')",
            "insert into log_10 values (3, 10, 'd')",
            "update log_10 set body = 'e' where id = 3",
            // The row moves to the other partition, and back.
            "update log set tenant = 20 where id = 3",
            "update log set tenant = 10 where id = 3",
            "delete from log_10 where id in (2, 3)",
            "truncate log_10",
            "insert into log values (1, 10, 'a')",
        ] {
            println!("{version:?}: {write}");
            version
                .assert_moves(&database.pool, async |connection| {
                    execute(connection, write).await;
                })
                .await;
        }
    }
    let twenty = DataVersion::counted_for("logs", "20");
    let before = database.read(&twenty).await;
    database.run("insert into log_10 values (9, 10, 'x')").await;
    assert_eq!(before, database.read(&twenty).await);

    // No trigger sees a partition come or go: the counters stay, the computed version moves.
    let before = (
        database.read(&computed).await,
        database.read(&counted).await,
    );
    database
        .run("alter table log detach partition log_10")
        .await;
    assert_ne!(before.0, database.read(&computed).await);
    assert_eq!(before.1, database.read(&counted).await);
    counted
        .assert_moves(&database.pool, async |connection| {
            execute(
                connection,
                "alter table log attach partition log_10 for values in (10);
                 select keel_data_version_touch('logs')",
            )
            .await;
        })
        .await;

    // A new partition has no triggers of its own until the table is watched again; the coverage test finds it.
    database
        .run("create table log_30 partition of log for values in (30)")
        .await;
    let answer = async |connection: &mut PgConnection| {
        execute(connection, "select count(*) from log").await;
    };
    let mut connection = database.pool.acquire().await.expect("a connection");
    let message = panic_of(counted.assert_covers(&mut connection, answer)).await;
    assert!(message.ends_with("does not cover: log_30"), "{message}");
    computed.assert_covers(&mut connection, answer).await;
    database
        .run("select keel_data_version_watch('logs', 'log', 'tenant')")
        .await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    counted.assert_covers(&mut connection, answer).await;
}

/// What the triggers do not see. Named in the docs, and here so that a change of it is noticed.
#[tokio::test]
async fn a_load_with_the_triggers_off_needs_a_touch() {
    let database = Database::new().await;
    let load =
        "set local session_replication_role = replica; update kind set name = name where id = 1";
    let before = (
        database.read(&COMPUTED).await,
        database.read(&COUNTED).await,
    );
    database.run(&format!("begin; {load}; commit")).await;
    assert_ne!(before.0, database.read(&COMPUTED).await);
    assert_eq!(before.1, database.read(&COUNTED).await);
    for version in [COUNTED, tenant(10)] {
        version
            .assert_moves(&database.pool, async |connection| {
                execute(connection, load).await;
                execute(connection, "select keel_data_version_touch('items')").await;
            })
            .await;
    }
}

/// Rows that only change their place, and rows that a refresh replaces.
#[tokio::test]
async fn a_rewrite_moves_the_computed_version_and_a_refresh_does_too() {
    let database = Database::new().await;
    database.run("delete from item where id = 1").await;
    let before = (
        database.read(&COMPUTED).await,
        database.read(&COUNTED).await,
    );
    // A snapshot that is still open (autovacuum's analyze, say) makes `vacuum full` keep the deleted row, and then
    // the rows after it stay in their places. So rewrite until they have moved.
    let asked = Instant::now();
    while before.0 == database.read(&COMPUTED).await {
        assert!(
            asked.elapsed() < Duration::from_secs(20),
            "no rewrite moved the version"
        );
        database.run("vacuum full item").await;
    }
    assert_eq!(before.1, database.read(&COUNTED).await);

    database
        .run("create materialized view titles as select title from item")
        .await;
    DataVersion::computed(&["titles"])
        .assert_moves(&database.pool, async |connection| {
            execute(connection, "refresh materialized view titles").await;
        })
        .await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    let message = panic_of(COUNTED.assert_covers(&mut connection, async |connection| {
        execute(connection, "select * from titles").await;
    }))
    .await;
    assert!(message.ends_with("does not cover: titles"), "{message}");
}

/// The counters come back as they were in the dump, with other rows than the client saw at that count.
#[tokio::test]
async fn a_dropped_and_restored_counter_table_gives_other_versions() {
    let database = Database::new().await;
    let before = database.read(&COUNTED).await;
    database
        .run(
            "create table saved as table keel_data_version;
             drop table keel_data_version;
             alter table saved rename to keel_data_version",
        )
        .await;
    assert_ne!(before, database.read(&COUNTED).await);
}

/// Two databases of one server. The worker that applies changes fires no statement trigger.
#[tokio::test]
async fn a_logical_replica_moves_the_computed_version_and_the_published_counters() {
    let source = Database::new().await;
    // Nothing is watched here: the first copy of a table does fire the triggers, and its counters would meet the
    // published ones.
    let replica = Database::empty().await;
    replica.run(SCHEMA).await;
    replica.run(APP).await;
    replica.run("truncate item, kind").await;
    source
        .run("create publication p for table item, kind, keel_data_version")
        .await;
    // Within one server the slot has to be made first, by another session.
    source
        .run(&format!(
            "select pg_create_logical_replication_slot('{}', 'pgoutput')",
            source.name
        ))
        .await;
    let port = source.number("select current_setting('port')::int8").await;
    replica
        .run(&format!(
            "create subscription s connection 'host=127.0.0.1 port={port} user=postgres password=test dbname={0}' \
             publication p with (create_slot = false, slot_name = '{0}')",
            source.name
        ))
        .await;
    replica
        .until(
            "select count(*) = 3 and bool_and(srsubstate in ('r', 's')) from pg_subscription_rel",
        )
        .await;

    let before = (replica.read(&COMPUTED).await, replica.read(&COUNTED).await);
    source
        .run("update kind set name = 'sent' where id = 1")
        .await;
    replica
        .until("select exists (select from kind where name = 'sent')")
        .await;
    assert_ne!(before.0, replica.read(&COMPUTED).await);
    assert_ne!(before.1, replica.read(&COUNTED).await);

    // Without the counters in the publication the change stays hidden.
    source
        .run("alter publication p drop table keel_data_version")
        .await;
    let before = (replica.read(&COMPUTED).await, replica.read(&COUNTED).await);
    source
        .run("update kind set name = 'again' where id = 1")
        .await;
    replica
        .until("select exists (select from kind where name = 'again')")
        .await;
    assert_ne!(before.0, replica.read(&COMPUTED).await);
    assert_eq!(before.1, replica.read(&COUNTED).await);

    // A database with a slot cannot be dropped.
    replica.run("drop subscription s").await;
}

#[tokio::test]
async fn the_coverage_test_finds_a_table_that_is_not_in_the_version() {
    let database = Database::new().await;
    database
        .run(
            "create function kinds() returns bigint language sql as 'select count(*) from kind';
             create table empty (id int)",
        )
        .await;
    let only_items = DataVersion::computed(&["item"]);
    let mut connection = database.pool.acquire().await.expect("a connection");
    for reads_kind in [
        "select * from item join kind on kind.id = item.kind",
        // Never scanned, as no row has this id yet: only the lock tells.
        "select case when id = 99 then (select name from kind limit 1) end from item",
        "select * from item join kind on kind.id = item.kind where item.id = 99",
        "select * from item where exists (select from kind where id = -item.id)",
        "select * from item_view",
        "select title, kinds() from item",
        // The locks are gone with the savepoint; the scans are still counted.
        "savepoint s; select * from kind; rollback to s",
    ] {
        let message = panic_of(
            only_items.assert_covers(&mut connection, async |connection| {
                execute(connection, reads_kind).await;
            }),
        )
        .await;
        assert!(
            message.ends_with("does not cover: kind"),
            "{reads_kind}: {message}"
        );
        for version in [COMPUTED, COUNTED, tenant(10)] {
            version
                .assert_covers(&mut connection, async |connection| {
                    execute(connection, reads_kind).await;
                })
                .await;
        }
    }
}

/// The triggers in the database count, not what somebody believes to be watched.
#[tokio::test]
async fn the_coverage_test_finds_a_missing_or_disabled_trigger() {
    let database = Database::new().await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    let answer = async |connection: &mut PgConnection| {
        execute(connection, "select * from item_view").await;
    };
    COUNTED.assert_covers(&mut connection, answer).await;
    for broken in [
        "alter table kind disable trigger keel_version_items_update",
        "drop trigger keel_version_items_truncate on kind",
    ] {
        database.run(broken).await;
        let message = panic_of(COUNTED.assert_covers(&mut connection, answer)).await;
        assert!(
            message.ends_with("does not cover: kind"),
            "{broken}: {message}"
        );
        database
            .run("select keel_data_version_watch('items', 'kind'); alter table kind enable trigger all")
            .await;
        COUNTED.assert_covers(&mut connection, answer).await;
    }
}

#[tokio::test]
async fn the_coverage_test_does_not_pass_without_proof() {
    let database = Database::new().await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    let message = panic_of(COMPUTED.assert_covers(&mut connection, async |_| ())).await;
    assert_eq!(message, "the answer read no table");

    let mut connection = database.pool.acquire().await.expect("a connection");
    let message = panic_of(COMPUTED.assert_covers(&mut connection, async |connection| {
        execute(
            connection,
            "select * from unrelated; commit; begin; select * from item",
        )
        .await;
    }))
    .await;
    assert!(message.contains("ended the transaction"), "{message}");
}

#[tokio::test]
async fn the_coverage_test_fails_when_only_the_version_table_is_read() {
    let database = Database::new().await;
    let mut connection = database.pool.acquire().await.expect("a connection");
    let message = panic_of(COUNTED.assert_covers(&mut connection, async |connection| {
        execute(connection, "select * from keel_data_version").await;
    }))
    .await;
    assert_eq!(message, "the answer read no table");

    let message = panic_of(COUNTED.assert_covers(&mut connection, async |connection| {
        drop(COUNTED.read(connection).await.expect("a version"));
    }))
    .await;
    assert_eq!(message, "the answer read no table");
}

#[tokio::test]
async fn the_coverage_test_fails_when_the_transaction_already_touched_a_table() {
    let database = Database::new().await;
    let only_items = DataVersion::computed(&["item"]);
    let mut transaction = database.pool.begin().await.expect("a transaction");
    execute(&mut transaction, "select * from kind").await;
    let message = panic_of(
        only_items.assert_covers(&mut transaction, async |connection| {
            execute(
                connection,
                "select * from item join kind on kind.id = item.kind where item.id = 99",
            )
            .await;
        }),
    )
    .await;
    assert!(message.contains("already in a transaction"), "{message}");
    transaction.rollback().await.expect("rollback");
}

#[tokio::test]
async fn the_write_test_finds_a_write_that_the_version_misses() {
    let database = Database::new().await;
    let message = panic_of(DataVersion::computed(&["item"]).assert_moves(
        &database.pool,
        async |connection| {
            execute(connection, "update kind set name = 'x'").await;
        },
    ))
    .await;
    assert!(message.contains("the write stayed hidden"), "{message}");
}

/// A version whose query takes a while and then answers from its start, as a large table does.
static SLOW: DataVersion = DataVersion::computed(&[
    "(select item.tableoid, item.ctid, item.xmin from item, pg_sleep(0.5)) as slow",
]);

/// A plain "join the query that runs" would hand out the version from before the write.
#[tokio::test]
async fn a_shared_read_never_answers_from_before_the_call() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::ZERO);
    let before = database.read(&SLOW).await;
    let running = tokio::spawn({
        let shared = shared.clone();
        async move { shared.read(&SLOW).await.expect("a version") }
    });
    database
        .until("select exists (select from pg_stat_activity where wait_event = 'PgSleep' and datname = current_database())")
        .await;
    database
        .run("update item set title = 'mine' where id = 1")
        .await;
    let mine = shared.read(&SLOW).await.expect("a version");
    assert_eq!(
        *running.await.expect("a read"),
        *before,
        "the first read did not begin before the write, so this proves nothing"
    );
    assert_ne!(*mine, *before, "my own write is hidden");
}

/// Writers that ask right after their commit, among many pollers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_among_many_pollers_sees_each_own_write() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::from_millis(5));
    let pollers: Vec<_> = (0..100)
        .map(|_| {
            let shared = shared.clone();
            tokio::spawn(async move {
                loop {
                    shared.read(&COUNTED).await.expect("a version");
                }
            })
        })
        .collect();
    for _ in 0..100 {
        let before = shared.read(&COUNTED).await.expect("a version");
        database
            .run("update kind set name = name where id = 1")
            .await;
        assert_ne!(before, shared.read(&COUNTED).await.expect("a version"));
    }
    for poller in pollers {
        poller.abort();
    }
}

#[tokio::test]
async fn many_callers_share_one_query() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::ZERO);
    let kinds = DataVersion::computed(&["kind"]);
    let all = futures_util::future::join_all((0..500).map(|_| shared.read(&kinds))).await;
    let first = all[0].as_ref().expect("a version");
    assert!(
        all.iter()
            .all(|one| one.as_ref().is_ok_and(|one| one == first))
    );
    // A session hands in its counts when it ends.
    let scans = "select seq_scan from pg_stat_user_tables where relname = 'kind'";
    let options = database.server.clone().database(&database.name);
    database.pool.close().await;
    let mut connection = PgConnection::connect_with(&options).await.expect("connect");
    let after: i64 = sqlx::query_scalar(scans)
        .fetch_one(&mut connection)
        .await
        .expect("a count");
    // The checks of the foreign key and the set-up scan it too: compare with one direct read.
    drop(DataVersion::computed(&["kind"]).read(&mut connection).await);
    execute(&mut connection, "select pg_stat_force_next_flush()").await;
    let one_more: i64 = sqlx::query_scalar(scans)
        .fetch_one(&mut connection)
        .await
        .expect("a count");
    assert_eq!(one_more, after + 1, "a read is one scan");
    assert!(after < 5, "{after} scans for 500 callers");
}

#[tokio::test]
async fn queries_keep_their_distance_and_a_lone_caller_does_not_wait() {
    let database = Database::new().await;
    let every = Duration::from_secs(1);
    let shared = SharedReads::new(database.pool.clone(), every);
    let began = Instant::now();
    shared.read(&COUNTED).await.expect("a version");
    assert!(began.elapsed() < every, "the first caller waited");
    shared.read(&COUNTED).await.expect("a version");
    assert!(began.elapsed() >= every, "the second query came too early");
    // Another version has a distance of its own.
    let began = Instant::now();
    shared.read(&tenant(10)).await.expect("a version");
    assert!(began.elapsed() < every);
}

/// The one that runs the query leaves, as when a browser closes the connection.
#[tokio::test]
async fn a_caller_that_leaves_stops_nobody() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::ZERO);
    let first = tokio::spawn({
        let shared = shared.clone();
        async move { shared.read(&SLOW).await }
    });
    let others = tokio::spawn({
        let shared = shared.clone();
        async move { futures_util::future::join_all((0..20).map(|_| shared.read(&SLOW))).await }
    });
    database
        .until("select exists (select from pg_stat_activity where wait_event = 'PgSleep' and datname = current_database())")
        .await;
    first.abort();
    for other in others.await.expect("the others") {
        other.expect("a version");
    }
}

#[tokio::test]
async fn a_failed_query_fails_for_all_who_share_it_and_not_for_later_ones() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::ZERO);
    let later = DataVersion::computed(&["later"]);
    for found in futures_util::future::join_all((0..50).map(|_| shared.read(&later))).await {
        assert!(matches!(found, Err(Error::Database(_))), "{found:?}");
    }
    database.run("create table later (id int)").await;
    shared.read(&later).await.expect("a version");
}

/// The whole way: version, tag, `304`.
#[tokio::test]
async fn an_unchanged_answer_is_304_and_its_rows_are_not_read() {
    let database = Database::new().await;
    let shared = SharedReads::new(database.pool.clone(), Duration::ZERO);
    let uri = Uri::from_static("/items?page=1");
    let ask = async |known: Option<HeaderValue>| {
        let mut headers = HeaderMap::new();
        headers.extend(known.map(|tag| (header::IF_NONE_MATCH, tag)));
        let view = View {
            uri: &uri,
            permissions: "member",
            language: "en",
            build: "1",
            schema: "1",
        };
        let version = shared.read(&tenant(10)).await.expect("a version");
        let caller = Caller::signed_in("ann").expect("a caller");
        VersionTag::of_view(caller, &view, &[&version])
            .or_read(&headers, async || Ok::<_, std::convert::Infallible>("rows"))
            .await
            .expect("an answer")
    };
    let first = ask(None).await;
    let tag = first.headers()[header::ETAG].clone();
    assert_eq!(
        ask(Some(tag.clone())).await.status(),
        StatusCode::NOT_MODIFIED
    );
    database
        .run("update item set title = 'theirs' where tenant = 20")
        .await;
    assert_eq!(
        ask(Some(tag.clone())).await.status(),
        StatusCode::NOT_MODIFIED
    );
    database
        .run("update item set title = 'mine' where tenant = 10")
        .await;
    assert_eq!(ask(Some(tag)).await.status(), StatusCode::OK);
}
