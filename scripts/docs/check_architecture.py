#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Check ARCHITECTURE.md against the diagram rules (the `architecture` gate stage).

Usage:
    uv run --script scripts/docs/check_architecture.py [FILE]   (default: ARCHITECTURE.md; no file is fine)

Fails when the page lacks "Reviewed against the code on YYYY-MM-DD", or a Mermaid block lacks `accTitle` or
`accDescr`, uses a theme (`%%{init`), `style` or `linkStyle` lines, defines a `classDef` that is not the HQ palette's,
or has an unclassed flowchart box once it defines classes. Palette:
HQ practices/architecture-diagrams.md#colour. Exit 1 lists one problem per line on stderr.
"""

import re
import sys
from pathlib import Path
from typing import Final

_REVIEWED: Final[re.Pattern[str]] = re.compile(r"Reviewed against the code on \d{4}-\d{2}-\d{2}")
_BLOCK: Final[re.Pattern[str]] = re.compile(r"```mermaid\n(.*?)```", re.DOTALL)
_CLASSDEF: Final[re.Pattern[str]] = re.compile(r"^\s*classDef (\w+) (.+?)\s*$", re.MULTILINE)
_NODE: Final[re.Pattern[str]] = re.compile(r"\b(\w+)(?=\s*(?:\[|\(|\{))")
_CLASSED: Final[re.Pattern[str]] = re.compile(r"^\s*class ([\w,]+) \w+", re.MULTILINE)
_BANNED: Final[re.Pattern[str]] = re.compile(r"%%\{init|^\s*(?:style|linkStyle) ", re.MULTILINE)
_NOT_BOX: Final[tuple[str, ...]] = ("subgraph", "classDef", "class ", "acc")
_PALETTE: Final[dict[str, str]] = {
    "person": "fill:#F2E6ED,stroke:#A8558A,stroke-width:2px,color:#1B1F24",
    "service": "fill:#D9EAF3,stroke:#0072B2,stroke-width:2px,color:#1B1F24",
    "store": "fill:#E0ECE0,stroke:#2E7D32,stroke-width:2px,color:#1B1F24",
    "trigger": "fill:#F1E7D9,stroke:#A35F00,stroke-width:2px,color:#1B1F24",
    "external": "fill:#E9E9E9,stroke:#6E6E6E,stroke-width:2px,color:#1B1F24,stroke-dasharray:5 3",
}


def _unclassed(block: str) -> list[str]:
    """Names of flowchart boxes that no `class` line covers."""
    classed = {name for m in _CLASSED.finditer(block) for name in m.group(1).split(",")}
    nodes: set[str] = set()
    for line in block.splitlines():
        if line.lstrip().startswith(_NOT_BOX) or not any(mark in line for mark in ("-->", "[", "{", "(")):
            continue
        nodes.update(m.group(1) for m in _NODE.finditer(line))
    return sorted(n for n in nodes - classed if any(f"{n}{mark}" in block for mark in "[({"))


def problems(text: str) -> list[str]:
    """Return every rule the page breaks, one message each."""
    found = [] if _REVIEWED.search(text) else ["missing 'Reviewed against the code on YYYY-MM-DD'"]
    for number, match in enumerate(_BLOCK.finditer(text), start=1):
        block = match.group(1)
        where = f"mermaid block {number}"
        found.extend(f"{where}: missing {tag}" for tag in ("accTitle", "accDescr") if tag not in block)
        if _BANNED.search(block):
            found.append(f"{where}: theme, style or linkStyle line (use the palette's classDef)")
        defs = {m.group(1): m.group(2) for m in _CLASSDEF.finditer(block)}
        found.extend(
            f"{where}: classDef {name} is not the palette's"
            for name, spec in defs.items()
            if _PALETTE.get(name) != spec
        )
        if defs and block.lstrip().startswith("flowchart"):
            found.extend(f"{where}: box {name} has no class" for name in _unclassed(block))
    return found


def main(argv: list[str]) -> int:
    """Check the given page (default ARCHITECTURE.md); a missing page passes."""
    path = Path(argv[0] if argv else "ARCHITECTURE.md")
    if not path.exists():
        return 0
    messages = problems(path.read_text(encoding="utf-8"))
    for message in messages:
        _ = sys.stderr.write(f"{path}: {message}\n")
    return 1 if messages else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
