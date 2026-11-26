# Changelog

What landed on `main`, for people and for agents picking up work.

- **One file per landed branch:** `docs/changelog/YYYY-MM-DD-<branch-slug>.md` (for example
  `2026-10-24-user-sessions.md` for `feat/user-sessions`), so parallel branches never edit the
  same file. Content: a `# Title` with the branch name, then short sections (what changed, tests,
  skipped); link the backlog item it closes.
- Add the entry in the branch itself, before landing.
- Once a month (see [CHORES.md](../CHORES.md)) the month's files can be folded into one
  `YYYY-MM-*.md` archive.
