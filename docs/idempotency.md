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
stop: a panic, a 408 or 504 from a time limit inside the layer, and `run_max`. The repeat gets 409
`idempotency_outcome_unknown`; the client reads the current state, and uses a new key if the thing is not there.

What follows for the app:

- **Time limits**: a limit outside the layer does not stop the work. `run_max` (5 minutes unless set) does. A limit
  inside the layer must answer 408 or 504; another 5xx says "nothing was done", and the repeat runs.
- **Error answers**: a 5xx other than 504, a 425 and a 429 free the key. Answer them only when nothing was committed. When a
  commit itself fails and it is not known whether it took effect, answer 504.
- **Shutdown**: the server's graceful shutdown waits for connections, not for this work. After it, wait with
  `keel::shutdown::drain(keys.idle(), limit)`, and close the database pool only then. Work still running at the limit
  is lost with the process.
- **Request-scoped state**: extensions, and the tracing span the layer was called in, go with the work. Task-locals do
  not: set them inside the layer. A database transaction that a layer outside opened for the request ends with the
  caller; open it in the handler.

## What `MemoryStore` does not protect from

- **A restart or a deploy**: every key is forgotten, and a repeat runs again.
- **A second instance**: each process has its own keys.
- **A busy caller, for themselves**: over `per_caller` (a tenth of the store unless set), or in a full store, their own
  oldest answered key is forgotten early. Keys of others are never touched: a caller with nothing to forget gets 503
  for a new key until there is room.
- **A repeat after the lifetime**.
- **A handler that answers 5xx after it committed**: see "Error answers" above. A unique constraint closes it.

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

## A PostgreSQL store (not built yet)

It needs a migration in each app, so it is not part of this module. [tests/idempotency_store.rs](../tests/idempotency_store.rs)
is the same store on a small stand-in database, with the tests such a store must pass.

The rule that makes it stronger than memory: **the key is marked as done in the transaction that does the work**. Then
there is no moment where the thing exists and the key does not. keel's part is only the `Claim` (the key and a token) in
the request's extensions; the transaction type stays in the store's own method:

```rust,ignore
async fn create_order(State(pool): State<PgPool>, Extension(claim): Extension<Claim>, ...) -> Result<Response, AppError> {
    let mut tx = pool.begin().await?;
    insert_order(&mut tx, ...).await?;
    PgStore::done_in(&mut tx, &claim).await?; // no row matched: an error, and the work rolls back
    tx.commit().await?;
    ...
}
```

```sql
create sequence idempotency_token;
create table idempotency_key (
    caller       text        not null,
    method       text        not null,
    path         text        not null,
    key          text        not null,
    token        bigint      not null,
    fingerprint  bytea       not null,
    leased_until timestamptz not null,
    done         boolean     not null default false,
    status       smallint,           -- null: no answer stored
    headers      bytea,
    body         bytea,
    created_at   timestamptz not null default now(),
    primary key (caller, method, path, key)
);

-- begin, committed at once: a row came back means Started; otherwise read the row to say which other answer it is.
insert into idempotency_key (caller, method, path, key, token, fingerprint, leased_until)
values ($1, $2, $3, $4, nextval('idempotency_token'), $5, now() + $6)
on conflict (caller, method, path, key) do update
    set token = excluded.token, leased_until = excluded.leased_until
    where not idempotency_key.done and idempotency_key.leased_until <= now()
        and idempotency_key.fingerprint = excluded.fingerprint
returning token;

-- done_in, in the transaction of the work: exactly one row, or roll back.
update idempotency_key set done = true where (caller, method, path, key) = ($1, $2, $3, $4) and token = $5;

-- complete: one row, or an error.
update idempotency_key set done = true, status = $6, headers = $7, body = $8
where (caller, method, path, key) = ($1, $2, $3, $4) and token = $5;

-- release.
delete from idempotency_key where (caller, method, path, key) = ($1, $2, $3, $4) and token = $5 and not done;
```

`seal` has nothing to do there: a committed key is done, and the lease ends any other. The lease must be longer than
`run_max`. Taking a key again after its lease is right only when every route on that store calls `done_in`. For a
route whose effect is elsewhere (a mail, a payment), such a key must become `Sealed::Unknown` instead.
