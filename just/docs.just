# Docs housekeeping: the backlog in docs/backlog/ (scripts/docs/backlog.py, a uv script) and maintainer
# questions and manual actions as GitHub issues (scripts/docs/questions.sh, scripts/docs/actions.sh), recurring
# chores (scripts/docs/chores.py, a uv script).

# List the open backlog items by status (--status <s> for one status)
[group('docs')]
[positional-arguments]
docs-backlog *args:
    uv run --script scripts/docs/backlog.py "$@"

# Check the backlog files (frontmatter, status, id = file name)
[group('docs')]
docs-backlog-check:
    uv run --script scripts/docs/backlog.py --check

# List the open maintainer questions (GitHub issues; --answered: only those with an answer)
[group('docs')]
docs-questions *args:
    scripts/docs/questions.sh {{ if args == "--answered" { "answered" } else { "ls" } }}

# Ask the maintainer a question as a GitHub issue: [--blocking] "<question>" <body file|->
[group('docs')]
[positional-arguments]
docs-questions-ask *args:
    scripts/docs/questions.sh ask "$@"

# List the open manual actions (steps only the maintainer can do) of this repo
[group('docs')]
docs-actions:
    scripts/docs/actions.sh ls

# Leave the maintainer a manual action: "<title>" <body file|->
[group('docs')]
[positional-arguments]
docs-actions-add *args:
    scripts/docs/actions.sh add "$@"

# List the recurring chores with their last run (`Chore: <id>` commit trailer) and whether they are due
[group('docs')]
[positional-arguments]
docs-chores *args:
    uv run --script scripts/docs/chores.py "$@"
