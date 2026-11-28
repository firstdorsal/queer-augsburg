#!/usr/bin/env bash
# "Forward with a new release commit", step 4, after O1 and O2 for the new commit (README "The
# own login"): the new release's files in place of the old one's, the web kept on O0's digest.
# Then "Forward again", day steps 2 to 7 and day step 9.
#
# Stops, with nothing changed: qa-server does not run the tag from before the own login; a file
# changed since O2 compared it. Then: compose does not name O0's digest.
#
#     bash deployment/own-auth/on-turing.sh new-release-files
#
# Success line: NEW RELEASE FILES IN PLACE, WEB ON O0'S DIGEST (<image ID>)

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
if [ "$(server_tag)" != "$(cat "$W/pre-own-auth/server-tag")" ]; then
    stop "qa-server does not run the tag from before the own login: \"Going back\" first; nothing was changed"
fi
if ! sha256sum --quiet -c "$W/o2-compared.sha256"; then
    stop "a file changed since O2 compared it; run O2 again; nothing was changed"
fi
read -r ID DIGEST <"$W/web-image"
cp "$W/staged/docker-compose.yml" docker-compose.yml
cp "$W/staged/config/qa-server.yml" "$W/staged/config/qa-web.yml" config/
set_web_image '' "$DIGEST"
echo "NEW RELEASE FILES IN PLACE, WEB ON O0'S DIGEST ($ID)"
