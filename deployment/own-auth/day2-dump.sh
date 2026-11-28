#!/usr/bin/env bash
# Day step 2: the API goes down, the database is dumped and the dump checked (nothing writes
# now) (README "The own login", "The day"). The dump is the state from before migration 2 and
# the import of this attempt, so it has a name of its own that the weekly backup-qa-pg job
# never touches: pre-own-auth-<UTC date>-<time>-<nanoseconds>.pgdump in the backup volume.
# pg_dump refuses to write over a dump of the same name, so two runs can never share one. Its
# name goes to $W/dumps only after pg-restore-check.sh passed; day step 9 uploads it. Every
# attempt takes one ("Forward again" starts here too).
#
# Stops, with the API left running: no release checked out; no way back kept by day step 1;
# QA_SERVER_IMAGE_TAG not the tag day step 1 noted (the new server runs: "Going back" comes
# first). With the API down: a dump of that name exists; a failing dump or restore check
# (nothing listed then).
#
#     bash deployment/own-auth/on-turing.sh day2-dump
#
# Success line: API DOWN, DUMP <name> CHECKED

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -d "$W/src/deployment" ] || stop "no release is checked out in $W: O1 first"
on_old_server
D=pre-own-auth-$(date -u +%Y%m%d-%H%M%S-%N)
dump_name_ok "$D" || stop "the dump name '$D' is not pre-own-auth-<date>-<time>-<nanoseconds> (GNU date needed)"
docker compose -p results stop qa-server
docker exec qa-pg sh -c "if [ -e /backup/$D.pgdump ] || [ -e /backup/$D.pgdump.part ]; then echo 'STOP: /backup/$D.pgdump exists; run day step 2 again' >&2; exit 1; fi; pg_dump -Fc -U qa_owner -d queer-augsburg -f /backup/$D.pgdump.part && mv /backup/$D.pgdump.part /backup/$D.pgdump"
docker exec -i qa-pg sh -s -- "/backup/$D.pgdump" <"$W/src/deployment/pg-restore-check.sh"
echo "$D" >>"$W/dumps"
echo "API DOWN, DUMP $D CHECKED"
