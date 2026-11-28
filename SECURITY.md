# Security

## Supported versions

Only the latest release tag gets fixes. A fix ships as the next patch release; tags are never moved.

## Reporting a vulnerability

Report it privately through GitHub's "Report a vulnerability" button on the repository's Security tab (a private
security advisory), not in a public issue. Say which version or commit you used and how to reproduce it. Expect a
first answer within a week.

## How the dependency tree is checked

`cargo deny check` (advisories, licences, sources and bans from `deny.toml`) is a stage of `just q-check`, the gate
that runs locally and in CI on every push and pull request. No advisory is ignored at present.
