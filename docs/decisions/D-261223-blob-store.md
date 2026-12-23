---
id: D-261223-blob-store
status: accepted
date: 2026-12-23
reopen_when: a second consumer needs the store without the rest of keel, or a filesystem store brings dependencies of its own
---

# The blob store is a keel feature, S3 behind a second feature

## Context

Services that take uploads need one place to put the bytes that can move from a test double to an S3-compatible store
without changing callers (the org's `large-file-storage` practice, rule 1). keel had only `fs::atomic_write`.

## Drivers

- a user of another keel module pulls no new dependency
- a user of the port and the memory store pulls no AWS or HTTP code
- one behaviour test that every implementation passes

## Considered options

| Option | Fits the drivers | Cost | Hard to undo |
| --- | --- | --- | --- |
| **keel features `blob`, `blob-s3`, `testkit`** (chosen) | all | keel's release carries the port | no: a crate can be split out and re-exported |
| a crate of its own | all | a second repo or a workspace, its own releases | no |
| keel feature with `object_store` in it | no: S3 code for every user of the port | none | no |

## Decision

The port, keys, digests, ranges, `MemoryStore` and the staging sweep are feature `blob` (`async-trait`, `bytes`,
`futures-core`, `futures-util`, `sha2`). `S3Store` is feature `blob-s3` (`object_store` with `aws`). The contract test
is feature `testkit`. keel does not split.

## Consequences

- `object_store` types stay private, so its next major does not break keel's API.
- A key has an area (`staging`, `quarantine`, `published`) but the publish job, its states, size caps per kind and
  quotas stay in the service.
- No filesystem store yet, although the practice names it as the first one a small service wants: added when a
  consumer asks, against the same contract.
- `S3Store::copy` is one server-side copy, so S3's 5 GiB limit of that call applies.
- `object_store` depends on `chrono`, which RustSec lists as unmaintained (`RUSTSEC-2026-0543`, not a vulnerability),
  so `cargo deny` reports it until a reviewed exception is recorded in `deny.toml` or another S3 client is chosen.

## Confirmation

`tests/blob.rs` runs `blob::testkit::contract` against `MemoryStore` always, and against `S3Store` when
`KEEL_BLOB_S3_ENDPOINT` names a server; `src/blob/s3.rs` runs it against `object_store`'s in-memory store.

## Sources

- The org's `large-file-storage` practice.
- `object_store` 0.14 documentation, `ObjectStore` and `MultipartUpload`, <https://docs.rs/object_store/0.14.3/>.
- Amazon S3 multipart upload limits, <https://docs.aws.amazon.com/AmazonS3/latest/userguide/qfacts.html>.
