#!/usr/bin/env bash
# O2: the rendered files against production (README "The own login", "Before the day"). Prints
# every diff (it does not stop at the first) and records a checksum of each file day step 1
# replaces and copies in $W/o2-compared.sha256; day step 1 and "new-release-files" refuse to
# run when one of them changed since. The README lists the expected differences.
#
# Stops: no release checked out (O1 first).
#
#     bash deployment/own-auth/on-turing.sh o2-compare
#
# Success line: COMPARED: read every diff above (<n> of 4 differ)

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] && [ -d "$W/staged" ] || stop "no release is checked out in $W: O1 first"
DIFFERS=0
diff -ru config "$W/staged/config" || DIFFERS=$((DIFFERS + 1))
diff -r email-templates "$W/staged/email-templates" || DIFFERS=$((DIFFERS + 1))
diff -r data "$W/staged/data" || DIFFERS=$((DIFFERS + 1))
LIVE=$(docker compose -p results config --no-interpolate)
STAGED=$(docker compose -p results -f "$W/staged/docker-compose.yml" --project-directory . config --no-interpolate)
diff -u <(printf '%s\n' "$LIVE") <(printf '%s\n' "$STAGED") || DIFFERS=$((DIFFERS + 1))
# What was compared, for day step 1: a checksum of each file it replaces and copies.
sha256sum "$RESULTS/docker-compose.yml" "$RESULTS/config/qa-server.yml" \
    "$RESULTS/config/qa-web.yml" "$W/staged/docker-compose.yml" \
    "$W/staged/config/qa-server.yml" "$W/staged/config/qa-web.yml" >"$W/o2-compared.sha256"
echo "COMPARED: read every diff above ($DIFFERS of 4 differ)"
