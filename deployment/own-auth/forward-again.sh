#!/usr/bin/env bash
# "Forward again" with the same release commit, after "Going back" (README "The own login"):
# qa-server stops, and exactly the parked row of migration 2 goes back if there is one (its
# checksum is that of the unchanged 0002_own_auth.sql; without one, day step 3's import applies
# migration 2 itself). Account notices not mailed whose change is older than a day are deleted
# first: the privacy notice keeps such a notice a day, and the new server would mail it however
# old. Then day step 2 again (a new checked dump), day step 3, day steps 4 to 7 and day step 9.
# The web keeps O0's digest until day step 6 replaces it.
#
# Stops, with nothing changed: the own login was abandoned; no way back kept by day step 1;
# QA_SERVER_IMAGE_TAG not the tag day step 1 noted (the new server runs: "Going back" comes
# first). With qa-server stopped: qa-pg does not answer; the parked copy is not one line.
#
#     bash deployment/own-auth/on-turing.sh forward-again
#
# Success line: FORWARD READY: day step 2 next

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
docker compose -p results stop qa-server
case "$(owner_sql "SELECT count(*) FROM _sqlx_migrations WHERE version = 2" || true)" in
    0)
        if [ -e "$W/sqlx-0002.row" ]; then
            [ "$(wc -l <"$W/sqlx-0002.row")" = 1 ] || stop "$W/sqlx-0002.row is not one line"
            # The one command that needs stdin gets the parked row from its file.
            docker exec -i qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -At \
                -c "COPY _sqlx_migrations FROM STDIN" <"$W/sqlx-0002.row"
        else
            echo "nothing parked: day step 3 applies migration 2"
        fi
        ;;
    1) echo "migration 2 is applied already" ;;
    *) stop "cannot count migration 2 in _sqlx_migrations" ;;
esac
TABLES=$(own_login_tables "qa-server stays stopped")
if [ "$TABLES" = t ]; then
    STALE=$(owner_sql "WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND changed_at < (extract(epoch FROM now()) * 1000)::bigint - 86400000 RETURNING 1) SELECT count(*) FROM n")
    echo "account notices older than a day, not mailed, deleted: $STALE"
fi
owner_sql "SELECT version, success FROM _sqlx_migrations ORDER BY version"
echo "FORWARD READY: day step 2 next"
