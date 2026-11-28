#!/usr/bin/env bash
# O1: the release on turing, days before the downtime (README "The own login", "Before the
# day"): both release images pulled and their image IDs recorded in $W/release-images (day
# steps 4 and 6 run exactly these builds), a checkout of the release commit in $W/src, its
# files rendered with production's config.yml into $W/staged, and the image with the import
# tool (qa-migrate:<sha>). Records the short sha in $W/sha.
#
# Stops, with nothing checked out: no O0 record; a release checked out already, or the remains of
# an O1 cut off before it could clean up (the STOP names the commands); turing's
# config.yml without traefik's address as the trusted proxy; a release whose privacy notice
# still has a placeholder of the owner's; a release image CI never pushed;
# migrations other than 0001 and 0002 ("Going back" parks migration 2 alone); a
# 0002_own_auth.sql that is not the one whose row is parked. After the checkout: the render, a
# staged compose file without exactly one plain web image line, or the build of the import
# image fails; the checkout and $W/staged are then removed again, so O1 can simply run again.
#
#     bash deployment/own-auth/on-turing.sh o1-checkout <short sha>
#
# Success line: RELEASE <sha> PULLED, CHECKED OUT, RENDERED AND BUILT

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

SHA=${1:-}
short_sha "$SHA" "the release"
[ -s "$W/web-image" ] || stop "$W/web-image is missing: O0 first; nothing was changed"
if [ -e "$W/sha" ]; then
    stop "a release is checked out in $W already; for another one see \"Forward with a new release commit\"; nothing was changed"
fi
if [ -e "$W/src" ] || [ -e "$W/staged" ]; then
    stop "an earlier O1 was cut off before it could clean up: git -C $REPO worktree remove --force $W/src; rm -rf $W/staged, then O1 again; nothing was changed"
fi
grep -q '^    trustedProxies: \["192.168.160.27/32"\]$' "$REPO/deployment/config.yml" ||
    stop "$REPO/deployment/config.yml has no line '    trustedProxies: [\"192.168.160.27/32\"]' under reverseProxy (traefik's pinned address on rp); nothing was changed"
git -C "$REPO" fetch origin
# The values only the owner can give stand in the page's source as these literals until then
# (web/src/pages/Impressum.test.ts keeps every placeholder the page renders one of them): the
# web of this release goes live on day step 6 and must not show one.
NOTICE=$(git -C "$REPO" cat-file blob "$SHA:web/src/pages/Impressum.tsx") ||
    stop "git cannot read web/src/pages/Impressum.tsx of $SHA (above); nothing was changed"
for PLACEHOLDER in '<MAIL_OPERATOR>' '<RETENTION_MONTHS>'; do
    if grep -qF -- "$PLACEHOLDER" <<<"$NOTICE"; then
        stop "the release's privacy notice (web/src/pages/Impressum.tsx) still has the owner's placeholder $PLACEHOLDER: fill it on main and take that commit; nothing was changed"
    fi
done
docker pull "$SERVER:$SHA"
docker pull "$WEB:$SHA"
SERVER_ID=$(image_id "$SERVER:$SHA")
WEB_ID=$(image_id "$WEB:$SHA")
[ -n "$SERVER_ID" ] && [ -n "$WEB_ID" ] || stop "the pulled release images have no image ID; nothing was changed"
MIGRATIONS=$(git -C "$REPO" ls-tree --name-only "$SHA" server/migrations-sql/)
if [ "$MIGRATIONS" != "$(printf 'server/migrations-sql/0001_initial.sql\nserver/migrations-sql/0002_own_auth.sql')" ]; then
    stop "the release's migrations are not 0001 and 0002 alone: \"Going back\" parks only migration 2; nothing was changed"
fi
if [ -e "$W/sqlx-0002.row" ]; then
    PARKED=$(cut -f5 "$W/sqlx-0002.row" | sed 's/^\\\\x//')
    RELEASE=$(git -C "$REPO" cat-file blob "$SHA:server/migrations-sql/0002_own_auth.sql" | sha384sum | cut -d' ' -f1)
    if [ "$PARKED" != "$RELEASE" ]; then
        stop "the release's 0002_own_auth.sql is not the one whose row is parked; nothing was changed"
    fi
fi
# A failure from the checkout on removes what this run made: a half-done O1 left in place
# would refuse the next O1 as "checked out already".
undo_checkout() {
    local status=$?
    [ "$status" != 0 ] || return 0
    local removed=1
    rm -rf "$W/staged" "$W/release-images" "$W/sha"
    if [ -e "$W/src" ]; then
        git -C "$REPO" worktree remove --force "$W/src" || removed=
    else
        git -C "$REPO" worktree prune || removed=
    fi
    if [ -n "$removed" ]; then
        echo "STOP: O1 did not finish (above); its checkout and $W/staged are removed again: O1 again once the cause is fixed" >&2
    else
        echo "STOP: O1 did not finish (above), and its checkout could not be removed: git -C $REPO worktree remove --force $W/src, then O1 again" >&2
    fi
}
trap undo_checkout EXIT
git -C "$REPO" worktree add --detach "$W/src" "$SHA"
[ "$(git -C "$W/src" rev-parse --short=8 HEAD)" = "$SHA" ] || stop "$W/src is not at $SHA"
bash "$W/src/deployment/render.sh" "$W/staged" "$REPO/deployment/config.yml"
LINES=$(web_lines "$W/staged/docker-compose.yml" '')
if [ "$LINES" != 1 ]; then
    stop "the staged compose file has $LINES image lines '$WEB', not 1"
fi
(cd "$W/src/server" && docker build -f Dockerfile.migrate -t "qa-migrate:$SHA" .)
printf 'server %s\nweb %s\n' "$SERVER_ID" "$WEB_ID" >"$W/release-images"
echo "$SHA" >"$W/sha"
echo "RELEASE $SHA PULLED, CHECKED OUT, RENDERED AND BUILT"
