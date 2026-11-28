#!/usr/bin/env bash
# Day step 1: the way back, and the new files (README "The own login", "The day"). Notes the
# server's tag (pre-own-auth/server-tag) and the image ID qa-server runs
# (pre-own-auth/server-image, which "Going back" step 1 checks), keeps the three files the
# release changes in $W/pre-own-auth, then copies the staged ones over them. The web's way back
# is O0's record in $W/web-image.
#
# Stops, with nothing changed: an earlier run's pre-own-auth; QA_SERVER_IMAGE_TAG not a short
# sha; qa-server not running the build its tag names locally; no O0 record; a file changed
# since O2 compared it.
#
#     bash deployment/own-auth/on-turing.sh day1-way-back-and-files
#
# Success line: WAY BACK KEPT, NEW FILES IN PLACE

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
if [ -e "$W/pre-own-auth" ]; then
    stop "$W/pre-own-auth exists from an earlier run; nothing was changed"
fi
TAG=$(server_tag)
[[ $TAG =~ ^[0-9a-f]{8}$ ]] || stop "QA_SERVER_IMAGE_TAG is '$TAG', not a short sha; nothing was changed"
RUNNING=$(container_image qa-server)
TAGGED=$(image_id "$SERVER:$TAG")
if [ -z "$RUNNING" ] || [ "$RUNNING" != "$TAGGED" ]; then
    stop "qa-server runs image '$RUNNING', but $SERVER:$TAG is '${TAGGED:-not here}'; nothing was changed"
fi
[ -s "$W/web-image" ] || stop "$W/web-image is missing: O0 first; nothing was changed"
if ! sha256sum --quiet -c "$W/o2-compared.sha256"; then
    stop "a file changed since O2 compared it; run O2 again; nothing was changed"
fi
mkdir "$W/pre-own-auth"
echo "$TAG" >"$W/pre-own-auth/server-tag"
echo "$RUNNING" >"$W/pre-own-auth/server-image"
cp docker-compose.yml config/qa-server.yml config/qa-web.yml "$W/pre-own-auth/"
cp "$W/staged/docker-compose.yml" docker-compose.yml
cp "$W/staged/config/qa-server.yml" "$W/staged/config/qa-web.yml" config/
docker compose -p results config -q
echo "WAY BACK KEPT, NEW FILES IN PLACE"
