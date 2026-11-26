#!/usr/bin/env bash
# Manual actions: steps only the maintainer can do, as GitHub issues with the label "manual-action"
# (HQ practices/maintainer-questions.md, "Manual actions").
# Usage: scripts/docs/actions.sh add [--repo <owner/repo>] <title> <body file|-> | ls [--all] | done <n> [note]
#   add   open a manual action in this repo (or --repo); creates the label on first use; prints the issue URL
#   ls    open manual actions of this repo; --all: every repo you can see
#   done  close one of this repo's actions with a note (the maintainer may also just close it)
set -euo pipefail

label="manual-action"

usage() {
    sed -n '4,7s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

# Prints one line per action: "<repo>#<n>  <age in days>d  <title>".
list() {
    local fmt='"\(.r)#\(.number)  \((now - (.createdAt | fromdateiso8601)) / 86400 | floor)d  " + .title'
    if [[ "${1:-}" == --all ]]; then
        gh search issues --label "${label}" --state open --author @me --limit 200 \
            --json repository,number,title,createdAt \
            --jq ".[] | . + {r: .repository.nameWithOwner} | ${fmt}"
    else
        gh issue list --label "${label}" --state open --limit 200 --json number,title,createdAt \
            --jq ".[] | . + {r: \"\"} | ${fmt}"
    fi
}

action="${1:-}"
[[ $# -gt 0 ]] && shift
case "${action}" in
    add)
        repo_args=()
        if [[ "${1:-}" == --repo ]]; then
            [[ $# -ge 2 ]] || usage
            repo_args=(--repo "$2")
            shift 2
        fi
        [[ $# -eq 2 ]] || usage
        gh label create "${label}" "${repo_args[@]+"${repo_args[@]}"}" --color fbca04 \
            --description "A step only the maintainer can do" --force >/dev/null
        gh issue create "${repo_args[@]+"${repo_args[@]}"}" --label "${label}" --title "$1" --body-file "$2"
        ;;
    ls) list "${1:-}" ;;
    done)
        [[ $# -ge 1 ]] || usage
        gh issue close "$1" --comment "${2:-Done.}"
        ;;
    *) usage ;;
esac
