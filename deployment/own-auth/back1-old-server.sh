#!/usr/bin/env bash
# "Going back" step 1: back to the server from before the own login, inside the 30 days (README
# "The own login", "Going back"). In this order:
#   - the old build must be at hand: the tag day step 1 noted must name the image ID it noted
#     (pulled first when it is not here); otherwise nothing is changed;
#   - the row of every migration after 0001 that _sqlx_migrations has is copied into a new file
#     and checked as a row (one line of six fields, its version, success t, a checksum of 96
#     hex digits). A parked file is never written over, so a second run keeps the one copy
#     "Forward again" needs: a row whose file is there already must be the row in that file.
#     Any refusal here changes nothing, qa-server keeps running;
#   - qa-server stops; each checked copy becomes the parked row of its migration (the old
#     server refuses a database with a migration it does not know), in a file of its own,
#     $W/sqlx-<version, four digits>.row ($W/sqlx-0002.row for migration 2), and the rows are
#     deleted in one statement. A file without its row in the table is parked already;
#   - while no server runs, what only the new server's housekeeping would delete (the old one
#     never deletes anything of the own login): every session, link and ceremony, the account
#     notices that were mailed, and those not mailed whose change is older than a day (the
#     privacy notice's day); and every notice of the four kinds the second factor's migration
#     added, which no own login from before it can read (a "Forward again" with such a release
#     would leave its mails failing every minute for the account); counts printed, with the
#     number of those never mailed, for the owner. Only when migration 2 made its tables;
#   - Interossea starts again with its restart policy, and only when it answers does the old
#     server start (it reads Interossea's public key at its start and exits without it); it
#     must run the noted image ID and log `Listening on`.
#
# Stops, with nothing changed: no day step 1 record; a migration beyond the release checked out is
# applied (the release of "After the window" ran); the old tag names another build; qa-pg
# does not answer or answers something else than the versions of _sqlx_migrations; a row cannot
# be copied; the copy of a row is not that row (not one line, not six fields, another version,
# success not t, no checksum of 96 hex digits); a parked file is not the row the table has of
# its migration. With qa-server stopped: the own login's tables cannot be looked for. Then:
# Interossea does not answer (qa-server not started); the old server runs another image or does
# not listen within 60 s.
#
#     bash deployment/own-auth/on-turing.sh back1-old-server
#
# Success line: OLD SERVER LISTENING

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/pre-own-auth/server-tag" ] && [ -s "$W/pre-own-auth/server-image" ] ||
    stop "$W/pre-own-auth has no server-tag and server-image: day step 1 did not run; nothing was changed"
OLD=$(cat "$W/pre-own-auth/server-tag")
OLD_ID=$(cat "$W/pre-own-auth/server-image")
# After the release of "After the window" (a migration beyond the release checked out) there is
# no way back: what it dropped is what the server from before the own login needs.
MIGRATIONS=$(checked_out_migrations "nothing was changed")
APPLIED=$(applied_later_versions "nothing was changed")
if [ -n "$APPLIED" ] && [ "$(tail -n 1 <<<"$APPLIED")" -gt "$(tail -n 1 <<<"$MIGRATIONS" | cut -d' ' -f1)" ]; then
    stop "_sqlx_migrations has migration $(tail -n 1 <<<"$APPLIED"), beyond the release checked out: the release of \"After the window\" ran, and there is no way back from it; nothing was changed"
fi
old_build_at_hand "$OLD" "$OLD_ID" "ran before the own login"
TO_PARK=$(later_rows_to_park "nothing was changed")
docker compose -p results stop qa-server
park_later_rows "$TO_PARK"
TABLES=$(own_login_tables "qa-server stays stopped")
case "$TABLES" in
    t)
        # Its time is written out, not $NOW_MS: server/tests/auth_store.rs runs this line as SQL.
        DELETED=$(owner_sql "WITH s AS (DELETE FROM sessions RETURNING 1), l AS (DELETE FROM magic_link_tokens RETURNING 1), c AS (DELETE FROM webauthn_ceremonies RETURNING 1), n AS (DELETE FROM account_notices WHERE mailed_at IS NOT NULL OR changed_at < (extract(epoch FROM now()) * 1000)::bigint - 86400000 OR kind::text IN ('TotpAdded', 'TotpRemoved', 'SecondFactorsRemoved', 'TotpBlocked') RETURNING mailed_at IS NULL AND kind::text IN ('TotpAdded', 'TotpRemoved', 'SecondFactorsRemoved', 'TotpBlocked') AS unsent) SELECT format('%s sessions, %s links, %s ceremonies, %s account notices (mailed, older than a day, or of the second factor; tell the owner: %s security notices were not mailed)', (SELECT count(*) FROM s), (SELECT count(*) FROM l), (SELECT count(*) FROM c), (SELECT count(*) FROM n), (SELECT count(*) FROM n WHERE unsent))")
        echo "own login deleted: $DELETED"
        ;;
    f) echo "no tables of the own login: nothing to delete" ;;
esac
bash "$W/src/deployment/set-server-image.sh" .env "$OLD"
docker update --restart=always qa-interossea-server qa-interossea-web
docker compose -p results start qa-interossea-server qa-interossea-web
for i in $(seq 60); do
    if docker run --rm --network qa-interossea-server --entrypoint wget postgres:18.6-alpine \
        -q -O /dev/null --post-data= http://qa-interossea-server/api/get_public_key/; then
        break
    fi
    if [ "$i" = 60 ]; then
        stop "Interossea does not answer; qa-server is not started (docker logs qa-interossea-server)"
    fi
    sleep 2
done
docker compose -p results up -d --no-deps qa-server
RUNS=$(container_image qa-server)
[ "$RUNS" = "$OLD_ID" ] || stop "qa-server runs image '$RUNS', not '$OLD_ID' from before the own login"
wait_until_listening "the old server"
echo "OLD SERVER LISTENING"
