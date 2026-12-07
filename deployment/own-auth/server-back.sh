#!/usr/bin/env bash
# server-back: from the release of the second factor, or a fix release after it, back to the
# build server-update recorded (README "The own login", "Server updates until After the
# window"). In this order:
#   - nothing is changed before: server-update recorded the way back ($W/pre-second-factor:
#     server-tag, server-image, migrations); the own login was not abandoned; qa-server runs the
#     release $W/sha names, the recorded tag (a second run) or the release $W/previous names (a
#     stop of server-update between its swap and the start); docker says which image runs; the
#     release checked out in $W/src has its migrations; the recorded tag must name the recorded
#     image ID (pulled first when it is not here); the row of every migration _sqlx_migrations
#     has that the recorded build does not have is copied into a new file and checked as a row,
#     as "Going back" step 1 does, and the database's OID is read;
#   - qa-server stops; in one transaction those rows are parked (each in its file, with the
#     database's OID, as "Going back" step 1 parks them; the recorded build refuses a database with
#     a migration it does not know) and, when the recorded build lacks the migration that adds the
#     four kinds of notices of the second factor and that migration ran here (its row is parked now
#     or was before), every such notice not mailed (a claimed one too) is deleted: that build cannot
#     read them, and its mails would fail every minute for the account. It prints the user id and
#     kind of each (no address), the counts by kind and how many security notices were not mailed,
#     for the owner. Nothing else is deleted: sessions and second factors stay, and the next release
#     with the second factor judges every session again;
#   - the recorded tag is set, and qa-server must run the recorded image and log `Listening on`;
#     $W/previous goes.
# While a build without the second factor runs on a database where it ran, no second factor is
# asked for and a passkey logs in by itself again: the success line then ends with ": NO SECOND
# FACTOR IS ASKED FOR, TELL THE MEMBERS", and the owner tells the members. The web stays (the new
# web reads the old server's answers); `web-update <old sha>` brings the old page.
#
# Stops, with nothing changed: no record of server-update; the own login was abandoned; qa-server
# runs none of the tags above; docker cannot say which image runs; no release is checked out in
# $W/src (a stop of server-update in its swap: finish the swap first); the recorded tag names
# another build; qa-pg does not answer with the versions or the OID; a row cannot be copied, its
# copy is no row of that migration, or a parked file is not the row the table has. Every later STOP
# ends with its way out: with qa-server stopped (the transaction failed, nothing parked or deleted),
# run this again or start the release again; once the recorded tag is set (another image, no
# `Listening on` within 60 s), `docker logs qa-server`, then server-update of the release brings it
# back with its rows.
#
#     bash deployment/own-auth/on-turing.sh server-back
#
# Success line: OLD SERVER <tag> LISTENING<: NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
BACK=$W/pre-second-factor
for FILE in server-tag server-image migrations; do
    [ -s "$BACK/$FILE" ] || stop "$BACK has no $FILE: server-update did not record the way back; nothing was changed"
done
if [ -e "$W/abandoned" ]; then
    stop "the own login was abandoned ($W/abandoned): the recorded build would apply its migrations again; nothing was changed"
fi
[ -z "$(half_swap)" ] || stop "server-back waits for a server-update that stopped in its swap$(half_swap); then this again; nothing was changed"
OLD=$(cat "$BACK/server-tag")
OLD_ID=$(cat "$BACK/server-image")
KEEP=$(cat "$BACK/migrations")
RELEASE=$(cat "$W/sha" 2>/dev/null || true)
PREVIOUS_SHA=$(sed -n 's/^sha //p' "$W/previous" 2>/dev/null || true)
TAG=$(server_tag)
if [ "$TAG" != "$RELEASE" ] && [ "$TAG" != "$OLD" ] && { [ -z "$PREVIOUS_SHA" ] || [ "$TAG" != "$PREVIOUS_SHA" ]; }; then
    stop "qa-server runs tag '$TAG': not the release $W/sha names, not $OLD that server-update recorded, not the release $W/previous names (after \"Going back\" the way forward is \"Forward again\"); nothing was changed"
fi
container_image qa-server >/dev/null || stop "docker cannot say which image qa-server runs; nothing was changed"
MIGRATIONS=$(checked_out_migrations "nothing was changed")
SF_VERSION=$(second_factor_version "$MIGRATIONS" "$W/src/server/migrations-sql")
old_build_at_hand "$OLD" "$OLD_ID" "server-update recorded"
TO_PARK=$(later_rows_to_park "nothing was changed" "$KEEP")
# Whether the recorded build lacks the migration that adds the notices' kinds (the probe login
# support uses) while that migration ran here (its row goes now, or went with an earlier
# server-back): only then is there anything it cannot read, and only then did the members have a
# second factor that is not asked for while it runs.
WITHOUT_SECOND_FACTOR=
if [ -n "$SF_VERSION" ] && ! grep -qx "$SF_VERSION" <<<"$KEEP" &&
    { grep -qx "$SF_VERSION" <<<"$TO_PARK" || [ -e "$(parked_row_file "$SF_VERSION")" ]; }; then
    WITHOUT_SECOND_FACTOR=1
fi
# From the stop on, a STOP ends with its way out (PHASE); after a STOP that said its own
# (STOPPED, from lib.sh's stop) the trap says nothing more.
PHASE=
FORWARD="docker logs qa-server; server-update ${RELEASE:-<the release>} brings the release back and puts its parked rows back"
way_out() {
    local status=$?
    [ "$status" != 0 ] || return 0
    case "$PHASE" in
        stopped) echo "STOP: server-back did not finish (above) and qa-server is stopped: run server-back again; while _sqlx_migrations still has the rows (the parking is one transaction), the release starts again with docker compose -p results up -d --no-deps qa-server" >&2 ;;
        old) [ -n "${STOPPED:-}" ] || echo "STOP: server-back did not finish (above) with $OLD set: $FORWARD" >&2 ;;
    esac
}
trap way_out EXIT
PHASE=stopped
docker compose -p results stop qa-server
KINDS="'TotpAdded', 'TotpRemoved', 'SecondFactorsRemoved', 'TotpBlocked'"
NOTICES=
[ -z "$WITHOUT_SECOND_FACTOR" ] || NOTICES="WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND kind::text IN ($KINDS) RETURNING user_id, kind::text AS kind) SELECT line FROM (SELECT 0 AS o, user_id AS u, kind AS k, format('security notice not mailed, deleted: user %s, %s', user_id, kind) AS line FROM n UNION ALL SELECT 1, '', '', 'security notices not mailed, deleted: ' || coalesce((SELECT string_agg(kind || ' ' || c, ', ' ORDER BY kind) FROM (SELECT kind, count(*) AS c FROM n GROUP BY kind) k), 'none') UNION ALL SELECT 2, '', '', format('tell the owner: %s security notices were not mailed', (SELECT count(*) FROM n))) l ORDER BY o, u, k"
park_later_rows "$TO_PARK" "$KEEP" "$NOTICES"
bash "$W/src/deployment/set-server-image.sh" .env "$OLD"
PHASE=old
docker compose -p results up -d --no-deps qa-server
RUNS=$(container_image qa-server) || stop "docker cannot say which image qa-server runs: $FORWARD"
[ "$RUNS" = "$OLD_ID" ] || stop "qa-server runs image '$RUNS', not '$OLD_ID' that server-update recorded: docker tag $OLD_ID $SERVER:$OLD, then server-back again"
wait_until_listening "the old server" "$FORWARD"
PHASE=finished
if [ -e "$W/previous" ]; then rm "$W/previous"; fi
TELL=
[ -z "$WITHOUT_SECOND_FACTOR" ] || TELL=": NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS"
echo "OLD SERVER $OLD LISTENING$TELL"
