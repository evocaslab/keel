//! A `keel::idempotency::Store` whose key commits in the same transaction as the work: the shape of a database store.
//!
//! `Database` stands for PostgreSQL: a `Transaction` stages its writes and applies all or none of them on `commit`.
//! `docs/idempotency.md` has the SQL of each method.

use std::collections::HashMap;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Router};
use keel::clock::{Clock, FixedClock};
use keel::idempotency::{
    self, Begin, Caller, Claim, Fingerprint, Idempotency, Key, Sealed, Store, StoreError,
    StoredResponse,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt as _;

const LEASE: Duration = Duration::minutes(10);

struct Row {
    token: u64,
    fingerprint: Fingerprint,
    leased_until: OffsetDateTime,
    /// Set by the transaction of the work.
    done: bool,
    answer: Option<StoredResponse>,
}

#[derive(Default)]
struct Tables {
    last_token: u64,
    keys: HashMap<Key, Row>,
    orders: Vec<String>,
}

#[derive(Clone)]
struct Database {
    tables: Arc<Mutex<Tables>>,
    clock: Arc<FixedClock>,
}

/// The app's transaction type; keel never sees it.
struct Transaction {
    database: Database,
    orders: Vec<String>,
    claims: Vec<Claim>,
}

impl Transaction {
    fn insert_order(&mut self, order: &str) {
        self.orders.push(order.to_owned());
    }

    /// All or nothing: a claim that no longer holds its key rolls the work back.
    fn commit(self) -> Result<(), StoreError> {
        let mut tables = self.database.tables();
        for claim in &self.claims {
            let row = tables.keys.get_mut(&claim.key);
            let Some(row) = row.filter(|row| row.token == claim.token) else {
                return Err(StoreError("the claim was lost".to_owned()));
            };
            row.done = true;
        }
        tables.orders.extend(self.orders);
        Ok(())
    }
}

impl Database {
    fn new() -> Self {
        Self {
            tables: Arc::default(),
            clock: Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH)),
        }
    }

    fn tables(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn transaction(&self) -> Transaction {
        Transaction {
            database: self.clone(),
            orders: Vec::new(),
            claims: Vec::new(),
        }
    }

    fn orders(&self) -> usize {
        self.tables().orders.len()
    }
}

struct DatabaseStore(Database);

impl DatabaseStore {
    /// The method of this store, not of the trait: mark the key as done inside the caller's transaction.
    fn done_in(transaction: &mut Transaction, claim: Claim) {
        transaction.claims.push(claim);
    }

    fn take(&self, key: &Key, fingerprint: Fingerprint) -> Result<Begin, StoreError> {
        let now = self.0.clock.now();
        let mut tables = self.0.tables();
        if let Some(row) = tables.keys.get(key) {
            if row.fingerprint != fingerprint {
                return Ok(Begin::Mismatch);
            }
            if let Some(answer) = &row.answer {
                return Ok(Begin::Replay(answer.clone()));
            }
            if row.done {
                return Ok(Begin::Sealed(Sealed::NotStored));
            }
            if row.leased_until > now {
                return Ok(Begin::InProgress);
            }
            // Not done after its lease: the work never committed, and its token stops it from now on.
        }
        tables.last_token += 1;
        let token = tables.last_token;
        tables.keys.insert(
            key.clone(),
            Row {
                token,
                fingerprint,
                leased_until: now + LEASE,
                done: false,
                answer: None,
            },
        );
        Ok(Begin::Started(token))
    }

    fn answer(&self, claim: &Claim, answer: Option<StoredResponse>) -> Result<(), StoreError> {
        let mut tables = self.0.tables();
        let row = tables.keys.get_mut(&claim.key);
        let row = row
            .filter(|row| row.token == claim.token)
            .ok_or_else(|| StoreError("the claim was lost".to_owned()))?;
        row.done = true;
        row.answer = answer;
        Ok(())
    }
}

impl Store for DatabaseStore {
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send {
        ready(self.take(key, fingerprint))
    }

    fn complete(
        &self,
        claim: &Claim,
        answer: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(self.answer(claim, answer))
    }

    fn release(&self, claim: &Claim) -> impl Future<Output = Result<(), StoreError>> + Send {
        let mut tables = self.0.tables();
        let free = tables
            .keys
            .get(&claim.key)
            .is_some_and(|row| row.token == claim.token && !row.done);
        if free {
            tables.keys.remove(&claim.key);
        }
        ready(Ok(()))
    }

    /// Nothing to do: a committed key is done, and the lease ends any other.
    fn seal(&self, _: &Claim, _: Sealed) {}
}

/// Creates an order and its key together. The body `late error` fails after the commit.
async fn create(
    State(database): State<Database>,
    Extension(claim): Extension<Claim>,
    body: Bytes,
) -> Response {
    let mut transaction = database.transaction();
    transaction.insert_order("order");
    DatabaseStore::done_in(&mut transaction, claim);
    if transaction.commit().is_err() || &body[..] == b"late error" {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (StatusCode::CREATED, "made").into_response()
}

async fn send(database: &Database, body: &'static str) -> (StatusCode, String) {
    let store = Arc::new(DatabaseStore(database.clone()));
    let app = Router::new()
        .route("/orders", post(create))
        .layer(from_fn_with_state(
            Idempotency::new(store),
            idempotency::apply,
        ))
        .with_state(database.clone());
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

fn key() -> Key {
    Key {
        caller: Caller::new("ann").expect("a caller"),
        method: Method::POST,
        path: "/orders".to_owned(),
        key: "k1".to_owned(),
    }
}

async fn begin(store: &DatabaseStore) -> Begin {
    let begun = store.begin(&key(), Fingerprint([0; 32])).await;
    begun.expect("begin")
}

async fn start(store: &DatabaseStore) -> Claim {
    let Begin::Started(token) = begin(store).await else {
        panic!("the key is not free");
    };
    Claim { key: key(), token }
}

#[tokio::test]
async fn a_repeat_gets_the_answer_through_the_layer() {
    let database = Database::new();
    for _ in 0..2 {
        let answer = send(&database, "a").await;
        assert_eq!(answer, (StatusCode::CREATED, "made".to_owned()));
    }
    assert_eq!(database.orders(), 1);
}

#[tokio::test]
async fn an_error_after_the_commit_does_not_run_the_work_twice() {
    let database = Database::new();
    let first = send(&database, "late error").await;
    assert_eq!(first.0, StatusCode::INTERNAL_SERVER_ERROR);
    let second = send(&database, "late error").await;
    assert_eq!(second.0, StatusCode::CONFLICT);
    assert!(second.1.contains("idempotency_not_stored"), "{}", second.1);
    assert_eq!(database.orders(), 1);
}

#[tokio::test]
async fn a_crash_after_the_commit_keeps_the_key_and_one_before_it_frees_the_key() {
    for committed in [true, false] {
        let database = Database::new();
        let store = DatabaseStore(database.clone());
        let mut transaction = database.transaction();
        transaction.insert_order("order");
        DatabaseStore::done_in(&mut transaction, start(&store).await);
        if committed {
            transaction.commit().expect("commit");
        }
        // The process ends here: nothing completes, releases or seals the key.
        database.clock.advance(LEASE);
        let next = begin(&store).await;
        if committed {
            assert!(matches!(next, Begin::Sealed(Sealed::NotStored)));
            assert_eq!(database.orders(), 1);
        } else {
            assert!(matches!(next, Begin::Started(_)));
            assert_eq!(database.orders(), 0);
        }
    }
}

#[tokio::test]
async fn a_run_past_its_lease_cannot_commit_or_touch_the_next_run() {
    let database = Database::new();
    let store = DatabaseStore(database.clone());
    let old = start(&store).await;
    let mut late = database.transaction();
    late.insert_order("late order");
    DatabaseStore::done_in(&mut late, old.clone());
    database.clock.advance(LEASE);
    start(&store).await;

    assert!(late.commit().is_err());
    assert_eq!(database.orders(), 0);
    assert!(store.complete(&old, None).await.is_err());
    store.release(&old).await.expect("no effect");
    assert!(matches!(begin(&store).await, Begin::InProgress));
}
