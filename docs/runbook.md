# Runbook

Stub: a repo that runs a service fills in the placeholders (`<…>`) and deletes this line; a repo that does not run
anything deletes the file. Plain, copy-paste-ready commands. Reasoning:
[HQ observability-and-incidents](https://github.com/evocaslab/hq/blob/main/practices/observability-and-incidents.md).
Update it in the same branch as any change that alters a failure mode.

## Run

- Start: `<command>`; stop: `<command>`; restart: `<command>`.
- Config: `<where it lives; names only, never values>`.

## Health and state

- Health: `<URL or command>` (liveness: the process answers; readiness: dependencies and config are fine).
- Which version runs: `<status route or command>`.
- Logs, the last hour: `<command>`; where they live: `<path>`; how long they are kept: `<rotation>`.

## Data

- What is irreplaceable, what is rebuildable, and where each lives: `<inventory>`.
- RPO / RTO: `<lose at most …; back within …>`.
- Back up: `<command or timer>`; restore: `<commands>`; last restore drill: `<date>`.
  See [HQ backup-and-restore](https://github.com/evocaslab/hq/blob/main/practices/backup-and-restore.md).

## Known failures

One entry per failure, each with Symptom, Check, Fix, Verify.

### `<failure name>`

- Symptom: `<what is seen>`
- Check: `<command>`
- Fix: `<command>`
- Verify: `<command>`

## Release and rollback

- Release: `just release-check`, then `<release steps>`.
- Rollback: `<commands>`; if a migration ran, restore the backup first.

## Who to tell, and what never to do

- Tell: `<person or channel>`.
- Never on the live system: `<list>`.
