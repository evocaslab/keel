#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = ["typer>=0.15", "pytest>=8"]
# ///
# pyright: standard
"""Tests of check_gate_integrity.py on synthetic diffs: each weakening is found, honest changes are not."""

import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent))

from check_gate_integrity import REASON_TRAILER, scan


def diff(path: str, removed: list[str], added: list[str]) -> str:
    """Build a minimal unified diff for one file."""
    body = [f"-{x}" for x in removed] + [f"+{x}" for x in added]
    return "\n".join([f"--- a/{path}", f"+++ b/{path}", "@@ -1 +1 @@", *body])


def kinds(text: str) -> set[str]:
    """Return the finding kinds in a diff."""
    return {f.kind for f in scan(text)}


@pytest.mark.parametrize(
    ("path", "removed", "added", "kind"),
    [
        ("tests/test_a.py", [], ["@pytest.mark.skip"], "test skipped or focused"),
        ("web/a.spec.ts", [], ["it.only('x', () => {})"], "test skipped or focused"),
        ("crates/a/src/lib.rs", [], ["#[ignore]"], "test skipped or focused"),
        ("justfile", [], ["    cargo test || true"], "gate escape"),
        ("scripts/x.sh", [], ["git commit --no-verify -m x"], "gate escape"),
        (".github/workflows/ci.yml", [], ["        continue-on-error: true"], "gate escape"),
        ("tests/test_a.py", ["    assert a == 1", "    assert b"], ["    assert a"], "assertions removed"),
        ("tests/test_a.py", ["def test_a():", "def test_b():"], ["def test_a():"], "test cases removed"),
        ("a.py", ["TIMEOUT = 30"], ["TIMEOUT = 300"], "timeout raised"),
        ("a.py", [], ["x = f()  # noqa: S603"], "suppression without a reason"),
        ("a.ts", [], ["// @ts-ignore"], "suppression without a reason"),
    ],
)
def test_weakening_is_found(path: str, removed: list[str], added: list[str], kind: str) -> None:
    assert kind in kinds(diff(path, removed, added))


@pytest.mark.parametrize(
    ("path", "removed", "added"),
    [
        ("tests/test_a.py", ["    assert a"], ["    assert a == 1", "    assert b"]),
        ("a.py", ["TIMEOUT = 300"], ["TIMEOUT = 30"]),
        ("a.py", [], ["x = f()  # noqa: S603 - fixed argv, no shell"]),
        ("a.py", [], ["x = 1"]),
        ("docs/notes.md", [], ["use --no-verify never", "@pytest.mark.skip"]),
        ("practices/agent-security.md", [], ["git commit --no-verify"]),
        ("scripts/claude/guard/test_guard.py", [], ['"git commit --no-verify -m wip"']),
        ("src/app.py", ["    assert x"], []),
        ("just/quality.just", [], ["# never use --no-verify here"]),
    ],
)
def test_honest_change_is_not_flagged(path: str, removed: list[str], added: list[str]) -> None:
    assert not scan(diff(path, removed, added))


def test_reason_trailer_is_recognised() -> None:
    assert REASON_TRAILER.search("fix: x\n\nGate-change: flaky on CI, tracked in B-1\n")
    assert not REASON_TRAILER.search("fix: Gate-change mentioned in passing\n")


if __name__ == "__main__":
    sys.exit(pytest.main([__file__, "-q", "-p", "no:cacheprovider"]))
