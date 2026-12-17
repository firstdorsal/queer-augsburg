#!/usr/bin/env bash
# A web update from day step 6 until the release of "After the window" (README "The own login",
# "Web updates until After the window"). qa-web is pinned then, so a pull deploys nothing; a
# web fix goes out by its own commit's short sha (its docker-build-web job green), the same way
# as day step 6. The image is pulled before the compose file changes, and the success line names
# the tag it replaced: the way back is the same step with that sha.
#
# Stops, with nothing changed: no short sha; the live web line is not a short-sha tag (before
# day step 6, and after "Going back" step 2, qa-web stays on O0's digest: every web build of
# main has the new login); the image cannot be pulled (CI pushes `:<short sha>` only for the last
# commit of a push to main, after its tests). Then: compose does not name the tag after the
# edit; qa-web runs another image than the one pulled.
#
#     bash deployment/own-auth/on-turing.sh web-update <short sha>
#
# Success line: NEW WEB RUNNING <image> (BEFORE: <image>)

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

short_sha "${1:-}" "the web commit"
cd "$RESULTS"
IMAGE="$WEB:$1"
if [ "$(web_lines docker-compose.yml ':[0-9a-f]{8}')" != 1 ]; then
    stop "qa-web is not on a short-sha tag (day step 6 has not run, or \"Going back\" pinned O0's digest): no web update now; nothing was changed"
fi
BEFORE=$(sed -n -E "s#^ *image: ($WEB_RE:[0-9a-f]{8})\$#\\1#p" docker-compose.yml)
docker pull "$IMAGE" || stop "$IMAGE cannot be pulled (does the commit's docker-build-web job exist and is it green?); nothing was changed"
WANT=$(image_id "$IMAGE")
[ -n "$WANT" ] || stop "$IMAGE has no image ID after the pull; nothing was changed"
set_web_image ':[0-9a-f]{8}' "$IMAGE"
docker compose -p results up -d --no-deps --force-recreate qa-web
RUNS=$(container_image qa-web)
[ "$RUNS" = "$WANT" ] || stop "qa-web runs image '$RUNS', not '$WANT' of $IMAGE; the way back: web-update ${BEFORE##*:}"
echo "NEW WEB RUNNING $IMAGE (BEFORE: $BEFORE)"
