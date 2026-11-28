#!/usr/bin/env bash
# "Going back" step 2: the old web, pinned again to O0's digest until day step 6 of the next
# attempt, so neither a pull nor an `up` brings the new bundle back (README "The own login",
# "Going back"). Replaces whichever web line the compose file has (the release's tag from day
# step 6, or the staged plain name when the way back starts before it), recreates qa-web, which
# must then run the image ID O0 noted. The other new files stay: the old server ignores
# `auth:`, the old web is not affected by the permissions.
#
# Stops: no O0 record; compose does not name the digest after the edit; qa-web runs another
# image.
#
#     bash deployment/own-auth/on-turing.sh back2-old-web
#
# Success line: OLD WEB RUNNING <digest>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/web-image" ] || stop "$W/web-image is missing; nothing was changed"
read -r ID DIGEST <"$W/web-image"
set_web_image '(:[0-9a-f]{8})?' "$DIGEST"
docker compose -p results pull qa-web
docker compose -p results up -d --no-deps --force-recreate qa-web
RUNS=$(container_image qa-web)
[ "$RUNS" = "$ID" ] || stop "qa-web runs image '$RUNS', not '$ID' that O0 noted"
echo "OLD WEB RUNNING $DIGEST"
