# Rust library: build, semver check and release (scripts/release/). Practice: HQ practices/shared-libraries.md.

# Build what the library ships (the crate, release profile)
[group('dev')]
dev-build *args:
    cargo build --release --locked {{ args }}

# A library has no app to run
[group('dev')]
dev-run *args:
    @echo "n/a: library, nothing to run; see 'just q-test'"

# Check the public API against the latest tag (cargo-semver-checks); skipped before the first release
[group('quality')]
q-semver:
    scripts/release/pre-tag.sh check

# Cut a release: tag v<version> = Cargo.toml, green gate, CHANGELOG section, semver check, annotated tag; `push` also pushes it
[group('release')]
release version *push:
    scripts/release/release.sh {{ version }} {{ push }}
