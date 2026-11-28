#!/usr/bin/env bash
# "Forward with a new release commit", step 1, after "Going back" steps 1 and 2 (README "The own
# login"): the old release goes aside into $W/release-<old sha> (its rendered files, sha, image
# IDs, O2's checksums and the reports), its checkout and import image are removed.
# pre-own-auth stays: it is the state from before the own login, the way back of every attempt.
# Then O1 and O2 for the new commit.
#
# Stops, with nothing changed: no release checked out by a finished O1 (a failed O1 removes its
# own checkout); no pre-own-auth (day step 1 never ran, so there was no attempt to go back from);
# qa-server does not run the tag from before the own login ("Going back" first); release-<old
# sha> exists.
#
#     bash deployment/own-auth/on-turing.sh new-release-set-aside
#
# Success line: RELEASE <old sha> SET ASIDE: O1 AND O2 FOR THE NEW COMMIT NEXT

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] || stop "no release is checked out in $W; nothing was changed"
OLD=$(cat "$W/sha")
[ -s "$W/pre-own-auth/server-tag" ] ||
    stop "$W/pre-own-auth has no server-tag: day step 1 never ran, and this step sets a release aside only after \"Going back\"; nothing was changed"
if [ "$(server_tag)" != "$(cat "$W/pre-own-auth/server-tag")" ]; then
    stop "qa-server does not run the tag from before the own login: \"Going back\" first; nothing was changed"
fi
if [ -e "$W/release-$OLD" ]; then
    stop "$W/release-$OLD exists; nothing was changed"
fi
mkdir "$W/release-$OLD"
for f in staged sha release-images o2-compared.sha256 check.txt import.txt import-again.txt; do
    if [ -e "$W/$f" ]; then
        mv "$W/$f" "$W/release-$OLD/"
    fi
done
git -C "$REPO" worktree remove "$W/src"
docker image rm "qa-migrate:$OLD"
echo "RELEASE $OLD SET ASIDE: O1 AND O2 FOR THE NEW COMMIT NEXT"
