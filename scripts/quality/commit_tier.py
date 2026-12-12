#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = ["typer>=0.15", "pyyaml>=6"]
# ///
"""Say which hooks run at commit (T0) and which wait for the landing (T2), and refuse an unclassified hook.

Usage: scripts/quality/commit_tier.py check [--repo DIR]     (the `commit-tier` prek hook)
       scripts/quality/commit_tier.py missing [--repo DIR] [--write]   the lines to add, all `unknown`
       scripts/quality/commit_tier.py list [--repo DIR]      the landing hooks, one id per line
       scripts/quality/commit_tier.py cheap [--repo DIR]     the cheap hooks, priority up to 48 (`gate.sh --cheap`)
Data: scripts/quality/hook-flow.yaml (hook_flow.py), one line per hook with its tier and effect. Nothing is implied by
a hook's name or by its absence. `just repos-commit` leaves the T2 hooks out on a work branch (scripts/repos/commit.py);
the gate runs them (practices/gate-tiers.md).
`check` prints one line per finding and exits 1:
  - a hook with no line (the message holds the line to add), or a line for no hook;
  - a tier or effect that is `unknown` or not one of the allowed words;
  - a tier its stage cannot have: pre-commit T0 or T2, pre-push T1, otherwise manual, T3 or T4;
  - a T0 hook whose entry starts a test runner (pytest, cargo test, vitest, Playwright);
  - a fixer whose effect is not `changes files`, or one hook id with two tiers (`SKIP` works on ids).
`missing --write` appends the missing lines as `unknown`, which `check` still refuses until a person fills them in.
A repo with no hook-flow.yaml, or one that cannot be read, defers nothing.
"""

from __future__ import annotations

import re
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Annotated, Final, NamedTuple, cast

import typer
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import hook_flow

CONFIG: Final = ".pre-commit-config.yaml"
MANIFEST: Final = hook_flow.MANIFEST
TEST_ID: Final = re.compile(r"-tests(-[a-z])?$")  # a naming habit only: no tier follows from it
CHEAP_PRIORITY: Final = 48  # the cheap group of .pre-commit-config.yaml (its header comment)
RUNNERS: Final = re.compile(r"pytest|vitest|playwright|cargo(-hook\.sh)? +(test|nextest)")
NEW_HEADER: Final = "# Every hook with its gate tier and effect (commit_tier.py check). `unknown` fails.\nhooks:\n"


class Hook(NamedTuple):
    """The parts of a hook definition the tiers depend on; `name` is the alias, else the id."""

    ident: str
    entry: str
    files: str
    exclude: str
    stages: tuple[str, ...]
    name: str

    def at_commit(self) -> bool:
        """Return True when a pre-commit stage run (a commit, the gate) includes the hook."""
        return not self.stages or "pre-commit" in self.stages


def _mapping(value: object) -> dict[str, object]:
    # isinstance cannot narrow YAML's untyped keys and values.
    return cast("dict[str, object]", value) if isinstance(value, dict) else {}


def _items(value: object) -> list[object]:
    # isinstance cannot narrow YAML's untyped items.
    return cast("list[object]", value) if isinstance(value, list) else []


def _load(path: Path) -> dict[str, object]:
    try:
        # safe_load is typed Any; object forces the narrowing below.
        return _mapping(cast("object", yaml.safe_load(path.read_text(encoding="utf-8"))))
    except OSError, UnicodeDecodeError, yaml.YAMLError:
        return {}


def hooks_of(repo: Path) -> list[Hook]:
    """Return the hooks of the repo's config; nothing when it cannot be read."""
    config = _load(repo / CONFIG)
    default = tuple(map(str, _items(config.get("default_stages"))))
    found: list[Hook] = []
    for entry in _items(config.get("repos")):
        for item in map(_mapping, _items(_mapping(entry).get("hooks"))):
            stages = tuple(map(str, _items(item.get("stages")))) or default
            ident = str(item.get("id", ""))
            found.append(
                Hook(
                    ident,
                    str(item.get("entry", "")),
                    str(item.get("files", "")),
                    str(item.get("exclude", "")),
                    stages,
                    str(item.get("alias") or ident),
                ),
            )
    return found


def landing_hooks(repo: Path) -> list[Hook]:
    """Return the hooks a commit on a work branch leaves to the landing, in config order.

    Only a hook whose line says T2; an id used twice is left out only when every one of its lines does.
    """
    entries = hook_flow.load(repo)
    if entries is None:
        return []
    at_commit = [hook for hook in hooks_of(repo) if hook.at_commit()]
    stays = {h.ident for h in at_commit if h.name not in entries or entries[h.name].tier != "T2"}
    return [hook for hook in at_commit if hook.ident not in stays]


def cheap_hooks(repo: Path) -> list[str]:
    """Return the hooks up to the cheap priority group: the fixers and the quick read-only checks.

    prek gives a hook without `priority` its position in the file.
    """
    config = _load(repo / CONFIG)
    raw = [_mapping(item) for entry in _items(config.get("repos")) for item in _items(_mapping(entry).get("hooks"))]
    found: list[str] = []
    for position, (hook, item) in enumerate(zip(hooks_of(repo), raw, strict=True)):
        priority = item.get("priority")
        if hook.at_commit() and (priority if isinstance(priority, int) else position) <= CHEAP_PRIORITY:
            found.append(hook.ident)
    return found


def wakes(hook: Hook, path: str) -> bool:
    """Return True when a change of `path` starts the hook, by its `files:` and `exclude:` (pure)."""
    return bool(re.search(hook.files, path)) and not (hook.exclude and re.search(hook.exclude, path))


def deferred(repo: Path, staged: Sequence[str]) -> list[str]:
    """Return the landing hooks the staged files would start (a filter that cannot be read defers nothing)."""
    found: list[str] = []
    for hook in landing_hooks(repo):
        try:
            if any(wakes(hook, path) for path in staged):
                found.append(hook.ident)
        except re.error:
            continue
    return found


def _stage_tiers(hook: Hook) -> tuple[str, ...]:
    if hook.at_commit():
        return ("T0", "T2")
    return ("T1",) if "pre-push" in hook.stages else ("manual", "T3", "T4")


def missing_of(hooks: Sequence[Hook], entries: Mapping[str, hook_flow.Entry]) -> list[str]:
    """Return the names of the hooks with no line, in config order (pure)."""
    return list(dict.fromkeys(hook.name for hook in hooks if hook.name not in entries))


def _entry_findings(hook: Hook, entry: hook_flow.Entry) -> list[str]:
    found: list[str] = []
    allowed = _stage_tiers(hook)
    if entry.tier not in allowed:
        found.append(f"{hook.name}: tier `{entry.tier}`; its stage allows {' or '.join(allowed)}")
    if entry.effect not in hook_flow.EFFECTS:
        found.append(f"{hook.name}: effect `{entry.effect}`; one of {', '.join(hook_flow.EFFECTS)}")
    if entry.fixer and entry.effect != hook_flow.CHANGES:
        found.append(f"{hook.name}: a fixer's effect is `{hook_flow.CHANGES}`, not `{entry.effect}`")
    if entry.tier == "T0" and RUNNERS.search(hook.entry):
        found.append(f"{hook.name}: its entry runs a test runner; its tier is T2, not T0")
    return found


def findings(hooks: Sequence[Hook], entries: Mapping[str, hook_flow.Entry]) -> list[str]:
    """Return one line per classification defect (pure)."""
    names = [hook.name for hook in hooks]
    found = [
        f"{name}: two hooks have this name; give one an `alias`"
        for name in sorted({n for n in names if names.count(n) > 1})
    ]
    found += [f"{name}: listed in {MANIFEST} but no hook has this name" for name in entries if name not in names]
    found += [
        f"{name}: not in {MANIFEST}; add this line and replace each `unknown`: `{hook_flow.unknown_line(name).strip()}`"
        for name in missing_of(hooks, entries)
    ]
    tiers: dict[str, set[str]] = {}
    for hook in hooks:
        entry = entries.get(hook.name)
        if entry is None:
            continue
        found += _entry_findings(hook, entry)
        if hook.at_commit():
            tiers.setdefault(hook.ident, set()).add(entry.tier)
    found += [f"{ident}: one hook id with two tiers; `SKIP` works on ids" for ident, t in tiers.items() if len(t) > 1]
    return found


app = typer.Typer(add_completion=False, no_args_is_help=True)
Repo = Annotated[Path, typer.Option(help="the repo's root")]
CWD: Final = Path()


@app.command()
def check(*, repo: Repo = CWD) -> None:
    """Exit 1 and one line per hook without a sound tier and effect."""
    entries = hook_flow.load(repo)
    if entries is None:
        typer.echo(f"{MANIFEST}: missing or unreadable (a name written twice counts); `missing --write` starts one")
        sys.exit(1)
    found = findings(hooks_of(repo), entries)
    for line in found:
        typer.echo(line)
    if found:
        sys.exit(1)


@app.command()
def missing(
    *,
    repo: Repo = CWD,
    write: Annotated[bool, typer.Option("--write", help="Append the lines to the manifest.")] = False,
) -> None:
    """Print a line, all `unknown`, for each hook the manifest lacks; exit 1 when any is missing."""
    path = repo / MANIFEST
    entries = hook_flow.load(repo)
    if entries is None and path.exists():
        typer.echo(f"{MANIFEST}: unreadable; fix it first, nothing written")
        sys.exit(2)
    names = missing_of(hooks_of(repo), entries or {})
    lines = [hook_flow.unknown_line(name) for name in names]
    for line in lines:
        typer.echo(line)
    if lines and write:
        text = path.read_text(encoding="utf-8") if path.exists() else NEW_HEADER
        path.parent.mkdir(parents=True, exist_ok=True)
        _ = path.write_text(text.rstrip("\n") + "\n" + "".join(f"{line}\n" for line in lines), encoding="utf-8")
        typer.echo(f"appended {len(lines)} line(s) to {MANIFEST}; `check` fails until each `unknown` is replaced")
    if lines:
        sys.exit(1)


@app.command()
def cheap(*, repo: Repo = CWD) -> None:
    """Print the cheap hooks (`gate.sh --cheap`); exit 1 when there are none, so nothing passes without a check."""
    found = cheap_hooks(repo)
    for name in found:
        typer.echo(name)
    if not found:
        sys.exit(1)


@app.command("list")
def list_hooks(*, repo: Repo = CWD) -> None:
    """Print the landing hooks."""
    for hook in landing_hooks(repo):
        typer.echo(hook.ident)


if __name__ == "__main__":
    app()
