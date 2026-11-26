#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = ["typer>=0.15"]
# ///
"""Flag a diff that weakens a gate: skipped tests, fewer assertions, `--no-verify`, raised timeouts, bare suppressions.

Usage: scripts/quality/check_gate_integrity.py [BASE]   (`just q-integrity`; practices/review-lenses.md)
  Compares the working tree with BASE (default: the merge base with origin/main). Exit 1 and one line per finding
  unless a commit in BASE..HEAD carries a `Gate-change: <reason>` line: a human recorded why. Run it on a worker's
  branch before landing; a worker's "tests pass" is a claim, this is the cheap re-check of how.
"""

import re
import subprocess
from dataclasses import dataclass
from typing import Annotated, Final

import typer

SKIP_MARKERS: Final = re.compile(
    r"pytest\.mark\.(skip|xfail)|pytest\.skip\(|\b(it|test|describe)\.(skip|only|fixme)\(|#\[ignore|@Disabled|t\.Skip\(|\.only\(",
)
GATE_ESCAPES: Final = re.compile(r"--no-verify|continue-on-error:\s*true|\|\|\s*true\b")
SUPPRESSION: Final = re.compile(
    r"noqa|type:\s*ignore|pyright:\s*ignore|eslint-disable|@ts-ignore|@ts-expect-error|#\[allow\(",
)
REASON: Final = re.compile(r"\s(--|-|—)\s+\S|\sbecause\s|\sreason:")
ASSERTION: Final = re.compile(r"\bassert\b|\bassert_\w*!?\(|\bexpect\(|\bassert[A-Z]\w*\(")
TEST_CASE: Final = re.compile(r"^\s*(def test_|async def test_|#\[test\]|#\[tokio::test\]|\s*(it|test)\()")
TIMEOUT: Final = re.compile(r"timeout\w*\W{1,4}(\d+)", re.IGNORECASE)
GATE_FILES: Final = re.compile(r"(^|/)(\.pre-commit-config\.yaml|justfile|[\w-]+\.just|gate\.sh|\.github/.*\.ya?ml)$")
IGNORED: Final = re.compile(
    r"\.md$|^practices/|^docs/|scripts/quality/(test_)?check_gate_integrity\.py$|scripts/quality/check_type_hatches\.py$|tests/test_check_type_hatches\.py$|scripts/claude/guard/",
)
REASON_TRAILER: Final = re.compile(r"^Gate-change:\s*\S", re.MULTILINE)


@dataclass(frozen=True)
class Finding:
    """One suspicious change: the file, a short kind and the line that shows it."""

    path: str
    kind: str
    line: str

    def render(self) -> str:
        """One output line."""
        return f"{self.path}: {self.kind}: {self.line.strip()[:100]}"


def _git(*args: str) -> str:
    result = subprocess.run(["git", *args], capture_output=True, text=True, check=True)  # noqa: S603, S607 - fixed git command, no user input
    return result.stdout


def scan(diff: str) -> list[Finding]:
    """Return the findings in a unified diff (``git diff -U0`` style)."""
    findings: list[Finding] = []
    path = ""
    added: list[str] = []
    removed: list[str] = []

    def close_file() -> None:
        if not path or IGNORED.search(path):
            return
        findings.extend(_file_findings(path, added, removed))

    for raw in diff.splitlines():
        if raw.startswith("+++ "):
            close_file()
            added, removed = [], []
            path = raw[4:].removeprefix("b/") if raw[4:] != "/dev/null" else ""
        elif raw.startswith("--- "):
            continue
        elif raw.startswith("+"):
            added.append(raw[1:])
        elif raw.startswith("-"):
            removed.append(raw[1:])
    close_file()
    return findings


def _file_findings(path: str, added: list[str], removed: list[str]) -> list[Finding]:
    found: list[Finding] = []
    is_gate_file = bool(GATE_FILES.search(path))
    for line in added:
        if SKIP_MARKERS.search(line):
            found.append(Finding(path, "test skipped or focused", line))
        if (
            GATE_ESCAPES.search(line)
            and not line.lstrip().startswith(("#", "//"))
            and (is_gate_file or "--no-verify" in line)
        ):
            found.append(Finding(path, "gate escape", line))
        if SUPPRESSION.search(line) and not REASON.search(line):
            found.append(Finding(path, "suppression without a reason", line))
    found.extend(_count_findings(path, added, removed))
    found.extend(_timeout_findings(path, added, removed))
    return found


def _count_findings(path: str, added: list[str], removed: list[str]) -> list[Finding]:
    found: list[Finding] = []
    for label, pattern in (("assertions removed", ASSERTION), ("test cases removed", TEST_CASE)):
        lost = sum(bool(pattern.search(x)) for x in removed) - sum(bool(pattern.search(x)) for x in added)
        if lost > 0 and _is_test_path(path):
            found.append(Finding(path, label, f"net {lost} fewer"))
    return found


def _timeout_findings(path: str, added: list[str], removed: list[str]) -> list[Finding]:
    before = [int(m.group(1)) for x in removed for m in [TIMEOUT.search(x)] if m]
    after = [(int(m.group(1)), x) for x in added for m in [TIMEOUT.search(x)] if m]
    if before and after and max(n for n, _ in after) > max(before):
        line = next(x for n, x in after if n == max(a for a, _ in after))
        return [Finding(path, "timeout raised", line)]
    return []


def _is_test_path(path: str) -> bool:
    return bool(re.search(r"(^|/)(tests?|__tests__)/|test_\w+\.py$|_test\.\w+$|\.(test|spec)\.\w+$", path))


def recorded_reason(base: str) -> bool:
    """Whether a commit in ``base..HEAD`` carries a ``Gate-change:`` line."""
    return bool(REASON_TRAILER.search(_git("log", f"{base}..HEAD", "--format=%B")))


def main(
    base: Annotated[str, typer.Argument(help="Compare with this ref (default: merge base with origin/main).")] = "",
) -> None:
    """Report gate-weakening changes; fail unless a commit records a `Gate-change:` reason."""
    ref = base or _git("merge-base", "HEAD", "origin/main").strip()
    findings = scan(_git("diff", "-U0", ref))
    for finding in findings:
        typer.echo(finding.render())
    if findings and recorded_reason(ref):
        typer.echo(f"{len(findings)} finding(s), reason recorded by a Gate-change: line in {ref}..HEAD")
    elif findings:
        typer.echo("Fix them, or record why in a commit message line: Gate-change: <reason>", err=True)
        raise typer.Exit(1)
    else:
        typer.echo("gate integrity: no weakened gate in the diff")


if __name__ == "__main__":
    typer.run(main)
