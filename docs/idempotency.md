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

```rust,ignore
let store = Arc::new(MemoryStore::new(time::Duration::hours(24), 10_000, Arc::new(SystemClock)));
let app = Router::new()
    .route("/api/orders", post(create_order))
    .layer(from_fn_with_state(Idempotency::new(store), idempotency::apply))
    // Added after, so it runs before: authentication inserts `Caller` into the request.
    .layer(from_fn(authenticate));
```

- The app decides who the caller is, with `Caller::new(id)` (a blank id is refused): a user id, a tenant and a user, an API client. Two callers that share a `Caller`
  share keys and can read each other's stored answers.
- A repeat is answered before the handler, so checks inside the handler do not run again. A caller who lost a right
  still gets the answer of their own earlier request.
- The key is scoped by caller, method and path. The query and the body are the fingerprint.
- Clients make a new key for each new intent (a UUID) and reuse it only to repeat that intent.

Test each route with `assert_twice_is_once`: it sends one request twice and fails when the second changes the thing you
count, or when the first changes nothing.

## What `MemoryStore` does not protect from

- **A restart or a deploy**: every key is forgotten, and a repeat runs again.
- **A second instance**: each process has its own keys.
- **A full store**: the oldest answered key is forgotten before its lifetime ends. One busy caller can push out the
  keys of others. When every entry still runs, new keys are answered 503.
- **A repeat after the lifetime**.
- **A first call that stops after its effect**: a 5xx, a panic or a dropped connection inside the handler frees the
  key. When the handler had already committed (the client went away while the commit's answer was on its way, say),
  the repeat does it again. Committing last only narrows this window; a unique constraint closes it.

Memory use is at most `max_entries` times `response_max` (default 64 KiB) plus the keys and headers: choose both.
The example above allows about 640 MB of bodies.

A client error is an answer too: a 403, 404 or 409 is replayed for the whole lifetime, also after its cause is
fixed. The client then sends the request with a new key.

## Not stored

An answer that sets a cookie, has a body of unknown length (a stream) or is longer than `response_max` is passed on
with `Idempotency-Stored: false`. The key stays taken, so a repeat runs nothing and gets 409 `idempotency_not_stored`;
the client reads the current state to learn what happened. The same holds for an answer that is lost after the
handler returned: its body fails (500 with `Idempotency-Stored: false`), or the caller leaves. A request body over `request_max` is refused with 413
before the handler runs.

## A PostgreSQL store (not built yet)

It needs a migration in each app, so it is not part of this module. The table it needs:

```sql
create table idempotency_key (
    caller      text        not null,
    method      text        not null,
    path        text        not null,
    key         text        not null,
    fingerprint bytea       not null,
    status      smallint,           -- null: not stored
    headers     bytea,
    body        bytea,
    created_at  timestamptz not null default now(),
    primary key (caller, method, path, key)
);
```

The rule that makes it stronger than memory: **the key row and the rows the request creates are written in one
transaction**. Then there is no moment where the thing exists and the key does not. The `Store` trait here takes the
key before the handler and completes it after, so that store needs a way for the handler to hand over its transaction;
design that first.
