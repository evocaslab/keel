#!/usr/bin/env bash
# Claude Code Remote Control sessions in tmux, one per slot, named <machine>-<project>-<slot>.
# The same name is the tmux session and the Remote Control session in claude.ai/code.
# Usage: scripts/claude/claude-tmux.sh [-C <project dir>] up|start <slot> [claude args...] | down <slot> | ls
#   -C     work on another project (any git checkout; default: the repo holding this script)
#   up     start the session if it is not running, then attach (or switch, inside tmux)
#   start  start the session if it is not running; do not attach
#   down   close the session (ends its Claude process)
#   ls     list this machine's sessions for this project
# Slot "rc" is the Remote Control server (`claude remote-control`, restarted when it exits):
# it spawns new sessions (in auto mode) from claude.ai/code or the mobile app; args go to `claude remote-control`.
# Machine id: $CLAUDE_MACHINE_ID, else the short hostname. Runs on Linux and macOS (bash 3.2).
set -euo pipefail

# Lowercase letters, digits and dashes only: tmux rejects '.' and ':' in session names.
slug() {
    printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9-' '-' | sed 's/--*/-/g; s/^-//; s/-$//'
}

# Sessions always start in the main checkout, also when called from a worktree.
project="$(cd "$(dirname "$0")" && pwd)"
if [[ "${1:-}" == -C ]]; then
    project="${2:?-C needs a project directory}"
    shift 2
fi
repo="$(dirname "$(git -C "${project}" rev-parse --path-format=absolute --git-common-dir)")"
machine="$(slug "${CLAUDE_MACHINE_ID:-$(hostname -s)}")"
prefix="${machine}-$(slug "$(basename "${repo}")")-"

usage() {
    sed -n '4,11s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

session_name() {
    local slot
    slot="$(slug "${1:-}")"
    [[ -n "${slot}" ]] || usage
    printf '%s%s' "${prefix}" "${slot}"
}

running() {
    tmux has-session -t "=$1" 2>/dev/null
}

start() {
    local name="$1"
    shift
    if running "${name}"; then
        echo "Running: ${name}"
        return
    fi
    local claude cmd
    claude="$(printf '%q' "${CLAUDE_BIN:-claude}")"
    if [[ "${name}" == "${prefix}rc" ]]; then
        # Spawned sessions are named <machine>-<project>-<random>, next to the numbered slots,
        # and start in auto mode (a later --permission-mode in the args wins).
        cmd="$(printf '%q ' "${claude}" remote-control --name "${name}" \
            --remote-control-session-name-prefix "${prefix%-}" --permission-mode auto "$@")"
        cmd="while :; do ${cmd}; echo \"claude remote-control exited (\$?); restarting in 10 s, Ctrl-C to stop\"; sleep 10; done"
    else
        cmd="$(printf '%q ' "${claude}" --remote-control "${name}" "$@")"
    fi
    tmux new-session -d -s "${name}" -c "${repo}"
    # Typed into the pane's shell: PATH comes from the shell rc, and the pane stays open after Claude exits.
    tmux send-keys -t "=${name}:" "${cmd}" Enter
    echo "Started: ${name} (in ${repo})"
}

attach() {
    # Only from a terminal; scripts and agents just start the session.
    [[ -t 0 && -t 1 ]] || return 0
    if [[ -n "${TMUX:-}" ]]; then
        tmux switch-client -t "=$1"
    else
        tmux attach-session -t "=$1"
    fi
}

action="${1:-}"
[[ $# -gt 0 ]] && shift
case "${action}" in
    up | start)
        name="$(session_name "${1:-}")"
        shift
        start "${name}" "$@"
        if [[ "${action}" == up ]]; then attach "${name}"; fi
        ;;
    down)
        name="$(session_name "${1:-}")"
        if running "${name}"; then
            tmux kill-session -t "=${name}"
            echo "Closed: ${name}"
        else
            echo "Not running: ${name}"
        fi
        ;;
    ls)
        sessions="$(tmux list-sessions -F '#{session_name}#{?session_attached, (attached),}' 2>/dev/null \
            | grep "^${prefix}" || true)"
        echo "${sessions:-No ${prefix}* sessions}"
        ;;
    *) usage ;;
esac
