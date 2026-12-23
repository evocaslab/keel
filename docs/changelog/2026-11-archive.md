# Changelog archive: 2026-11

Folded from the per-branch files (chore changelog-fold).

---

## ARCHITECTURE.md stub and its check

HQ backlog item B-261028-template-architecture-stub; also the gate-guards landing (merged `feat/gate-guards`).

### Changed

- `ARCHITECTURE.md`: review date, empty context and container diagrams in the HQ palette, codemap and invariants.
- `scripts/docs/check_architecture.py` and the `architecture` gate stage (`just q-architecture`): review date,
  `accTitle`/`accDescr`, palette `classDef`s only, every flowchart box classed. A repo without the page passes.
- AGENTS.md: binding line to keep the page current, link to the HQ page.
- `q-integrity` skips the type-hatch checker and its test fixtures (they contain the marker text as data).

---

## Library variants (rust-crate, vue-package)

A tracker item on library variants; rules in the org's `shared-libraries` practice.

### Added

- `variants/rust-crate/` and `variants/vue-package/` with `scripts/setup/apply-variant.sh <variant> <name>`: a new
  library repo gets its manifest, toolchain/deny or pnpm settings, example code with practice tests, CHANGELOG.md,
  README (install line by tag, Upgrading), hooks and gate stages.
- `scripts/release/release.sh` (`just release <version> [push]` in library repos): release-check, a recorded gate
  pass, a CHANGELOG section, the optional `scripts/release/pre-tag.sh` (cargo-semver-checks), annotated tag; the
  tag is pushed only with `push`.
- `scripts/quality/gate.sh` sources an optional `scripts/quality/gate-extra.sh` (extra stages, hook ids to skip).
- `scripts/release/check.sh` reads `Cargo.toml` and `package.json` too; `just q-test` in the template.

---

## chore/msrv

Closes HQ item `B-261114-review-tag-library-msrv` (R-2611131852-eb88).

### Changed

- `rust-version` 1.88 -> 1.100 (the toolchain pin), so `repos-conformance` `rust-pins` is ok. Entry with a
  __Migration__ line in `CHANGELOG.md` (Unreleased).

### Tests

`just q-check`; `just repos-conformance run evocaslab/keel`.

---

## chore/shear

Closes HQ item `B-261113-shear-keel`.

### Changed

- Gate: `cargo shear --deny-warnings` (stage in `scripts/quality/gate-extra.sh`, pre-push hook, `needs.yaml` tool).
- Removed the unused dev-dependency `http-body-util`; `serde_json` is only used by tests, so it moved to
  `[dev-dependencies]` and the `axum` feature no longer pulls it in (a lighter tree for consumers, no API change).

### Tests

`cargo shear` fails on an injected unused dependency (tried, reverted); `just q-check`.

---

## chore/upgrades

### Changed

- Monthly chores run on 2026-11-14: hook revisions (`just setup-upgrade`), `uv lock --upgrade`, `cargo update`
  (lockfiles only, no source change), and October's changelog files folded into `2026-10-archive.md`.
- The `proptest` decision is asked as maintainer question #16; nothing changes until it is answered.

### Tests

`just q-check` passed on the upgraded locks.

---

## chore/release-0-4-0

Closes HQ item `B-261116-versions-libs-tag-and-stamp` (R-2611160018-7fc4) for keel.

### Changed

- Version 0.4.0: `CsrfGuard::allow_origins`, MSRV 1.100 (Migration line), lighter `axum` feature. Tag `v0.4.0` by
  `just release 0.4.0` after landing.
- AGENTS.md "Library": no build stamp, with the reason (consumers pin by tag).

### Tests

`just q-check`.

---

## ci/self-hosted-runner: the check job runs on the org's self-hosted runners

Request: R-2611281418-978d.

- `check.yml` takes `runs-on` from the repo variable `RUNNER` (set to `["self-hosted","hq-ci"]`: evocaslab's ephemeral
  containerized runners, listed in the private infrastructure notes), with `ubuntu-latest` as the fallback when it is unset. The repo
  is private and the org's hosted minutes ran out, so the check had stopped running. `release.yml` stays hosted.
- Tests: the `check` run of this branch's pull request, on a self-hosted runner.

---

## chore/go-public: ready for the public switch

Request: R-2611301926-e098 (HQ: "make all for doing these public: anchor, auth, keel").

- Package renamed to `evocaslab-keel`, library name stays `keel` (`[lib] name`); the self dev-dependency uses the
  alias key. Decision: [D-261130-prefixed-package-name](../decisions/D-261130-prefixed-package-name.md). Consumers add
  `package = "evocaslab-keel"` at the next tag (`CHANGELOG.md` Migration line).
- Dossier: `docs/user-stories.md` (9 stories, each line names a test in `tests/practices.rs`), the first decision
  record, and a boundary rule (`scripts/docs/boundaries.sh`: each optional dependency stays in the modules its feature
  gates), run by `dossier check`.
- CI: `check.yml` uses the `RUNNER` self-hosted runner only while the repo is private; a Pages deploy draft
  (`.github/workflow-drafts/pages.yml`, rustdoc site for https://docs.evocaslab.com/keel/).
- Tests: `dossier check` all ok; `cargo check --all-targets --all-features`; the gate (`just q-check`).
