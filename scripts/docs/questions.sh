#!/usr/bin/env bash
# Maintainer questions as GitHub issues with the label "maintainer-question" (practices/maintainer-questions.md).
# Usage: scripts/docs/questions.sh ask [--blocking] <title> <body file|-> | ls [--all] | answered [--all]
#                                    | wait [minutes]
#   ask       open a question in this repo (creates the labels on first use); prints the issue URL
#   ls        open questions of this repo; --all: every repo you can see
#   answered  open questions with a comment (any comment is the maintainer's answer)
#   wait      poll every 60 s until an open question of this repo gets a new comment (exit 0, prints it) or the
#             time is up (default 30 min, exit 1); run it in the background so the session wakes when it exits
# Close one after acting on it: gh issue close <n> --comment "Applied in <branch or commit>."
set -euo pipefail

label="maintainer-question"

usage() {
    sed -n '3,10s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

# Prints one line per question: "<repo>#<n>  <age in days>d  <comments>c  <blocking?>  <title>".
list() {
    local min_comments="$1" scope="$2"
    local fmt='select(.c >= '"${min_comments}"')
        | "\(.r)#\(.number)  \((now - (.createdAt | fromdateiso8601)) / 86400 | floor)d  \(.c)c  "
        + (if ([.labels[].name] | index("blocking")) then "BLOCKING  " else "" end) + .title'
    if [[ "${scope}" == --all ]]; then
        gh search issues --label "${label}" --state open --author @me --limit 200 \
            --json repository,number,title,commentsCount,createdAt,labels \
            --jq ".[] | . + {r: .repository.nameWithOwner, c: .commentsCount} | ${fmt}"
    else
        gh issue list --label "${label}" --state open --limit 200 \
            --json number,title,comments,createdAt,labels \
            --jq ".[] | . + {r: \"\", c: (.comments | length)} | ${fmt}"
    fi
}

# One line per open question of this repo: "<n> <comment count>".
counts() {
    gh issue list --label "${label}" --state open --limit 200 --json number,comments \
        --jq '.[] | "\(.number) \(.comments | length)"'
}

wait_answer() {
    local minutes="${1:-30}" start now line n c
    start="$(counts)"
    local deadline=$(($(date +%s) + minutes * 60))
    while [[ "$(date +%s)" -lt "${deadline}" ]]; do
        sleep 60
        now="$(counts)" || continue
        while read -r n c; do
            [[ -n "${n}" ]] || continue
            line="$(grep "^${n} " <<<"${start}" || echo "${n} 0")"
            if [[ "${c}" -gt "${line#* }" ]]; then
                echo "answered: #${n} ($(gh issue view "${n}" --json title --jq .title))"
                gh issue view "${n}" --comments --json comments --jq '.comments[-1].body'
                return 0
            fi
        done <<<"${now}"
    done
    echo "no answer within ${minutes} min" >&2
    return 1
}

action="${1:-}"
[[ $# -gt 0 ]] && shift
case "${action}" in
    ask)
        labels="${label}"
        if [[ "${1:-}" == --blocking ]]; then
            labels="${label},blocking"
            shift
        fi
        [[ $# -eq 2 ]] || usage
        gh label create "${label}" --color d876e3 --description "Waiting for the maintainer" --force >/dev/null
        gh label create blocking --color b60205 --description "Work waits on this answer" --force >/dev/null
        body="$(cat "$2")"
        # Where it was asked from, so a notifier can wake that session when the answer comes.
        if [[ -n "${TMUX:-}" ]]; then
            body+=$'\n\n'"Asked from: tmux session \`$(tmux display-message -p '#S')\` on $(hostname)"
        fi
        gh issue create --label "${labels}" --title "$1" --body "${body}"
        ;;
    ls) list 0 "${1:-}" ;;
    answered) list 1 "${1:-}" ;;
    wait) wait_answer "${1:-30}" ;;
    *) usage ;;
esac
