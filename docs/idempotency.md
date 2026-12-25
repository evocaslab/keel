# Idempotency keys (feature `idempotency`)

A client that does not learn the answer of a `POST` (a timeout, a dropped connection, a double click) sends it again.
With an `Idempotency-Key` header the repeat gets the first answer instead of creating a second thing. The behaviour
follows the IETF httpapi `Idempotency-Key` draft; the answers are in the
[module docs](../src/idempotency.rs).

## Do you need a key

| Case | Use |
| --- | --- |
| The thing has a natural identity the client already knows (an e-mail address, an order number from the caller) | a unique constraint; a repeat fails on it, and nothing else is needed |
| The client sets the id (`PUT /items/{id}`) | nothing: the request is idempotent by itself |
| Every `POST` makes a new row, and two equal requests may both be meant | a key: only the client knows whether this is a repeat |
| The effect is outside your database (a mail, a payment, a job) | a key, and pass a key on to the other system if it takes one |

A unique constraint is the stronger tool: it holds across restarts, instances and every code path. Prefer it when
it fits.

## Set it up

The order of the layers, from the outside in: **delivery, CSRF, authentication, idempotency, handler**. In axum the
layer added last runs first. The [module docs](../src/idempotency.rs) start with this set-up as a tested example.

```rust,ignore
let store = MemoryStore::new(time::Duration::hours(24), 2_000, Arc::new(SystemClock)).per_caller(50);
let keys = Idempotency::new(Arc::new(store)).response_max(16 * 1024).headers_max(4 * 1024);
let app = Router::new()
    .route("/api/orders", post(create_order))
    .route("/api/tokens", post(create_token).layer(from_fn(delivery::secret)))
    .layer(from_fn_with_state(keys.clone(), idempotency::apply))
    .layer(from_fn(authenticate)) // puts `Caller` into the request
    .layer(from_fn_with_state(CsrfGuard::new(), guard::csrf));
let app = delivery::apply(app);
```

What a wrong order does:

| Mistake | Effect |
| --- | --- |
| idempotency outside authentication | there is no `Caller`: every request with a key is 500 and does not run |
| idempotency outside CSRF | the 403 for a forged request is stored under the caller's key |
| idempotency outside `delivery::apply` | every answer is `no-store` by then: nothing is stored, a repeat gets 409 |

- The app decides who the caller is, with `Caller::new(id)` (a blank id is refused): a user id, a tenant and a user, an
  API client. Two callers that share a `Caller` share keys and can read each other's stored answers.
- A repeat is answered before the handler, so checks inside the handler do not run again. A caller who lost a right
  still gets the answer of their own earlier request.
- The key is scoped by caller, method and path. The query and the body are the fingerprint.
- Clients make a new key for each new intent (a UUID) and reuse it only to repeat that intent.

Test each route with `assert_twice_is_once`: it sends one request twice and fails when the second changes the thing you
count, or when the first changes nothing.

## When the caller leaves

A request with a key runs in a task of its own, to its end. A closed connection or a time limit outside the layer ends
the waiting, not the work; the repeat gets 409 `idempotency_in_progress`, and later the stored answer.

The other way was to let the work stop and keep the key as "outcome unknown". It is as safe, but a lost connection is
the very case a key is for, and then its repeat would never get an answer. That state is still used where the work did
stop or failed: a panic, a 408, a 5xx other than 503, and `run_max`. The repeat gets 409
`idempotency_outcome_unknown`; the client reads the current state, and uses a new key if the thing is not there.

What follows for the app:

- **Time limits**: a limit outside the layer does not stop the work. `run_max` (5 minutes unless set) does. A limit
  inside the layer must not answer 503: that says "nothing was done", and the repeat runs.
- **Concurrency limits**: a permit taken outside the layer is given back when the caller leaves, while the work goes on.
  `runs_max` (256 unless set) counts that work too; one request with a key more is 503 `idempotency_busy`, before the
  handler starts. Set it to what the database pool can carry.
- **Error answers**: a 500 keeps the key, because the handler may have committed before it failed. A 503, a 425 and a
  429 free it: answer them only when nothing was committed. A handler that knows that nothing was (the transaction was
  rolled back) can free the key after any answer: `(Extension(NothingDone), error).into_response()`. A commit that
  itself failed is not such a case: it may have taken effect. Do not set `NothingDone` in the `IntoResponse` of an error
  type: the same error can come after a commit, and then the repeat does the work twice.
- **A store that hangs**: taking the key may last 10 seconds (or `run_max`, when that is shorter). Then the answer is 503
  `idempotency_unavailable`, and the handler does not run.
- **Shutdown**: the server's graceful shutdown waits for connections, not for this work. After it, wait with
  `keel::shutdown::drain(keys.idle(), limit)`, and close the database pool only then. Work still running at the limit
  is lost with the process.
- **Request-scoped state**: extensions, and the tracing span the layer was called in, go with the work. Task-locals do
  not: set them inside the layer. A database transaction that a layer outside opened for the request ends with the
  caller; open it in the handler.

## What `MemoryStore` does not protect from

- **A restart or a deploy** (use `PostgresStore`): every key is forgotten, and a repeat runs again.
- **A second instance**: each process has its own keys.
- **A key that was forgotten to make room**: its repeat runs again. A caller over `per_caller` (a tenth of the store
  unless set) loses their own oldest answered key. In a full store the caller who holds the most keys loses theirs, so
  callers with few keys keep them. A key that runs or has an unknown outcome is never forgotten early: a caller whose
  whole share is such keys, or everybody when the whole store is, gets 503 for a new key until such a key expires.
  A dependency that fails for long fills the store this way, so mark failures that did nothing with `NothingDone` or 503.
- **A repeat after the lifetime**. A key with an unknown outcome has a shorter one, `unknown_lifetime` (1 hour unless
  set), so the store recovers after an outage. It must be longer than your clients go on repeating a request: a repeat
  after it runs again, and the work may already have been done.
- **A handler that answers 503, 425 or 429 after it committed**: see "Error answers" above. A unique constraint closes
  it.

Memory use is at most `max_entries` times (`response_max` + `headers_max` + the key, the path of at most 2 KiB and the
caller id, each kept twice). The defaults are 64 KiB and 8 KiB. The example above comes to about 40 MB of answers and
at most 10 MB of keys.

A client error is an answer too: a 403, 404 or 409 is replayed for the whole lifetime, also after its cause is
fixed. The client then sends the request with a new key.

## Not stored

An answer is passed on with `Idempotency-Stored: false`, and never stored, when it

- sets a cookie,
- says `Cache-Control: no-store`, which is what a route under `delivery::secret` does,
- comes from a route with `from_fn(idempotency::do_not_store)`, or carries `Extension(DoNotStore)`,
- has a body of unknown length (a stream), or is longer than `response_max` or `headers_max`.

The two marks hold inside and outside the layer. The key stays taken, so a repeat runs nothing and gets 409
`idempotency_not_stored`; the client reads the current state to learn what happened. A client that lost the answer
with a new token revokes that token and asks for another with a new key. The same status holds for an answer that is lost
after the handler returned: its body fails (500 with `Idempotency-Stored: false`), or the store cannot write.

A request body over `request_max` is refused with 413 and a path over 2 KiB with 414, before the handler runs.

## A PostgreSQL store (feature `idempotency-postgres`)

`idempotency::postgres::PostgresStore` keeps keys and answers in the app's database: they survive a restart, and every
instance sees them.

1. Copy the migration ([migrations/postgres](../migrations/postgres), also `postgres::SCHEMA`) into the app's
   migrations. It makes the table `keel_idempotency_key` and the sequence `keel_idempotency_token`.
2. `PostgresStore::new(pool, lifetime, Arc::new(SystemClock))`, then `Idempotency::new(Arc::new(store))`.
3. Call `store.purge()` on a timer (hourly is enough): it deletes the expired keys.

sqlx is built without TLS; an app whose database is reached over a network turns on one of sqlx's `tls-` features.

The rule that makes it stronger than memory: **the key is marked as done in the transaction that does the work**. Then
there is no moment where the thing exists and the key does not:

```rust,ignore
async fn create_order(State(pool): State<PgPool>, Extension(claim): Extension<Claim>, ...) -> Result<Response, AppError> {
    let mut tx = pool.begin().await?;
    insert_order(&mut tx, ...).await?;
    PostgresStore::done_in(&mut tx, &claim).await?; // the key is no longer held: an error, and the work rolls back
    tx.commit().await?;
    ...
}
```

| Setting | Use it when |
| --- | --- |
| nothing (the default) | some route has an effect elsewhere (a mail, a payment), or does not call `done_in`: a run that died keeps its key as "outcome unknown" |
| `commits_with_work()` | **every** route on this store calls `done_in` and does nothing outside that transaction: a run that did not commit is taken again when its lease is over, also after a 500 |
| `lease(..)` (10 minutes) | `run_max` is raised: the lease must stay longer than it |
| `unknown_lifetime(..)` (1 hour) | as in `MemoryStore`; it applies to a run that was stopped or failed, a run that ended with its process keeps the key for the whole lifetime |

What differs from `MemoryStore`:

- **No bound per caller**: one caller can fill the table with keys. Limit the request rate in front of the layer.
- **The clock is the app's**: instances must agree on the time to well within the lease.
- **The table holds stored answers**, so one person's data: include it in backups and privacy records, and delete a
  person's rows by `caller` when you delete the person.
- `seal` hands its write to a task; when that is lost, the end of the lease says the same.
