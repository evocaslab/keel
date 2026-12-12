# /// script
# requires-python = ">=3.14"
# dependencies = ["pyyaml>=6"]
# ///
"""Read the hook flow manifest, scripts/quality/hook-flow.yaml: every hook's gate tier and effect, one line each.

A module, not a command (needs pyyaml): commit_tier.py checks the file, and stage_kinds.py, fix.py, ship_fix.py,
flow_actions.py and diagrams.py read it. Nothing is implied (practices/gate-tiers.md): a
missing field reads as `unknown`, and a file with a key written twice is unreadable, so a later line never overrides an
earlier one unseen.
"""

from __future__ import annotations

from collections.abc import Hashable, Mapping
from pathlib import Path
from typing import Final, NamedTuple, cast, final, override

import yaml

MANIFEST: Final = "scripts/quality/hook-flow.yaml"
UNKNOWN: Final = "unknown"
CHANGES: Final = "changes files"
TIERS: Final = ("T0", "T1", "T2", "T3", "T4", "manual")  # earliest first: moving right is a later check
EFFECTS: Final = ("check", CHANGES, "writes caches", "publishes")


class Entry(NamedTuple):
    """One line of the manifest."""

    tier: str
    effect: str
    fixer: bool = False


@final
class _Strict(yaml.SafeLoader):
    """A safe loader that refuses a mapping key written twice (PyYAML keeps the last one silently)."""

    @override
    def construct_mapping(self, node: yaml.MappingNode, deep: bool = False) -> dict[Hashable, object]:
        seen: set[object] = set()
        # PyYAML leaves node values untyped.
        for key, _ in cast("list[tuple[yaml.Node, yaml.Node]]", node.value):
            # key.value is Any in the stubs.
            name = cast("object", key.value) if isinstance(key, yaml.ScalarNode) else None
            if isinstance(name, str) and name in seen:
                message = f"key written twice: {name}"
                raise yaml.YAMLError(message)
            seen.add(name if isinstance(name, str) else id(key))
        # The base method is untyped in the stubs.
        return cast("dict[Hashable, object]", super().construct_mapping(node, deep=deep))


def parse(text: str | None) -> dict[str, Entry] | None:
    """Return hook name to entry, in file order; None when there is no text or no readable `hooks:` mapping (pure)."""
    if text is None:
        return None
    try:
        data = cast("object", yaml.load(text, Loader=_Strict))  # noqa: S506 - a SafeLoader subclass
    except yaml.YAMLError:
        return None
    # isinstance leaves the mapping's key and value types unknown; the casts below name them.
    hooks = cast("dict[str, object]", data).get("hooks") if isinstance(data, dict) else None
    if not isinstance(hooks, dict):
        return None
    found: dict[str, Entry] = {}
    # Same as above: the YAML values are untyped.
    for name, value in cast("dict[object, object]", hooks).items():
        row: dict[str, object] = cast("dict[str, object]", value) if isinstance(value, dict) else {}
        tier, effect = str(row.get("tier", UNKNOWN)), str(row.get("effect", UNKNOWN))
        found[str(name)] = Entry(tier, effect, row.get("fixer") is True)
    return found


def load(repo: Path) -> dict[str, Entry] | None:
    """Return the repo's manifest, or None when it has none that can be read."""
    try:
        return parse((repo / MANIFEST).read_text(encoding="utf-8"))
    except OSError, UnicodeDecodeError:
        return None


def fixers(entries: Mapping[str, Entry]) -> tuple[str, ...]:
    """Return the hooks marked `fixer: true`, in manifest order (pure)."""
    return tuple(name for name, entry in entries.items() if entry.fixer)


def unknown_line(name: str) -> str:
    """Return the manifest line to add for a hook nobody reviewed yet (pure)."""
    return f"  {name}: {{tier: {UNKNOWN}, effect: {UNKNOWN}}}"
