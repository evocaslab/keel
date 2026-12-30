"""Where `last_runs` (scripts/docs/chores.py) finds the marker that says a chore ran."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest
from chores import Chore, last_runs

_GIT: Final[tuple[str, ...]] = (
    "git",
    *("-c", "user.name=fixture"),
    *("-c", "user.email=fixture@example.invalid"),
    *("-c", "core.hooksPath=/dev/null"),
    *("-c", "commit.gpgsign=false"),
)


@pytest.fixture(autouse=True)
def no_git_env(monkeypatch: pytest.MonkeyPatch) -> None:
    # A commit hook exports GIT_DIR, which beats `-C`: without this these tests write into the real repository.
    for name in [name for name in os.environ if name.startswith("GIT_")]:
        monkeypatch.delenv(name)


def _git(root: Path, *args: str) -> str:
    done = subprocess.run((*_GIT, "-C", str(root), *args), check=True, capture_output=True, text=True)  # noqa: S603 - fixed argv
    return done.stdout.strip()


def _repo_with_commit(root: Path, message: str) -> Path:
    _ = _git(root, "init", "--quiet")
    _ = _git(root, "commit", "--quiet", "--allow-empty", "--message", message)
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


def test_the_git_dir_of_a_hook_stays_untouched(tmp_path: Path) -> None:
    decoy = tmp_path / "decoy"
    decoy.mkdir()
    _ = _git(decoy, "init", "--quiet")
    inner = f"{__file__}::test_last_runs_reads_chore_lines[last-paragraph]"
    _ = subprocess.run(  # noqa: S603 - this interpreter runs one test of this file
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", inner],
        cwd=Path(__file__).resolve().parents[1],
        env={**os.environ, "GIT_DIR": str(decoy / ".git")},
        check=True,
        capture_output=True,
    )
    assert _git(decoy, "rev-list", "--all", "--count") == "0"
    assert _git(decoy, "config", "core.bare") == "false"


@pytest.mark.parametrize(
    ("when", "expected"),
    [
        ("weekly", 7),
        ("monthly, or after a release", 30),
        ("after landing, and monthly", 30),
        ("each session start", None),
        ("when the monthly report fails", None),
        ("each release, and weekly checks", None),
    ],
)
def test_interval_days_reads_the_keyword_anywhere(when: str, expected: int | None) -> None:
    assert Chore(chore_id="x", name="x", when=when).interval_days == expected
