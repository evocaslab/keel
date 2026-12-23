# claude/b-261127-keel-blob-store

## Added

- Features `blob`, `blob-s3`, `testkit`: the `BlobStore` port, `MemoryStore`, `S3Store`, the staging sweep and the
  contract test ([decision](../decisions/D-261223-blob-store.md)). HQ item `B-261127-keel-blob-store`.

## Tests

`blob::testkit::contract` in `tests/blob.rs` (memory, and a real S3 server through `KEEL_BLOB_S3_ENDPOINT`; run once
against RustFS 1.0.6) and in `src/blob/s3.rs` (in memory); property tests in `tests/properties.rs`; `just q-check`.
