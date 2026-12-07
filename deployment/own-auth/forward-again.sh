#!/usr/bin/env bash
# "Forward again" with the same release commit, after "Going back" (README "The own login"):
# every parked file is held against the release checked out in $W/src (it holds the row of the
# version in its name, with success t, and the checksum in it is that of the release's
# unchanged file of that version), and _sqlx_migrations must have no migration that release
# lacks. Then qa-server stops and exactly the parked rows of the versions that release has go
# back, in ascending order (a migration of the release that is neither in the table nor parked
# is applied by day step 3's import). A parked row of a version the release does not have
# stays parked, and the step says so, also in its success line: the newer release that
# applied it is not the one checked out. Account notices not mailed whose change
# is older than a day are deleted first: the privacy notice keeps such a notice a day, and the
# new server would mail it however old. Then day step 2 again (a new checked dump), day step 3,
# day steps 4 to 7 and day step 9. The web keeps O0's digest until day step 6 replaces it.
#
# Stops, with nothing changed: the own login was abandoned; no way back kept by day step 1;
# QA_SERVER_IMAGE_TAG not the tag day step 1 noted (the new server runs: "Going back" comes
# first); no release checked out, or one whose migrations are not an unbroken 0001, 0002, …; a
# parked file that is not the row of its version (not one line, not six fields, another
# version, success not t, no checksum of 96 hex digits), or whose checksum is not that of the
# release's file of its version; qa-pg does not answer; _sqlx_migrations has a migration the
# release does not have. With qa-server stopped: qa-pg does not answer, or the own login's
# tables cannot be looked for.
#
#     bash deployment/own-auth/on-turing.sh forward-again
#
# Success line: FORWARD READY: day step 2 next< (STILL PARKED: MIGRATION …), when rows stay parked>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
if [ -e "$W/abandoned" ]; then
    stop "the own login was abandoned ($W/abandoned): there is no way forward from here; nothing was changed"
fi
on_old_server
MIGRATIONS=$(checked_out_migrations "nothing was changed")
checked_out_file() { cat "$W/src/server/migrations-sql/$1"; }
parked_rows_fit_release "$MIGRATIONS" "nothing was changed" checked_out_file
applied_rows_fit_release "$MIGRATIONS" "nothing was changed"
docker compose -p results stop qa-server
restore_parked_rows "$MIGRATIONS" "qa-server stays stopped"
TABLES=$(own_login_tables "qa-server stays stopped")
if [ "$TABLES" = t ]; then
    STALE=$(owner_sql "WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND changed_at < (extract(epoch FROM now()) * 1000)::bigint - 86400000 RETURNING 1) SELECT count(*) FROM n")
    echo "account notices older than a day, not mailed, deleted: $STALE"
fi
owner_sql "SELECT version, success FROM _sqlx_migrations ORDER BY version"
STILL_PARKED=$(parked_versions_release_lacks "$MIGRATIONS")
echo "FORWARD READY: day step 2 next${STILL_PARKED:+ (STILL PARKED: MIGRATION ${STILL_PARKED//$'\n'/ AND })}"
