# Brand book: keel

keel is a shared Rust library of EvoCASLab. It has no logo of its own: it carries the lab's umbrella brand
([evocaslab/site `docs/brand.md`](https://github.com/evocaslab/site/blob/main/docs/brand.md)) and is written as the
plain word **keel**. Colours and the name live in [`brand/brand.yaml`](../brand/brand.yaml); no other file defines them.

## Name

**keel**, always lower-case, in text and in code (`keel = { git = ... }`, `use keel::...`). A keel keeps a boat upright
and on course; the library keeps a service steady: it starts, logs, answers errors and health checks, and stops cleanly.

## Audience

Developers of Rust web services (axum, tokio) who want the running basics done once and tested, not rewritten per
service.

## Mission

Give every Rust web service the same tested basics (clock, shutdown, tracing, error body, health, guards, config,
atomic files), so each service starts from parts that already follow the web-api practices.

## Vision

A new service needs no hand-written boilerplate for running well; it picks keel's features and spends its code on its
own domain.

## Values

1. **Small.** No framework, storage or schema of the consumer; each part behind a feature.
2. **Tested as a rule.** Each practice it claims is asserted by a test (`tests/practices.rs`).
3. **Leaks nothing.** Errors and health answers never show internal causes.
4. **Honest versions.** SemVer, a changelog entry per change, a migration line per breaking one.

## Tagline

Service basics, kept steady.

## Voice

Plain and exact, short sentences, no hype. Name the module, the feature and the behaviour.

| Do | Do not |
| --- | --- |
| "`drain(work, limit)` waits at most `limit`" | "blazing-fast graceful shutdown" |
| Write the name lower-case: keel | Write Keel, KEEL or a stylised wordmark |

## Logo rules

- keel has no mark. Where a picture is needed (a docs site header, a social card), use the EvoCASLab mark from
  evocaslab/site `public/brand/` unchanged, with the word "keel" next to it in the body font.
- Do not draw a keel-specific logo in this repo: a new mark is made in the HQ brand kit first and copied here.
