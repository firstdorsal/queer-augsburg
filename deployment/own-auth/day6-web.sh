#!/usr/bin/env bash
# Day step 6: the new web, the build of the release commit itself by its tag (`:<short sha>`),
# not `:latest`, which may already be a later web commit (README "The own login", "The day").
# Pulls the tag first and goes on only when it still names the image ID O1 recorded; then
# replaces whichever web line the compose file has (the staged plain name, O0's digest after
# "Forward again", or a tag) and recreates qa-web; then qa-web must run it, and the site must
# answer with the passkey permissions-policy. traefik routes the new container only about 2 s
# after `up` and answers 404 without the header until then, so it asks for up to 30 s.
#
# Stops: no release checked out or no O1 record of its images. With nothing changed (compose
# file and qa-web as before): the tag cannot be pulled, or names another build than O1 pulled.
# After the edit: compose does not name the tag; qa-web runs another image; no passkey header
# within 30 s. The new server runs by then, and the old web cannot log anyone in, so every STOP
# from the pull on ends with the way out: "Going back".
#
#     bash deployment/own-auth/on-turing.sh day6-web
#
# Success line: NEW WEB RUNNING <image>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] || stop "no release is checked out in $W: O1 first"
IMAGE="$WEB:$(cat "$W/sha")"
WANT=$(release_image web)
[ -n "$WANT" ] || stop "$W/release-images names no web image: O1 did not finish"
way_out() {
    [ "$?" = 0 ] || echo 'STOP: day step 6 did not finish (above): "Going back"' >&2
}
trap way_out EXIT
docker pull "$IMAGE" || stop "$IMAGE cannot be pulled; the compose file and qa-web are unchanged"
HAVE=$(image_id "$IMAGE")
if [ "$HAVE" != "$WANT" ]; then
    stop "$IMAGE is now image '$HAVE', not '$WANT' that O1 pulled: the tag was pushed again; the compose file and qa-web are unchanged"
fi
set_web_image '(:[0-9a-f]{8}|@sha256:[0-9a-f]{64})?' "$IMAGE"
docker compose -p results up -d --no-deps --force-recreate qa-web
RUNS=$(container_image qa-web)
[ "$RUNS" = "$WANT" ] || stop "qa-web runs image '$RUNS', not '$WANT'"
for i in $(seq 30); do
    HEADERS=$(curl -sI https://queer-augsburg.de/ || true)
    if grep -qi '^permissions-policy:.*publickey-credentials-create=(self)' <<<"$HEADERS"; then
        break
    fi
    if [ "$i" = 30 ]; then
        stop "the new web does not answer with the passkey permissions-policy (docker logs qa-web)"
    fi
    sleep 1
done
echo "NEW WEB RUNNING $IMAGE"
