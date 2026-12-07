#!/usr/bin/env bash
# Day step 3: the login emails, from a fresh dump of Interossea (it still runs, but nobody can
# reach the app) (README "The own login", "The day"). The import first applies every migration
# of the release that the database lacks (migration 2 and those after it); the server of day
# step 4 finds them applied. It runs twice: the second run must write nothing.
# Reports in $W/import.txt and $W/import-again.txt. Anything but its success line → "Going
# back".
#
# Stops: no release checked out; the own login was abandoned, no way back kept by day step 1, or
# QA_SERVER_IMAGE_TAG not the tag it noted (nothing was changed: the import belongs between day
# steps 2 and 4); a count that is not a number; a failing dump or import; a second run that
# writes something.
#
#     bash deployment/own-auth/on-turing.sh day3-import
#
# Success line: LOGIN EMAILS IMPORTED

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] || stop "no release is checked out in $W: O1 first"
on_old_server
SHA=$(cat "$W/sha")
N=$(docker exec qa-interossea-db bash -c 'mongosh --quiet --port "${MONGODB_PORT_NUMBER:?}" -u root -p "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin interossea --eval "print(db.users.countDocuments({}))"')
[[ $N =~ ^[0-9]+$ ]] || stop "the count of Interossea users is '$N'; nothing was changed"
docker exec qa-interossea-db bash -c 'rm -rf /backup/own-auth && mongodump --host qa-interossea-db --port "${MONGODB_PORT_NUMBER:?}" --username root --password "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin --db interossea --out /backup/own-auth'
import_emails() {
    DATABASE_URL="postgres://qa_app:$(sed -n 's/^POSTGRES_APP_PASSWORD_QA=//p' .env)@qa-pg:5432/queer-augsburg" \
        docker run --rm --network qa-pg -e DATABASE_URL -v qa-backup:/backup:ro \
        --entrypoint /app/import-login-emails "qa-migrate:$SHA" \
        import --dump /backup/own-auth --expect-interossea-users "$N"
}
import_emails | tee "$W/import.txt"
import_emails | tee "$W/import-again.txt"
grep -qx 'LOGIN EMAILS VERIFIED written=0' "$W/import-again.txt" ||
    stop "the second import did not end with LOGIN EMAILS VERIFIED written=0: read $W/import-again.txt"
echo "LOGIN EMAILS IMPORTED"
