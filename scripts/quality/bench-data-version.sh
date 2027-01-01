#!/usr/bin/env bash
# The numbers of docs/data-version.md: what a version costs to read, and what the counters cost the writers.
#
# Usage: scripts/quality/bench-data-version.sh [rounds] [seconds per run]   (default 7 and 4)
#   Runs keel's own migration in a throwaway PostgreSQL (4 CPUs, 3 GB) and removes it at the end. About five minutes;
#   the quieter the machine, the better. Needs Docker.
#   The data is in memory and every commit waits 2 ms (`commit_delay`), in place of a disk whose speed depends on who
#   else uses it. The kinds of writers take turns in each round, and the median of the rounds is printed.
set -euo pipefail

cd "$(dirname "$0")/../.."
rounds="${1:-7}"
seconds="${2:-4}"
image="$(sed -n 's/^image="\(.*\)"$/\1/p' scripts/quality/with-postgres.sh)"
name="keel-bench-postgres-$$"
schema="migrations/postgres/20270101000001_keel_data_version.sql"

trap 'docker rm -f -v "${name}" >/dev/null 2>&1 || true' EXIT
trap 'exit 143' TERM INT
docker run -d --rm --name "${name}" --cpus 4 --memory 3g --shm-size 256m \
    --tmpfs /var/lib/postgresql:rw,size=2g -e POSTGRES_PASSWORD=test "${image}" \
    -c max_connections=100 -c shared_buffers=512MB -c max_wal_size=512MB \
    -c commit_delay=2000 -c commit_siblings=0 >/dev/null
for _ in $(seq 1 120); do
    if docker exec "${name}" pg_isready -q -h 127.0.0.1 -U postgres; then break; fi
    sleep 0.5
done

sql() { docker exec -i "${name}" psql -h 127.0.0.1 -U postgres -qAt -v ON_ERROR_STOP=1 "$@"; }
median() { sort -n | awk '{ line[NR] = $1 } END { print line[int((NR + 1) / 2)] }'; }

# The query of `DataVersion::computed`, for one table, and the one of `DataVersion::counted_for`.
started="extract(epoch from pg_postmaster_start_time())::text"
computed="select concat_ws('.', ${started}, (select concat(count(*), '-', sum(hashtextextended(concat(tableoid, ' ', ctid, ' ', xmin), 0))) from t))"
counted="select ${started} || '.' || 'keel_data_version'::regclass::oid || '.' || sum(n) from keel_data_version where source = 's' and part in ('', '7')"

# The median of twenty-one runs in one session, after one that warms the cache.
timed() {
    local query="$1" _
    {
        printf '%s\n' '\timing on'
        for _ in $(seq 1 22); do echo "${query};"; done
    } | sql | awk '/^Time:/ { if (n++) print $2 }' | median
}

sql -c "create table t (id int primary key, tenant int not null, body text)"
for rows in 5000 100000 1000000; do
    sql -c "truncate t" \
        -c "insert into t select g, g % 50, repeat('x', 300) from generate_series(1, ${rows}) g" \
        -c "vacuum analyze t"
    echo "read, computed, ${rows} rows: $(timed "${computed}") ms"
done

# The table of the counters starts empty for the writes below: `unwatch` clears it after each run.
sql <"${schema}"
for slots in 1 16; do
    sql -c "truncate keel_data_version" \
        -c "insert into keel_data_version (source, part, n) select 's', p, 1 from unnest(array['', '7']) p, generate_series(1, ${slots})" \
        -c "vacuum analyze keel_data_version"
    echo "read, counted, ${slots} counter rows for the part and ${slots} for all parts: $(timed "${counted}") ms"
done

printf '%s\n' '\set i random(1, 1000000)' 'update t set body = body where id = :i;' |
    docker exec -i "${name}" sh -c 'cat >/tmp/update.sql'
# Updates a second of N writers, each updating a random row of a million.
writes() {
    docker exec "${name}" pgbench -h 127.0.0.1 -U postgres -n -f /tmp/update.sql -c "$1" -j 4 -T "${seconds}" postgres 2>/dev/null |
        awk '/^tps/ { printf "%.0f\n", $3 }'
}
# keel's function: as it is, or (`one`) waiting for the one counter row in place of taking a free one.
slots() {
    local skip=''
    if [[ "$1" == one ]]; then skip='s/ skip locked//'; fi
    sed -n '/^create function keel_data_version_add/,/^end \$\$;/p' "${schema}" |
        sed -e 's/^create function/create or replace function/' -e "${skip}" | sql
}
counter_rows() { sql -c "select coalesce(max(rows), 0) from (select count(*) as rows from keel_data_version group by part) as each"; }
unwatch() {
    sql -c "do \$\$ declare name text; begin for name in select tgname from pg_trigger where tgrelid = 't'::regclass and not tgisinternal loop execute format('drop trigger %I on t', name); end loop; end \$\$" \
        -c "truncate keel_data_version"
}

measured="$(mktemp -d)"
trap 'rm -r "${measured}"; docker rm -f -v "${name}" >/dev/null 2>&1 || true' EXIT
sql -c "truncate keel_data_version"
writes 16 >/dev/null # warms the cache
for _ in $(seq 1 "${rounds}"); do
    for writers in 1 16; do
        for kind in none one free parts; do
            slots "${kind}"
            case "${kind}" in
                none) ;;
                parts) sql -c "select keel_data_version_watch('s', 't', 'tenant')" >/dev/null ;;
                *) sql -c "select keel_data_version_watch('s', 't')" >/dev/null ;;
            esac
            writes "${writers}" >>"${measured}/${writers}-${kind}"
            counter_rows >>"${measured}/${writers}-${kind}-rows"
            unwatch
        done
    done
done
for writers in 1 16; do
    for kind in none one free parts; do
        file="${measured}/${writers}-${kind}"
        echo "writes, ${writers} writers, counters ${kind}: median $(median <"${file}") a second," \
            "all $(sort -n "${file}" | paste -sd ' ' -); most counter rows for a part: $(sort -n "${file}-rows" | tail -n 1)"
    done
done
