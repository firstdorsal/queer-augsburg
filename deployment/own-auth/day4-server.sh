#!/usr/bin/env bash
# Day step 4: the new server, the build O1 pulled (README "The own login", "The day"). Sets
# QA_SERVER_IMAGE_TAG to the release's short sha, pulls, and starts qa-server only when the
# tag still names the image ID O1 recorded (a tag pushed again since would be another build).
# Then the checks of "After a server update": qa-server runs exactly that image and logs
# `Listening on` within 60 s; its start line about the trusted proxies names traefik's address
# alone (what O1 required of turing's config.yml), it logs that the Interossea login's legacy
# routes are on (cached old bundles renew without pause on a 404), and nothing mentions a dev
# login; _sqlx_migrations has exactly the release's migrations with success = t;
# pg-owner-check.sql passes. Both start lines are matched exactly as the server prints them.
#
# Stops: no release checked out, no O1 record of its images, the own login abandoned, no way back
# kept by day step 1, QA_SERVER_IMAGE_TAG not the tag day step 1 noted (another server runs: after
# server-back the way forward is server-update) or a checkout whose migrations are not an unbroken
# 0001, 0002, … (nothing was changed); the tag names another build than O1 pulled (qa-server not
# started; "Going back"). After the start, with the new server left running ("Going back"): another
# image, no `Listening on` within 60 s, other trusted proxies, no line about the legacy routes or a
# dev login in its log, _sqlx_migrations that cannot be read or does not have exactly the release's
# migrations with success = t, an object qa_app does not own.
#
#     bash deployment/own-auth/on-turing.sh day4-server
#
# Success line: NEW SERVER LISTENING <image ID>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] || stop "no release is checked out in $W: O1 first"
SHA=$(cat "$W/sha")
WANT=$(release_image server)
[ -n "$WANT" ] || stop "$W/release-images names no server image: O1 did not finish"
on_old_server
MIGRATIONS=$(checked_out_migrations "nothing was changed")
bash "$W/src/deployment/set-server-image.sh" .env "$SHA"
docker compose -p results pull qa-server
HAVE=$(image_id "$SERVER:$SHA")
if [ "$HAVE" != "$WANT" ]; then
    stop "$SERVER:$SHA is now image '$HAVE', not '$WANT' that O1 pulled: the tag was pushed again; qa-server is not started, \"Going back\""
fi
docker compose -p results up -d --no-deps qa-server
check_started_server "$WANT" "$MIGRATIONS" '"Going back"'
echo "NEW SERVER LISTENING $WANT"
