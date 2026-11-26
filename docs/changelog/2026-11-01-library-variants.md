# Library variants (rust-crate, vue-package)

HQ backlog item B-261101-library-repo-template; rules in HQ practices/shared-libraries.md.

## Added

- `variants/rust-crate/` and `variants/vue-package/` with `scripts/setup/apply-variant.sh <variant> <name>`: a new
  library repo gets its manifest, toolchain/deny or pnpm settings, example code with practice tests, CHANGELOG.md,
  README (install line by tag, Upgrading), hooks and gate stages.
- `scripts/release/release.sh` (`just release <version> [push]` in library repos): release-check, a recorded gate
  pass, a CHANGELOG section, the optional `scripts/release/pre-tag.sh` (cargo-semver-checks), annotated tag; the
  tag is pushed only with `push`.
- `scripts/quality/gate.sh` sources an optional `scripts/quality/gate-extra.sh` (extra stages, hook ids to skip).
- `scripts/release/check.sh` reads `Cargo.toml` and `package.json` too; `just q-test` in the template.
