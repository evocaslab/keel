# Incidents

Post-incident notes. An incident is user-visible downtime, lost or wrong messages, lost data, or anything that
needed manual repair. Fix first, then write the note while it is fresh. Reasoning:
[HQ observability-and-incidents](https://github.com/evocaslab/hq/blob/main/practices/observability-and-incidents.md).

- **One file per incident:** `docs/incidents/I-YYMMDD-<slug>.md` (for example `I-261025-bot-silent.md`).
- Blameless: describe the system and the signals available at the time, never "the agent should have".
- Every follow-up becomes a backlog item at once (`docs/backlog/`), and the note links it; a note without follow-ups
  says why. A near miss deserves a two-line note too.

Template:

```markdown
# I-YYMMDD-<slug>: <one-line title>

## What happened
## Impact
## Timeline
## Cause
## Fix
## What worked / what did not
## Follow-ups
- B-YYMMDD-<slug>
```
