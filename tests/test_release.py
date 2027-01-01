"""`scripts/release/release.sh` and `CHANGELOG.md`: compare links stay current on release."""

import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Final

import pytest

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
SCRIPT: Final[Path] = ROOT / "scripts" / "release" / "release.sh"
BASE_URL: Final[str] = "https://github.com/evocaslab/keel"
_LINK_RE: Final[re.Pattern[str]] = re.compile(r"^\[([^\]]+)\]:\s+(\S+)\s*$", re.MULTILINE)
_SECTION_RE: Final[re.Pattern[str]] = re.compile(r"^## \[(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\]", re.MULTILINE)


@pytest.fixture(autouse=True)
def no_git_env(monkeypatch: pytest.MonkeyPatch) -> None:
    # A commit hook exports GIT_DIR, which beats the working folder: without this these tests touch the real repository.
    for name in [name for name in os.environ if name.startswith("GIT_")]:
        monkeypatch.delenv(name)


def _run(argv: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - git and the repository's own script
        argv, cwd=cwd, capture_output=True, text=True, check=False
    )


def _executable(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    _ = path.write_text(text, encoding="utf-8")
    path.chmod(0o755)


def _make_repo(tmp_path: Path, changelog: str) -> Path:
    root = tmp_path / "repo"
    (root / "scripts" / "release").mkdir(parents=True)
    _ = shutil.copy2(SCRIPT, root / "scripts" / "release" / "release.sh")
    _executable(root / "scripts" / "release" / "check.sh", "#!/usr/bin/env bash\nexit 0\n")
    _executable(root / "scripts" / "release" / "gate_passed.sh", "#!/usr/bin/env bash\nexit 0\n")
    _ = (root / "CHANGELOG.md").write_text(changelog, encoding="utf-8")
    git = [
        "git",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "tag.gpgSign=false",
        "-c",
        "core.hooksPath=/dev/null",
    ]
    for argv in (
        ["init", "-q"],
        ["config", "user.name", "t"],
        ["config", "user.email", "t@example.invalid"],
        ["config", "commit.gpgsign", "false"],
        ["config", "tag.gpgSign", "false"],
        ["add", "-A"],
        ["commit", "-q", "-m", "start"],
    ):
        done = _run([*git, *argv], root)
        assert done.returncode == 0, done.stderr
    return root


def test_release_tags_when_changelog_section_and_links_match(tmp_path: Path) -> None:
    changelog = (
        "# Changelog\n\n"
        "## [Unreleased]\n\n"
        "## [0.13.0] - 2027-01-01\n\n"
        f"[Unreleased]: {BASE_URL}/compare/v0.13.0...HEAD\n"
        f"[0.13.0]: {BASE_URL}/compare/v0.12.0...v0.13.0\n"
    )
    repo = _make_repo(tmp_path, changelog)
    done = _run(["scripts/release/release.sh", "0.13.0"], repo)
    assert done.returncode == 0, done.stderr
    assert _run(["git", "rev-parse", "-q", "--verify", "refs/tags/v0.13.0"], repo).returncode == 0


def test_release_fails_when_version_link_line_is_missing(tmp_path: Path) -> None:
    changelog = (
        "# Changelog\n\n"
        "## [Unreleased]\n\n"
        "## [0.13.0] - 2027-01-01\n\n"
        f"[Unreleased]: {BASE_URL}/compare/v0.13.0...HEAD\n"
        f"[0.12.0]: {BASE_URL}/compare/v0.11.0...v0.12.0\n"
    )
    repo = _make_repo(tmp_path, changelog)
    done = _run(["scripts/release/release.sh", "0.13.0"], repo)
    assert done.returncode == 1
    assert "[0.13.0]:" in done.stderr


def test_release_fails_when_unreleased_link_stays_on_older_tag(tmp_path: Path) -> None:
    changelog = (
        "# Changelog\n\n"
        "## [Unreleased]\n\n"
        "## [0.13.0] - 2027-01-01\n\n"
        f"[Unreleased]: {BASE_URL}/compare/v0.12.0...HEAD\n"
        f"[0.13.0]: {BASE_URL}/compare/v0.12.0...v0.13.0\n"
    )
    repo = _make_repo(tmp_path, changelog)
    done = _run(["scripts/release/release.sh", "0.13.0"], repo)
    assert done.returncode == 1
    assert "[Unreleased]:" in done.stderr


def test_repo_changelog_has_compare_links_through_latest_release() -> None:
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    sections = [match.group(1) for match in _SECTION_RE.finditer(text)]
    links = {match.group(1): match.group(2) for match in _LINK_RE.finditer(text)}
    assert sections
    latest = sections[0]
    assert links["Unreleased"] == f"{BASE_URL}/compare/v{latest}...HEAD"
    after_first_tag = sections[: sections.index("0.5.1") + 1]
    for index, version in enumerate(after_first_tag):
        assert version in links, f"missing link line for {version}"
        if version == "0.5.1":
            assert links[version] == f"{BASE_URL}/releases/tag/v0.5.1"
        else:
            previous = after_first_tag[index + 1]
            assert links[version] == f"{BASE_URL}/compare/v{previous}...v{version}"
