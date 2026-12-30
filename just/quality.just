# Rust library: lint, types, tests and the full quality gate.

# Fast edit loop: fixers, cargo fmt and clippy, ruff checks, ty on changed files
[group('quality')]
q-fast:
    scripts/quality/gate.sh fast

# Full gate before claiming done: fixers, then fmt, clippy, doc, tests, cargo-deny and the script checks; records a pass for a clean tree
[group('quality')]
q-check:
    scripts/quality/gate.sh full

# Tests only (cargo test and the script tests, no fixers); exit code = test result
[group('quality')]
q-test *args:
    scripts/quality/with-postgres.sh cargo test --all-features --locked {{ args }}
    uv run pytest

# Exit 0 if the current clean tree passed `just q-check` (in any worktree)
[group('quality')]
q-passed:
    scripts/quality/gate.sh passed

# Did the work land? Per commit or branch: ancestor of origin's default branch; also the primary checkout is clean and level
[group('quality')]
[positional-arguments]
q-landed *args:
    scripts/quality/landed-check.sh "$@"

# Format and lint: cargo fmt and clippy, ruff with UNSAFE fixes (the gate uses safe fixes only; review `git diff`), then the type-hatch check
[group('quality')]
q-lint:
    cargo fmt --all
    cargo clippy --all-targets --all-features --locked --fix --allow-dirty --allow-staged -- -D warnings
    uv run ruff format .
    uv run ruff check . --fix --unsafe-fixes
    uv run --script scripts/quality/check_type_hatches.py

# Fail on a type-checker suppression or cast without a reason comment (also a gate stage)
[group('quality')]
q-type-hatches:
    uv run --script scripts/quality/check_type_hatches.py

# Check ARCHITECTURE.md: review date, accTitle/accDescr, palette classDefs, classed boxes (also a gate stage)
[group('quality')]
q-architecture:
    uv run --script scripts/docs/check_architecture.py

# Authoritative type check: the compiler via clippy, and basedpyright for the repo scripts
[group('quality')]
q-types:
    cargo clippy --all-targets --all-features --locked -- -D warnings
    uv run basedpyright

# Run all pre-commit hooks on all files
[group('quality')]
q-pre-commit-all:
    uv run prek run --all-files

# Dead code, complexity and maintainability report (not in the gate)
[group('quality')]
q-metrics:
    uv run vulture packages --min-confidence 80
    uv run radon cc packages -a -nb
    uv run radon mi packages -nb

# Flag a branch diff that weakens a gate (skipped tests, fewer assertions, --no-verify, raised timeouts, bare suppressions) unless a Gate-change: line records why
[group('quality')]
q-integrity base='':
    scripts/quality/check_gate_integrity.py {{ base }}

# Scan the whole git history for leaked secrets (gitleaks; monthly and when adopting)
[group('quality')]
q-secrets:
    prek run gitleaks-history --hook-stage manual --all-files

# Ommascan static scan (Semgrep, osv, gitleaks); needs `ommascan` on PATH and OMMASCAN_RULES set to its rules directory
[group('quality')]
q-ommascan:
    OMMASCAN_SEMGREP="${OMMASCAN_SEMGREP:-uvx --from semgrep semgrep}" ommascan scan static . --rules "${OMMASCAN_RULES:?set OMMASCAN_RULES to the ommascan rules directory}" --fail-on medium

# Run this repo's gate for a background job: output plus a final EXIT=<code> line in the log (start it with run_in_background)
[group('quality')]
q-gate-bg log='':
    scripts/quality/gate-bg.sh run {{ log }}

# One-line result of a background gate: PASS, FAIL with the failed hooks, or RUNNING
[group('quality')]
q-gate-result log='':
    scripts/quality/gate-bg.sh result {{ log }}
