#!/usr/bin/env bash
# O3: a dry run of the login-email import on production, days before (README "The own login",
# "Before the day"). The number of Interossea users is counted on the live database, never in
# the dump, so a wrong or empty dump cannot pass. `check` writes nothing and works before
# migration 2. The report goes to $W/check.txt and ends with `LOGIN EMAILS CHECKED (nothing
# written)`; the owner reads its counts and prepares day step 8.
#
# Stops: no release checked out; a count that is not a number; any failing command (dump,
# check).
#
#     bash deployment/own-auth/on-turing.sh o3-dry-run
#
# Success line: DRY RUN DONE: read <W>/check.txt

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
[ -s "$W/sha" ] || stop "no release is checked out in $W: O1 first"
SHA=$(cat "$W/sha")
N=$(docker exec qa-interossea-db bash -c 'mongosh --quiet --port "${MONGODB_PORT_NUMBER:?}" -u root -p "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin interossea --eval "print(db.users.countDocuments({}))"')
[[ $N =~ ^[0-9]+$ ]] || stop "the count of Interossea users is '$N'; nothing was changed"
docker exec qa-interossea-db bash -c 'rm -rf /backup/own-auth && mongodump --host qa-interossea-db --port "${MONGODB_PORT_NUMBER:?}" --username root --password "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin --db interossea --out /backup/own-auth'
DATABASE_URL="postgres://qa_app:$(sed -n 's/^POSTGRES_APP_PASSWORD_QA=//p' .env)@qa-pg:5432/queer-augsburg" \
    docker run --rm --network qa-pg -e DATABASE_URL -v qa-backup:/backup:ro \
    --entrypoint /app/import-login-emails "qa-migrate:$SHA" \
    check --dump /backup/own-auth --expect-interossea-users "$N" | tee "$W/check.txt"
grep -qx 'LOGIN EMAILS CHECKED (nothing written)' "$W/check.txt" ||
    stop "the dry run did not end with LOGIN EMAILS CHECKED (nothing written): read $W/check.txt"
echo "DRY RUN DONE: read $W/check.txt"
