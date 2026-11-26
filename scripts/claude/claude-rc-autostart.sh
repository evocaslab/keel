#!/usr/bin/env bash
# Autostart the Claude Remote Control server (tmux slot "rc") of a project at boot and restore it when it is gone.
# One timer per project, so several projects can autostart side by side.
# Usage: scripts/claude/claude-rc-autostart.sh on [-C <dir>] [claude remote-control args...] | off [-C <dir>] | ls
#   on   install and enable the project's autostart; args are baked into it (rerun to change them)
#   off  disable and remove it (the running server stays; close it with claude-tmux.sh down rc)
#   ls   list every project's autostart on this machine
#   -C   the project (any git checkout; default: the repo holding this script)
# Linux: systemd user units (no sudo; at boot only with `loginctl enable-linger`). macOS: a launch agent (at login).
set -euo pipefail

usage() {
    sed -n '4,8s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

# Same slug as claude-tmux.sh: lowercase letters, digits and dashes.
slug() {
    printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9-' '-' | sed 's/--*/-/g; s/^-//; s/-$//'
}

here="$(cd "$(dirname "$0")" && pwd)"
script="${here}/claude-tmux.sh"
unit_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
agent_dir="${HOME}/Library/LaunchAgents"

action="${1:-}"
[[ $# -gt 0 ]] && shift
dir="${here}"
if [[ "${1:-}" == -C ]]; then
    dir="${2:?-C needs a project directory}"
    shift 2
fi
repo="$(dirname "$(git -C "${dir}" rev-parse --path-format=absolute --git-common-dir)")"
project="$(slug "$(basename "${repo}")")"
name="claude-rc-${project}"
label="local.claude-rc.${project}"

check_args() {
    local arg
    for arg in "$@"; do
        # Baked into a quoted ExecStart= line or a plist string: keep to plain flag and value characters.
        [[ "${arg}" =~ ^[A-Za-z0-9=._,:/-]+$ ]] || { echo "Unsupported argument: ${arg}" >&2; exit 2; }
    done
}

launchd_on() {
    local args="" env="" arg tmp plist="${agent_dir}/${label}.plist"
    for arg in "$@"; do
        args="${args}        <string>${arg}</string>\\n"
    done
    # Keep the session names the same as in a terminal.
    if [[ -n "${CLAUDE_MACHINE_ID:-}" ]]; then
        env="        <key>CLAUDE_MACHINE_ID</key>\\n        <string>${CLAUDE_MACHINE_ID}</string>\\n"
    fi
    tmp="$(mktemp)"
    # Multi-line values go in with awk (its -v expands \n): BSD sed cannot put newlines in a replacement.
    awk -v args="${args}" -v env="${env}" '$0 == "@ARGS@    </array>" { printf "%s    </array>\n", args; next }
        $0 == "@ENV@    </dict>" { printf "%s    </dict>\n", env; next } { print }' "${here}/claude-rc.plist" \
        | sed -e "s|@LABEL@|${label}|" -e "s|@REPO@|${repo}|g" -e "s|@SCRIPT@|${script}|" -e "s|@PROJECT@|${project}|" \
            -e "s|@PATH@|${PATH}|" -e "s|@LOG@|${HOME}/Library/Logs/${name}.log|" >"${tmp}"
    plutil -lint "${tmp}" >/dev/null
    mkdir -p "${agent_dir}"
    launchctl bootout "gui/$(id -u)/${label}" 2>/dev/null || true
    install -m 644 "${tmp}" "${plist}"
    rm -f "${tmp}"
    launchctl bootstrap "gui/$(id -u)" "${plist}"
    echo "Autostart on: ${repo} (${plist}, log ~/Library/Logs/${name}.log)"
}

launchd_off() {
    launchctl bootout "gui/$(id -u)/${label}" 2>/dev/null || true
    rm -f "${agent_dir}/${label}.plist"
    echo "Autostart off: ${repo}; the server keeps running until: ${script} -C ${repo} down rc"
}

launchd_ls() {
    local f
    for f in "${agent_dir}"/local.claude-rc.*.plist; do
        [[ -e "${f}" ]] || { echo "No autostarted projects"; return; }
        basename "${f}" .plist
    done
}

systemd_on() {
    local args env_line="" tmp
    args="$(printf '%q ' "$@")"
    [[ $# -gt 0 ]] || args=""
    # Keep the session names the same as in a terminal.
    [[ -z "${CLAUDE_MACHINE_ID:-}" ]] || env_line="Environment=CLAUDE_MACHINE_ID=${CLAUDE_MACHINE_ID}"
    tmp="$(mktemp -d)"
    # shellcheck disable=SC2064  # expand now: tmp is local
    trap "rm -rf '${tmp}'" EXIT
    sed -e "s|@REPO@|${repo}|g" -e "s|@SCRIPT@|${script}|" -e "s|@PROJECT@|${project}|" -e "s|@ENV@|${env_line}|" \
        -e "s|@ARGS@|${args% }|" "${here}/claude-rc.service" >"${tmp}/${name}.service"
    sed -e "s|@REPO@|${repo}|g" "${here}/claude-rc.timer" >"${tmp}/${name}.timer"
    mkdir -p "${unit_dir}"
    install -m 644 "${tmp}/${name}.service" "${tmp}/${name}.timer" "${unit_dir}/"
    systemctl --user daemon-reload
    systemctl --user enable --now "${name}.timer"
    systemctl --user start "${name}.service"
    echo "Autostart on: ${repo} (${name}.timer; log: journalctl --user -u ${name})"
    if [[ "$(loginctl show-user "$(id -un)" --property=Linger --value 2>/dev/null)" != yes ]]; then
        echo "Lingering is off: it starts at login, not at boot (sudo loginctl enable-linger $(id -un))" >&2
    fi
}

systemd_off() {
    systemctl --user disable --now "${name}.timer" 2>/dev/null || true
    rm -f "${unit_dir}/${name}.service" "${unit_dir}/${name}.timer"
    systemctl --user daemon-reload
    echo "Autostart off: ${repo}; the server keeps running until: ${script} -C ${repo} down rc"
}

systemd_ls() {
    systemctl --user --no-pager list-timers 'claude-rc-*'
}

if [[ "$(uname -s)" == Darwin ]]; then
    backend=launchd
elif command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    backend=systemd
else
    echo "No systemd user manager here; start the server by hand: ${script} -C ${repo} up rc" >&2
    exit 1
fi

case "${action}" in
    on) check_args "$@"; "${backend}_on" "$@" ;;
    off) "${backend}_off" ;;
    ls) "${backend}_ls" ;;
    *) usage ;;
esac
