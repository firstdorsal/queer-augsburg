#!/usr/bin/env bash
# "Going back" step 1: back to the server from before the own login, inside the 30 days (README
# "The own login", "Going back"). In this order:
#   - the old build must be at hand: the tag day step 1 noted must name the image ID it noted
#     (pulled first when it is not here); otherwise nothing is changed;
#   - qa-server stops; migration 2's row of _sqlx_migrations is parked in $W/sqlx-0002.row (the
#     old server refuses a database with a migration it does not know), copied into a new file
#     and checked first, so a second run never overwrites the one copy "Forward again" needs;
#   - while no server runs, what only the new server's housekeeping would delete (the old one
#     never deletes anything of the own login): every session, link and ceremony, the account
#     notices that were mailed, and those not mailed whose change is older than a day (the
#     privacy notice's day); counts printed. Only when migration 2 made its tables;
#   - Interossea starts again with its restart policy, and only when it answers does the old
#     server start (it reads Interossea's public key at its start and exits without it); it
#     must run the noted image ID and log `Listening on`.
#
# Stops: no day step 1 record; the old tag names another build (nothing changed); qa-pg does not
# answer or the own login's tables cannot be looked for (qa-server stays stopped); Interossea
# does not answer (qa-server not started); the old server runs another image or does not
# listen within 60 s.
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
if [ -z "$(image_id "$SERVER:$OLD")" ]; then
    docker pull "$SERVER:$OLD"
fi
HAVE=$(image_id "$SERVER:$OLD")
if [ "$HAVE" != "$OLD_ID" ]; then
    stop "$SERVER:$OLD is image '$HAVE', not '$OLD_ID' that ran before the own login. If 'docker image inspect $OLD_ID' still finds it: docker tag $OLD_ID $SERVER:$OLD, then run this again; nothing was changed"
fi
docker compose -p results stop qa-server
case "$(owner_sql "SELECT count(*) FROM _sqlx_migrations WHERE version = 2" || true)" in
    1)
        # Into a new file first: a second run must never overwrite the one copy that
        # "Forward again" needs.
        owner_sql "COPY (SELECT * FROM _sqlx_migrations WHERE version = 2) TO STDOUT" >"$W/sqlx-0002.row.new"
        [ "$(wc -l <"$W/sqlx-0002.row.new")" = 1 ] || stop "the copy of migration 2's row is not one line; qa-server stays stopped"
        mv "$W/sqlx-0002.row.new" "$W/sqlx-0002.row"
        owner_sql "DELETE FROM _sqlx_migrations WHERE version = 2"
        ;;
    0) echo "migration 2 is not applied: nothing to park" ;;
    *) stop "cannot count migration 2 in _sqlx_migrations; qa-server stays stopped" ;;
esac
TABLES=$(own_login_tables "qa-server stays stopped")
case "$TABLES" in
    t)
        DELETED=$(owner_sql "WITH s AS (DELETE FROM sessions RETURNING 1), l AS (DELETE FROM magic_link_tokens RETURNING 1), c AS (DELETE FROM webauthn_ceremonies RETURNING 1), n AS (DELETE FROM account_notices WHERE mailed_at IS NOT NULL OR changed_at < (extract(epoch FROM now()) * 1000)::bigint - 86400000 RETURNING 1) SELECT format('%s sessions, %s links, %s ceremonies, %s account notices (mailed, or older than a day)', (SELECT count(*) FROM s), (SELECT count(*) FROM l), (SELECT count(*) FROM c), (SELECT count(*) FROM n))")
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
for i in $(seq 30); do
    LOG=$(docker logs qa-server 2>&1)
    if grep -q 'Listening on' <<<"$LOG"; then
        break
    fi
    if [ "$i" = 30 ]; then
        stop "the old server does not listen (docker logs qa-server)"
    fi
    sleep 2
done
echo "OLD SERVER LISTENING"
