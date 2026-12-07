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
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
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
    "image inspect "*" --format {{.Id}}" | "inspect qa-server --format {{.Image}}") echo sha256:old ;;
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
    feed "$work/stream" "$work/out" "$work/bin" OWN_AUTH_W="$W" OWN_AUTH_REPO="$work/repo" STUB_LOG="$work/log" STUB_BACKUP="$work/backup"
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
step login-support account ben@example.org || fail "account of ben: $(out)"
grep -qx '    1 logins' "$work/out" || fail "account did not count the session of an account without a second factor as a login: $(out)"
if grep -q 'no login' "$work/out"; then fail "account named a session of an account without a second factor as no login: $(out)"; fi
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
pass "login-support: account (folded address, decomposed too, logins and the live sessions that are none, passkeys, links, notices; a member's contact address), without-login-email; quotes stay data"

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
grep -qx 'deleted: 2 sessions, 1 passkeys, 1 ceremonies, 1 account notices, 2 links' "$work/out" || fail "delete-account did not count what it deleted: $(out)"
last_line_is "$work/out" "LOGIN SUPPORT DELETE ACCOUNT DONE" || fail "delete-account did not end on its line: $(out)"
[ "$(sql -c "SELECT (SELECT count(*) FROM users WHERE _id = 'u-eva') + (SELECT count(*) FROM sessions WHERE user_id = 'u-eva')
    + (SELECT count(*) FROM webauthn_credentials WHERE user_id = 'u-eva') + (SELECT count(*) FROM webauthn_ceremonies WHERE user_id = 'u-eva')
    + (SELECT count(*) FROM account_notices WHERE user_id = 'u-eva') + (SELECT count(*) FROM magic_link_tokens WHERE email = 'eva@example.org')")" = 0 ] ||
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
grep -qx 'deleted: 1 sessions, 1 passkeys, 0 ceremonies, 0 account notices, 1 links' "$work/out" ||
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
grep -qx 'deleted: 1 sessions, 0 passkeys, 0 ceremonies, 0 account notices, 1 links' "$work/out" ||
    fail "delete-account did not count the session of the login by the link alone it waited for: $(out)"
[ "$(rows_of u-mo mo@example.org)" = 0 ] || fail "delete-account racing a login by the link alone left rows of the account"
# Before the races: two users, one passkey and two links more than now, and no session of theirs.
[ "$(sql -c "SELECT concat_ws(' ', (SELECT count(*) FROM users) + 2, (SELECT count(*) FROM sessions), (SELECT count(*) FROM webauthn_credentials) + 1, (SELECT count(*) FROM magic_link_tokens) + 2)")" = "$others" ] ||
    fail "delete-account racing a login changed other rows"
pass "login-support: delete-account waits for a login with a passkey and for a login by the link alone of the account, and their sessions go with it"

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
keys=$(count auth_keys)
rows_before=$(table_rows)
step back1-old-server || fail "going back step 1: $(out)"
last_line_is "$work/out" "OLD SERVER LISTENING" || fail "going back step 1 did not end on its line: $(out)"
grep -qx 'own login deleted: 5 sessions, 3 links, 1 ceremonies, 2 account notices (mailed, or older than a day)' "$work/out" ||
    fail "going back step 1 did not delete and count as expected: $(out)"
for table in sessions magic_link_tokens webauthn_ceremonies; do [ "$(count "$table")" = 0 ] || fail "going back left rows in $table"; done
[ "$(sql -c "SELECT string_agg(detail, ',' ORDER BY detail) FROM account_notices")" = "Alt,Telefon" ] ||
    fail "going back did not keep exactly the fresh unmailed notices"
[ "$(count webauthn_credentials)" = 1 ] && [ "$(count auth_keys)" = "$keys" ] && [ "$(sql -c "SELECT count(*) FROM users WHERE email IS NOT NULL")" = 3 ] &&
    [ "$(count totp_secrets)" = 1 ] || fail "going back took passkeys, keys, login emails or the keys of Authenticator-Apps"
# What the server from before the own login starts on: version 1 alone.
[ "$(table_versions)" = 1 ] || fail "going back left the migrations $(table_versions) in _sqlx_migrations, not 1 alone"
parked 2
pass "going back step 1: sessions, links, ceremonies and mailed or day-old notices go; passkeys, keys, login emails and fresh notices stay; the row of every migration after 0001 is parked in its own file"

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

sql -c "UPDATE account_notices SET changed_at = $NOW - 2 * $DAY WHERE detail = 'Alt'"
step forward-again || fail "forward again: $(out)"
last_line_is "$work/out" "FORWARD READY: day step 2 next" || fail "forward again did not end on its line: $(out)"
grep -qx 'account notices older than a day, not mailed, deleted: 1' "$work/out" || fail "forward again did not delete the day-old notice: $(out)"
[ "$(sql -c "SELECT string_agg(detail, ',') FROM account_notices")" = Telefon ] || fail "forward again deleted a fresh notice"
[ "$(table_versions)" = "1,$later" ] && [ "$(table_rows)" = "$rows_before" ] || fail "forward again did not put the rows back as they were: $(table_rows)"
pass "forward again: the parked rows go back, unmailed notices older than a day go"

# --- Day step 4 and the migrations -------------------------------------------------------------
# With every migration of the release applied, day step 4 gets past its question to
# _sqlx_migrations and on to the owner check, which stops here: the objects of this database
# are qa_owner's, since this test applies the migrations as qa_owner. With one row's success f
# it stops at the question and names the versions it found.
cp "$R/.env" "$work/env.before"
echo 9c8d7e6f >"$W/sha"
echo "server sha256:old" >"$W/release-images"
ALL=$(seq -s ' ' 1 "$LAST")
if step day4-server; then fail "day step 4 passed although qa_owner owns the objects: $(out)"; fi
grep -q '^STOP: pg-owner-check.sql names objects qa_app does not own' "$work/out" ||
    fail "day step 4 did not get past the migrations to the owner check with every migration applied: $(out)"
sql -c "UPDATE _sqlx_migrations SET success = false WHERE version = $LAST"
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
step login-support delete-passkey u-otto pk-otto || fail "delete-passkey with migration 2 alone: $(out)"
grep -qx 'passkey deleted: "Otto Telefon", sessions of its logins ended: 1; its mail goes out with the server'"'"'s next minute' "$work/out" ||
    fail "delete-passkey with migration 2 alone did not say what it did: $(out)"
[ "$(sql -c "SELECT string_agg(encode(token_hash, 'hex'), ',') FROM sessions WHERE revoked_at IS NOT NULL")" = "$(sql -c "SELECT encode(sha256('o1'), 'hex')")" ] ||
    fail "delete-passkey with migration 2 alone did not end exactly the passkey's session"
[ "$(count webauthn_credentials)" = 1 ] || fail "delete-passkey with migration 2 alone did not delete the passkey alone"
sql -c "DELETE FROM users WHERE _id = 'u-otto'"
pass "login-support with migration 2 alone (no session_is_login): account counts every live session as a login, delete-passkey ends the passkey's sessions"
step back1-old-server || fail "going back with migration 2 alone: $(out)"
[ "$(table_versions)" = 1 ] && [ "$(cd "$W" && echo sqlx-*.row)" = sqlx-0002.row ] || fail "going back with migration 2 alone did not park its row alone: $(cd "$W" && echo sqlx-*)"
abandoned "migration 2 alone" "dropped: 0 login emails, 0 passkeys, 0 sessions, 0 links, and every table, type and users column of the own login's migrations"
[ "$(sql -c "SELECT string_agg(_id || capabilities::text, ',' ORDER BY _id) FROM users")" = "$users_before" ] || fail "abandon changed the users' rows"
pass "abandon with the later rows parked before migration 2's, and with migration 2 alone: the schema is the one of 0001 alone each time"
