"""`scripts/release/gate_passed.sh`: what counts as a gate pass before a release tag."""

import os
import shutil
import subprocess
from pathlib import Path
from typing import Final

import pytest

SCRIPT: Final[Path] = Path(__file__).resolve().parents[1] / "scripts" / "release" / "gate_passed.sh"
URL: Final[str] = "https://example.invalid/run/1"


@pytest.fixture(autouse=True)
def no_git_env(monkeypatch: pytest.MonkeyPatch) -> None:
    # A commit hook exports GIT_DIR, which beats the working folder: without this these tests touch the real repository.
    for name in [name for name in os.environ if name.startswith("GIT_")]:
        monkeypatch.delenv(name)


def _run(argv: list[str], cwd: Path, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - git and the repository's own script
        argv, cwd=cwd, env=env, capture_output=True, text=True, check=False
    )


def _executable(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    _ = path.write_text(text)
    path.chmod(0o755)


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    """Return a one-commit repository without a local pass record."""
    root = tmp_path / "repo"
    (root / "scripts" / "release").mkdir(parents=True)
    _ = shutil.copy2(SCRIPT, root / "scripts" / "release" / "gate_passed.sh")
    _executable(root / "scripts" / "quality" / "gate.sh", "#!/usr/bin/env bash\nexit 1\n")
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]
    git += ["-c", "core.hooksPath=/dev/null"]
    for argv in (["init", "-q"], ["add", "-A"], ["commit", "-q", "-m", "start"]):
        done = _run([*git, *argv], root)
        assert done.returncode == 0, done.stderr
    return root


def _check(repo: Path, gh: str) -> subprocess.CompletedProcess[str]:
    """Run the script with a `gh` that records its arguments and runs the shell line `gh`."""
    tools = repo.parent / "bin"
    _executable(tools / "gh", f'#!/usr/bin/env bash\nprintf "%s\\n" "$*" >"{repo.parent}/gh.args"\n{gh}\n')
    env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    return _run(["scripts/release/gate_passed.sh"], repo, env)


def _head(repo: Path) -> str:
    return _run(["git", "rev-parse", "HEAD"], repo).stdout.strip()


def test_a_green_main_run_of_this_commit_counts(repo: Path) -> None:
    head = _head(repo)
    done = _check(repo, f'echo "{head} completed success {URL}"')
    assert done.returncode == 0, done.stderr
    assert URL in done.stdout
    asked = (repo.parent / "gh.args").read_text()
    for part in ("--workflow check.yml", "--branch main", "--event push", f"--commit {head}"):
        assert part in asked


@pytest.mark.parametrize("answer", ["completed failure", "completed cancelled", "completed skipped", "in_progress"])
def test_a_run_that_is_not_green_does_not_count(repo: Path, answer: str) -> None:
    done = _check(repo, f'echo "{_head(repo)} {answer} {URL}"')
    assert done.returncode == 1
    assert "no gate pass" in done.stderr


def test_another_commit_does_not_count(repo: Path) -> None:
    done = _check(repo, f'echo "{"0" * 40} completed success {URL}"')
    assert done.returncode == 1
    assert "no gate pass" in done.stderr


@pytest.mark.parametrize("gh", ["exit 0", "exit 1"])
def test_no_run_or_no_answer_is_no_pass(repo: Path, gh: str) -> None:
    done = _check(repo, gh)
    assert done.returncode == 1
    assert "no gate pass" in done.stderr


def test_uncommitted_changes_are_no_pass(repo: Path) -> None:
    _ = (repo / "new.txt").write_text("x")
    done = _check(repo, f'echo "{_head(repo)} completed success {URL}"')
    assert done.returncode == 1
    assert "uncommitted" in done.stderr


def test_the_local_record_counts_without_gh(repo: Path) -> None:
    _executable(repo / "scripts" / "quality" / "gate.sh", "#!/usr/bin/env bash\nexit 0\n")
    done = _check(repo, "exit 1")
    assert done.returncode == 0, done.stderr
    assert "local record" in done.stdout
