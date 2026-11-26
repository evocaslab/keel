#!/usr/bin/env bash
# Report what this machine has for the project: tools, logins, git setup, hooks, services.
# Usage: scripts/setup/setup-check.sh   (read-only; exits 1 when a required item is missing)
# "need" items are required; "want" items only warn. Runs on Linux and macOS (bash 3.2).
set -euo pipefail

cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
missing=0

row() {
    # row ok|warn|miss <item> <detail>
    local mark
    case "$1" in
        ok) mark="ok  " ;;
        warn) mark="warn" ;;
        *) mark="MISS"; missing=1 ;;
    esac
    printf '%s  %-18s %s\n' "${mark}" "$2" "$3"
}

# tool need|want <command> [fix hint]
tool() {
    local level="$1" cmd="$2" hint="${3:-}" version
    if command -v "${cmd}" >/dev/null 2>&1; then
        version="$({ "${cmd}" --version 2>/dev/null || "${cmd}" -V 2>/dev/null; } | head -n 1 || true)"
        row ok "${cmd}" "${version:-found}"
    elif [[ "${level}" == need ]]; then
        row miss "${cmd}" "${hint}"
    else
        row warn "${cmd}" "${hint}"
    fi
}

echo "== tools"
tool need git "install git"
tool need uv "install uv (https://docs.astral.sh/uv/getting-started/installation/)"
tool need just "just setup-just (or: bash scripts/setup/setup-just.sh)"
tool need gh "install GitHub CLI, then: gh auth login && gh auth setup-git"
tool want node "needed by the markdownlint hook (fnm + Node)"
tool want tmux "install tmux (Claude sessions: just cc-1)"
tool want claude "https://claude.com/claude-code"
if [[ -x .venv/bin/prek ]] || command -v prek >/dev/null 2>&1; then
    row ok prek "$(uv run prek --version 2>/dev/null | head -n 1 || echo found)"
else
    row miss prek "just setup-hooks"
fi

echo "== logins and git"
if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    row ok "gh auth" "$(gh api user --jq .login 2>/dev/null || echo "logged in")"
else
    row miss "gh auth" "gh auth login && gh auth setup-git"
fi
if git config --global --get-regexp '^credential\..*helper$' 2>/dev/null | grep -q 'gh auth git-credential'; then
    row ok "git credentials" "gh"
else
    row warn "git credentials" "gh auth setup-git"
fi
name="$(git config --global user.name || true)"
email="$(git config --global user.email || true)"
if [[ -n "${name}" && -n "${email}" ]]; then
    row ok "git identity" "${name} <${email}>"
else
    row miss "git identity" "git config --global user.name ... && git config --global user.email ..."
fi

echo "== project"
hooks_dir="$(git rev-parse --git-path hooks)"
if [[ -f "${hooks_dir}/pre-commit" ]] && grep -q prek "${hooks_dir}/pre-commit"; then
    row ok "pre-commit hook" "prek"
else
    row miss "pre-commit hook" "just setup-hooks"
fi
if [[ -f "${hooks_dir}/pre-push" ]] && grep -q prek "${hooks_dir}/pre-push"; then
    row ok "pre-push hook" "prek"
else
    row warn "pre-push hook" "just setup-hooks"
fi
cmd="$(basename "$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")")"
if command -v "${cmd}" >/dev/null 2>&1; then
    row ok "${cmd} command" "$(command -v "${cmd}")"
else
    row warn "${cmd} command" "just setup-shortcuts"
fi

if [[ "$(uname -s)" == Linux ]] && command -v systemctl >/dev/null 2>&1; then
    echo "== services"
    if [[ "$(loginctl show-user "$(id -un)" --property=Linger --value 2>/dev/null)" == yes ]]; then
        row ok "linger" "user services run at boot"
    else
        row warn "linger" "sudo loginctl enable-linger $(id -un)"
    fi
    timers="$(systemctl --user list-timers --all --no-legend 'claude-rc-*' 2>/dev/null \
        | grep -o 'claude-rc-[a-z0-9-]*\.timer' | sed 's/\.timer$//' | tr '\n' ' ' || true)"
    row ok "rc autostart" "${timers:-none (just cc-rc-autostart)}"
fi

if [[ "${missing}" -ne 0 ]]; then
    echo "Some required items are missing (MISS)." >&2
    exit 1
fi
