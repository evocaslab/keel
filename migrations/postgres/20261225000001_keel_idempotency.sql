-- keel::idempotency::postgres: Idempotency-Key entries. Applied by the app's own migration runner; never edited
-- after a release (a change is a new file). Holds stored answers: one person's data, so include it in backups and
-- privacy records like the rows it answers for.
create sequence keel_idempotency_token;

create table keel_idempotency_key (
    -- SHA-256 over caller, method, path and key: an index entry of fixed size, whatever their length.
    scope         bytea       primary key check (octet_length(scope) = 32),
    caller        text        not null,
    method        text        not null,
    path          text        not null,
    token         bigint      not null,
    fingerprint   bytea       not null check (octet_length(fingerprint) = 32),
    leased_until  timestamptz not null,
    expires_at    timestamptz not null,
    state         text        not null default 'running' check (state in ('running', 'done', 'unknown')),
    -- The stored answer: all four, or none.
    status        smallint    check (status between 100 and 999),
    header_names  text[],
    header_values bytea[],
    body          bytea,
    check (num_nulls(status, header_names, header_values, body) in (0, 4))
);

create index keel_idempotency_key_expires_at on keel_idempotency_key (expires_at);
