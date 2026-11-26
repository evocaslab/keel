# Backlog

Open requests, proposals and to-dos: **one file per item**, so parallel sessions and branches do not conflict
on a shared table, and an item's status lives next to its request. The general reasoning is in HQ's
[docs-backlog-changelog](https://github.com/evocaslab/hq/blob/main/practices/docs-backlog-changelog.md).

```bash
just docs-backlog                  # open items grouped by status
just docs-backlog --status todo    # one status
just docs-backlog-check            # validate every file (frontmatter, status, id = file name, title)
```

## Item file

`docs/backlog/B-YYMMDD-<slug>.md`: `YYMMDD` is the day the request arrived, `<slug>` a few kebab-case words.

```markdown
---
id: B-261024-example-item     # same as the file name
status: todo                 # see Statuses
requested: 2026-10-24
area: infra                  # see Areas
---

# Short title of the request

What was asked, in the user's words where possible, and why. Links to the pages involved.

## Progress

What is done, what is left, who or what it waits on.
```

Optional fields: `repo: <owner>/<repo>` when the work belongs to another repo,
`owner: user` when only the user can do it (a login, a password, an admin console).

## Statuses

| Status | Meaning |
| --- | --- |
| `idea` | worth doing, not planned yet |
| `todo` | agreed, ready to pick |
| `design` | needs answers or a design before work starts |
| `in-progress` | someone is on it (say which session or branch under Progress) |
| `review` | done from our side, waiting for the user to check or approve |
| `blocked` | waiting on something outside HQ (say what) |
| `later` | deliberately postponed |

There is no `done`: when an item is finished, **delete its file** in the same commit that finishes the work, and say
so in the commit message (`backlog: close B-261024-example-item`). Git history is the record. A partly done item keeps
its file, with the rest under Progress.

## Areas

`product` (features and behavior), `tooling` (justfile, scripts, hooks, CI, agent setup), `deps` (upgrades,
pins), `docs` (everything written down), `review` (findings for another repo). Add areas as the repo needs them.

## Rules for agents

- **Capture as it arrives:** every new request from the user that is not finished in the same session becomes an
  item file right away; so does any follow-up you notice and do not do now (a fix in another repo, a cleanup, a step
  only the user can take).
- **Read before picking work:** run `just docs-backlog` at the start of a task-picking session, and check
  `in-progress` items for stale ones.
- **Other repos:** a finding for another repo becomes an item with `area: review` and `repo:`; the fix
  happens in that repo's own session.
- **Keep items short:** the request, the reason, links. Long design goes into a page under `docs/` (or
  a decision in [../decisions/](../decisions/README.md)), linked from the item.
- **Recurring work is not backlog:** it lives in [CHORES.md](../CHORES.md).
- **Before committing:** `just docs-backlog-check` must pass.
