# Docs housekeeping: maintainer questions and manual actions as GitHub issues, and recurring chores
# (scripts/docs/chores.py, a uv script). The backlog is in HQ.

_backlog_na := "n/a: the tasks of this repo live in HQ's backlog (hq backlog)"

# n/a: list the open backlog items
[group('docs')]
docs-backlog *args:
    @echo "{{ _backlog_na }}"

# n/a: check the backlog files
[group('docs')]
docs-backlog-check:
    @echo "{{ _backlog_na }}"

# List the open maintainer questions (--answered: only those with a comment)
[group('docs')]
docs-questions *args:
    gh issue list --label maintainer-question {{ if args == "--answered" { "--search 'comments:>0'" } else { "" } }}

# Ask the maintainer a question as a GitHub issue: --title "<question>" --body-file <file|->
[group('docs')]
[positional-arguments]
docs-questions-ask *args:
    gh issue create --label maintainer-question "$@"

# List the open manual actions (steps only the maintainer can do) of this repo
[group('docs')]
docs-actions:
    gh issue list --label manual-action

# Leave the maintainer a manual action: --title "<what to do>" --body-file <file|->
[group('docs')]
[positional-arguments]
docs-actions-add *args:
    gh issue create --label manual-action "$@"

# List the recurring chores with their last run (`Chore: <id>` commit trailer) and whether they are due
[group('docs')]
[positional-arguments]
docs-chores *args:
    uv run --script scripts/docs/chores.py "$@"
