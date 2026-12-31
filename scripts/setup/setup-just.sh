#!/usr/bin/env bash
# Install `just` for the current user (outside the project venv) and its shell completion.
# Usage: scripts/setup/setup-just.sh [bash|zsh|fish]
#   The completion goes to the shell you ran this from (found by walking up the process tree, past just, sh and
#   wrapper scripts), else your login shell ($SHELL); name a shell to override.
# Needs only uv, so it also works before `just` exists: `bash scripts/setup/setup-just.sh`.
# Runs on Linux and macOS; reruns upgrade `just` and leave the completion as is (fish: regenerated).
set -euo pipefail

usage() {
    sed -n '3,5s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

# First interactive-shell name among the ancestors of this script, else the login shell.
detect_shell() {
    local pid="${PPID}" name hops=0
    while [[ "${pid}" =~ ^[0-9]+$ && "${pid}" -gt 1 && ${hops} -lt 16 ]]; do
        name="$(ps -o comm= -p "${pid}" 2>/dev/null)" || break
        name="${name##*/}"
        name="${name#-}" # login shells show as -bash, -zsh
        case "${name}" in
            bash | zsh | fish | nu | elvish | pwsh)
                printf '%s\n' "${name}"
                return
                ;;
            *) ;; # not a shell: keep walking up
        esac
        pid="$(ps -o ppid= -p "${pid}" 2>/dev/null | tr -d ' ')" || break
        hops=$((hops + 1))
    done
    basename "${SHELL:-bash}"
}

case "${1:-}" in
    -h | --help) usage ;;
    "") shell_name="$(set -e; detect_shell)" ;;
    *) shell_name="$1" ;;
esac

uv tool install --upgrade rust-just
bin_dir="$(uv tool dir --bin)"
just_bin="${bin_dir}/just"
"${just_bin}" --version

case ":${PATH}:" in
    *":${bin_dir}:"*) ;;
    *) echo "Add ${bin_dir} to PATH (or run: uv tool update-shell)." ;;
esac

case "${shell_name}" in
    bash | zsh)
        # A block added once (same as README "Install just"). It puts uv's bin dir on PATH itself: terminals that
        # start a non-login shell read only the rc file, not ~/.profile, and a bare `eval "$(just ...)"` there
        # fails with "Command 'just' not found".
        rc="${HOME}/.bashrc"
        [[ "${shell_name}" == bash ]] || rc="${ZDOTDIR:-${HOME}}/.zshrc"
        marker="# just: uv tool bin dir on PATH, then completion (added by scripts/setup/setup-just.sh)"
        rc_bin="${bin_dir}"
        # shellcheck disable=SC2016  # $HOME stays literal in the rc file
        [[ "${bin_dir}" != "${HOME}"/* ]] || rc_bin='$HOME'"${bin_dir#"${HOME}"}"
        # shellcheck disable=SC2016  # the single quotes keep $PATH and the command substitution literal for the rc file
        block="${marker}
case \":\${PATH}:\" in *\":${rc_bin}:\"*) ;; *) export PATH=\"${rc_bin}:\${PATH}\" ;; esac
"'command -v just >/dev/null 2>&1 && eval "$(just --completions '"${shell_name}"')"'
        # The first version added only this line; the block replaces it in place.
        # shellcheck disable=SC2016  # literal rc line
        old_line='eval "$(just --completions '"${shell_name}"')"'
        if grep -qsxF "${marker}" "${rc}"; then
            echo "Completion (${shell_name}) already in ${rc}"
        elif grep -qsxF "${old_line}" "${rc}"; then
            tmp="$(mktemp)"
            awk -v old="${old_line}" -v block="${block}" '$0 == old { print block; next } { print }' "${rc}" >"${tmp}"
            cat "${tmp}" >"${rc}" # keeps the file's mode and a symlinked rc
            rm -f "${tmp}"
            echo "Completion (${shell_name}) in ${rc} updated: it now works in non-login shells (open a new shell)."
        else
            printf '\n%s\n' "${block}" >>"${rc}"
            echo "Completion (${shell_name}) added to ${rc} (open a new shell)."
        fi
        [[ "${shell_name}" == bash ]] || echo "zsh: the block works only after compinit runs (oh-my-zsh and similar frameworks run it for you)."
        ;;
    fish)
        # fish autoloads completions from this directory; rewriting it keeps it in step with the installed just.
        dir="${XDG_CONFIG_HOME:-${HOME}/.config}/fish/completions"
        mkdir -p "${dir}"
        "${just_bin}" --completions fish >"${dir}/just.fish"
        echo "Completion (fish) written to ${dir}/just.fish"
        ;;
    *) echo "No completion set up for ${shell_name}; see: just --completions --help" ;;
esac
