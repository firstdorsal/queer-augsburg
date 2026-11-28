#!/usr/bin/env bash
# Day step 5: Interossea stops; its database keeps running (no writer is left, its weekly dump
# job stays green, and it is the state to go back to) (README "The own login", "The day").
# Both have `restart: always`, with which Docker starts a stopped container again at every
# start of the daemon, so their restart policy goes too. Until "After the window", `up` only
# with service names: a plain `up -d` starts Interossea again.
#
#     bash deployment/own-auth/on-turing.sh day5-stop-interossea
#
# Success line: INTEROSSEA STOPPED

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
docker compose -p results stop qa-interossea-web qa-interossea-server
docker update --restart=no qa-interossea-web qa-interossea-server
echo "INTEROSSEA STOPPED"
