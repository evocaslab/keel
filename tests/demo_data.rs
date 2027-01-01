//! Session-local tables on the throwaway server provided by `just q-test`.

use keel::demo_data::{Origin, Registry, RemoveError, stable_id};
use sqlx::{Connection, PgConnection};

const TABLES: &[&str] = &["children", "parents"];

async fn database() -> PgConnection {
    let url = std::env::var("KEEL_TEST_DATABASE_URL").expect("run just q-test");
    let mut db = PgConnection::connect(&url).await.expect("connect");
    sqlx::raw_sql(
        "CREATE TEMP TABLE parents (id text PRIMARY KEY, origin text);
         CREATE TEMP TABLE children (
             id text PRIMARY KEY, origin text, parent text REFERENCES parents ON DELETE CASCADE
         );
         INSERT INTO parents VALUES ('existing', NULL), ('second', 'other');",
    )
    .execute(&mut db)
    .await
    .expect("fixtures");
    db
}

async fn seed(db: &mut PgConnection) {
    let sets = Registry::new([("tour", "first"), ("other", "second")]).expect("unique sets");
    let (origin, key) = sets.get("tour").expect("known set");
    let name = origin.as_sql().expect("demo");
    let id = stable_id(name, key);
    sqlx::query("INSERT INTO parents VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(&id)
        .bind(name)
        .execute(&mut *db)
        .await
        .expect("parent");
    sqlx::query("INSERT INTO children VALUES ($1, $2, $1) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(name)
        .execute(db)
        .await
        .expect("child");
}

#[tokio::test]
async fn repeated_seed_and_removal_leave_other_rows_alone() {
    let mut db = database().await;
    seed(&mut db).await;
    seed(&mut db).await;
    let report = keel::demo_data::remove(&mut db, "tour", TABLES)
        .await
        .expect("remove");
    assert_eq!(report.len(), 2);
    for row in &report {
        assert_eq!(row.before.demo, 1);
        assert_eq!(row.after.demo, 0);
        assert_eq!(row.before.real, row.after.real);
    }
    assert_eq!(report[1].before.real, 1);
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM parents ORDER BY id")
        .fetch_all(&mut db)
        .await
        .expect("survivors");
    assert_eq!(ids, ["existing", "second"]);
}

#[tokio::test]
async fn cascade_into_real_rows_rolls_back_even_the_first_delete() {
    let mut db = database().await;
    seed(&mut db).await;
    sqlx::query("INSERT INTO children VALUES ('real', $1, $2)")
        .bind(Origin::Real.as_sql())
        .bind(stable_id("tour", "first"))
        .execute(&mut db)
        .await
        .expect("real child");
    let error = keel::demo_data::remove(&mut db, "tour", TABLES)
        .await
        .expect_err("cascade");
    let RemoveError::UnsafeCounts(row) = error else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(row.table, "children");
    assert_eq!((row.before.real, row.after.real), (1, 0));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM children")
        .fetch_one(&mut db)
        .await
        .expect("rolled back");
    assert_eq!(count, 2);
}

#[tokio::test]
async fn invalid_set_and_table_names_return_invalid_input() {
    let mut db = database().await;
    seed(&mut db).await;
    let long = "a".repeat(64);
    let long_table = [long.as_str()];
    let cases: [(&str, &[&str]); 9] = [
        ("", TABLES),
        ("   ", TABLES),
        ("a\0b", TABLES),
        ("tour", &[]),
        ("tour", &[""]),
        ("tour", &["a\"b"]),
        ("tour", &["public.parents"]),
        ("tour", &["a\0b"]),
        ("tour", &long_table),
    ];
    for (set, tables) in cases {
        let error = keel::demo_data::remove(&mut db, set, tables)
            .await
            .expect_err("invalid input");
        assert!(matches!(error, RemoveError::InvalidInput), "{error}");
    }
    let parents: i64 = sqlx::query_scalar("SELECT count(*) FROM parents")
        .fetch_one(&mut db)
        .await
        .expect("parents");
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM children")
        .fetch_one(&mut db)
        .await
        .expect("children");
    assert_eq!((parents, children), (3, 1));
}

/// Read from a second connection: using the first one again would send a queued rollback.
#[tokio::test]
async fn a_refused_table_name_leaves_no_table_locked() {
    let mut db = database().await;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut db)
        .await
        .expect("pid");
    let error = keel::demo_data::remove(&mut db, "tour", &["parents", "a\"b"])
        .await
        .expect_err("invalid input");
    assert!(matches!(error, RemoveError::InvalidInput), "{error}");
    let url = std::env::var("KEEL_TEST_DATABASE_URL").expect("run just q-test");
    let mut observer = PgConnection::connect(&url).await.expect("connect");
    let locks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks WHERE pid = $1 AND mode = 'ShareRowExclusiveLock'",
    )
    .bind(pid)
    .fetch_one(&mut observer)
    .await
    .expect("locks");
    assert_eq!(locks, 0);
}

#[tokio::test]
async fn a_restrict_link_from_a_real_row_is_a_database_error_and_removes_nothing() {
    let mut db = database().await;
    seed(&mut db).await;
    sqlx::raw_sql("CREATE TEMP TABLE links (parent text REFERENCES parents ON DELETE RESTRICT)")
        .execute(&mut db)
        .await
        .expect("links");
    sqlx::query("INSERT INTO links VALUES ($1)")
        .bind(stable_id("tour", "first"))
        .execute(&mut db)
        .await
        .expect("real link");
    let error = keel::demo_data::remove(&mut db, "tour", TABLES)
        .await
        .expect_err("restrict");
    assert!(matches!(error, RemoveError::Database(_)), "{error}");
    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM parents), (SELECT count(*) FROM children)")
            .fetch_one(&mut db)
            .await
            .expect("rolled back");
    assert_eq!(counts, (3, 1));
}

/// A deferred trigger would run at `COMMIT`, after the counts: `remove` makes it run before them.
#[tokio::test]
async fn a_deferred_trigger_that_deletes_a_real_row_rolls_back() {
    let mut db = database().await;
    seed(&mut db).await;
    sqlx::raw_sql(
        "CREATE FUNCTION pg_temp.take_existing() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN DELETE FROM parents WHERE id = 'existing'; RETURN NULL; END $$;
         CREATE CONSTRAINT TRIGGER take_existing AFTER DELETE ON parents
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (OLD.origin = 'tour')
         EXECUTE FUNCTION pg_temp.take_existing();",
    )
    .execute(&mut db)
    .await
    .expect("trigger");
    let error = keel::demo_data::remove(&mut db, "tour", TABLES)
        .await
        .expect_err("deferred delete");
    let RemoveError::UnsafeCounts(row) = error else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(row.table, "parents");
    assert_eq!((row.before.real, row.after.real), (1, 0));
    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM parents), (SELECT count(*) FROM children)")
            .fetch_one(&mut db)
            .await
            .expect("rolled back");
    assert_eq!(counts, (3, 1));
}
