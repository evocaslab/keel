#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""List or check the open backlog items in docs/backlog/ (one Markdown file per item).

Usage:
    uv run --script scripts/docs/backlog.py [--check] [--status STATUS] [--dir DIR]

Without --check it prints the items grouped by status. With --check it only validates the files
(frontmatter fields, known status, id matching the file name, a title) and exits 1 on problems.
"""

import argparse
import datetime as dt
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Final

_ROOT: Final[Path] = Path(__file__).resolve().parent.parent.parent
_DEFAULT_DIR: Final[Path] = _ROOT / "docs" / "backlog"

# Order in which the listing shows the statuses; "done" is not a status: a done item is deleted.
STATUSES: Final[tuple[str, ...]] = ("in-progress", "review", "blocked", "todo", "design", "idea", "later")
_REQUIRED: Final[tuple[str, ...]] = ("id", "status", "requested", "area")
_ID_RE: Final[re.Pattern[str]] = re.compile(r"^B-\d{6}-[a-z0-9]+(?:-[a-z0-9]+)*$")


@dataclass(frozen=True)
class Item:
    """One backlog file."""

    path: Path
    fields: dict[str, str]
    title: str


def _parse(path: Path) -> Item:
    text = path.read_text(encoding="utf-8")
    fields: dict[str, str] = {}
    body = text
    if text.startswith("---\n"):
        head, sep, rest = text[4:].partition("\n---\n")
        if sep:
            body = rest
            for line in head.splitlines():
                key, colon, value = line.partition(":")
                if colon:
                    fields[key.strip()] = value.strip()
    title = next((line[2:].strip() for line in body.splitlines() if line.startswith("# ")), "")
    return Item(path=path, fields=fields, title=title)


def _problems(item: Item) -> list[str]:
    name = item.path.name
    problems = [f"{name}: missing `{key}`" for key in _REQUIRED if not item.fields.get(key)]
    item_id = item.fields.get("id", "")
    if item_id and item_id != item.path.stem:
        problems.append(f"{name}: id `{item_id}` does not match the file name")
    if item_id and not _ID_RE.match(item_id):
        problems.append(f"{name}: id `{item_id}` is not B-YYMMDD-<kebab-slug>")
    status = item.fields.get("status", "")
    if status and status not in STATUSES:
        hint = " (delete the file when an item is done)" if status == "done" else ""
        problems.append(f"{name}: unknown status `{status}`{hint}")
    requested = item.fields.get("requested", "")
    if requested:
        try:
            _ = dt.date.fromisoformat(requested)
        except ValueError:
            problems.append(f"{name}: `requested` is not a YYYY-MM-DD date")
    if not item.title:
        problems.append(f"{name}: no `# Title` heading")
    return problems


def load(directory: Path) -> list[Item]:
    """Parse every backlog file in the directory, sorted by file name."""
    return [_parse(path) for path in sorted(directory.glob("B-*.md"))]


def check(items: list[Item]) -> list[str]:
    """Return a problem line per invalid field."""
    return [problem for item in items for problem in _problems(item)]


def render(items: list[Item], status: str | None) -> str:
    """Render the items as a Markdown list grouped by status."""
    lines: list[str] = []
    for current in STATUSES:
        if status is not None and current != status:
            continue
        group = [item for item in items if item.fields.get("status") == current]
        if not group:
            continue
        lines.append(f"## {current} ({len(group)})")
        lines.extend(f"- {item.path.stem} [{item.fields.get('area', '')}] {item.title}" for item in group)
        lines.append("")
    return "\n".join(lines)


class _Args(argparse.Namespace):
    check: bool = False
    status: str | None = None
    dir: Path = _DEFAULT_DIR


def main(argv: list[str]) -> int:
    """Run the command line; return the exit code."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0] if __doc__ else None)
    _ = parser.add_argument("--check", action="store_true", help="only validate the files")
    _ = parser.add_argument("--status", choices=STATUSES, help="list only this status")
    _ = parser.add_argument("--dir", type=Path, default=_DEFAULT_DIR, help="backlog directory")
    args = parser.parse_args(argv, namespace=_Args())
    items = load(args.dir)
    problems = check(items)
    if problems:
        _ = sys.stderr.write("\n".join(problems) + "\n")
        return 1
    if not args.check:
        _ = sys.stdout.write(render(items, args.status))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
