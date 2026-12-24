# Brand book: keel

keel is a shared Rust library of EvoCASLab. Its logo is a generated letter mark in the family colours: it carries the
lab's umbrella brand and writes its name in lower case. Colours and the name live in
[`brand/brand.yaml`](../brand/brand.yaml); no other file defines them.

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

The logo is a generated letter mark: the letters KE on a rounded square in the family accent colour, and the letter K
alone at small sizes. Nobody drew it: [brandforge](https://github.com/evocaslab/brandforge) makes it, the wordmark,
the icons and the colour tokens in [`brand/generated/`](../brand/generated/) from the `mark:` line of
[`brand/brand.yaml`](../brand/brand.yaml). After a change there, run `brandforge build .` and commit what it wrote.
This needs a brandforge that knows `mark:` (0.4.0 or a build from its main branch).

- The family colours are shared with the sibling libraries; the letters and the shape are keel's own.
- Do not draw another logo by hand in this repo. A drawn mark, if one is ever wanted, is added as a master in
  `brand.yaml` and replaces the generated one.
