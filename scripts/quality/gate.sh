#!/usr/bin/env bash
# Quality gate: run every fixer, then every check, and end with one summary line per stage.
#
# Usage: scripts/quality/gate.sh full     fixers + checks + type hatches + types + tests; records a pass for a clean tree
#        scripts/quality/gate.sh fast     fixers + ruff checks + type hatches + ty on changed files (edit loop)
#        scripts/quality/gate.sh passed   exit 0 if the current clean tree has a pass record
#
# Fixers (safe fixes only; `just q-lint` has the unsafe ones) run first, then the checks run in check
# mode, so whatever a fixer cannot fix fails the gate. Files changed by fixers are listed at the end;
# that alone never fails the gate. The first failing stage stops the run (the rest are "skipped").
# Full output of every stage goes to the terminal and to .quality/logs/<stage>.log.
# Pass records live in the shared git dir (<git-common-dir>/quality-passed/<tree>), so a pass from
# any worktree counts in all of them.
set -euo pipefail

mode="${1:-full}"
root="$(git rev-parse --show-toplevel)"
cd "${root}"
logs=".quality/logs"
shared_passed="$(git rev-parse --path-format=absolute --git-common-dir)/quality-passed"

# A library variant (variants/) adds its stages in scripts/quality/gate-extra.sh: it sets prek_skip (hook ids the
# gate runs itself), may replace pytest_args (no Python package, no coverage) and defines extra_stages <mode>.
prek_skip=()
pytest_args=(--cov --cov-report term:skip-covered)
extra_stages() { :; }
if [[ -f scripts/quality/gate-extra.sh ]]; then
  # shellcheck source=/dev/null # optional file, exists only in library repos
  source scripts/quality/gate-extra.sh
fi

stage_names=()
stage_secs=()
stage_states=()
failed=""

# Snapshot "<blob hash> <path>" of every modified or untracked file, to see what the fixers changed.
snapshot() {
  git ls-files --modified --others --exclude-standard | while IFS= read -r f; do
    [[ -f "${f}" ]] && echo "$(git hash-object -- "${f}") ${f}"
  done | sort -k2 || true
}

# Current clean tree id, or empty when the worktree has uncommitted changes.
clean_tree() {
  if [[ -z "$(git status --porcelain)" ]]; then
    git rev-parse 'HEAD^{tree}'
  fi
}

# stage <name> <command...>: run it (tee to a log), time it, remember the result; skip after a failure.
stage() {
  local name="$1" start rc
  shift
  stage_names+=("${name}")
  if [[ -n "${failed}" ]]; then
    stage_secs+=("-")
    stage_states+=("skipped")
    return 0
  fi
  start="$(date +%s)"
  echo "=== ${name} ===" >&2
  mkdir -p "${logs}"
  set +e
  "$@" 2>&1 | tee "${logs}/${name}.log"
  rc="${PIPESTATUS[0]}"
  set -e
  stage_secs+=("$(($(date +%s) - start))s")
  if [[ "${rc}" -eq 0 ]]; then
    stage_states+=("ok")
  else
    stage_states+=("FAIL")
    failed="${name}"
    echo "stage ${name} failed (exit ${rc}); full output: ${logs}/${name}.log" >&2
  fi
}

# Run the prek fixer hooks; prek exits non-zero when it changed files, so only a failing rerun fails.
prek_fix() {
  local args=(--all-files --skip ruff-check --skip ruff-format --skip pre-commit-update --skip basedpyright)
  local id
  for id in ${prek_skip[@]+"${prek_skip[@]}"}; do args+=(--skip "${id}"); done
  uv run prek run "${args[@]}" || uv run prek run "${args[@]}"
}

# Python files changed vs origin/main: committed, staged, modified and untracked (for ty in the fast loop).
changed_py() {
  {
    git diff --name-only --diff-filter=d "$(git merge-base origin/main HEAD 2>/dev/null || echo HEAD)" -- '*.py'
    git ls-files --others --exclude-standard -- '*.py'
  } | sort -u
}

ty_changed() {
  local files
  files="$(set -e; changed_py)"
  if [[ -z "${files}" ]]; then
    echo "no changed Python files"
    return 0
  fi
  # shellcheck disable=SC2086 # one path per word
  uv run ty check ${files}
}

report_fixed() {
  local changed
  changed="$(comm -13 "$1" "$2" | cut -d' ' -f2- || true)"
  if [[ -n "${changed}" ]]; then
    echo
    echo "Fixers changed these files, commit them:"
    while IFS= read -r f; do echo "  ${f}"; done <<<"${changed}"
  fi
}

print_summary() {
  local i
  echo
  echo "Stage summary:"
  for i in "${!stage_names[@]}"; do
    printf '  %-12s %6s  %s\n' "${stage_names[${i}]}" "${stage_secs[${i}]}" "${stage_states[${i}]}"
  done
}

record_pass() {
  local tree
  [[ -z "${failed}" ]] || return 0
  tree="$(set -e; clean_tree)"
  if [[ -z "${tree}" ]]; then
    echo "pass not recorded: uncommitted changes"
    return 0
  fi
  mkdir -p "${shared_passed}"
  echo "$(date -u +%FT%TZ) $(git rev-parse --short HEAD) $(git rev-parse --abbrev-ref HEAD) ${root}" \
    >"${shared_passed}/${tree}"
  echo "pass recorded for tree ${tree}"
}

case "${mode}" in
  passed)
    tree="$(set -e; clean_tree)"
    if [[ -n "${tree}" && -f "${shared_passed}/${tree}" ]]; then
      echo "passed: $(cat "${shared_passed}/${tree}")"
      exit 0
    fi
    echo "no pass recorded for this tree (or uncommitted changes); run: just q-check" >&2
    exit 1
    ;;
  fast | full) ;;
  *)
    echo "Usage: $0 full|fast|passed" >&2
    exit 2
    ;;
esac

before="$(mktemp)"
after="$(mktemp)"
trap 'rm -f "${before}" "${after}"' EXIT
snapshot >"${before}"

stage fix-prek prek_fix
# Ruff fixers never fail the gate: check-ruff below reports what they could not fix.
stage fix-ruff bash -c 'uv run ruff format .; uv run ruff check . --fix --no-unsafe-fixes >/dev/null || true'
stage check-ruff bash -c 'uv run ruff format . --check && uv run ruff check . --no-fix'
# New casts and type-checker ignores need a reason comment (fix, don't silence).
stage type-hatches uv run --script scripts/quality/check_type_hatches.py
# ARCHITECTURE.md keeps its review date, alt text and the palette's colours.
stage architecture uv run --script scripts/docs/check_architecture.py
extra_stages "${mode}"
if [[ "${mode}" == "fast" ]]; then
  stage ty ty_changed
else
  stage types uv run basedpyright
  stage pytest uv run pytest --numprocesses auto ${pytest_args[@]+"${pytest_args[@]}"}
fi

snapshot >"${after}"
print_summary
report_fixed "${before}" "${after}"
[[ "${mode}" == "full" ]] && record_pass
[[ -z "${failed}" ]]
