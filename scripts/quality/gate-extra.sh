# shellcheck shell=bash
# Rust stages of the gate, sourced by gate.sh (HQ practices/shared-libraries.md, "Library repo layout").
# The prek hooks of the same names run cargo fmt/clippy on commit and the rest on push; the gate runs them itself.
# shellcheck disable=SC2034 # read by gate.sh, which sources this file
prek_skip=(cargo-fmt cargo-clippy cargo-doc cargo-test cargo-shear cargo-deny)
# shellcheck disable=SC2034 # as above: no Python package here, so no coverage run
pytest_args=()

extra_stages() {
  stage fix-cargo-fmt cargo fmt --all
  stage cargo-fmt cargo fmt --all --check
  stage boundaries scripts/docs/boundaries.sh
  stage cargo-clippy cargo clippy --all-targets --all-features --locked -- -D warnings
  if [[ "$1" == "full" ]]; then
    stage cargo-doc env RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
    stage cargo-doc-default env RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
    stage cargo-features scripts/quality/check-features.sh
    stage cargo-test scripts/quality/with-postgres.sh cargo test --all-features --locked
    stage cargo-shear cargo shear --deny-warnings
    stage cargo-deny cargo deny check
  fi
}
