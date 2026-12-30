//! `PostgresStore` against a real PostgreSQL: the behaviour of `MemoryStore`, plus what only a database store gives.
//!
//! `just q-test` starts the server (`scripts/quality/with-postgres.sh`); `KEEL_TEST_DATABASE_URL` names another one.
//! Each test has a database of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Router};
use keel::clock::FixedClock;
use keel::idempotency::postgres::{PostgresStore, SCHEMA};
use keel::idempotency::{
    self, Begin, Caller, Claim, Fingerprint, Idempotency, Key, Sealed, Store, StoredResponse,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt as _;

const LIFETIME: Duration = Duration::hours(24);
const LEASE: Duration = Duration::minutes(10);
const UNKNOWN: Duration = Duration::hours(1);
const PRINT: Fingerprint = Fingerprint([0; 32]);

/// One test's database, and the clock of its stores.
struct Database {
    server: PgConnectOptions,
    name: String,
    options: PgConnectOptions,
    pool: PgPool,
    clock: Arc<FixedClock>,
}

impl Database {
    async fn new() -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let url = std::env::var("KEEL_TEST_DATABASE_URL").expect(
            "KEEL_TEST_DATABASE_URL is not set: run `just q-test`, which starts a PostgreSQL in Docker",
        );
        let server: PgConnectOptions = url.parse().expect("a database URL");
        let admin = connect(server.clone()).await;
        let name = format!(
            "t_{}_{}_{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos(),
            NUMBER.fetch_add(1, Ordering::Relaxed),
        );
        sqlx::query(AssertSqlSafe(format!("create database {name}")))
            .execute(&admin)
            .await
            .expect("create the database");
        admin.close().await;
        let options = server.clone().database(&name);
        let pool = connect(options.clone()).await;
        sqlx::raw_sql(SCHEMA)
            .execute(&pool)
            .await
            .expect("the migration");
        sqlx::raw_sql("create table orders (id bigserial primary key)")
            .execute(&pool)
            .await
            .expect("the app's table");
        Self {
            server,
            name,
            options,
            pool,
            clock: Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH)),
        }
    }

    fn store(&self) -> PostgresStore {
        PostgresStore::new(self.pool.clone(), LIFETIME, self.clock.clone()).lease(LEASE)
    }

    async fn orders(&self) -> i64 {
        sqlx::query_scalar("select count(*) from orders")
            .fetch_one(&self.pool)
            .await
            .expect("count")
    }
}

/// A server named by `KEEL_TEST_DATABASE_URL` outlives the run, so each test removes its database, also when it fails.
impl Drop for Database {
    fn drop(&mut self) {
        let server = self.server.clone();
        let sql = format!("drop database {} with (force)", self.name);
        // A thread of its own: a destructor cannot await, and the test's runtime is busy running it.
        let dropped = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async {
                let admin = connect(server).await;
                let dropped = sqlx::query(AssertSqlSafe(sql)).execute(&admin).await;
                admin.close().await;
                dropped.map(drop)
            })
        })
        .join();
        assert!(
            std::thread::panicking() || matches!(dropped, Ok(Ok(()))),
            "the test database {} was not dropped",
            self.name
        );
    }
}

async fn connect(options: PgConnectOptions) -> PgPool {
    PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .expect("connect to the test server")
}

fn key(name: &str) -> Key {
    Key {
        caller: Caller::new("ann").expect("a caller"),
        method: Method::POST,
        path: "/orders".to_owned(),
        key: name.to_owned(),
    }
}

async fn begin(store: &PostgresStore, key: &Key) -> Begin {
    store.begin(key, PRINT).await.expect("begin")
}

async fn start(store: &PostgresStore, key: &Key) -> Claim {
    let found = begin(store, key).await;
    let Begin::Started(token) = found else {
        panic!("the key is not free: {found:?}");
    };
    Claim {
        key: key.clone(),
        token,
    }
}

fn answer() -> StoredResponse {
    let mut headers = HeaderMap::new();
    headers.append("x-two", HeaderValue::from_static("a"));
    headers.append("x-two", HeaderValue::from_static("b"));
    headers.append(
        "x-bytes",
        HeaderValue::from_bytes(b"\xff").expect("an opaque value"),
    );
    StoredResponse {
        status: StatusCode::CREATED,
        headers,
        body: Bytes::from_static(b"made\0\xff"),
    }
}

/// `seal` writes in a task of its own: ask until the run no longer counts as running.
async fn sealed(store: &PostgresStore, key: &Key) -> Sealed {
    let ask = async {
        loop {
            match begin(store, key).await {
                Begin::InProgress => tokio::task::yield_now().await,
                Begin::Sealed(why) => return why,
                other => panic!("not sealed: {other:?}"),
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), ask)
        .await
        .expect("sealed in time")
}

#[tokio::test]
async fn an_answer_survives_a_restart_whole() {
    let database = Database::new().await;
    let first = database.store();
    let claim = start(&first, &key("k1")).await;
    assert!(matches!(begin(&first, &key("k1")).await, Begin::InProgress));
    first.complete(&claim, Some(answer())).await.expect("kept");
    database.pool.close().await;

    let pool = connect(database.options.clone()).await;
    let second = PostgresStore::new(pool, LIFETIME, database.clock.clone());
    let Begin::Replay(replayed) = begin(&second, &key("k1")).await else {
        panic!("the answer is gone");
    };
    assert_eq!(replayed.status, StatusCode::CREATED);
    assert_eq!(replayed.headers, answer().headers);
    assert_eq!(replayed.body, answer().body);
}

#[tokio::test]
async fn one_key_is_taken_once_and_belongs_to_one_request() {
    let database = Database::new().await;
    let store = database.store();
    let shared = key("k1");
    let (one, two) = tokio::join!(store.begin(&shared, PRINT), store.begin(&shared, PRINT));
    let found = [one.expect("begin"), two.expect("begin")];
    let started = found
        .iter()
        .filter(|begin| matches!(begin, Begin::Started(_)))
        .count();
    assert_eq!(started, 1, "{found:?}");
    assert!(
        found.iter().any(|begin| matches!(begin, Begin::InProgress)),
        "{found:?}"
    );

    let other = store.begin(&shared, Fingerprint([1; 32])).await;
    assert!(matches!(other, Ok(Begin::Mismatch)), "{other:?}");
    let mut elsewhere = shared.clone();
    elsewhere.caller = Caller::new("bob").expect("a caller");
    start(&store, &elsewhere).await;
    // Longer than a btree index takes as it is.
    let mut long = shared.clone();
    long.path = "/long".repeat(600);
    start(&store, &long).await;
}

#[tokio::test]
async fn a_released_key_is_free_and_an_answer_without_a_body_stays_taken() {
    let database = Database::new().await;
    let store = database.store();
    let claim = start(&store, &key("k1")).await;
    store.release(&claim).await.expect("released");
    let claim = start(&store, &key("k1")).await;
    store.complete(&claim, None).await.expect("kept");
    store.release(&claim).await.expect("no effect");
    assert!(matches!(
        begin(&store, &key("k1")).await,
        Begin::Sealed(Sealed::NotStored)
    ));
}

#[tokio::test]
async fn a_sealed_key_keeps_its_reason_and_an_unknown_one_its_shorter_lifetime() {
    let database = Database::new().await;
    let store = database.store().unknown_lifetime(UNKNOWN);
    let unknown = start(&store, &key("unknown")).await;
    store.seal(&unknown, Sealed::Unknown);
    let not_stored = start(&store, &key("not-stored")).await;
    store.seal(&not_stored, Sealed::NotStored);
    assert_eq!(sealed(&store, &key("unknown")).await, Sealed::Unknown);
    assert_eq!(sealed(&store, &key("not-stored")).await, Sealed::NotStored);
    assert!(store.complete(&unknown, Some(answer())).await.is_err());

    database.clock.advance(UNKNOWN);
    start(&store, &key("unknown")).await;
    assert!(matches!(
        begin(&store, &key("not-stored")).await,
        Begin::Sealed(Sealed::NotStored)
    ));
}

#[tokio::test]
async fn a_run_past_its_lease_is_unknown_until_its_lifetime_ends() {
    let database = Database::new().await;
    let store = database.store();
    start(&store, &key("k1")).await;
    database.clock.advance(LEASE);
    assert!(matches!(
        begin(&store, &key("k1")).await,
        Begin::Sealed(Sealed::Unknown)
    ));
    database.clock.advance(LIFETIME);
    start(&store, &key("k1")).await;
}

#[tokio::test]
async fn the_lifetime_of_an_answer_starts_when_the_run_ends() {
    let database = Database::new().await;
    let store = database.store();
    let claim = start(&store, &key("k1")).await;
    database.clock.advance(Duration::hours(1));
    store.complete(&claim, Some(answer())).await.expect("kept");
    database.clock.advance(LIFETIME - Duration::minutes(1));
    assert!(matches!(begin(&store, &key("k1")).await, Begin::Replay(_)));
    database.clock.advance(Duration::minutes(1));
    start(&store, &key("k1")).await;
}

#[tokio::test]
async fn purge_deletes_the_expired_keys_only() {
    let database = Database::new().await;
    let store = database.store();
    start(&store, &key("old")).await;
    database.clock.advance(Duration::hours(1));
    start(&store, &key("new")).await;
    database.clock.advance(LIFETIME - Duration::hours(1));
    assert_eq!(store.purge().await.expect("purge"), 1);
    assert_eq!(store.purge().await.expect("purge"), 0);
}

/// An order and its key in one transaction; `false` when nothing was committed.
async fn order(pool: &PgPool, claim: &Claim, commit: bool) -> bool {
    let mut transaction = pool.begin().await.expect("begin");
    sqlx::query("insert into orders default values")
        .execute(&mut *transaction)
        .await
        .expect("insert");
    if PostgresStore::done_in(&mut transaction, claim)
        .await
        .is_err()
        || !commit
    {
        transaction.rollback().await.expect("roll back");
        return false;
    }
    transaction.commit().await.expect("commit");
    true
}

#[tokio::test]
async fn a_crash_after_the_commit_keeps_the_key_and_one_before_it_frees_the_key() {
    let database = Database::new().await;
    let store = database.store().commits_with_work();
    let done = start(&store, &key("done")).await;
    assert!(order(&database.pool, &done, true).await);
    let lost = start(&store, &key("lost")).await;
    assert!(!order(&database.pool, &lost, false).await);
    // The process ends here: nothing completes, releases or seals either key.
    database.clock.advance(LEASE);
    assert!(matches!(
        begin(&store, &key("done")).await,
        Begin::Sealed(Sealed::NotStored)
    ));
    start(&store, &key("lost")).await;
    assert_eq!(database.orders().await, 1);
}

#[tokio::test]
async fn a_run_past_its_lease_cannot_commit_or_touch_the_next_run() {
    let database = Database::new().await;
    let store = database.store().commits_with_work();
    let old = start(&store, &key("k1")).await;
    database.clock.advance(LEASE);
    start(&store, &key("k1")).await;

    assert!(!order(&database.pool, &old, true).await);
    assert_eq!(database.orders().await, 0);
    assert!(store.complete(&old, None).await.is_err());
    store.release(&old).await.expect("no effect");
    assert!(matches!(begin(&store, &key("k1")).await, Begin::InProgress));
}

#[derive(Clone)]
struct App(PgPool);

/// Creates an order and its key together. The body `late error` fails after the commit.
async fn create(
    State(App(pool)): State<App>,
    Extension(claim): Extension<Claim>,
    body: Bytes,
) -> Response {
    if !order(&pool, &claim, true).await || &body[..] == b"late error" {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (StatusCode::CREATED, "made").into_response()
}

/// One request through the layer, to a new app and store each time: nothing is kept in the process.
async fn send(database: &Database, body: &'static str) -> (StatusCode, String) {
    let store = Arc::new(database.store().commits_with_work());
    let app = Router::new()
        .route("/orders", post(create))
        .layer(from_fn_with_state(
            Idempotency::new(store),
            idempotency::apply,
        ))
        .with_state(App(database.pool.clone()));
    let mut request = Request::post("/orders")
        .header("idempotency-key", "k1")
        .body(Body::from(body))
        .expect("request");
    request
        .extensions_mut()
        .insert(Caller::new("ann").expect("a caller"));
    let Ok(response) = app.oneshot(request).await;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn a_repeat_gets_the_answer_through_the_layer() {
    let database = Database::new().await;
    for _ in 0..2 {
        let answer = send(&database, "a").await;
        assert_eq!(answer, (StatusCode::CREATED, "made".to_owned()));
    }
    let other = send(&database, "b").await;
    assert_eq!(other.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(database.orders().await, 1);
}

#[tokio::test]
async fn an_error_after_the_commit_does_not_run_the_work_twice() {
    let database = Database::new().await;
    let first = send(&database, "late error").await;
    assert_eq!(first.0, StatusCode::INTERNAL_SERVER_ERROR);
    let second = send(&database, "late error").await;
    assert_eq!(second.0, StatusCode::CONFLICT);
    assert!(second.1.contains("idempotency_not_stored"), "{}", second.1);
    assert_eq!(database.orders().await, 1);
}
