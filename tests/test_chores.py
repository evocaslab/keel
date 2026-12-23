"""Where `last_runs` (scripts/docs/chores.py) finds the marker that says a chore ran."""

import subprocess
from pathlib import Path
from typing import Final

import pytest
from chores import last_runs

_GIT: Final[tuple[str, ...]] = (
    "git",
    *("-c", "user.name=fixture"),
    *("-c", "user.email=fixture@example.invalid"),
    *("-c", "core.hooksPath=/dev/null"),
    *("-c", "commit.gpgsign=false"),
)


def _repo_with_commit(root: Path, message: str) -> Path:
    for args in (("init", "--quiet"), ("commit", "--quiet", "--allow-empty", "--message", message)):
        _ = subprocess.run((*_GIT, "-C", str(root), *args), check=True, capture_output=True)  # noqa: S603 - fixed argv
    return root


@pytest.mark.parametrize(
    ("message", "expected"),
    [
        pytest.param("subject\n\nChore: weekly-sweep", ["weekly-sweep"], id="last-paragraph"),
        pytest.param("subject\n\nChore: weekly-sweep\n\nReviewed-by: someone", ["weekly-sweep"], id="middle-paragraph"),
        pytest.param("subject\n\nChore: first\nChore: second", ["first", "second"], id="two-lines"),
        pytest.param("subject\n\nthe words Chore: none inside a sentence", [], id="inside-a-sentence"),
    ],
)
def test_last_runs_reads_chore_lines(tmp_path: Path, message: str, expected: list[str]) -> None:
    assert sorted(last_runs(_repo_with_commit(tmp_path, message))) == expected
