#!/usr/bin/env bash
# Day step 2: the API goes down, the database is dumped and the dump checked (nothing writes
# now) (README "The own login", "The day"). The dump is the state from before migration 2 and
# the import of this attempt, so it has a name of its own that the weekly backup-qa-pg job
# never touches: pre-own-auth-<UTC date>-<time>-<nanoseconds>.pgdump in the backup volume.
# pg_dump refuses to write over a dump of the same name, so two runs can never share one. Its
# name goes to $W/dumps only after pg-restore-check.sh passed; day step 9 uploads it. Every
# attempt takes one ("Forward again" starts here too).
#
# The import of day step 3 brings every migration of the release, the second factor's too, so
# qa-pg must log failing statements tersely first (lib.sh, log_errors_tersely).
#
# Stops, with the API left running: the own login was abandoned; no release checked out; no way
# back kept by day step 1; QA_SERVER_IMAGE_TAG not the tag day step 1 noted (the new server runs:
# "Going back" comes first); log_error_verbosity not terse, for the server or a role or the
# database. With the API down: a dump of that name exists; a failing dump or restore check (the
# dump removed again, nothing listed).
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
log_errors_tersely
D=$(new_dump_name own-auth)
docker compose -p results stop qa-server
dump_and_check "$D" "$W/src"
echo "API DOWN, DUMP $D CHECKED"
