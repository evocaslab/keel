# ci/self-hosted-runner: the check job runs on the org's self-hosted runners

Request: R-2611281418-978d.

- `check.yml` takes `runs-on` from the repo variable `RUNNER` (set to `["self-hosted","hq-ci"]`: evocaslab's ephemeral
  containerized runners, listed in the private infrastructure notes), with `ubuntu-latest` as the fallback when it is unset. The repo
  is private and the org's hosted minutes ran out, so the check had stopped running. `release.yml` stays hosted.
- Tests: the `check` run of this branch's pull request, on a self-hosted runner.
