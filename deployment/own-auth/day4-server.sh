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
# Stops: no release checked out, no O1 record of its images, no way back kept by day step 1 or
# a checkout whose migrations are not an unbroken 0001, 0002, … (nothing was changed); the tag
# names another build than O1 pulled (qa-server not started; "Going back"). After the start,
# with the new server left running ("Going back"): another image, no `Listening on` within
# 60 s, other trusted proxies, no line about the legacy routes or a dev login in its log,
# _sqlx_migrations that cannot be read or does not have exactly the release's migrations with
# success = t, an object qa_app does not own.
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
way_back_kept
MIGRATIONS=$(checked_out_migrations "nothing was changed")
bash "$W/src/deployment/set-server-image.sh" .env "$SHA"
docker compose -p results pull qa-server
HAVE=$(image_id "$SERVER:$SHA")
if [ "$HAVE" != "$WANT" ]; then
    stop "$SERVER:$SHA is now image '$HAVE', not '$WANT' that O1 pulled: the tag was pushed again; qa-server is not started, \"Going back\""
fi
docker compose -p results up -d --no-deps qa-server
RUNS=$(container_image qa-server)
[ "$RUNS" = "$WANT" ] || stop "qa-server runs image '$RUNS', not '$WANT': \"Going back\""
for i in $(seq 30); do
    LOG=$(docker logs qa-server 2>&1)
    if grep -q '^Listening on ' <<<"$LOG"; then
        break
    fi
    if [ "$i" = 30 ]; then
        stop "the new server does not listen within 60 s (docker logs qa-server): \"Going back\""
    fi
    sleep 2
done
if grep -qi 'dev login' <<<"$LOG"; then
    stop "the new server's log mentions the dev login: $(grep -i -m 1 'dev login' <<<"$LOG"); \"Going back\""
fi
PROXIES_WANT='auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)'
PROXIES=$(grep '^auth: trusted proxies: ' <<<"$LOG" | sort -u || true)
[ "$PROXIES" = "$PROXIES_WANT" ] ||
    stop "the new server logs '${PROXIES:-no line about its trusted proxies}', not '$PROXIES_WANT': fix reverseProxy.trustedProxies in turing's config.yml; \"Going back\""
LEGACY_WANT='auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release'
grep -qxF "$LEGACY_WANT" <<<"$LOG" ||
    stop "the new server does not log '$LEGACY_WANT': its qa-server.yml lacks auth.interosseaLegacyRoutes: true, and cached old bundles would renew without pause; \"Going back\""
RELEASE_VERSIONS=$(cut -d' ' -f1 <<<"$MIGRATIONS")
APPLIED_VERSIONS=$(owner_sql "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version") ||
    stop "cannot read the versions in _sqlx_migrations: \"Going back\""
[ "$APPLIED_VERSIONS" = "$RELEASE_VERSIONS" ] ||
    stop "_sqlx_migrations has the migrations '${APPLIED_VERSIONS//$'\n'/ }' with success = t, not '${RELEASE_VERSIONS//$'\n'/ }' of the release: \"Going back\""
docker exec -i qa-pg psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg <"$W/src/deployment/pg-owner-check.sql" ||
    stop "pg-owner-check.sql names objects qa_app does not own (above): \"Going back\""
echo "NEW SERVER LISTENING $WANT"
