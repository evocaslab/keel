#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Fail when a type escape hatch has no reason comment (the `type-hatches` gate stage).

Usage:
    uv run --script scripts/quality/check_type_hatches.py [PATH ...]   (default: packages scripts)

A hatch is a ``typing.cast`` call or a type-checker ignore comment (``type`` / ``pyright``
followed by ``ignore``). It passes when its line carries a ``#`` comment beyond the ignore itself
(``# type: ignore[code]  # the stub is wrong``), or when one of the few lines above it is a
comment or docstring (the reason for the whole statement). Fix the code first; a hatch with a
reason is the last resort (HQ lint-strictness).

Exit 1 lists every hatch without a reason as ``path:line: ...`` on stderr.
"""

import argparse
import re
import sys
from pathlib import Path
from typing import Final

_DEFAULT_ROOTS: Final[tuple[str, ...]] = ("packages", "scripts")
_SKIP_PARTS: Final[frozenset[str]] = frozenset({".venv", ".worktrees", "node_modules"})
_LOOKBACK: Final[int] = 3
_IGNORE: Final[re.Pattern[str]] = re.compile(r"#\s*(?:type|pyright):\s*ignore(?:\[[^\]]*\])?")
_CAST: Final[re.Pattern[str]] = re.compile(r"(?<![\w.])(?:typing\.)?cast\(\s*[\"']")
_REASON_ABOVE: Final[re.Pattern[str]] = re.compile(r"^\s*(?:#|\"\"\"|''')|\"\"\"\s*$")


def _has_reason(lines: list[str], index: int) -> bool:
    _, hash_sign, comment = _IGNORE.sub("", lines[index]).partition("#")
    if hash_sign and comment.strip():
        return True
    start = max(0, index - _LOOKBACK)
    return any(_REASON_ABOVE.search(above) for above in lines[start:index])


def _is_hatch(line: str) -> bool:
    return bool(_IGNORE.search(line) or _CAST.search(line))


def check_file(path: Path) -> list[str]:
    """Problems in one Python file, one ``path:line: message`` per hatch without a reason."""
    lines = path.read_text(encoding="utf-8").splitlines()
    return [
        f"{path}:{index + 1}: type escape hatch without a reason comment"
        for index, line in enumerate(lines)
        if _is_hatch(line) and not _has_reason(lines, index)
    ]


def python_files(roots: list[Path]) -> list[Path]:
    """Python files under the roots (a file root is taken as is); virtualenvs and worktrees are skipped."""
    files: list[Path] = []
    for root in roots:
        if not root.exists():
            continue
        candidates = [root] if root.is_file() else sorted(path for path in root.rglob("*.py") if path.is_file())
        files.extend(path for path in candidates if not _SKIP_PARTS.intersection(path.parts))
    return files


class _Args(argparse.Namespace):
    paths: list[Path] = []  # noqa: RUF012 - argparse overwrites it per parse; a mutable default is the argparse idiom


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    _ = parser.add_argument("paths", nargs="*", type=Path, help="files or directories (default: packages scripts)")
    args = parser.parse_args(namespace=_Args())
    roots = args.paths or [Path(root) for root in _DEFAULT_ROOTS]
    problems = [problem for path in python_files(roots) for problem in check_file(path)]
    for problem in problems:
        _ = sys.stderr.write(f"{problem}\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
