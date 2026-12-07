#!/usr/bin/env bash
# "Forward with a new release commit", step 1, after "Going back" steps 1 and 2 (README "The own
# login"): the old release goes aside into $W/release-<old sha>-<UTC time> (its rendered files,
# sha, image IDs, O2's checksums and the reports; a release can go aside more than once), its
# checkout and import image are removed. pre-own-auth stays: it is the state from before the own
# login, the way back of every attempt. Then O1 and O2 for the new commit.
#
# Stops, with nothing changed: the own login was abandoned; no release checked out by a finished
# O1 (a failed O1 removes its own checkout); no pre-own-auth (day step 1 never ran, so there was
# no attempt to go back from); qa-server does not run the tag from before the own login ("Going
# back" first).
#
#     bash deployment/own-auth/on-turing.sh new-release-set-aside
#
# Success line: RELEASE <old sha> SET ASIDE IN <directory>: O1 AND O2 FOR THE NEW COMMIT NEXT

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
not_abandoned
[ -s "$W/sha" ] || stop "no release is checked out in $W; nothing was changed"
OLD=$(cat "$W/sha")
on_old_server
set_release_aside "$OLD"
if [ -n "$(image_id "qa-migrate:$OLD")" ]; then
    docker image rm "qa-migrate:$OLD"
fi
echo "RELEASE $OLD SET ASIDE IN ${ASIDE##*/}: O1 AND O2 FOR THE NEW COMMIT NEXT"
