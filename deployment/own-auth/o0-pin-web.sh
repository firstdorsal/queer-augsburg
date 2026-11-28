#!/usr/bin/env bash
# O0: pins qa-web to the build running now, by its Docker Hub digest (README "The own login",
# "Before the day"). Pullable, so update-containers.sh keeps working; fixed, so a pull and `up`
# keep the old bundle after the merge. Only the web's image line of the live compose file
# changes, nothing is recreated. Records `<image ID> <digest>` in $W/web-image, the web's way
# back.
#
# Stops: O0 ran already; the web pinned without the record (an earlier O0 stopped halfway: the
# STOP line names the copy to restore); not exactly one plain web image line; no digest of the
# running image.
#
#     bash deployment/own-auth/on-turing.sh o0-pin-web
#
# Success line: WEB PINNED <digest>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
mkdir -p "$W" && chmod 700 "$W"
if [ -e "$W/web-image" ]; then
    stop "$W/web-image exists, O0 has run: $(cat "$W/web-image")"
fi
if [ "$(web_lines docker-compose.yml '@sha256:[0-9a-f]{64}')" != 0 ]; then
    stop "qa-web is pinned, but $W/web-image is missing: an earlier O0 stopped halfway.
Restore $W/docker-compose.before-web-pin.yml as docker-compose.yml, then run O0 again."
fi
LINES=$(web_lines docker-compose.yml '')
if [ "$LINES" != 1 ]; then
    stop "docker-compose.yml has $LINES image lines '$WEB', not 1; nothing was changed"
fi
ID=$(container_image qa-web)
DIGESTS=$(docker image inspect "$ID" --format '{{range .RepoDigests}}{{println .}}{{end}}')
DIGEST=$(grep -m 1 -E "^(docker\\.io/)?$WEB@sha256:[0-9a-f]{64}\$" <<<"$DIGESTS") ||
    stop "the image qa-web runs ($ID) has no Docker Hub digest of $WEB; nothing was changed"
cp docker-compose.yml "$W/docker-compose.before-web-pin.yml"
set_web_image '' "$DIGEST"
echo "$ID $DIGEST" >"$W/web-image"
echo "WEB PINNED $DIGEST"
