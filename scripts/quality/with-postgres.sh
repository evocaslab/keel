#!/usr/bin/env bash
# Run a command with a throwaway PostgreSQL for the tests (HQ practices/testing.md, "Throwaway service containers").
#
# Usage: scripts/quality/with-postgres.sh <command> [args...]
#   Sets KEEL_TEST_DATABASE_URL for the command. When it is already set, that server is used and nothing is started;
#   its user must be a superuser, it must run with wal_level=logical (the tests of data versions replicate between
#   two databases), and it must never be a production server.
#   Otherwise a container is started on a random loopback port, with its data in memory, and stopped afterwards, also
#   when this script is killed. Needs Docker: without it the script fails.
set -euo pipefail

# Tag and digest: the bytes the last green run used.
image="postgres:18-alpine@sha256:8b91ad9fee480dd9c050dd82285299bd6922db2a7cf19afb00fdb936ec561ce5"

if [[ $# -eq 0 ]]; then
    echo "usage: $0 <command> [args...]" >&2
    exit 2
fi
if [[ -n "${KEEL_TEST_DATABASE_URL:-}" ]]; then
    exec "$@"
fi
if ! command -v docker >/dev/null || ! docker info >/dev/null 2>&1; then
    echo "with-postgres: no Docker. Start it, or set KEEL_TEST_DATABASE_URL to a disposable PostgreSQL." >&2
    exit 1
fi

# A container of an earlier run whose owner is gone without stopping it (a reboot takes the watcher too).
host="$(hostname)"
stale="$(docker ps -a --filter "label=hq.test.app=keel" --filter "label=hq.test.host=${host}" \
    --format '{{.ID}} {{.Label "hq.test.owner.pid"}}')"
while read -r id pid; do
    if [[ -n "${id}" ]] && ! kill -0 "${pid}" 2>/dev/null; then
        docker rm -f -v "${id}" >/dev/null 2>&1 || true
    fi
done <<<"${stale}"

name="keel-test-postgres-$$-${RANDOM}"
now="$(date +%s)"
trap 'docker rm -f -v "${name}" >/dev/null 2>&1 || true' EXIT
trap 'exit 143' TERM INT

docker run -d --rm --name "${name}" \
    --label hq.test=1 --label hq.test.app=keel --label "hq.test.host=${host}" \
    --label "hq.test.owner.pid=$$" --label "hq.test.expires=$((now + 3600))" \
    --memory 1g --tmpfs /var/lib/postgresql:rw,size=512m \
    -e POSTGRES_PASSWORD=test -e POSTGRES_INITDB_ARGS=--no-sync \
    -p 127.0.0.1::5432 "${image}" \
    -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c max_connections=300 -c wal_level=logical >/dev/null

# Stops the container when this script dies without running its trap.
# shellcheck disable=SC2016 # the variables are the watcher's own arguments
nohup bash -c 'while kill -0 "$1" 2>/dev/null; do sleep 5; done; docker rm -f -v "$2"' watcher "$$" "${name}" \
    </dev/null >/dev/null 2>&1 &

# `-h 127.0.0.1`: the server of the first initialisation listens on the socket only, and is restarted after it.
ready=0
for _ in $(seq 1 120); do
    if docker exec "${name}" pg_isready -q -h 127.0.0.1 -U postgres; then
        ready=1
        break
    fi
    sleep 0.5
done
if [[ "${ready}" != 1 ]]; then
    echo "with-postgres: the server did not come up" >&2
    docker logs "${name}" >&2 || true
    exit 1
fi

address="$(docker port "${name}" 5432/tcp | head -n 1)"
export KEEL_TEST_DATABASE_URL="postgres://postgres:test@${address}/postgres"
"$@" --no-fail-fast
