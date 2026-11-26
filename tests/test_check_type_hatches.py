"""Tests for scripts/quality/check_type_hatches.py (the `type-hatches` gate stage)."""

import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
_SCRIPT: Final[Path] = _ROOT / "scripts" / "quality" / "check_type_hatches.py"


def _run(*paths: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - the script under test, no shell
        [sys.executable, str(_SCRIPT), *map(str, paths)],
        capture_output=True,
        text=True,
        check=False,
    )


def _problems(tmp_path: Path, text: str) -> list[str]:
    path = tmp_path / "a.py"
    _ = path.write_text(text, encoding="utf-8")
    result = _run(path)
    assert result.returncode == (1 if result.stderr else 0)
    return result.stderr.splitlines()


@pytest.mark.parametrize(
    "line",
    [
        'x = cast("int", value)',
        "x = typing.cast('int', value)",
        "x = value  # type: ignore",
        "x = value  # type: ignore[attr-defined]",
        "x = value  # pyright: ignore[reportUnknownMemberType]",
    ],
)
def test_hatch_without_reason_is_reported(tmp_path: Path, line: str) -> None:
    problems = _problems(tmp_path, f"{line}\n")
    assert problems == [f"{tmp_path / 'a.py'}:1: type escape hatch without a reason comment"]


@pytest.mark.parametrize(
    "text",
    [
        'x = cast("int", value)  # the stub is wrong\n',
        "# The stub is wrong.\nx = cast('int', value)\n",
        '"""The stub is wrong."""\nx = value  # type: ignore[attr-defined]\n',
        "x = value  # pyright: ignore[reportUnknownMemberType]  # untyped library\n",
        "x = broadcast('int')\n",
        "x = forecast(value)\n",
        "x = 'type: ignore in a string is not a comment'\n",
    ],
)
def test_clean_code_passes(tmp_path: Path, text: str) -> None:
    assert _problems(tmp_path, text) == []


def test_reason_too_far_above_does_not_count(tmp_path: Path) -> None:
    text = "# A reason.\nx = 1\ny = 2\nz = 3\nw = cast('int', value)\n"
    assert len(_problems(tmp_path, text)) == 1


def test_directories_are_walked_and_venvs_skipped(tmp_path: Path) -> None:
    (tmp_path / "pkg").mkdir()
    _ = (tmp_path / "pkg" / "b.py").write_text("x = cast('int', value)\n", encoding="utf-8")
    (tmp_path / ".venv").mkdir()
    _ = (tmp_path / ".venv" / "c.py").write_text("x = cast('int', value)\n", encoding="utf-8")
    result = _run(tmp_path)
    assert result.returncode == 1
    assert result.stderr.splitlines() == [f"{tmp_path / 'pkg' / 'b.py'}:1: type escape hatch without a reason comment"]


def test_repo_has_no_unexplained_hatches() -> None:
    result = subprocess.run(  # noqa: S603 - the script under test, no shell
        [sys.executable, str(_SCRIPT)],
        capture_output=True,
        text=True,
        check=False,
        cwd=_ROOT,
    )
    assert result.returncode == 0, result.stderr
