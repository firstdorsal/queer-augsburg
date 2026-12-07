#!/usr/bin/env bash
# The SQL of the own login's steps (deployment/own-auth) on a real Postgres with every migration
# of server/migrations-sql: the steps run as on-turing.sh sends them, against a docker stand-in
# that hands `docker exec qa-pg psql …` (and pg_restore) to this Postgres and answers the rest.
# - "Going back" step 1 deletes every session, link and ceremony and the account notices that
#   were mailed or are older than a day; it keeps passkeys, login emails, the server's keys and
#   the fresh unmailed notices; it parks the row of every migration after 0001, each in its own
#   file, and a second way back after "Forward again" finds each file to be the row it deletes.
# - "Forward again" puts the rows back (their checksums are those of the files) and deletes
#   unmailed notices older than a day; it refuses a release whose migration file is not the one
#   a parked row was made from; with a release checked out that has 0001 and 0002 alone, only
#   migration 2's row goes back and the later ones stay parked, and they go back once the
#   release that has them is checked out.
# - Day step 4 finds exactly the release's migrations with success = t, or says which it finds.
# - abandon drops everything the migrations after 0001 made: the schema is then the one 0001
#   alone makes, object for object (pg_dump --schema-only), and the users' rows are kept. Three
#   times: with every migration applied, with the later ones' rows parked before migration 2's,
#   and with migration 2 alone (the second factor's migration never applied). It removes the
#   rollout's dump of Interossea from the backup volume and names the dumps whose table of
#   contents still has the own login's tables.
# - login-support: account, without-login-email, revoke-sessions (also while a registration of
#   the account's first passkey has marked its session and not yet ended the others),
#   delete-passkey (also while a login that proves the passkey holds its row) and
#   delete-account (also while a login of the account holds its passkeys and its link and
#   waits for nothing but the account's row) on rows of every kind (a member record of every
#   status keeps its account), values that would break SQL included. account and
#   delete-passkey also on a database with migration 2 alone, which has no
#   session_is_login(): every live session is a login there.
# Runs in the image of qa-pg (CI job test-deployment), or by hand from the repository root:
#
#     docker run --rm -v "$PWD":/src:ro postgres:18.6-alpine sh -c \
#         'apk add --no-cache bash coreutils >/dev/null && bash /src/deployment/tests/own-auth-sql.sh'

set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
DEPLOYMENT=$ROOT/deployment
OWN=$DEPLOYMENT/own-auth
work=$(mktemp -d)
chmod 755 "$work"

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}
# shellcheck source-path=SCRIPTDIR source=stand-ins.sh
. "$DEPLOYMENT/tests/stand-ins.sh"

image=$(awk '/^    qa-pg:$/ { on = 1; next } on && /^        image: / { print $2; exit }' "$DEPLOYMENT/templates/docker-compose.yml")
want=${image#postgres:}
want=${want%-alpine}
have=$(postgres --version 2>/dev/null | awk '{ print $3 }') || true
[ "$have" = "$want" ] || fail "this runs postgres '${have:-none}', the template pins $image: run the test in that image"
[ "$(id -u)" = 0 ] || fail "run as root in the image (its entrypoint switches to postgres)"

# A cluster of its own, on a port of its own (postgres.sh may run in the same container), with
# the image's entrypoint as qa-pg runs it: qa_owner is the superuser, pg-init.sql makes qa_app.
export PGDATA=$work/pgdata PGPORT=55432 PGHOST=/var/run/postgresql
export POSTGRES_USER=qa_owner POSTGRES_DB=queer-augsburg POSTGRES_PASSWORD=owner-password-1
export POSTGRES_APP_PASSWORD=AppPassword12345678901234567890abcdef
export POSTGRES_INITDB_ARGS="--locale-provider=builtin --builtin-locale=C.UTF-8 --encoding=UTF8"
mkdir -p /docker-entrypoint-initdb.d
cp "$DEPLOYMENT/templates/config/pg-init.sql" /docker-entrypoint-initdb.d/10-roles.sql
docker-entrypoint.sh postgres -p "$PGPORT" >"$work/postgres.log" 2>&1 &
server_pid=$!
cleanup() {
    # A fast shutdown (SIGINT): a smart one would wait for the racing transaction of a failed
    # case, which still waits for its input, and the test would hang instead of failing.
    kill -INT "$server_pid" ${command_line_pid:-} 2>/dev/null || true
    wait "$server_pid" ${command_line_pid:-} 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
deadline=$((SECONDS + 900))
until pg_isready -q -U qa_owner -d "$POSTGRES_DB" && grep -q 'PostgreSQL init process complete' "$work/postgres.log"; do
    kill -0 "$server_pid" 2>/dev/null || { cat "$work/postgres.log" >&2; fail "the entrypoint stopped"; }
    [ "$SECONDS" -lt "$deadline" ] || { cat "$work/postgres.log" >&2; fail "postgres did not come up"; }
    sleep 0.5
done
until pg_isready -q -U qa_owner -d "$POSTGRES_DB"; do sleep 0.2; done

sql() { psql -X -q -t -A -v ON_ERROR_STOP=1 -U qa_owner -d "$POSTGRES_DB" "$@"; }
# Migrations as the server applies them: sqlx's table, one transaction per file with its row.
sql -c "CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(), success BOOLEAN NOT NULL, checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL)"
apply() { # <file>
    local version
    version=$(basename "$1" | sed 's/_.*//')
    {
        echo 'BEGIN;'
        cat "$1"
        echo
        # The checksum as sqlx keeps it: the SHA-384 of the file ("Forward again" compares it).
        echo "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES ($((10#$version)), '$(basename "$1" .sql)', true, '\\x$(sha384sum "$1" | cut -d' ' -f1)', 0);"
        echo 'COMMIT;'
    } | sql -f -
}
schema() { pg_dump -U qa_owner -d "$POSTGRES_DB" --schema-only --no-owner --exclude-table=_sqlx_migrations | grep -vE '^(--|SET |SELECT pg_catalog|\\(un)?restrict )' | sed '/^$/d'; }
command -v sha384sum >/dev/null || fail "needs GNU coreutils (sha384sum), as turing has them"
migrations=("$ROOT"/server/migrations-sql/*.sql)
LAST=${#migrations[@]}
[ "$LAST" -ge 2 ] || fail "server/migrations-sql has $LAST migrations, not at least 0001 and 0002"
apply "${migrations[0]}"
schema >"$work/schema-0001.sql"
own_login_applied() { # [how many migrations]: 0002 and those after it applied, up to that many in all (default: every one)
    local migration
    for migration in "${migrations[@]:1:${1:-$LAST}-1}"; do apply "$migration"; done
}
own_login_applied
later=$(seq -s , 2 "$LAST")
pass "postgres $have: migrations 0001 to $(printf '%04d' "$LAST") applied"

# --- Stand-ins --------------------------------------------------------------------------------
mkdir -p "$work/bin" "$work/backup"
stand_in_sleep "$work/bin"
REAL_DATE=$(command -v date)
# date: STUB_AWAY_TIME answers the time of after-restore's directory, so that two runs share it;
# everything else is the real one.
cat >"$work/bin/date" <<STUB
#!/usr/bin/env bash
if [ -n "\${STUB_AWAY_TIME:-}" ] && [ "\$*" = "-u +%Y%m%dT%H%M%S%NZ" ]; then echo "\$STUB_AWAY_TIME"; exit 0; fi
exec "$REAL_DATE" "\$@"
STUB
chmod +x "$work/bin/date"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$STUB_LOG"
interactive=
if [ "$1 $2" = "exec -i" ]; then
    interactive=1
    set -- exec "${@:3}"
fi
case "$*" in
    "exec qa-pg psql "*)
        if [ -n "$interactive" ]; then exec psql "${@:4}"; else exec psql "${@:4}" </dev/null; fi
        ;;
    "exec qa-pg test -e /backup/"*) test -e "$STUB_BACKUP/${5#/backup/}" ;;
    "exec qa-pg pg_restore -l /backup/"*) exec pg_restore -l "$STUB_BACKUP/${5#/backup/}" ;;
    # abandon's own shell command on the backup volume, /backup in $STUB_BACKUP.
    "run --rm -v qa-backup:/backup postgres:18.6-alpine sh -c "*) exec sh -c "${8//\/backup\//$STUB_BACKUP/}" ;;
    "image inspect "*" --format {{.Id}}") echo sha256:old ;;
    "inspect qa-server --format {{.Image}}") echo "${STUB_RUNNING_IMAGE:-sha256:old}" ;;
    # Whether qa-server runs: since the steps last started or stopped it (STUB_RUNNING, a file),
    # or STUB_QA_SERVER_RUNNING.
    # STUB_NO_QA_SERVER: no qa-server container at all.
    "ps -a --format {{.Names}}") if [ -z "${STUB_NO_QA_SERVER:-}" ]; then echo qa-server; fi ;;
    "inspect qa-server --format {{.State.Running}}")
        [ -z "${STUB_NO_QA_SERVER:-}" ] || { echo "Error: No such object: qa-server" >&2; exit 1; }
        if [ -n "${STUB_QA_SERVER_RUNNING:-}" ]; then echo "$STUB_QA_SERVER_RUNNING"; elif [ -e "$STUB_RUNNING" ]; then echo true; else echo false; fi
        ;;
    "compose -p results stop qa-server") rm -f "$STUB_RUNNING" ;;
    "compose -p results up -d --no-deps qa-server") touch "$STUB_RUNNING" ;;
    "logs qa-server") printf '%s\n' 'auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)' 'auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release' 'Listening on http://[::]:80' ;;
    "compose -p results "* | "update "* | "run --rm --network qa-interossea-server "* | "pull "*) ;;
    *) echo "unexpected docker $*" >&2; exit 99 ;;
esac
STUB
chmod +x "$work/bin/docker"
W=$work/W
R=$work/repo/deployment/results
mkdir -p "$W/pre-own-auth" "$R"
ln -s "$ROOT" "$W/src"
echo 1a2b3c4d >"$W/pre-own-auth/server-tag"
echo sha256:old >"$W/pre-own-auth/server-image"
printf 'QA_SERVER_IMAGE_TAG=9c8d7e6f\n' >"$R/.env"
step() { # <step> [argument…]: as on-turing.sh sends it
    bash "$OWN/on-turing.sh" --print "$@" >"$work/stream"
    : >"$work/log"
    feed "$work/stream" "$work/out" "$work/bin" OWN_AUTH_W="$W" OWN_AUTH_REPO="$work/repo" STUB_LOG="$work/log" STUB_BACKUP="$work/backup" \
        STUB_RUNNING_IMAGE="${STUB_RUNNING_IMAGE:-}" STUB_QA_SERVER_RUNNING="${STUB_QA_SERVER_RUNNING:-}" STUB_RUNNING="$work/qa-server-running" STUB_AWAY_TIME="${STUB_AWAY_TIME:-}" STUB_NO_QA_SERVER="${STUB_NO_QA_SERVER:-}"
}
out() { cat "$work/out"; }

# --- Rows of every kind -----------------------------------------------------------------------
NOW="(extract(epoch FROM now()) * 1000)::bigint"
HOUR=3600000
DAY=86400000
member() { # <user id> <first name> <contact email> <status, or NULL>
    local status="'$4'"
    [ "$4" != NULL ] || status=NULL
    echo "INSERT INTO members (user_id, member_type, natural_person, name_passport, name_first, name_last, address_street, address_number, address_zip, address_city, address_country, email, start_time_ms, status, approved_charter, approved_privacy, above_18, honorary) VALUES ('$1', 'Active', true, '$2 P', '$2', 'L', 's', '1', '86150', 'Augsburg', 'DE', '$3', 0, $status, true, true, true, false);"
}
fixtures() {
    sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES
    ('u-anna', '{UpdateMeetings}', 'anna@example.org', $NOW, $NOW),
    ('u-ben', '{}', 'ben@example.org', NULL, $NOW),
    ('u-cara', '{GetUsers}', NULL, NULL, NULL),
    ('u-dora', '{}', NULL, NULL, NULL),
    ('u-joerg', '{}', 'jörg@example.org', $NOW, $NOW);
$(member u-anna Anna anna@example.org Approved)
$(member u-cara Cara Cara@Example.org Approved)
$(member u-dora Dora dora@example.org Pending)
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-phone', 'u-anna', '\\x01010101010101010101010101010101', '{}', 'Telefon', $NOW - $DAY),
    ('pk-laptop', 'u-anna', '\\x02020202020202020202020202020202', '{}', 'Laptop', $NOW - $HOUR);
INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('s1'), 'u-anna', 'Passkey', 'pk-phone', $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('s2'), 'u-anna', 'Passkey', 'pk-laptop', $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('s3'), 'u-anna', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('s4'), 'u-ben', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor, second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('s5'), 'u-anna', 'MagicLink', 'pk-laptop', 'Passkey', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, expires_at, consumed_at) VALUES
    (sha256('l1'), 'anna@example.org', '/', sha256('r'), $NOW - $HOUR, $NOW - $HOUR + 600000, $NOW - $HOUR + 1000),
    (sha256('l2'), 'anna@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000, NULL),
    (sha256('l3'), 'nobody@example.org', '/', sha256('r'), $NOW - 2 * $DAY, $NOW - 2 * $DAY + 600000, NULL);
INSERT INTO webauthn_ceremonies (_id, kind, user_id, session_id, state, created_at, expires_at)
    VALUES ('c1', 'DiscoverableAuthentication', NULL, NULL, '{}', $NOW, $NOW + 360000);
INSERT INTO auth_keys (name, key) VALUES ('email_first_decoy', sha256('k'));
INSERT INTO account_notices (user_id, kind, detail, changed_at, claimed_at, mailed_at) VALUES
    ('u-anna', 'PasskeyAdded', 'Telefon', $NOW - $DAY, $NOW - $DAY, $NOW - $DAY),
    ('u-anna', 'PasskeyAdded', 'Laptop', $NOW - 2 * $DAY, NULL, NULL),
    ('u-anna', 'PasskeyRemoved', 'Alt', $NOW - $HOUR, NULL, NULL);
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES ('u-anna', decode(repeat('ab', 20), 'hex'), $NOW, $NOW, 1);
SQL
}
count() { sql -c "SELECT count(*) FROM $1"; }
fixtures

# --- login-support ----------------------------------------------------------------------------
step login-support account '  ANNA@example.org ' || fail "account: $(out)"
grep -q '^    user u-anna, verified, created ' "$work/out" || fail "account did not find anna by her folded address: $(out)"
# Anna has two passkeys and an Authenticator-App: of her four live sessions the one that proved
# a passkey is a login. The three from before she had a second factor are none, and are named.
grep -qx '    1 logins' "$work/out" || fail "account did not count anna's one login: $(out)"
[ "$(grep -cE '^    session [0-9]+ is live and no login: it proved no second factor, and the account has one \((Passkey|MagicLink), made ' "$work/out")" = 3 ] ||
    fail "account did not name anna's three live sessions that are no login: $(out)"
grep -qE '^Authenticator-App: confirmed [0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}$' "$work/out" || fail "account did not show anna's confirmed Authenticator-App: $(out)"
step login-support account ben@example.org || fail "account of ben: $(out)"
grep -qx '    1 logins' "$work/out" || fail "account did not count the session of an account without a second factor as a login: $(out)"
if grep -q 'no login' "$work/out"; then fail "account named a session of an account without a second factor as no login: $(out)"; fi
grep -qx 'Authenticator-App: none' "$work/out" || fail "account did not say that ben has no Authenticator-App: $(out)"
# The other states, as the server reads them: set up without a code (waiting its 15 minutes, and
# past them until the hourly purge), blocked by the 10th wrong code in the 24 hours since the
# first, and not blocked with 9, or with 10 whose 24 hours are over. The key is never printed.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES
    ('u-app1', '{}', 'app1@example.org', $NOW, $NOW), ('u-app2', '{}', 'app2@example.org', $NOW, $NOW),
    ('u-app3', '{}', 'app3@example.org', $NOW, $NOW), ('u-app4', '{}', 'app4@example.org', $NOW, $NOW),
    ('u-app5', '{}', 'app5@example.org', $NOW, $NOW);
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step, failures, failures_since) VALUES
    ('u-app1', decode(repeat('a1', 20), 'hex'), $NOW, NULL, NULL, 0, NULL),
    ('u-app2', decode(repeat('a2', 20), 'hex'), $NOW - $DAY, $NOW - $DAY, 1, 10, $NOW - $DAY + 60000),
    ('u-app3', decode(repeat('a3', 20), 'hex'), $NOW - $DAY, $NOW - $DAY, 1, 9, $NOW - $HOUR),
    ('u-app4', decode(repeat('a4', 20), 'hex'), $NOW - 2 * $DAY, $NOW - 2 * $DAY, 1, 10, $NOW - $DAY - 60000),
    ('u-app5', decode(repeat('a5', 20), 'hex'), $NOW - 20 * 60000, NULL, NULL, 0, NULL);
SQL
# When app2 is blocked until, read from its row (a fresh now() could cross a minute).
blocked_until=$(sql -c "SELECT to_char(to_timestamp((failures_since + $DAY) / 1000.0) AT TIME ZONE 'Europe/Berlin', 'YYYY-MM-DD HH24:MI') FROM totp_secrets WHERE user_id = 'u-app2'")
for state in "app1|^Authenticator-App: unconfirmed \(set up [0-9-]+ [0-9:]+, waiting for its first code\)\$" \
    "app5|^Authenticator-App: unconfirmed \(set up [0-9-]+ [0-9:]+, no longer waiting: the next hourly purge removes it\)\$" \
    "app2|^Authenticator-App: blocked until $blocked_until \(too many wrong codes\)\$" \
    "app3|^Authenticator-App: confirmed " "app4|^Authenticator-App: confirmed "; do
    step login-support account "${state%%|*}@example.org" || fail "account of ${state%%|*}: $(out)"
    grep -qE -- "${state#*|}" "$work/out" || fail "account of ${state%%|*} did not show the state of its Authenticator-App: $(out)"
    if grep -qE '\\x[0-9a-f]{8}|(a1|a2|a3|a4|a5){8}' "$work/out"; then fail "account printed the key of an Authenticator-App: $(out)"; fi
done
sql -c "DELETE FROM users WHERE _id IN ('u-app1', 'u-app2', 'u-app3', 'u-app4', 'u-app5')"
step login-support account '  ANNA@example.org ' || fail "account: $(out)"
grep -q '^    pk-phone "Telefon", created .*, last used never$' "$work/out" || fail "account did not list the passkeys: $(out)"
grep -q '^    created .*, used ' "$work/out" && grep -q '^    created .*, open$' "$work/out" || fail "account did not list the day's links: $(out)"
grep -q '^    PasskeyRemoved "Alt" at ' "$work/out" || fail "account did not list the waiting notices: $(out)"
last_line_is "$work/out" "LOGIN SUPPORT ACCOUNT DONE" || fail "account did not end on its line: $(out)"
# The address typed decomposed (o and U+0308) is the composed one the account has, as the
# server folds it (fold_login_email: NFC).
step login-support account "$(printf 'J\x6f\xcc\x88rg@Example.org')" || fail "account, decomposed: $(out)"
grep -q '^    user u-joerg, verified, created ' "$work/out" || fail "account did not fold a decomposed address as the server does: $(out)"
step login-support account cara@example.org || fail "account of a member without login email: $(out)"
grep -q "^    no account; member Cara L has it as contact address, user u-cara without login email: the link says account_needs_board" "$work/out" ||
    fail "account did not name the member whose contact address it is: $(out)"
step login-support account "x'); DROP TABLE users; --" || fail "account with quotes: $(out)"
[ "$(count users)" = 5 ] || fail "an address with quotes reached SQL as code"
step login-support without-login-email || fail "without-login-email: $(out)"
grep -qx 'u-cara | Cara L | contact Cara@Example.org | capabilities {GetUsers}' "$work/out" || fail "without-login-email missed cara: $(out)"
if grep -q 'u-dora' "$work/out"; then fail "without-login-email listed a pending member without capabilities"; fi
pass "login-support: account (folded address, decomposed too, logins and the live sessions that are none, passkeys, the Authenticator-App's state without its key, links, notices; a member's contact address), without-login-email; quotes stay data"

# A passkey that is not the account's: refused, and nothing ends, neither a session that names
# it nor one of the account that is no login.
for refused in "u-ben pk-laptop" "u-anna pk-ben" "u-anna x'); DROP TABLE users; --"; do
    if step login-support delete-passkey "${refused%% *}" "${refused#* }"; then fail "delete-passkey deleted a passkey that is not the user's ($refused)"; fi
    grep -qF "STOP: user ${refused%% *} has no passkey ${refused#* }; nothing was changed" "$work/out" || fail "delete-passkey ($refused) did not say why: $(out)"
done
[ "$(count webauthn_credentials)" = 2 ] && [ "$(sql -c "SELECT count(*) FROM sessions WHERE revoked_at IS NOT NULL")" = 0 ] && [ "$(count account_notices)" = 3 ] ||
    fail "a refused delete-passkey changed something"
# Anna's phone goes: the session that names it ends, and with it her two other sessions that
# proved no second factor. The one that proved the laptop's passkey stays.
step login-support delete-passkey u-anna pk-phone || fail "delete-passkey: $(out)"
grep -qx 'passkey deleted: "Telefon", sessions of its logins ended: 1, sessions that proved no second factor ended: 2; its mail goes out with the server'"'"'s next minute' "$work/out" ||
    fail "delete-passkey did not say what it did: $(out)"
[ "$(sql -c "SELECT count(*) FROM webauthn_credentials WHERE _id = 'pk-phone'")" = 0 ] || fail "delete-passkey left the passkey"
[ "$(sql -c "SELECT string_agg(encode(token_hash, 'hex'), ',' ORDER BY id) FROM sessions WHERE revoked_at IS NOT NULL")" = "$(sql -c "SELECT concat_ws(',', encode(sha256('s1'), 'hex'), encode(sha256('s2'), 'hex'), encode(sha256('s3'), 'hex'))")" ] ||
    fail "delete-passkey did not end exactly the passkey's session and anna's sessions that are no login"
[ "$(sql -c "SELECT count(*) FROM account_notices WHERE kind = 'PasskeyRemoved' AND detail = 'Telefon' AND mailed_at IS NULL")" = 1 ] ||
    fail "delete-passkey queued no notice"
step login-support account anna@example.org || fail "account after delete-passkey: $(out)"
grep -qx '    1 logins' "$work/out" && ! grep -q 'no login' "$work/out" || fail "account after delete-passkey: not one login and nothing else live: $(out)"
step login-support revoke-sessions u-anna || fail "revoke-sessions: $(out)"
grep -qx 'sessions ended: 1' "$work/out" || fail "revoke-sessions did not end anna's one live session: $(out)"
[ "$(sql -c "SELECT count(*) FROM sessions WHERE user_id = 'u-ben' AND revoked_at IS NULL")" = 1 ] || fail "revoke-sessions ended ben's session"
if step login-support revoke-sessions nobody; then fail "revoke-sessions took an unknown user"; fi
if step login-support frobnicate; then fail "login-support took an unknown command"; fi
grep -q "^STOP: unknown command 'frobnicate'" "$work/out" || fail "login-support did not name the unknown command: $(out)"
if step login-support account; then fail "account without an address"; fi
pass "login-support: delete-passkey (its sessions and the account's sessions that are no login ended, the notice queued; another user's refused with nothing changed), revoke-sessions, refusals"

# A login that proves the passkey as its second factor while delete-passkey runs: the login
# holds the passkey's row from its first statement on, then makes its session. That session
# must end with the passkey, not stay live with its credential_id set to null by the delete.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-eva', '{}', 'eva@example.org', $NOW, $NOW);
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-eva', 'u-eva', '\\x03030303030303030303030303030303', '{}', 'Eva Telefon', $NOW - $DAY),
    ('pk-eva-key', 'u-eva', '\\x04040404040404040404040404040404', '{}', 'Eva Schlüssel', $NOW - $DAY);
SQL
# racing <first SQL> <then SQL> <step> [argument…]: a transaction of its own runs <first SQL>
# and stays open; the step starts once it is idle in that transaction and must wait for one of
# its locks; then the transaction runs <then SQL> and commits, and the step finishes.
racing() {
    local first=$1 then=$2 deadline other step_pid
    shift 2
    rm -f "$work/other.sql"
    mkfifo "$work/other.sql"
    sql <"$work/other.sql" >"$work/other.out" 2>&1 &
    other=$!
    exec 7>"$work/other.sql"
    printf 'BEGIN;\n%s\n' "$first" >&7
    deadline=$((SECONDS + 30))
    until [ "$(sql -c "SELECT count(*) FROM pg_stat_activity WHERE state = 'idle in transaction'")" = 1 ]; do
        [ "$SECONDS" -lt "$deadline" ] || fail "the racing transaction did not get to its locks: $(cat "$work/other.out")"
        sleep 0.1
    done
    step "$@" &
    step_pid=$!
    until [ "$(sql -c "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'")" = 1 ]; do
        [ "$SECONDS" -lt "$deadline" ] || fail "$* did not wait for the racing transaction: $(out)"
        sleep 0.1
    done
    printf '%s\nCOMMIT;\n' "$then" >&7
    exec 7>&-
    wait "$other" || fail "the racing transaction failed: $(cat "$work/other.out")"
    wait "$step_pid"
}
# The statements of the server's login by link with a passkey as second factor
# (`DB::login_with_magic_link`), in the order of their locks: the account's passkeys in the
# order of their ids and the row of its Authenticator-App, the advisory lock of the address,
# the link; then the account, and under it the ceremony taken, the passkey's use, the link used
# up, the login time and the session. In two parts, cut where a login can be while another
# transaction runs: it holds everything up to its link and has not asked for the account's row.
# A step that took the account's row before one of the login's locks would get it then, and
# deadlock with the login once that asks for it.
link_login_locks() { # <login email> <link>
    echo "SELECT 'the passkeys' FROM webauthn_credentials WHERE user_id = (SELECT _id FROM users WHERE email = '$1') ORDER BY _id FOR UPDATE;
        SELECT 'the app' FROM totp_secrets WHERE user_id = (SELECT _id FROM users WHERE email = '$1') FOR UPDATE;
        SELECT pg_advisory_xact_lock(hashtextextended('magic_link:' || '$1', 0));
        SELECT 'the link' FROM magic_link_tokens WHERE token_hash = sha256('$2') FOR UPDATE;"
}
link_login_account() { # <login email>
    echo "SELECT 'the account' FROM users WHERE email = '$1' FOR UPDATE;"
}
link_login_with_passkey() { # <user id> <passkey id> <link> <session>: the link's ceremony goes, if it has one
    echo "DELETE FROM webauthn_ceremonies WHERE magic_link_token_id = (SELECT id FROM magic_link_tokens WHERE token_hash = sha256('$3'));
        UPDATE webauthn_credentials SET last_used_at = $NOW WHERE _id = '$2';
        UPDATE magic_link_tokens SET consumed_at = $NOW WHERE token_hash = sha256('$3');
        UPDATE users SET last_login_at = $NOW WHERE _id = '$1';
        INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor, second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at)
            VALUES (sha256('$4'), '$1', 'MagicLink', '$2', 'Passkey', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);"
}
sql -c "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, expires_at) VALUES (sha256('eva-race'), 'eva@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000)"
racing "$(link_login_locks eva@example.org eva-race)" "$(link_login_account eva@example.org) $(link_login_with_passkey u-eva pk-eva eva-race thief)" \
    login-support delete-passkey u-eva pk-eva || fail "delete-passkey racing a login: $(out)"
grep -qx 'passkey deleted: "Eva Telefon", sessions of its logins ended: 1, sessions that proved no second factor ended: 0; its mail goes out with the server'"'"'s next minute' "$work/out" ||
    fail "delete-passkey did not count the session of the login it waited for: $(out)"
[ "$(sql -c "SELECT count(*) FROM sessions WHERE token_hash = sha256('thief') AND revoked_at IS NOT NULL")" = 1 ] ||
    fail "the session of a login racing delete-passkey stayed live: $(sql -c "SELECT revoked_at, credential_id FROM sessions WHERE token_hash = sha256('thief')")"
sql -c "DELETE FROM magic_link_tokens WHERE token_hash = sha256('eva-race')"
pass "login-support: delete-passkey waits for a login with the passkey and ends the session it made"

# The account's first passkey is registered while revoke-sessions runs. The registration
# (`DB::register_passkey`) holds the account's row, has marked its own session and then ends
# the account's other sessions. revoke-sessions must wait for the account's row: writing the
# sessions without it, it would hold the others and wait for the marked one, while the
# registration waits for the others. The marked session is the one a scan of the table comes
# to last, so that a revoke-sessions without the account's row holds the others by then.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-pia', '{}', 'pia@example.org', $NOW, $NOW);
INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('p1'), 'u-pia', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('p2'), 'u-pia', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('p3'), 'u-pia', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
SQL
racing "SELECT 'the account' FROM users WHERE _id = 'u-pia' FOR UPDATE;
     INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES ('pk-pia', 'u-pia', '\\x08080808080808080808080808080808', '{}', 'Pia Telefon', $NOW);
     UPDATE sessions SET second_factor = 'Passkey', second_factor_at = $NOW, credential_id = 'pk-pia'
        WHERE id = (SELECT id FROM sessions WHERE user_id = 'u-pia' ORDER BY ctid DESC LIMIT 1);" \
    "UPDATE sessions s SET revoked_at = $NOW WHERE s.user_id = 'u-pia' AND session_live(s, $NOW) AND NOT session_is_login(s, $NOW);" \
    login-support revoke-sessions u-pia || fail "revoke-sessions racing the registration of a first passkey: $(out)"
grep -qx 'sessions ended: 1' "$work/out" || fail "revoke-sessions did not end the one session the registration left: $(out)"
[ "$(sql -c "SELECT count(*) FROM sessions WHERE user_id = 'u-pia' AND revoked_at IS NULL")" = 0 ] || fail "revoke-sessions racing a registration left a session live"
sql -c "DELETE FROM users WHERE _id = 'u-pia'"
pass "login-support: revoke-sessions waits for a registration of the account's first passkey instead of deadlocking with it"

# delete-account: an account without a member record and capabilities goes with every row of it
# and the links to its login email; nothing else changes. Eva has, besides the passkey left and
# the racing login's session and notice: a session by link, a ceremony of that session, two
# links. A member record keeps its account whatever its status, also that of an ended
# membership (the record would go with the account), and the refusal names the status.
sql <<SQL
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES ('u-eva', decode(repeat('e1', 20), 'hex'), $NOW, $NOW, 1);
INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at)
    VALUES (sha256('eva-link'), 'u-eva', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
INSERT INTO webauthn_ceremonies (_id, kind, user_id, session_id, state, created_at, expires_at)
    SELECT 'c-eva', 'Registration', 'u-eva', id, '{}', $NOW, $NOW + 360000 FROM sessions WHERE token_hash = sha256('eva-link');
INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, expires_at, consumed_at) VALUES
    (sha256('le1'), 'eva@example.org', '/', sha256('r'), $NOW - $HOUR, $NOW - $HOUR + 600000, $NOW - $HOUR + 1000),
    (sha256('le2'), 'eva@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000, NULL);
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-fritz', '{GetUsers}', 'fritz@example.org', $NOW, $NOW);
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES
    ('u-hans', '{}', 'hans@example.org', $NOW, $NOW), ('u-ida', '{}', 'ida@example.org', $NOW, $NOW),
    ('u-jo', '{}', 'jo@example.org', $NOW, $NOW), ('u-kim', '{}', 'kim@example.org', $NOW, $NOW);
$(member u-hans Hans hans@example.org Left)
$(member u-ida Ida ida@example.org Rejected)
$(member u-jo Jo jo@example.org Expelled)
$(member u-kim Kim kim@example.org NULL)
SQL
everything_else() {
    sql -c "SELECT concat_ws(' ', (SELECT string_agg(_id || capabilities::text || coalesce(email, '-'), ',' ORDER BY _id) FROM users WHERE _id <> 'u-eva'),
        (SELECT count(*) FROM members), (SELECT count(*) FROM sessions WHERE user_id <> 'u-eva'), (SELECT count(*) FROM webauthn_credentials WHERE user_id <> 'u-eva'),
        (SELECT count(*) FROM webauthn_ceremonies WHERE user_id IS DISTINCT FROM 'u-eva'), (SELECT count(*) FROM account_notices WHERE user_id <> 'u-eva'),
        (SELECT count(*) FROM magic_link_tokens WHERE email <> 'eva@example.org'))"
}
before=$(everything_else)
RUNNING="a membership or an application for one ends by the board's decision, not here; nothing was changed\$"
ENDED="the member data would go with the account, and no step deletes them \(README \"Login support\"\); nothing was changed\$"
for refusal in "u-anna|^STOP: user u-anna has a member record \(Approved\): $RUNNING" "u-dora|^STOP: user u-dora has a member record \(Pending\): $RUNNING" \
    "u-kim|^STOP: user u-kim has a member record \(without status\): $RUNNING" \
    "u-hans|^STOP: user u-hans has the member record of an ended membership \(Left\): $ENDED" \
    "u-ida|^STOP: user u-ida has the member record of an ended membership \(Rejected\): $ENDED" \
    "u-jo|^STOP: user u-jo has the member record of an ended membership \(Expelled\): $ENDED" \
    "u-fritz|^STOP: user u-fritz has the capabilities \{GetUsers\}: remove them first" "nobody|^STOP: no user nobody; nothing was changed" \
    "x'); DROP TABLE users; --|^STOP: no user x'"; do
    if step login-support delete-account "${refusal%%|*}"; then fail "delete-account deleted ${refusal%%|*}: $(out)"; fi
    grep -qE -- "${refusal#*|}" "$work/out" || fail "delete-account of ${refusal%%|*} did not say why: $(out)"
done
if step login-support delete-account; then fail "delete-account without a user"; fi
[ "$(everything_else)" = "$before" ] || fail "a refused delete-account changed something: $before -> $(everything_else)"
step login-support delete-account u-eva || fail "delete-account: $(out)"
grep -qx 'deleted: 2 sessions, 1 passkeys, 1 Authenticator-Apps, 1 ceremonies, 1 account notices, 2 links' "$work/out" || fail "delete-account did not count what it deleted: $(out)"
last_line_is "$work/out" "LOGIN SUPPORT DELETE ACCOUNT DONE" || fail "delete-account did not end on its line: $(out)"
[ "$(sql -c "SELECT (SELECT count(*) FROM users WHERE _id = 'u-eva') + (SELECT count(*) FROM sessions WHERE user_id = 'u-eva')
    + (SELECT count(*) FROM webauthn_credentials WHERE user_id = 'u-eva') + (SELECT count(*) FROM webauthn_ceremonies WHERE user_id = 'u-eva')
    + (SELECT count(*) FROM account_notices WHERE user_id = 'u-eva') + (SELECT count(*) FROM magic_link_tokens WHERE email = 'eva@example.org')
    + (SELECT count(*) FROM totp_secrets WHERE user_id = 'u-eva')")" = 0 ] ||
    fail "delete-account left rows of the account or links to its login email"
[ "$(everything_else)" = "$before" ] || fail "delete-account changed other rows: $before -> $(everything_else)"
sql -c "DELETE FROM users WHERE _id IN ('u-fritz', 'u-hans', 'u-ida', 'u-jo', 'u-kim')"
# A membership submitted while delete-account runs: the account is a member once it commits, and
# delete-account must refuse it then, not take the new members row with the cascade.
sql -c "INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-gus', '{}', 'gus@example.org', $NOW, $NOW)"
if racing "$(member u-gus Gus gus@example.org Pending)" "" login-support delete-account u-gus; then
    fail "delete-account deleted an account that became a member meanwhile: $(out)"
fi
grep -qE "^STOP: user u-gus has a member record \(Pending\): $RUNNING" "$work/out" || fail "delete-account racing a membership did not say why: $(out)"
[ "$(sql -c "SELECT count(*) FROM members WHERE user_id = 'u-gus'")" = 1 ] || fail "delete-account took the membership submitted meanwhile"
sql -c "DELETE FROM users WHERE _id = 'u-gus'"
pass "login-support: delete-account removes the account with every row of it and the links to its login email; a member record of any status (named: running, ended, none; also one saved meanwhile), capabilities and unknown users are refused"

# A login of the account that runs while delete-account runs: it holds the account's passkeys
# and its link, in that order, and then takes the users row, writes it and makes its session,
# with a passkey as second factor (it takes the ceremony of its link) or, for an account
# without one, by the link alone. delete-account must wait for the login at one of the locks
# the login holds (holding the users row first, the two would wait for each other and
# Postgres would end one with "deadlock detected"), and the session goes with the account.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES
    ('u-lea', '{}', 'lea@example.org', $NOW, $NOW), ('u-mo', '{}', 'mo@example.org', NULL, $NOW);
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-lea', 'u-lea', '\\x05050505050505050505050505050505', '{}', 'Lea Telefon', $NOW - $DAY);
INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, expires_at, consumed_at) VALUES
    (sha256('ll'), 'lea@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000, NULL),
    (sha256('lm'), 'mo@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000, NULL);
INSERT INTO webauthn_ceremonies (_id, kind, user_id, magic_link_token_id, state, created_at, expires_at)
    SELECT 'c-lea', 'Authentication', 'u-lea', id, '{}', $NOW, $NOW + 360000 FROM magic_link_tokens WHERE token_hash = sha256('ll');
SQL
rows_of() { # <user id> <login email>: how many rows of the account and links to its address are left
    sql -c "SELECT (SELECT count(*) FROM users WHERE _id = '$1') + (SELECT count(*) FROM sessions WHERE user_id = '$1')
        + (SELECT count(*) FROM webauthn_credentials WHERE user_id = '$1') + (SELECT count(*) FROM magic_link_tokens WHERE email = '$2')"
}
others=$(sql -c "SELECT concat_ws(' ', (SELECT count(*) FROM users), (SELECT count(*) FROM sessions), (SELECT count(*) FROM webauthn_credentials), (SELECT count(*) FROM magic_link_tokens))")
racing "$(link_login_locks lea@example.org ll)" "$(link_login_account lea@example.org) $(link_login_with_passkey u-lea pk-lea ll lea-login)" \
    login-support delete-account u-lea || fail "delete-account racing a login with a passkey: $(out)"
grep -qx 'deleted: 1 sessions, 1 passkeys, 0 Authenticator-Apps, 0 ceremonies, 0 account notices, 1 links' "$work/out" ||
    fail "delete-account did not count the session of the login with a passkey it waited for: $(out)"
[ "$(rows_of u-lea lea@example.org)" = 0 ] && [ "$(sql -c "SELECT count(*) FROM webauthn_ceremonies WHERE _id = 'c-lea'")" = 0 ] ||
    fail "delete-account racing a login with a passkey left rows of the account"
racing "$(link_login_locks mo@example.org lm)" \
    "$(link_login_account mo@example.org)
     UPDATE magic_link_tokens SET consumed_at = $NOW WHERE token_hash = sha256('lm');
     UPDATE users SET email_verified_at = $NOW, last_login_at = $NOW WHERE _id = 'u-mo';
     INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at)
        VALUES (sha256('mo-login'), 'u-mo', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);" \
    login-support delete-account u-mo || fail "delete-account racing a login by the link alone: $(out)"
grep -qx 'deleted: 1 sessions, 0 passkeys, 0 Authenticator-Apps, 0 ceremonies, 0 account notices, 1 links' "$work/out" ||
    fail "delete-account did not count the session of the login by the link alone it waited for: $(out)"
[ "$(rows_of u-mo mo@example.org)" = 0 ] || fail "delete-account racing a login by the link alone left rows of the account"
# Before the races: two users, one passkey and two links more than now, and no session of theirs.
[ "$(sql -c "SELECT concat_ws(' ', (SELECT count(*) FROM users) + 2, (SELECT count(*) FROM sessions), (SELECT count(*) FROM webauthn_credentials) + 1, (SELECT count(*) FROM magic_link_tokens) + 2)")" = "$others" ] ||
    fail "delete-account racing a login changed other rows"
pass "login-support: delete-account waits for a login with a passkey and for a login by the link alone of the account, and their sessions go with it"

# The confirmation of an Authenticator-App takes the app's row, then the account's: delete-account
# must wait at the app's row. Holding the account's row first, its delete would wait for the
# app's row (the cascade) while the confirmation waits for the account's.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-tia', '{}', 'tia@example.org', $NOW, $NOW);
INSERT INTO totp_secrets (user_id, secret, created_at) VALUES ('u-tia', decode(repeat('7a', 20), 'hex'), $NOW);
SQL
racing "SELECT 'the app' FROM totp_secrets WHERE user_id = 'u-tia' FOR UPDATE;" \
    "SELECT 'the account' FROM users WHERE _id = 'u-tia' FOR UPDATE;
     UPDATE totp_secrets SET confirmed_at = $NOW, last_used_step = 5 WHERE user_id = 'u-tia';
     INSERT INTO account_notices (user_id, kind, changed_at, first_second_factor) VALUES ('u-tia', 'TotpAdded', $NOW, true);" \
    login-support delete-account u-tia || fail "delete-account racing the confirmation of an Authenticator-App: $(out)"
grep -qx 'deleted: 0 sessions, 0 passkeys, 1 Authenticator-Apps, 0 ceremonies, 1 account notices, 0 links' "$work/out" ||
    fail "delete-account did not count the Authenticator-App whose confirmation it waited for: $(out)"
[ "$(sql -c "SELECT count(*) FROM users WHERE _id = 'u-tia'")" = 0 ] && [ "$(count totp_secrets)" = 1 ] || fail "delete-account racing a confirmation left the account or its app"
pass "login-support: delete-account locks the Authenticator-App's row before the account's, waits for its confirmation and counts it"

# --- remove-second-factors --------------------------------------------------------------------
# It runs only while a server that can read its notice runs: the release $W/sha names (here
# every migration, the second factor's among them), by its tag and image ID, with that
# migration's row applied.
echo 9c8d7e6f >"$W/sha"
echo "server sha256:old" >"$W/release-images"
SF=$(basename "$(grep -lxF "ALTER TYPE account_notice_kind ADD VALUE 'SecondFactorsRemoved';" "${migrations[@]}")" | cut -c1-4)
SF=$((10#$SF))
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES
    ('u-rita', '{}', 'rita@example.org', $NOW, $NOW), ('u-sam', '{}', 'sam@example.org', $NOW, $NOW);
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-rita', 'u-rita', '\\x09090909090909090909090909090909', '{}', 'Rita Telefon', $NOW - $DAY),
    ('pk-rita-key', 'u-rita', '\\x0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a', '{}', 'Rita Schlüssel', $NOW - $DAY);
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES
    ('u-rita', decode(repeat('5b', 20), 'hex'), $NOW, $NOW, 1), ('u-sam', decode(repeat('5c', 20), 'hex'), $NOW, NULL, NULL);
INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor, second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at, revoked_at) VALUES
    (sha256('r-passkey'), 'u-rita', 'MagicLink', 'pk-rita', 'Passkey', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, NULL),
    (sha256('r-totp'), 'u-rita', 'MagicLink', NULL, 'Totp', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, NULL),
    (sha256('r-old'), 'u-rita', 'Passkey', 'pk-rita-key', NULL, NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, NULL),
    (sha256('r-link'), 'u-rita', 'MagicLink', NULL, NULL, NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, NULL),
    (sha256('r-ended'), 'u-rita', 'MagicLink', NULL, 'Totp', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, $NOW - 1000),
    (sha256('s-link'), 'u-sam', 'MagicLink', NULL, NULL, NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY, NULL);
SQL
factors_of() { sql -c "SELECT concat_ws(' ', (SELECT count(*) FROM webauthn_credentials WHERE user_id = '$1'), (SELECT count(*) FROM totp_secrets WHERE user_id = '$1'), (SELECT count(*) FROM sessions WHERE user_id = '$1' AND revoked_at IS NULL), (SELECT count(*) FROM account_notices WHERE user_id = '$1'))"; }
rita=$(factors_of u-rita)
[ "$rita" = "2 1 4 0" ] || fail "rita's rows are not as set up: $rita"
# A refusal before anything is written: the migration's row not applied with success, not there
# (parked), another image than the release's running.
sql -c "UPDATE _sqlx_migrations SET success = false WHERE version = $SF"
if step login-support remove-second-factors u-rita; then fail "remove-second-factors with migration $SF not successful: $(out)"; fi
grep -q "^STOP: _sqlx_migrations has no row of migration $SF with success = t (server-back parks it)" "$work/out" || fail "remove-second-factors with migration $SF not successful did not say why: $(out)"
sql -c "UPDATE _sqlx_migrations SET success = true WHERE version = $SF"
sql -c "COPY (SELECT * FROM _sqlx_migrations WHERE version = $SF) TO STDOUT" >"$work/row"
sql -c "DELETE FROM _sqlx_migrations WHERE version = $SF"
if step login-support remove-second-factors u-rita; then fail "remove-second-factors with migration $SF parked: $(out)"; fi
grep -q "^STOP: _sqlx_migrations has no row of migration $SF with success = t" "$work/out" || fail "remove-second-factors with migration $SF parked did not say why: $(out)"
sql -c "COPY _sqlx_migrations FROM STDIN" <"$work/row"
if STUB_RUNNING_IMAGE=sha256:before step login-support remove-second-factors u-rita; then fail "remove-second-factors on another image: $(out)"; fi
grep -q "^STOP: qa-server runs tag 9c8d7e6f (image sha256:before), not release 9c8d7e6f" "$work/out" || fail "remove-second-factors on another image did not say why: $(out)"
[ "$(factors_of u-rita)" = "$rita" ] || fail "a refused remove-second-factors changed rita's rows: $(factors_of u-rita)"
# Rita lost both: her sessions that proved a factor or name a passkey (an older server's passkey
# login among them) end, the one that proved none too, both passkeys and the app go, and the
# board's notice is queued once, to her login email.
step login-support remove-second-factors u-rita || fail "remove-second-factors: $(out)"
last_line_is "$work/out" "LOGIN SUPPORT REMOVE SECOND FACTORS DONE" || fail "remove-second-factors did not end on its line: $(out)"
grep -qx "second factors removed: 2 passkeys, Authenticator-App removed, the mail goes out with the server's next minute; sessions that proved a second factor ended: 3, sessions that proved none ended: 1" "$work/out" ||
    fail "remove-second-factors did not count what it did: $(out)"
[ "$(factors_of u-rita)" = "0 0 0 1" ] || fail "remove-second-factors left factors or live sessions, or did not queue one notice: $(factors_of u-rita)"
[ "$(sql -c "SELECT concat_ws(' ', kind, coalesce(detail, '-'), coalesce(to_email, '-'), first_second_factor, mailed_at IS NULL) FROM account_notices WHERE user_id = 'u-rita'")" = "SecondFactorsRemoved - - f t" ] ||
    fail "remove-second-factors did not queue the board's notice to the login email: $(sql -c "SELECT kind, detail, to_email FROM account_notices WHERE user_id = 'u-rita'")"
[ "$(sql -c "SELECT count(*) FROM sessions WHERE token_hash = sha256('r-ended') AND revoked_at < $NOW - 500")" = 1 ] || fail "remove-second-factors ended a session again"
step login-support remove-second-factors u-rita || fail "remove-second-factors again: $(out)"
grep -qx "second factors removed: 0 passkeys, Authenticator-App none, no mail: the account had no second factor; sessions that proved a second factor ended: 0, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors again did not say that nothing was left: $(out)"
[ "$(factors_of u-rita)" = "0 0 0 1" ] || fail "remove-second-factors again queued a notice: $(factors_of u-rita)"
# Sam set an app up and confirmed no code: it goes, no notice (it was no factor), and his session
# by link, a login, stays.
step login-support remove-second-factors u-sam || fail "remove-second-factors of an unconfirmed app: $(out)"
grep -qx "second factors removed: 0 passkeys, Authenticator-App removed (unconfirmed), no mail: the account had no second factor; sessions that proved a second factor ended: 0, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors of an unconfirmed app did not say what it did: $(out)"
[ "$(factors_of u-sam)" = "0 0 1 0" ] || fail "remove-second-factors of an unconfirmed app: $(factors_of u-sam)"
for refused in nobody "x'); DROP TABLE users; --"; do
    if step login-support remove-second-factors "$refused"; then fail "remove-second-factors took the user '$refused'"; fi
    grep -qF "STOP: no user $refused; nothing was changed" "$work/out" || fail "remove-second-factors of '$refused' did not say why: $(out)"
done
[ "$(sql -c "SELECT count(*) FROM account_notices WHERE kind = 'SecondFactorsRemoved'")" = 1 ] || fail "a refused remove-second-factors wrote a notice"
if step login-support remove-second-factors; then fail "remove-second-factors without a user"; fi
pass "login-support: remove-second-factors ends the sessions with a factor and those without, removes passkeys and the app, queues the board's notice when a factor went; refused without the record, on the recorded image and while the second factor's migration is not applied with success"

# A login that proves a passkey while remove-second-factors runs: it holds the passkeys, the app
# and its link and has not taken the account's row. remove-second-factors waits at the passkeys
# and ends the session the login made. Taking the account's row first, it would deadlock with it.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-uwe', '{}', 'uwe@example.org', $NOW, $NOW);
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-uwe', 'u-uwe', '\\x0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b', '{}', 'Uwe Telefon', $NOW - $DAY);
INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, expires_at) VALUES (sha256('uwe-race'), 'uwe@example.org', '/', sha256('r'), $NOW - 1000, $NOW + 599000);
SQL
racing "$(link_login_locks uwe@example.org uwe-race)" "$(link_login_account uwe@example.org) $(link_login_with_passkey u-uwe pk-uwe uwe-race uwe-login)" \
    login-support remove-second-factors u-uwe || fail "remove-second-factors racing a login with a passkey: $(out)"
grep -qx "second factors removed: 1 passkeys, Authenticator-App none, the mail goes out with the server's next minute; sessions that proved a second factor ended: 1, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors did not end the session of the login it waited for: $(out)"
[ "$(sql -c "SELECT count(*) FROM sessions WHERE token_hash = sha256('uwe-login') AND revoked_at IS NOT NULL")" = 1 ] || fail "the session of a login racing remove-second-factors stayed live"
# The account's first passkey is registered while remove-second-factors runs: the registration
# holds the account's row, has marked its session and then ends the others. remove-second-factors
# waits for the account's row and then removes that passkey and ends the marked session.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-vera', '{}', 'vera@example.org', $NOW, $NOW);
INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('v1'), 'u-vera', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('v2'), 'u-vera', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
SQL
racing "SELECT 'the account' FROM users WHERE _id = 'u-vera' FOR UPDATE;
     INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES ('pk-vera', 'u-vera', '\\x0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c', '{}', 'Vera Telefon', $NOW);
     UPDATE sessions SET second_factor = 'Passkey', second_factor_at = $NOW, credential_id = 'pk-vera' WHERE token_hash = sha256('v2');" \
    "UPDATE sessions s SET revoked_at = $NOW WHERE s.user_id = 'u-vera' AND session_live(s, $NOW) AND NOT session_is_login(s, $NOW);" \
    login-support remove-second-factors u-vera || fail "remove-second-factors racing the registration of a first passkey: $(out)"
grep -qx "second factors removed: 1 passkeys, Authenticator-App none, the mail goes out with the server's next minute; sessions that proved a second factor ended: 1, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors did not remove the passkey registered while it waited: $(out)"
[ "$(factors_of u-vera)" = "0 0 0 1" ] || fail "remove-second-factors racing a registration left a factor or a live session: $(factors_of u-vera)"
# An account with a confirmed Authenticator-App alone: it goes, and the board's notice with it.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-tom', '{}', 'tom@example.org', $NOW, $NOW), ('u-wim', '{}', 'wim@example.org', $NOW, $NOW);
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES
    ('u-tom', decode(repeat('7b', 20), 'hex'), $NOW, $NOW, 1), ('u-wim', decode(repeat('7c', 20), 'hex'), $NOW, NULL, NULL);
SQL
step login-support remove-second-factors u-tom || fail "remove-second-factors of an app alone: $(out)"
grep -qx "second factors removed: 0 passkeys, Authenticator-App removed, the mail goes out with the server's next minute; sessions that proved a second factor ended: 0, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors of an app alone did not say what it did: $(out)"
[ "$(factors_of u-tom)" = "0 0 0 1" ] && [ "$(sql -c "SELECT kind FROM account_notices WHERE user_id = 'u-tom'")" = SecondFactorsRemoved ] ||
    fail "remove-second-factors of an app alone left it or queued no notice: $(factors_of u-tom)"
# The confirmation of Wim's app runs while remove-second-factors runs: it holds the app's row,
# then takes the account's and confirms. remove-second-factors waits at the app's row, then
# removes the app, confirmed by then, and queues the notice.
racing "SELECT 'the app' FROM totp_secrets WHERE user_id = 'u-wim' FOR UPDATE;" \
    "SELECT 'the account' FROM users WHERE _id = 'u-wim' FOR UPDATE;
     UPDATE totp_secrets SET confirmed_at = $NOW, last_used_step = 5 WHERE user_id = 'u-wim';
     INSERT INTO account_notices (user_id, kind, changed_at, first_second_factor) VALUES ('u-wim', 'TotpAdded', $NOW, true);" \
    login-support remove-second-factors u-wim || fail "remove-second-factors racing the confirmation of an app: $(out)"
grep -qx "second factors removed: 0 passkeys, Authenticator-App removed, the mail goes out with the server's next minute; sessions that proved a second factor ended: 0, sessions that proved none ended: 0" "$work/out" ||
    fail "remove-second-factors racing a confirmation did not remove the confirmed app: $(out)"
[ "$(sql -c "SELECT string_agg(kind::text, ',' ORDER BY id) FROM account_notices WHERE user_id = 'u-wim'")" = "TotpAdded,SecondFactorsRemoved" ] ||
    fail "remove-second-factors racing a confirmation queued no notice after the app's"
# server-back parks the second factor's row while remove-second-factors runs: the transaction holds
# the row FOR KEY SHARE, so the row's delete and the removal wait for each other in order; here
# the delete came first, the removal finds the row gone, and changes nothing.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-xia', '{}', 'xia@example.org', $NOW, $NOW);
INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES ('u-xia', decode(repeat('7d', 20), 'hex'), $NOW, $NOW, 1);
SQL
sql -c "COPY (SELECT * FROM _sqlx_migrations WHERE version = $SF) TO STDOUT" >"$work/row"
if racing "DELETE FROM _sqlx_migrations WHERE version = $SF;" "" login-support remove-second-factors u-xia; then
    fail "remove-second-factors went on while its row was parked: $(out)"
fi
grep -q "^STOP: the row of migration $SF went from _sqlx_migrations meanwhile (server-back parked it): nothing was changed" "$work/out" ||
    fail "remove-second-factors whose row went meanwhile did not say why: $(out)"
[ "$(factors_of u-xia)" = "0 1 0 0" ] || fail "remove-second-factors whose row went meanwhile changed something: $(factors_of u-xia)"
sql -c "COPY _sqlx_migrations FROM STDIN" <"$work/row"
sql -c "DELETE FROM users WHERE _id IN ('u-rita', 'u-sam', 'u-uwe', 'u-vera', 'u-tom', 'u-wim', 'u-xia'); DELETE FROM magic_link_tokens WHERE token_hash = sha256('uwe-race')"
rm "$W/sha" "$W/release-images"
pass "login-support: remove-second-factors of an app alone, and while a login that proves a passkey, the registration of a first passkey or the confirmation of an app holds its locks, in the lock order of a login"

# --- "Going back" step 1 and "Forward again" ---------------------------------------------------
table_versions() { sql -c "SELECT coalesce(string_agg(version::text, ',' ORDER BY version), '') FROM _sqlx_migrations"; }
parked_row() { printf '%s/sqlx-%04d.row' "$W" "$1"; } # <version>
parked() { # <first version>: every migration from it on has its row parked, one line whose checksum is the file's
    local version
    for version in $(seq "$1" "$LAST"); do
        [ "$(wc -l <"$(parked_row "$version")")" = 1 ] &&
            [ "$(cut -f1,5 "$(parked_row "$version")")" = "$(printf '%s\t\\\\x%s' "$version" "$(sha384sum "${migrations[version - 1]}" | cut -d' ' -f1)")" ] ||
            fail "the row of migration $version is not parked in $(parked_row "$version")"
    done
}
table_rows() { sql -c "SELECT string_agg(t::text, ' ' ORDER BY version) FROM _sqlx_migrations t"; }
# The kinds of notices a server from before the second factor cannot read are the values the
# migrations after 0002 add to account_notice_kind: the way back and server-back name exactly
# those, in each of their lists.
# The labels as Postgres has them: after every migration, less those after 0001 and 0002 alone
# (in a database of its own), whatever form the migrations add them in.
labels() { psql -X -q -t -A -v ON_ERROR_STOP=1 -U qa_owner -d "$1" -c "SELECT enumlabel FROM pg_enum WHERE enumtypid = 'account_notice_kind'::regtype ORDER BY enumlabel"; }
sql -c "CREATE DATABASE kinds_before"
cat "${migrations[0]}" "${migrations[1]}" | psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d kinds_before -f - >/dev/null
added=$(comm -13 <(labels kinds_before) <(labels "$POSTGRES_DB"))
sql -c "DROP DATABASE kinds_before"
[ -n "$added" ] || fail "no migration after 0002 adds a kind of account notice"
lists=$(grep -o "kind::text IN ([^)]*)" "$OWN/back1-old-server.sh"; sed -n 's/^KINDS="\(.*\)"$/kind::text IN (\1)/p' "$OWN/server-back.sh")
[ "$(wc -l <<<"$lists")" = 3 ] || fail "back1-old-server.sh and server-back.sh do not name the second factor's kinds in three lists: $lists"
while read -r list; do
    [ "$(grep -o "'[A-Za-z]*'" <<<"$list" | tr -d "'" | sort)" = "$added" ] || fail "'$list' does not name exactly the kinds the migrations after 0002 add: $added"
done <<<"$lists"
pass "the way back and server-back name exactly the kinds of notices the migrations after 0002 add"

# log_errors_tersely of lib.sh, which day step 2 and server-update ask first: what qa_app's
# sessions get (SHOW as qa_app), no setting of a role or the database at all, and the
# configuration files' entry terse too (a change not yet reloaded).
terse() { OWN_AUTH_RUNNER=1 PATH="$work/bin:$PATH" STUB_LOG="$work/log" bash -c '. "$1" && log_errors_tersely && echo TERSE' bash "$OWN/lib.sh" >"$work/out" 2>&1; }
setting() { sql -c "$1" -c "SELECT pg_reload_conf()" >/dev/null; sleep 0.5; }
setting "ALTER SYSTEM RESET log_error_verbosity"
if terse; then fail "log_errors_tersely passed at the default: $(out)"; fi
grep -q "^STOP: qa-pg's log_error_verbosity is 'default' for qa_app, not terse" "$work/out" || fail "log_errors_tersely at the default did not say why: $(out)"
# qa_owner's own setting is terse, the server's sessions (qa_app) still get the default.
sql -c "ALTER ROLE qa_owner SET log_error_verbosity = terse"
if terse; then fail "log_errors_tersely passed with only qa_owner's sessions terse: $(out)"; fi
grep -q "^STOP: qa-pg has a setting of log_error_verbosity of its own for role qa_owner, database all" "$work/out" || fail "log_errors_tersely with a setting of qa_owner did not name it: $(out)"
sql -c "ALTER ROLE qa_owner RESET log_error_verbosity"
setting "ALTER SYSTEM SET log_error_verbosity = terse"
terse || fail "log_errors_tersely refused while the server logs tersely: $(out)"
sql -c "ALTER ROLE qa_app SET log_error_verbosity = verbose"
if terse; then fail "log_errors_tersely passed with a setting of qa_app: $(out)"; fi
grep -q "^STOP: qa-pg has a setting of log_error_verbosity of its own for role qa_app, database all" "$work/out" || fail "log_errors_tersely with a setting of qa_app did not name it: $(out)"
sql -c "ALTER ROLE qa_app RESET log_error_verbosity" -c "ALTER DATABASE \"$POSTGRES_DB\" SET log_error_verbosity = terse"
if terse; then fail "log_errors_tersely passed with a setting of the database, even a terse one: $(out)"; fi
grep -q "^STOP: qa-pg has a setting of log_error_verbosity of its own for role all, database $POSTGRES_DB" "$work/out" || fail "log_errors_tersely with a setting of the database did not name it: $(out)"
sql -c "ALTER DATABASE \"$POSTGRES_DB\" RESET log_error_verbosity"
# A change in the configuration files that no reload applied yet.
sql -c "ALTER SYSTEM SET log_error_verbosity = verbose"
if terse; then fail "log_errors_tersely passed with verbose waiting for the next reload: $(out)"; fi
grep -q "^STOP: qa-pg's configuration files set log_error_verbosity to 'verbose', not terse, and the next reload or start would apply it" "$work/out" || fail "log_errors_tersely with a change not yet reloaded did not say why: $(out)"
setting "ALTER SYSTEM SET log_error_verbosity = terse"
terse || fail "log_errors_tersely refused once the settings are terse again: $(out)"
setting "ALTER SYSTEM RESET log_error_verbosity"
# The files' value is compared as Postgres reads it, in any case.
echo "log_error_verbosity = 'TERSE'" >>"$PGDATA/postgresql.conf"
setting "SELECT 1"
terse || fail "log_errors_tersely refused 'TERSE' in the configuration files: $(out)"
sed -i '$d' "$PGDATA/postgresql.conf"
setting "SELECT 1"
# A server started with the setting on its command line: no file overrides it, so a file's other
# value waiting for a reload does not count.
mkdir "$work/pgdata-command-line"
chown postgres "$work/pgdata-command-line"
gosu postgres initdb -D "$work/pgdata-command-line" -U qa_owner --auth=trust >"$work/initdb.log" 2>&1 || { cat "$work/initdb.log" >&2; fail "initdb of the second cluster"; }
gosu postgres postgres -D "$work/pgdata-command-line" -p 55433 -k /var/run/postgresql -c log_error_verbosity=terse >"$work/postgres-command-line.log" 2>&1 &
command_line_pid=$!
until pg_isready -q -p 55433 -U qa_owner -d postgres; do
    kill -0 "$command_line_pid" 2>/dev/null || { cat "$work/postgres-command-line.log" >&2; fail "the second cluster stopped"; }
    sleep 0.2
done
psql -X -q -p 55433 -U qa_owner -d postgres -v ON_ERROR_STOP=1 -c 'CREATE ROLE qa_app LOGIN' -c 'CREATE DATABASE "queer-augsburg"' \
    -c 'ALTER SYSTEM SET log_error_verbosity = verbose' -c 'SELECT pg_reload_conf()' >/dev/null
sleep 0.5
PGPORT=55433 terse || fail "log_errors_tersely refused a server started with terse on its command line: $(out)"
kill -INT "$command_line_pid"
wait "$command_line_pid" || true
command_line_pid=
pass "log_errors_tersely asks as qa_app, refuses any setting of a role or the database (also a terse one, also qa_owner's alone) and a change not yet reloaded, reads the files' value in any case, and leaves a setting on the command line to the server"

# Notices of those kinds, unmailed, claimed or mailed: the way back deletes them whatever their
# age (a "Forward again" with a release from before the second factor could not read them) and
# counts those never mailed.
sql -c "INSERT INTO account_notices (user_id, kind, changed_at, claimed_at, mailed_at) VALUES ('u-anna', 'TotpBlocked', $NOW - $HOUR, NULL, NULL), ('u-anna', 'SecondFactorsRemoved', $NOW - $HOUR, $NOW, NULL), ('u-anna', 'TotpAdded', $NOW - $HOUR, $NOW - $HOUR, $NOW - $HOUR)"
keys=$(count auth_keys)
rows_before=$(table_rows)
step back1-old-server || fail "going back step 1: $(out)"
last_line_is "$work/out" "OLD SERVER LISTENING" || fail "going back step 1 did not end on its line: $(out)"
grep -qx 'own login deleted: 5 sessions, 3 links, 1 ceremonies, 5 account notices (mailed, older than a day, or of the second factor; tell the owner: 2 security notices were not mailed)' "$work/out" ||
    fail "going back step 1 did not delete and count as expected: $(out)"
for table in sessions magic_link_tokens webauthn_ceremonies; do [ "$(count "$table")" = 0 ] || fail "going back left rows in $table"; done
[ "$(sql -c "SELECT string_agg(kind::text || ' ' || detail, ',' ORDER BY detail) FROM account_notices")" = "PasskeyRemoved Alt,PasskeyRemoved Telefon" ] &&
    [ "$(count account_notices)" = 2 ] || fail "going back did not keep exactly the fresh unmailed notices of the passkeys: $(sql -c "SELECT kind, detail FROM account_notices")"
[ "$(count webauthn_credentials)" = 1 ] && [ "$(count auth_keys)" = "$keys" ] && [ "$(sql -c "SELECT count(*) FROM users WHERE email IS NOT NULL")" = 3 ] &&
    [ "$(count totp_secrets)" = 1 ] || fail "going back took passkeys, keys, login emails or the keys of Authenticator-Apps"
# What the server from before the own login starts on: version 1 alone.
[ "$(table_versions)" = 1 ] || fail "going back left the migrations $(table_versions) in _sqlx_migrations, not 1 alone"
parked 2
pass "going back step 1: sessions, links, ceremonies, mailed or day-old notices and every notice of the second factor go; passkeys, keys, login emails, Authenticator-Apps and fresh notices stay; the row of every migration after 0001 is parked in its own file"

# A release whose last migration file is not the one its parked row was made from: refused
# before anything changes.
mkdir -p "$work/changed/server/migrations-sql"
cp "${migrations[@]}" "$work/changed/server/migrations-sql/"
echo "-- changed" >>"$work/changed/server/migrations-sql/$(basename "${migrations[LAST - 1]}")"
ln -sfn "$work/changed" "$W/src"
if step forward-again; then fail "forward again took a release whose migration $LAST is not the parked row's: $(out)"; fi
grep -qx "STOP: the release's $(basename "${migrations[LAST - 1]}") is not the one whose row is parked ($(parked_row "$LAST")): a migration never changes after it ran in production; nothing was changed" "$work/out" ||
    fail "forward again with a changed migration $LAST did not say why: $(out)"
[ "$(table_versions)" = 1 ] && ! grep -q 'compose' "$work/log" || fail "forward again with a changed migration $LAST put a row back or stopped qa-server: $(cat "$work/log")"
ln -sfn "$ROOT" "$W/src"
pass "forward again refuses a release whose migration file is not the one a parked row was made from"

# A parked row records the database it came from; into another one (a restore into a fresh
# database) it does not go back.
oid=$(sql -c "SELECT oid FROM pg_database WHERE datname = current_database()")
[ "$(cat "$W/sqlx-0002.database")" = "$oid" ] || fail "going back did not record the database's OID with the parked row: $(cat "$W/sqlx-0002.database" 2>/dev/null)"
echo 1 >"$W/sqlx-0002.database"
if step forward-again; then fail "forward again put back a row parked from another database: $(out)"; fi
grep -q "^STOP: $W/sqlx-0002.database does not name this database (OID $oid)" "$work/out" || fail "forward again with a row of another database did not say why: $(out)"
[ "$(table_versions)" = 1 ] && ! grep -q 'compose' "$work/log" || fail "forward again with a row of another database changed something"
echo "$oid" >"$W/sqlx-0002.database"
pass "forward again puts a parked row back only into the database it was parked from"

sql -c "UPDATE account_notices SET changed_at = $NOW - 2 * $DAY WHERE detail = 'Alt'"
step forward-again || fail "forward again: $(out)"
last_line_is "$work/out" "FORWARD READY: day step 2 next" || fail "forward again did not end on its line: $(out)"
grep -qx 'account notices older than a day, not mailed, deleted: 1' "$work/out" || fail "forward again did not delete the day-old notice: $(out)"
[ "$(sql -c "SELECT string_agg(detail, ',') FROM account_notices")" = Telefon ] || fail "forward again deleted a fresh notice"
[ "$(table_versions)" = "1,$later" ] && [ "$(table_rows)" = "$rows_before" ] || fail "forward again did not put the rows back as they were: $(table_rows)"
pass "forward again: the parked rows go back, unmailed notices older than a day go"

# --- server-back --------------------------------------------------------------------------------
# From the second factor's release back to the build server-update recorded (here 3f3f3f3f, with
# migrations 1 and 2): the rows of the later migrations are parked and the notices of the second
# factor's kinds that were not mailed (a claimed one too) deleted, in one transaction. Nothing
# else goes: sessions, passkeys and Authenticator-Apps stay.
mkdir "$W/pre-second-factor"
echo 3f3f3f3f >"$W/pre-second-factor/server-tag"
echo sha256:old >"$W/pre-second-factor/server-image"
printf '1\n2\n' >"$W/pre-second-factor/migrations"
echo 9c8d7e6f >"$W/sha"
cp "$R/.env" "$work/env.before-back"
printf 'QA_SERVER_IMAGE_TAG=9c8d7e6f\n' >"$R/.env"
sql <<SQL
INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor, second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('back-totp'), 'u-anna', 'MagicLink', NULL, 'Totp', $NOW, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('back-link'), 'u-ben', 'MagicLink', NULL, NULL, NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
INSERT INTO account_notices (user_id, kind, detail, changed_at, claimed_at, mailed_at) VALUES
    ('u-anna', 'TotpAdded', NULL, $NOW - $HOUR, NULL, NULL),
    ('u-anna', 'TotpRemoved', NULL, $NOW - $HOUR, $NOW, NULL),
    ('u-ben', 'SecondFactorsRemoved', NULL, $NOW - 3 * $DAY, NULL, NULL),
    ('u-anna', 'TotpBlocked', NULL, $NOW - $HOUR, $NOW - $HOUR, $NOW - $HOUR),
    ('u-anna', 'PasskeyAdded', 'Neu', $NOW - $HOUR, NULL, NULL);
SQL
kept() { sql -c "SELECT concat_ws(' ', (SELECT string_agg(encode(token_hash, 'hex') || coalesce(revoked_at::text, '-'), ',' ORDER BY id) FROM sessions), (SELECT string_agg(_id, ',' ORDER BY _id) FROM webauthn_credentials), (SELECT string_agg(user_id || coalesce(confirmed_at::text, '-'), ',' ORDER BY user_id) FROM totp_secrets))"; }
kept_before=$(kept)
notices() { sql -c "SELECT string_agg(id || kind::text, ',' ORDER BY id) FROM account_notices"; }
notices_kept=$(sql -c "SELECT string_agg(id || kind::text, ',' ORDER BY id) FROM account_notices WHERE mailed_at IS NOT NULL OR kind::text NOT IN ('TotpAdded', 'TotpRemoved', 'SecondFactorsRemoved', 'TotpBlocked')")
for version in $(seq 3 "$LAST"); do cp "$(parked_row "$version")" "$work/parked-$version"; done
step server-back || fail "server-back: $(out)"
last_line_is "$work/out" "OLD SERVER 3f3f3f3f LISTENING: NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS" || fail "server-back did not end on its line: $(out)"
grep -qx 'security notice not mailed, deleted: user u-anna, TotpAdded' "$work/out" && grep -qx 'security notice not mailed, deleted: user u-anna, TotpRemoved' "$work/out" &&
    grep -qx 'security notice not mailed, deleted: user u-ben, SecondFactorsRemoved' "$work/out" && [ "$(grep -c '^security notice not mailed, deleted: user ' "$work/out")" = 3 ] &&
    grep -qx 'security notices not mailed, deleted: SecondFactorsRemoved 1, TotpAdded 1, TotpRemoved 1' "$work/out" &&
    grep -qx 'tell the owner: 3 security notices were not mailed' "$work/out" || fail "server-back did not count the notices it deleted by kind: $(out)"
[ "$(notices)" = "$notices_kept" ] && [ "$(sql -c "SELECT count(*) FROM account_notices WHERE kind = 'TotpBlocked' OR detail = 'Neu'")" = 2 ] ||
    fail "server-back did not delete exactly the unmailed notices of the second factor: $(sql -c "SELECT kind, detail, mailed_at FROM account_notices")"
[ "$(kept)" = "$kept_before" ] || fail "server-back deleted or ended a session, a passkey or an Authenticator-App"
[ "$(table_versions)" = 1,2 ] || fail "server-back left the migrations $(table_versions) in _sqlx_migrations, not those of the recorded build"
for version in $(seq 3 "$LAST"); do cmp -s "$work/parked-$version" "$(parked_row "$version")" || fail "server-back did not keep the parked row of migration $version as it was"; done
grep -qx 'QA_SERVER_IMAGE_TAG=3f3f3f3f' "$R/.env" || fail "server-back did not set the recorded tag"
# Back to the state before it, for the cases below: the rows go back as server-update puts them.
for version in $(seq 3 "$LAST"); do sql -c "COPY _sqlx_migrations FROM STDIN" <"$(parked_row "$version")"; done
[ "$(table_rows)" = "$rows_before" ] || fail "the rows server-back parked are not those of the table: $(table_rows)"
cp "$work/env.before-back" "$R/.env"
rm "$W/sha"
sql -c "DELETE FROM account_notices WHERE kind::text IN ('TotpBlocked') OR detail = 'Neu'; DELETE FROM sessions WHERE token_hash IN (sha256('back-totp'), sha256('back-link'))"
pass "server-back parks the rows of the migrations the recorded build lacks and deletes the unmailed notices of the second factor (claimed or old too), counted by kind; sessions, passkeys, Authenticator-Apps and every other notice stay"

# --- Day step 4 and the migrations -------------------------------------------------------------
# With every migration of the release applied, day step 4 gets past its question to
# _sqlx_migrations and on to the owner check, which stops here: the objects of this database
# are qa_owner's, since this test applies the migrations as qa_owner. With one row's success f
# it stops at the question and names the versions it found.
cp "$R/.env" "$work/env.before"
# Day step 4 starts from the tag day step 1 noted.
printf 'QA_SERVER_IMAGE_TAG=1a2b3c4d\n' >"$R/.env"
echo 9c8d7e6f >"$W/sha"
echo "server sha256:old" >"$W/release-images"
ALL=$(seq -s ' ' 1 "$LAST")
if step day4-server; then fail "day step 4 passed although qa_owner owns the objects: $(out)"; fi
grep -q '^STOP: pg-owner-check.sql names objects qa_app does not own' "$work/out" ||
    fail "day step 4 did not get past the migrations to the owner check with every migration applied: $(out)"
sql -c "UPDATE _sqlx_migrations SET success = false WHERE version = $LAST"
printf 'QA_SERVER_IMAGE_TAG=1a2b3c4d\n' >"$R/.env"
if step day4-server; then fail "day step 4 passed with migration $LAST not successful: $(out)"; fi
grep -qx "STOP: _sqlx_migrations has the migrations '$(seq -s ' ' 1 "$((LAST - 1))")' with success = t, not '$ALL' of the release: \"Going back\"" "$work/out" ||
    fail "day step 4 with migration $LAST not successful did not name the versions it found: $(out)"
sql -c "UPDATE _sqlx_migrations SET success = true WHERE version = $LAST"
[ "$(table_rows)" = "$rows_before" ] || fail "the rows are not as they were after the day step 4 cases"
cp "$work/env.before" "$R/.env"
rm "$W/sha" "$W/release-images"
pass "day step 4 finds exactly the release's migrations with success = t, and names the versions it finds otherwise"

# The next way back finds each row in the table and in its file: COPY writes a row that was put
# back from its file exactly as that file has it, so the files stay and the rows are deleted.
cp -r "$W" "$work/W.before"
step back1-old-server || fail "going back again: $(out)"
[ "$(table_versions)" = 1 ] || fail "going back again left the migrations $(table_versions) in _sqlx_migrations"
for version in $(seq 2 "$LAST"); do
    cmp -s "$work/W.before/$(basename "$(parked_row "$version")")" "$(parked_row "$version")" || fail "going back again changed the parked row of migration $version"
done
pass "going back after forward again: each row is the one its file holds, and goes"

# A release checked out that has 0001 and 0002 alone: "Forward again" puts back migration 2's row
# and leaves the later ones parked; the way back from there parks migration 2's row beside them.
mkdir -p "$work/older/server/migrations-sql"
cp "${migrations[0]}" "${migrations[1]}" "$work/older/server/migrations-sql/"
ln -s "$DEPLOYMENT" "$work/older/deployment"
ln -sfn "$work/older" "$W/src"
step forward-again || fail "forward again with a release that has 0001 and 0002 alone: $(out)"
if [ "$LAST" -gt 2 ]; then
    last_line_is "$work/out" "FORWARD READY: day step 2 next (STILL PARKED: MIGRATION $(seq -s ' AND ' 3 "$LAST"))" ||
        fail "forward again with a release that has 0001 and 0002 alone did not end on its line naming the rows left: $(out)"
fi
[ "$(table_versions)" = 1,2 ] || fail "forward again with a release that has 0001 and 0002 alone left the migrations $(table_versions) in _sqlx_migrations, not 1 and 2"
for version in $(seq 3 "$LAST"); do
    grep -q "^migration $version stays parked ($(parked_row "$version")): the release has no migration $version," "$work/out" ||
        fail "forward again did not say that the row of migration $version stays parked: $(out)"
done
parked 3
step back1-old-server || fail "going back with later rows parked already: $(out)"
[ "$(table_versions)" = 1 ] || fail "going back with later rows parked already left the migrations $(table_versions) in _sqlx_migrations"
parked 2
pass "forward again with a release that has 0001 and 0002 alone puts back migration 2's row only; the way back parks it beside the rows parked already"

# "Forward with a new release commit": forward again ran with the older release, then the
# release that has every migration is checked out and forward again runs once more. The rows
# that stayed parked go back beside migration 2's, and the table is as it was.
step forward-again || fail "forward again with the older release, before the newer one: $(out)"
[ "$(table_versions)" = 1,2 ] || fail "forward again with the older release left the migrations $(table_versions) in _sqlx_migrations, not 1 and 2"
ln -sfn "$ROOT" "$W/src"
step forward-again || fail "forward again with the newer release after the older one: $(out)"
last_line_is "$work/out" "FORWARD READY: day step 2 next" || fail "forward again with the newer release did not end on its plain line: $(out)"
grep -qx 'migration 2 is applied already' "$work/out" || fail "forward again with the newer release did not find migration 2 applied: $(out)"
for version in $(seq 3 "$LAST"); do
    grep -qx "migration $version: parked row put back" "$work/out" || fail "forward again with the newer release did not put migration $version back: $(out)"
done
[ "$(table_versions)" = "1,$later" ] && [ "$(table_rows)" = "$rows_before" ] || fail "forward again with the newer release did not leave the rows as they were: $(table_rows)"
parked 2
step back1-old-server || fail "going back after the newer release's forward again: $(out)"
[ "$(table_versions)" = 1 ] || fail "going back after the newer release's forward again left the migrations $(table_versions) in _sqlx_migrations"
pass "forward again with the older release and then with the newer one: every row is back as it was, the files stay"

# --- Abandoning the own login -----------------------------------------------------------------
# abandoned <what> <the line that counts what it dropped>: abandon ran to its end, and the schema
# is the one of 0001 alone again.
abandoned() {
    step abandon --drop || fail "abandon ($1): $(out)"
    last_line_is "$work/out" "OWN LOGIN DROPPED" || fail "abandon ($1) did not end on its line: $(out)"
    grep -qx "$2" "$work/out" || fail "abandon ($1) did not count what it dropped: $(out)"
    schema >"$work/schema-abandoned.sql"
    diff "$work/schema-0001.sql" "$work/schema-abandoned.sql" >"$work/schema.diff" ||
        fail "after abandon ($1) the schema is not the one of 0001 alone (< 0001, > after abandon): $(cat "$work/schema.diff")"
    [ "$(table_versions)" = 1 ] || fail "abandon ($1) changed _sqlx_migrations: $(table_versions)"
}
# Every migration applied, their rows parked by the way back above.
pg_dump -U qa_owner -d "$POSTGRES_DB" -Fc -f "$work/backup/pre-own-auth-20261124-090000-000000002.pgdump"
printf '%s\n' pre-own-auth-20261124-090000-000000002 >"$W/dumps"
printf 'QA_SERVER_IMAGE_TAG=1a2b3c4d\n' >"$R/.env"
# The dumps of Interossea in the backup volume: the rollout's own, and the weekly one.
mkdir -p "$work/backup/own-auth/interossea" "$work/backup/interossea/interossea"
for f in own-auth/interossea/users.bson own-auth/interossea/users.metadata.json interossea/interossea/users.bson; do echo x >"$work/backup/$f"; done
users_before=$(sql -c "SELECT string_agg(_id || capabilities::text, ',' ORDER BY _id) FROM users")
# While a row is in the table abandon drops nothing: here the last migration's, put back by hand.
sql -c "COPY _sqlx_migrations FROM STDIN" <"$(parked_row "$LAST")"
if step abandon --drop; then fail "abandon dropped while migration $LAST is in _sqlx_migrations: $(out)"; fi
grep -qx "STOP: _sqlx_migrations still has the row of migration $LAST: \"Going back\" step 1 first; nothing was dropped" "$work/out" || fail "abandon with migration $LAST in the table did not say why: $(out)"
[ "$(count magic_link_tokens)" = 0 ] && [ ! -e "$W/abandoned" ] || fail "a refused abandon dropped or recorded something"
sql -c "DELETE FROM _sqlx_migrations WHERE version = $LAST"
abandoned "every migration applied" "dropped: 3 login emails, 1 passkeys, 0 sessions, 0 links, 1 Authenticator-App keys, and every table, type and users column of the own login's migrations"
grep -qx '    /backup/pre-own-auth-20261124-090000-000000002.pgdump' "$work/out" || fail "abandon did not name the dump that holds the own login: $(out)"
grep -qx "removed from the backup volume: /backup/own-auth, the rollout's dump of Interossea (2 files)" "$work/out" || fail "abandon did not say that it removed the rollout's dump of Interossea: $(out)"
[ ! -e "$work/backup/own-auth" ] || fail "abandon left the rollout's dump of Interossea in the backup volume"
[ -s "$work/backup/interossea/interossea/users.bson" ] || fail "abandon took Interossea's weekly dump"
[ "$(sql -c "SELECT string_agg(_id || capabilities::text, ',' ORDER BY _id) FROM users")" = "$users_before" ] || fail "abandon changed the users' rows"
parked 2
pass "abandon: the schema is the one of 0001 alone, the users' rows are kept, the parked rows stay, the rollout's dump of Interossea is gone and the dump with the own login is named"

# again [how many migrations]: the own login from the start on this database, for the next case.
again() {
    rm -f "$W/abandoned" "$W"/sqlx-*.row
    own_login_applied "$@"
    printf 'QA_SERVER_IMAGE_TAG=9c8d7e6f\n' >"$R/.env"
}
# The rows of the migrations after 0002 parked before migration 2's (a way back to a release
# that has 0001 and 0002 alone came first): what they made is there, and goes too.
again
sql -c "INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-nora', '{}', 'nora@example.org', $NOW, $NOW);
    INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) VALUES ('u-nora', decode(repeat('ab', 20), 'hex'), $NOW, $NOW, 1), ('u-anna', decode(repeat('cd', 20), 'hex'), $NOW, NULL, NULL)"
for version in $(seq 3 "$LAST"); do
    sql -c "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT" >"$(parked_row "$version")"
    sql -c "DELETE FROM _sqlx_migrations WHERE version = $version"
done
step back1-old-server || fail "going back with the later rows parked before: $(out)"
[ "$(table_versions)" = 1 ] || fail "going back with the later rows parked before left the migrations $(table_versions) in _sqlx_migrations"
parked 2
abandoned "the later rows parked before migration 2's" "dropped: 1 login emails, 0 passkeys, 0 sessions, 0 links, 2 Authenticator-App keys, and every table, type and users column of the own login's migrations"
sql -c "DELETE FROM users WHERE _id = 'u-nora'"
# Migration 2 alone: the second factor's migration was never applied, so nothing of it is there
# to drop or to count.
again 2
[ "$(sql -c "SELECT to_regclass('public.totp_secrets') IS NULL")" = t ] || fail "the second factor's table is there with migration 2 alone"
# login-support on this database, which has no session_is_login(): every live session is a
# login, and delete-passkey ends the sessions of the passkey and no other.
sql <<SQL
INSERT INTO users (_id, capabilities, email, email_verified_at, created_at) VALUES ('u-otto', '{}', 'otto@example.org', $NOW, $NOW);
INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) VALUES
    ('pk-otto', 'u-otto', '\\x06060606060606060606060606060606', '{}', 'Otto Telefon', $NOW - $DAY),
    ('pk-otto-key', 'u-otto', '\\x07070707070707070707070707070707', '{}', 'Otto Schlüssel', $NOW - $DAY);
INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at) VALUES
    (sha256('o1'), 'u-otto', 'Passkey', 'pk-otto', $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY),
    (sha256('o2'), 'u-otto', 'MagicLink', NULL, $NOW, $NOW, $NOW + $DAY, $NOW + 2 * $DAY);
SQL
step login-support account otto@example.org || fail "account with migration 2 alone: $(out)"
grep -qx '    2 logins' "$work/out" && ! grep -q 'no login' "$work/out" || fail "account with migration 2 alone did not count every live session as a login: $(out)"
if grep -q 'Authenticator-App' "$work/out"; then fail "account with migration 2 alone named an Authenticator-App: $(out)"; fi
step login-support delete-passkey u-otto pk-otto || fail "delete-passkey with migration 2 alone: $(out)"
grep -qx 'passkey deleted: "Otto Telefon", sessions of its logins ended: 1; its mail goes out with the server'"'"'s next minute' "$work/out" ||
    fail "delete-passkey with migration 2 alone did not say what it did: $(out)"
[ "$(sql -c "SELECT string_agg(encode(token_hash, 'hex'), ',') FROM sessions WHERE revoked_at IS NOT NULL")" = "$(sql -c "SELECT encode(sha256('o1'), 'hex')")" ] ||
    fail "delete-passkey with migration 2 alone did not end exactly the passkey's session"
[ "$(count webauthn_credentials)" = 1 ] || fail "delete-passkey with migration 2 alone did not delete the passkey alone"
step login-support delete-account u-otto || fail "delete-account with migration 2 alone: $(out)"
grep -qx 'deleted: 2 sessions, 1 passkeys, 0 ceremonies, 1 account notices, 0 links' "$work/out" || fail "delete-account with migration 2 alone did not count what it deleted: $(out)"
[ "$(sql -c "SELECT count(*) FROM users WHERE _id = 'u-otto'")" = 0 ] || fail "delete-account with migration 2 alone left the account"
pass "login-support with migration 2 alone (no session_is_login, no Authenticator-Apps): account counts every live session as a login, delete-passkey ends the passkey's sessions, delete-account counts no app"
step back1-old-server || fail "going back with migration 2 alone: $(out)"
[ "$(table_versions)" = 1 ] && [ "$(cd "$W" && echo sqlx-*.row)" = sqlx-0002.row ] || fail "going back with migration 2 alone did not park its row alone: $(cd "$W" && echo sqlx-*)"
abandoned "migration 2 alone" "dropped: 0 login emails, 0 passkeys, 0 sessions, 0 links, and every table, type and users column of the own login's migrations"
[ "$(sql -c "SELECT string_agg(_id || capabilities::text, ',' ORDER BY _id) FROM users")" = "$users_before" ] || fail "abandon changed the users' rows"
pass "abandon with the later rows parked before migration 2's, and with migration 2 alone: the schema is the one of 0001 alone each time"

# --- A restore inside the window ----------------------------------------------------------------
# fresh_restore <dump>: qa-server stopped, the dump into a fresh database as README "A restore
# inside the window" does; its objects owned by qa_app, as production's dumps carry them.
fresh_restore() {
    rm -f "$work/qa-server-running"
    dropdb -U qa_owner --force "$POSTGRES_DB"
    createdb -U qa_owner "$POSTGRES_DB"
    sql -c "REVOKE ALL ON DATABASE \"$POSTGRES_DB\" FROM PUBLIC" -c "GRANT CONNECT, TEMPORARY ON DATABASE \"$POSTGRES_DB\" TO qa_app" \
        -c 'GRANT USAGE, CREATE ON SCHEMA public TO qa_app' >/dev/null
    pg_restore -U qa_owner --no-owner --role=qa_app -d "$POSTGRES_DB" "$1"
}
# accepted <migration file…>: the build of these files starts on the database as sqlx starts it:
# no row with success = f (Dirty), every row one of its files with that file's checksum (no
# VersionMissing, no mismatch), and every file without a row applies as qa_app (no migration again
# over what it made).
accepted() {
    local rows version checksum success file
    rows=$(sql -c "SELECT version || ' ' || encode(checksum, 'hex') || ' ' || success FROM _sqlx_migrations ORDER BY version")
    while read -r version checksum success; do
        [ "$success" = true ] || { echo "Dirty: migration $version"; return 1; }
        file=$(printf '%s\n' "$@" | grep "/$(printf '%04d' "$version")_") || { echo "VersionMissing: migration $version"; return 1; }
        [ "$checksum" = "$(sha384sum "$file" | cut -d' ' -f1)" ] || { echo "migration $version has another checksum"; return 1; }
    done <<<"$rows"
    for file in "$@"; do
        version=$((10#$(basename "$file" | cut -c1-4)))
        if grep -q "^$version " <<<"$rows"; then continue; fi
        { echo 'BEGIN;'; cat "$file"; echo; echo 'ROLLBACK;'; } | psql -X -q -v ON_ERROR_STOP=1 -U qa_app -d "$POSTGRES_DB" -f - >/dev/null 2>"$work/apply.err" ||
            { echo "migration $version does not apply: $(cat "$work/apply.err")"; return 1; }
    done
}
database_oid_now() { sql -c "SELECT oid FROM pg_database WHERE datname = current_database()"; }
operator_stops_qa_server() { rm -f "$work/qa-server-running"; }
# The abandoned database has 0001 alone: a dump from before the own login.
pg_dump -U qa_owner -d "$POSTGRES_DB" -Fc -f "$work/before-own-login.pgdump"
again 2
rm -f "$W"/sqlx-*.database
ln -sfn "$ROOT" "$W/src"
echo 9c8d7e6f >"$W/sha"
pg_dump -U qa_owner -d "$POSTGRES_DB" -Fc -f "$work/before-second-factor.pgdump"
for migration in "${migrations[@]:2}"; do apply "$migration"; done
# The release runs, restored from server-update's own dump of the same release after server-back:
# the later migrations' objects are in it, their rows are not (they were parked then).
for version in $(seq 3 "$LAST"); do
    sql -c "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT" >"$(parked_row "$version")"
    echo 1 >"$W/$(printf 'sqlx-%04d.database' "$version")"
    sql -c "DELETE FROM _sqlx_migrations WHERE version = $version"
done
pg_dump -U qa_owner -d "$POSTGRES_DB" -Fc -f "$work/server-update.pgdump"
for version in $(seq 3 "$LAST"); do sql -c "COPY _sqlx_migrations FROM STDIN" <"$(parked_row "$version")"; done
fresh_restore "$work/server-update.pgdump"
if accepted "${migrations[@]}" >"$work/accepted"; then fail "the release would start on server-update's dump without after-restore"; fi
# Refusals, with nothing changed: qa-server runs; a tag of no known build; what a migration makes
# without its row, restored or parked; a parked file that does not fit the release; a row with
# success = f.
versions_before=$(table_versions)
if STUB_QA_SERVER_RUNNING=true step after-restore; then fail "after-restore went on while qa-server runs: $(out)"; fi
grep -qx 'STOP: qa-server runs: docker compose -p results stop qa-server, then this again; nothing was changed' "$work/out" || fail "after-restore while qa-server runs did not say why: $(out)"
printf 'QA_SERVER_IMAGE_TAG=deadbeef\n' >"$R/.env"
if step after-restore; then fail "after-restore went on with a tag of no known build: $(out)"; fi
grep -q "^STOP: turing's checkout has no commit deadbeef" "$work/out" || fail "after-restore with a tag of no known build did not say why: $(out)"
printf 'A=1\n' >"$R/.env"
if step after-restore; then fail "after-restore went on without QA_SERVER_IMAGE_TAG: $(out)"; fi
grep -q "^STOP: results/.env names no QA_SERVER_IMAGE_TAG" "$work/out" || fail "after-restore without QA_SERVER_IMAGE_TAG did not say why: $(out)"
printf 'QA_SERVER_IMAGE_TAG=9c8d7e6f\n' >"$R/.env"
mv "$(parked_row 3)" "$work/parked-3.away"
if step after-restore; then fail "after-restore went on with what migration 3 makes and no row of it: $(out)"; fi
grep -qx "STOP: the restored database has what migration 3 makes but neither its row nor a parked one: a build with it would apply it again over that; restore a dump that has its row, or put its parked row back into $W from a copy of it, then this again; nothing was changed" "$work/out" ||
    fail "after-restore with what migration 3 makes and no row did not say why: $(out)"
sed 's/\\\\x[0-9a-f]*/\\\\x'"$(printf '0%.0s' $(seq 96))"'/' "$work/parked-3.away" >"$(parked_row 3)"
if step after-restore; then fail "after-restore went on with a parked file that does not fit the release: $(out)"; fi
grep -q "^STOP: the release's .* is not the one whose row is parked ($(parked_row 3))" "$work/out" || fail "after-restore with a parked file that does not fit did not say why: $(out)"
mv "$work/parked-3.away" "$(parked_row 3)"
sql -c "UPDATE _sqlx_migrations SET success = false WHERE version = 2"
if step after-restore; then fail "after-restore went on with a row of success = f: $(out)"; fi
grep -qx "STOP: the restored _sqlx_migrations has migration 2 with success = f, which no server starts on: restore another dump into a fresh database; nothing was changed" "$work/out" ||
    fail "after-restore with a row of success = f did not say why: $(out)"
if accepted "${migrations[@]}" >"$work/accepted"; then fail "accepted took a row of success = f"; fi
grep -q '^Dirty: migration 2' "$work/accepted" || fail "accepted did not name the Dirty row: $(cat "$work/accepted")"
sql -c "UPDATE _sqlx_migrations SET success = true WHERE version = 2"
[ "$(table_versions)" = "$versions_before" ] && [ "$(cat "$W/sqlx-0003.database")" = 1 ] || fail "a refused after-restore changed something"
# A write that fails ends with the STOP to run it again, and the next run finishes.
mkdir "$W/sqlx-0003.database.new"
if step after-restore; then fail "after-restore went on although a write failed: $(out)"; fi
last_line_is "$work/out" "STOP: after-restore stopped while it wrote (above): run it again, it decides from what is there then" || fail "after-restore whose write failed did not say to run it again: $(out)"
rmdir "$W/sqlx-0003.database.new"
step after-restore || fail "after-restore with the release on server-update's dump: $(out)"
last_line_is "$work/out" "RESTORE FITS 9c8d7e6f: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore did not end on its line: $(out)"
accepted "${migrations[@]}" >"$work/accepted" || fail "the release would not start after after-restore: $(cat "$work/accepted")"
for version in $(seq 3 "$LAST"); do
    [ "$(cat "$W/$(printf 'sqlx-%04d.database' "$version")")" = "$(database_oid_now)" ] || fail "after-restore did not name this database in the parked row of migration $version"
done
# Run again, with no qa-server container at all (stopped): the rows are restored now, and each
# parked file must be that row.
STUB_NO_QA_SERVER=1 STUB_QA_SERVER_RUNNING=true step after-restore || fail "after-restore again without a qa-server container: $(out)"
sed 's/\t[0-9]*$/\t999/' "$(parked_row 3)" >"$work/parked-3.other"
cp "$(parked_row 3)" "$work/parked-3.kept"
cp "$work/parked-3.other" "$(parked_row 3)"
if step after-restore; then fail "after-restore went on with a parked file that is not the restored row: $(out)"; fi
grep -q "^STOP: $(parked_row 3) is not the restored row of migration 3, and a parked row is never written over" "$work/out" || fail "after-restore with another parked row did not say why: $(out)"
cp "$work/parked-3.kept" "$(parked_row 3)"
pass "after-restore with the release on server-update's own dump (its tables, no row): the parked rows go back and name the new database, and the release's migrations are accepted; it refuses while qa-server runs, on an unknown tag, on what a migration makes without a row, on a parked file that does not fit, on a row of success = f"

# The build server-update recorded runs (migrations 1 and 2), restored from a dump with the
# later rows: refused until server-back has parked them; server-back starts qa-server, so the
# way back into after-restore is to stop it, never a restore again.
pg_dump -U qa_owner -d "$POSTGRES_DB" -Fc -f "$work/weekly.pgdump"
printf '3f3f3f3f\n' >"$W/pre-second-factor/server-tag"
printf '1\n2\n' >"$W/pre-second-factor/migrations"
printf 'QA_SERVER_IMAGE_TAG=3f3f3f3f\n' >"$R/.env"
fresh_restore "$work/weekly.pgdump"
if accepted "${migrations[@]:0:2}" >"$work/accepted"; then fail "the recorded build would start on a dump with the later rows without after-restore"; fi
versions_before=$(table_versions)
if step after-restore; then fail "after-restore went on with a restored row the recorded build lacks: $(out)"; fi
grep -qx "STOP: the restored database has the row of migration 3, which the build 3f3f3f3f does not have: server-back parks it and starts that build; then docker compose -p results stop qa-server and after-restore again; nothing was changed" "$work/out" ||
    fail "after-restore with a restored row the recorded build lacks did not say why: $(out)"
[ "$(table_versions)" = "$versions_before" ] || fail "a refused after-restore changed _sqlx_migrations"
step server-back || fail "server-back after the restore: $(out)"
if step after-restore; then fail "after-restore went on while the build server-back started runs: $(out)"; fi
grep -qx 'STOP: qa-server runs: docker compose -p results stop qa-server, then this again; nothing was changed' "$work/out" || fail "after-restore after server-back did not name the stop: $(out)"
operator_stops_qa_server
step after-restore || fail "after-restore after server-back: $(out)"
last_line_is "$work/out" "RESTORE FITS 3f3f3f3f: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore after server-back did not end on its line: $(out)"
accepted "${migrations[@]:0:2}" >"$work/accepted" || fail "the recorded build would not start after server-back and after-restore: $(cat "$work/accepted")"
pass "after-restore with the recorded build on a dump with the later rows: refused until server-back parks them, then, with qa-server stopped again, the recorded build's migrations are accepted"

# The build from before the own login (0001) runs, on the same dump: back1-old-server parks the
# rows and starts that build, then after-restore again with qa-server stopped. A parked row of a
# migration neither the release checked out nor that build has (0004 of a newer release), which
# the dump lacks, moves away, and a release with that migration finds no parked row of another
# database.
printf 'QA_SERVER_IMAGE_TAG=1a2b3c4d\n' >"$R/.env"
fresh_restore "$work/weekly.pgdump"
printf '4\tmigration 4\t2026-11-20 10:00:00+00\tt\t\\\\x%s\t1\n' "$(printf 'ab%.0s' $(seq 48))" >"$W/sqlx-0004.row"
echo 1 >"$W/sqlx-0004.database"
if step after-restore; then fail "after-restore went on with restored rows the build from before the own login lacks: $(out)"; fi
grep -qx "STOP: the restored database has the row of migration 2, which the build 1a2b3c4d does not have: back1-old-server parks it and starts that build; then docker compose -p results stop qa-server and after-restore again; nothing was changed" "$work/out" ||
    fail "after-restore with the build from before the own login did not name back1-old-server: $(out)"
step back1-old-server || fail "back1-old-server after the restore: $(out)"
operator_stops_qa_server
if step after-restore; then fail "after-restore went on with a parked row whose migration no release here has: $(out)"; fi
grep -qx "STOP: $W/sqlx-0004.row holds the row of migration 4, whose file neither the release checked out, the tagged release nor a release set aside in $W has: whether the restored database has what it makes cannot be told; move it out of $W when the dump is from before that migration, then this again; nothing was changed" "$work/out" ||
    fail "after-restore with a parked row of an unknown migration did not name the case: $(out)"
mkdir "$work/moved-by-hand"
mv "$W/sqlx-0004.row" "$W/sqlx-0004.database" "$work/moved-by-hand/"
step after-restore || fail "after-restore after back1-old-server: $(out)"
last_line_is "$work/out" "RESTORE FITS 1a2b3c4d: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore after back1-old-server did not end on its line: $(out)"
accepted "${migrations[0]}" >"$work/accepted" || fail "the build from before the own login would not start after back1-old-server and after-restore: $(cat "$work/accepted")"
newer_migrations=$(printf '%s\n' "${migrations[@]##*/}" 0004_later.sql | awk '{ print NR " " $0 }')
OWN_AUTH_RUNNER=1 PATH="$work/bin:$PATH" STUB_LOG="$work/log" OWN_AUTH_W="$W" OWN_AUTH_REPO="$work/repo" bash -c '. "$1" && parked_rows_of_this_database "$2" "nothing was changed" && echo FITS' bash "$OWN/lib.sh" "$newer_migrations" >"$work/out" 2>&1 ||
    fail "a release with migration 4 refused a parked row after after-restore: $(out)"
pass "after-restore with the build from before the own login: refused until back1-old-server parks the rows, then accepted; a parked row whose migration no release here has is refused, and once moved by hand a release with it finds no parked row of another database"

# The release runs, restored from a dump from before the second factor: its parked rows move away,
# and the release applies its migration at its start. Then server-update's dump again, without a
# parked row: the STOP names the one moved away.
printf 'QA_SERVER_IMAGE_TAG=9c8d7e6f\n' >"$R/.env"
fresh_restore "$work/before-second-factor.pgdump"
STUB_AWAY_TIME=20261205T182640000000000Z step after-restore || fail "after-restore with a dump from before the second factor: $(out)"
# Two runs at the same time: the second directory takes the next name, the first keeps its rows.
cp "$W/not-restored-20261205T182640000000000Z/sqlx-0003.row" "$W/not-restored-20261205T182640000000000Z/sqlx-0003.database" "$W/"
fresh_restore "$work/before-second-factor.pgdump"
STUB_AWAY_TIME=20261205T182640000000000Z step after-restore || fail "after-restore at the same time as the run before: $(out)"
[ -s "$W/not-restored-20261205T182640000000000Z/sqlx-0003.row" ] && [ -s "$W/not-restored-20261205T182640000000000Z-2/sqlx-0003.row" ] ||
    fail "two after-restore runs at the same time did not each get a directory of their own: $(ls "$W")"
for version in $(seq 3 "$LAST"); do
    [ ! -e "$(parked_row "$version")" ] && compgen -G "$W/not-restored-*/sqlx-$(printf '%04d' "$version").row" >/dev/null ||
        fail "after-restore did not move the parked row of migration $version away: $(out)"
done
accepted "${migrations[@]}" >"$work/accepted" || fail "the release would not start on a dump from before the second factor: $(cat "$work/accepted")"
fresh_restore "$work/server-update.pgdump"
if step after-restore; then fail "after-restore went on with what migration 3 makes and its row moved away: $(out)"; fi
grep -qE "^STOP: the restored database has what migration 3 makes but neither its row nor a parked one: a build with it would apply it again over that; a parked row moved away earlier is $W/not-restored-20261205T182640000000000Z-2/sqlx-0003.row: move it back into $W, then this again; nothing was changed\$" "$work/out" ||
    fail "after-restore did not name the parked row moved away: $(out)"
pass "after-restore with a dump from before the second factor moves its parked rows away and the release's migrations are accepted; what a migration makes without a row names the row moved away"

# No fresh database: a --clean restore of an older dump into the database keeps what that dump
# lacks (the second factor's table) and recreates sessions without its columns.
cp "$(compgen -G "$W/not-restored-*/sqlx-0003.row" | tail -n 1)" "$(parked_row 3)"
fresh_restore "$work/weekly.pgdump"
pg_restore -U qa_owner --clean --if-exists --no-owner --role=qa_app -d "$POSTGRES_DB" "$work/before-second-factor.pgdump" >/dev/null 2>&1 || true
if step after-restore; then fail "after-restore went on after a --clean restore: $(out)"; fi
grep -q "^STOP: the restored database has some but not all of what migration 3 makes (" "$work/out" || fail "after-restore after a --clean restore did not say why: $(out)"
# A dump from before the own login under the release: only "Going back" leads there.
fresh_restore "$work/before-own-login.pgdump"
if step after-restore; then fail "after-restore went on with a dump from before the own login under the release: $(out)"; fi
grep -qx "STOP: the restored database has no tables of the own login (a dump from before it): only the build from before the own login starts on it, and the way there is \"Going back\" (back1-old-server, which starts that build); then docker compose -p results stop qa-server and after-restore again; nothing was changed" "$work/out" ||
    fail "after-restore with a dump from before the own login did not name Going back: $(out)"
pass "after-restore refuses a --clean restore (some of what a migration makes) and a dump without the own login under another build than the one from before it"
