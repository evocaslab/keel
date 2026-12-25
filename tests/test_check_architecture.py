"""Tests for scripts/docs/check_architecture.py (the `architecture` gate stage)."""

import subprocess
import sys
from pathlib import Path
from typing import Final

_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
_SCRIPT: Final[Path] = _ROOT / "scripts" / "docs" / "check_architecture.py"
_FENCE: Final[str] = "`" * 3
_GOOD: Final[str] = (
    "Reviewed against the code on 2026-11-01.\n\n"
    f"{_FENCE}mermaid\nflowchart LR\n    accTitle: t\n    accDescr: d\n"
    '    a["A"] --> b[("B")]\n'
    "    classDef service fill:#D9EAF3,stroke:#0072B2,stroke-width:2px,color:#1B1F24\n"
    "    classDef store fill:#E0ECE0,stroke:#2E7D32,stroke-width:2px,color:#1B1F24\n"
    "    class a service\n    class b store\n"
    f"{_FENCE}\n"
)


def _problems(tmp_path: Path, text: str) -> list[str]:
    page = tmp_path / "ARCHITECTURE.md"
    _ = page.write_text(text, encoding="utf-8")
    result = subprocess.run(  # noqa: S603 - the script under test, no shell
        [sys.executable, str(_SCRIPT), str(page)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == (1 if result.stderr else 0)
    return result.stderr.splitlines()


def test_good_page_passes(tmp_path: Path) -> None:
    assert _problems(tmp_path, _GOOD) == []


def test_template_page_passes(tmp_path: Path) -> None:
    assert _problems(tmp_path, (_ROOT / "ARCHITECTURE.md").read_text(encoding="utf-8")) == []


def test_missing_date_and_alt_text(tmp_path: Path) -> None:
    found = _problems(
        tmp_path, _GOOD.replace("Reviewed against the code on 2026-11-01.", "").replace("accTitle: t\n", "")
    )
    assert any("Reviewed" in p for p in found)
    assert any("accTitle" in p for p in found)


def test_foreign_colour_and_unclassed_box(tmp_path: Path) -> None:
    found = _problems(tmp_path, _GOOD.replace("#0072B2", "#FF0000").replace("    class b store\n", ""))
    assert any("classDef service" in p for p in found)
    assert any("box b has no class" in p for p in found)


def test_unclassed_hexagon_box(tmp_path: Path) -> None:
    text = _GOOD.replace('a["A"] --> b[("B")]', 'a["A"] --> b[("B")]\n    pm{{"Process manager"}}')
    assert any("box pm has no class" in p for p in _problems(tmp_path, text))


def test_unclassed_round_box(tmp_path: Path) -> None:
    text = _GOOD.replace('a["A"] --> b[("B")]', 'a["A"] --> b[("B")]\n    cron("Nightly run")')
    assert any("box cron has no class" in p for p in _problems(tmp_path, text))


def test_style_line_is_rejected(tmp_path: Path) -> None:
    found = _problems(tmp_path, _GOOD.replace("    class a", "    style a fill:red\n    class a", 1))
    assert any("style" in p for p in found)
