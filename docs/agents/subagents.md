# Subagents and the local model

Reasoning, tiers and tested models: HQ
[subagents-and-context](https://github.com/evocaslab/hq/blob/main/practices/subagents-and-context.md) and
[local-llm](https://github.com/evocaslab/hq/blob/main/practices/local-llm.md). This page is the binding short version.

## Brief footer for agents that implement or land work

- Run the gate in the foreground (or wait for it in the foreground); leave no background task at hand-back, and never
  hand back while a child task runs.
- Edit with the editor tools, not `sed -i` or `perl -pi` on tracked files.
- End the final report with a block the delegator can check: branch, final commit, gate result, whether it landed.
- The delegator checks it with `just q-landed <commit>` before telling anyone it is done; a report is a claim, not proof.

## Local model (where HQ's `just llm-*` runs on this machine)

Use it before a paid tier for checkable text jobs, and say so in the report: `gemma4:12b` as a second opinion on a diff
(read each finding against the code; it raises false alarms), `qwen3.5:9b` for OCR, extraction into JSON (validate it)
and log triage. Never for design or subtle logic. Check `just llm-status` first, skip it while a gate runs, cap the
reply length, and skip it when Ollama is down.
