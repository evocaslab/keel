#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""List the recurring chores in docs/CHORES.md with the date each last ran and whether it is due.

Usage:
    uv run --script scripts/docs/chores.py [--file FILE] [--repo DIR] [--today YYYY-MM-DD]

A chore ran on the committer date of the newest commit with a `Chore: <id>` trailer reachable
from HEAD. `weekly` chores are due 7 days after that, `monthly` ones after 30; chores tied to an
event ("each session start", "when …") are never due by date. Exits 1 when the table is malformed.
"""

import argparse
import datetime as dt
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Final

_ROOT: Final[Path] = Path(__file__).resolve().parent.parent.parent
_DEFAULT_FILE: Final[Path] = _ROOT / "docs" / "CHORES.md"
_INTERVALS: Final[dict[str, int]] = {"weekly": 7, "monthly": 30}
_MIN_CELLS: Final[int] = 3  # Id, Chore, When
_CHORE_LINE_RE: Final[re.Pattern[str]] = re.compile(r"^Chore:[ \t]*(\S+)[ \t]*$", re.MULTILINE)
_ID_RE: Final[re.Pattern[str]] = re.compile(r"^`([a-z0-9]+(?:-[a-z0-9]+)*)`$")


@dataclass(frozen=True)
class Chore:
    """One row of the chores table."""

    chore_id: str
    name: str
    when: str

    @property
    def interval_days(self) -> int | None:
        """Days between runs, from the first interval word in the `When` column; None for event-driven chores."""
        words = [match.group() for match in re.finditer(r"[a-z]+", self.when.lower())]
        if words[:1] in (["when"], ["each"]):
            return None
        return next((_INTERVALS[word] for word in words if word in _INTERVALS), None)


def load(path: Path) -> tuple[list[Chore], list[str]]:
    """Parse the table rows below the `| Id |` header; return the chores and the problems found."""
    chores: list[Chore] = []
    problems: list[str] = []
    in_table = False
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if line.startswith("| Id |"):
            in_table = True
            continue
        if not in_table or line.startswith("| ---"):
            continue
        if not line.startswith("|"):
            break
        cells = [cell.strip() for cell in line.strip("|").split("|")]
        match = _ID_RE.match(cells[0])
        if len(cells) < _MIN_CELLS or match is None:
            problems.append(f"{path.name}:{number}: the first cell must be a `kebab-id`")
            continue
        chores.append(Chore(chore_id=match.group(1), name=cells[1], when=cells[2]))
    ids = [chore.chore_id for chore in chores]
    problems.extend(f"{path.name}: duplicate id `{i}`" for i in sorted({i for i in ids if ids.count(i) > 1}))
    if not in_table:
        problems.append(f"{path.name}: no `| Id | Chore | When | How |` table")
    return chores, problems


def last_runs(repo: Path) -> dict[str, dt.date]:
    """Map each chore id to the committer date of its newest `Chore:` trailer reachable from HEAD."""
    result = subprocess.run(  # noqa: S603 - fixed git command, no shell
        ["git", "-C", str(repo), "-c", "core.fsmonitor=false", "log", "--format=%x1e%cs%x09%B"],  # noqa: S607
        capture_output=True,
        text=True,
        check=True,
    )
    runs: dict[str, dt.date] = {}
    for record in result.stdout.split("\x1e"):
        day, _, body = record.partition("\t")
        if not body:
            continue
        # Any paragraph counts: a blank line before `Co-Authored-By:` must not hide the `Chore:` line.
        for match in _CHORE_LINE_RE.finditer(body):
            chore_id = match.group(1)
            if chore_id not in runs:
                runs[chore_id] = dt.date.fromisoformat(day.strip())
    return runs


def render(chores: list[Chore], runs: dict[str, dt.date], today: dt.date) -> str:
    """Render one line per chore: id, last run, due state, name."""
    lines: list[str] = []
    for chore in chores:
        last = runs.get(chore.chore_id)
        interval = chore.interval_days
        if interval is None:
            state = "on event"
        elif last is None or (today - last).days >= interval:
            state = "DUE"
        else:
            state = f"in {interval - (today - last).days}d"
        last_text = last.isoformat() if last else "never"
        lines.append(f"{chore.chore_id:<22} {last_text:<10}  {state:<8}  {chore.name}")
    return "\n".join(lines) + "\n"


class _Args(argparse.Namespace):
    file: Path = _DEFAULT_FILE
    repo: Path = _ROOT
    today: str | None = None


def main(argv: list[str]) -> int:
    """Run the command line; return the exit code."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0] if __doc__ else None)
    _ = parser.add_argument("--file", type=Path, default=_DEFAULT_FILE, help="chores Markdown file")
    _ = parser.add_argument("--repo", type=Path, default=_ROOT, help="git repository to read the trailers from")
    _ = parser.add_argument("--today", help="date to compute due chores against (default: today)")
    args = parser.parse_args(argv, namespace=_Args())
    chores, problems = load(args.file)
    if problems:
        _ = sys.stderr.write("\n".join(problems) + "\n")
        return 1
    today = dt.date.fromisoformat(args.today) if args.today else dt.datetime.now(dt.UTC).date()
    _ = sys.stdout.write(render(chores, last_runs(args.repo), today))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
