#!/usr/bin/env bash
# Login support, from day step 4 on (README "The own login", "Login support"). Every value is
# handed to psql as a variable, never pasted into SQL. Addresses are folded by migration 2's
# fold_login_email(), as the server folds them.
#
#     bash deployment/own-auth/on-turing.sh login-support account <address>
#         The account of a login address, or the member whose contact address it is: user id,
#         verified or not, created, last login, how many logins it has (the sessions the
#         server takes for one), each live session that is none (it proved no second factor,
#         and the account has one), passkeys (id, name, created, last used), the links of the
#         last day (created, used, expired) and the account notices not mailed yet; with the
#         second factor's migration also its Authenticator-App: none, unconfirmed (waiting for
#         its first code, or no longer waiting once its 15 minutes are over), confirmed or
#         blocked (never its key). For "the link does not arrive". Which sessions are logins is
#         asked of the database's session_is_login(), not of the server that runs: during a way
#         back, with the older server on a database that keeps the function, the count is what
#         the newer server reads after going forward, and delete-passkey ends such sessions
#         already.
#     bash deployment/own-auth/on-turing.sh login-support without-login-email
#         Users who matter (capabilities, approved members) and have no login email (day step 8).
#     bash deployment/own-auth/on-turing.sh login-support revoke-sessions <user id>
#         Ends every live session of the account, under the account's row as the server's
#         "überall abmelden": the next request is logged out, an open editor closes at the
#         server's next permission check.
#     bash deployment/own-auth/on-turing.sh login-support delete-passkey <user id> <passkey id>
#         Deletes one passkey (a lost device) as the server's own delete does, with its
#         locks: the passkey first, so a login that checks the passkey now finishes before,
#         then the account. It ends the sessions that name the passkey and the account's
#         sessions that proved no second factor (they would be logins again once the account's
#         last second factor is gone), prints how many of each, and queues the "Passkey …
#         entfernt" mail.
#     bash deployment/own-auth/on-turing.sh login-support remove-second-factors <user id>
#         Removes every second factor of the account, when the member lost them all and the
#         board has checked who is asking: in one transaction, with the locks in the order a
#         login takes them (the passkeys, the Authenticator-App, then the account), it ends the
#         sessions that proved a second factor or name a passkey and those that proved none,
#         deletes the passkeys and the Authenticator-App (also one waiting for its code), and
#         queues the "vom Vorstand entfernt" mail when a factor went. Prints counts only.
#     bash deployment/own-auth/on-turing.sh login-support delete-account <user id>
#         Deletes an account without a member record and capabilities, as the privacy notice
#         promises on request: the users row with its sessions, passkeys, Authenticator-App,
#         ceremonies and account notices, and the links to its login email. Prints counts only. Its
#         locks come in the order a login takes them, so a login of the account that is running now
#         finishes before and its session goes too. A member record of any status keeps the account
#         (the record would go with it), and the STOP names the status: a running membership or
#         application, or an ended one (Left, Rejected, Expelled).
#     bash deployment/own-auth/on-turing.sh login-support change-login-email <user id> <address> [--revoke-sessions] [--remove-second-factors | --remove-passkeys]
#         Gives the account another login email (also a first one, day step 8), unverified until
#         the first link to it; links not yet used to the old address expire, and the old address
#         is told. Runs the server image's change-login-email, of the tag qa-server runs, as a
#         one-off container on qa-pg's network as qa_app; it prints counts, never an address or a
#         secret. --revoke-sessions ends every session; --remove-second-factors deletes every
#         passkey and the Authenticator-App, the sessions that proved one and those that proved
#         no second factor, and tells the new and the old address that the board removed them
#         (for an address someone else may control). Each flag is handed to the tool as typed,
#         and the image decides: one with the Authenticator-App takes --remove-second-factors
#         and refuses --remove-passkeys; one from before it (the way back to release 3fff8c39)
#         takes --remove-passkeys, which removes the passkeys only, and refuses the other.
#
# remove-second-factors and change-login-email --remove-second-factors write a notice of a kind
# the server from before the second factor cannot read (its mails would fail every minute for
# that account), so both run only while a server runs that can read it: the migration that adds
# the notice's kind (found by what its file says) has its row in _sqlx_migrations with
# success = t, and one of these holds:
#   - qa-server runs the release $W/sha names, by its tag and the image ID recorded for it
#     (however that release came: server-update, or "Forward with a new release commit" and the
#     day steps). It fails while the build from before runs (after server-back, or during
#     server-update before the new server starts) and while the row is parked;
#   - a migration beyond the last of the release checked out is applied: the release of "After
#     the window" runs, and no server from before the second factor starts on the database;
#   - after-window-cleanup has closed the window ($WINDOW_CLOSED, outside $W, which names the
#     migration's version).
# remove-second-factors then holds that row FOR KEY SHARE in its transaction, so server-back
# cannot park it meanwhile.
#
# Stops: an unknown command or option, a missing argument, no such account or passkey; for
# delete-account also an account with a member record and one with capabilities (nothing
# deleted); for change-login-email also an address another account has, one that cannot receive
# our mail, and a server image without the tool (one from before the own login); for
# remove-second-factors and change-login-email --remove-second-factors also the refusals above
# (nothing changed).
#
# Success line: LOGIN SUPPORT <COMMAND> DONE

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

COMMAND=${1:-}
TABLES=$(own_login_tables "nothing was looked up")
[ "$TABLES" = t ] || stop "migration 2 is not applied: the own login has no data yet"
# Whether the database has session_is_login(), which the second factor's migration makes: t or
# f. While that migration has not run, every live session is a login.
second_factor_applied() {
    local answer
    answer=$(owner_sql "SELECT to_regprocedure('session_is_login(sessions, bigint)') IS NOT NULL") || answer=
    case "$answer" in
        t | f) echo "$answer" ;;
        *) stop "cannot look for the second factor's function; nothing was changed" ;;
    esac
}
# Whether a server that can read the board's notice runs (see above); prints the version of the
# migration that adds its kind, a STOP otherwise.
second_factor_server_runs() {
    local migrations version applied runs
    if [ -e "$WINDOW_CLOSED" ]; then
        version=$(sed -n 's/^second-factor-migration //p' "$WINDOW_CLOSED")
        [[ $version =~ ^[0-9]+$ ]] || stop "$WINDOW_CLOSED names no second-factor-migration: the window was closed without the second factor; nothing was changed"
        echo "$version"
        return 0
    fi
    [ -s "$W/sha" ] || stop "no release is checked out in $W and the window is not closed ($WINDOW_CLOSED): which server runs is unknown; nothing was changed"
    # Each substitution checked: this runs inside $(…), where set -e does not reach.
    migrations=$(checked_out_migrations "nothing was changed") || exit 1
    version=$(second_factor_version "$migrations" "$W/src/server/migrations-sql") || exit 1
    [ -n "$version" ] ||
        stop "release $(cat "$W/sha"), checked out in $W/src, has no migration that adds the board's notice: its server could not read it; nothing was changed"
    applied=$(applied_versions "; nothing was changed") || exit 1
    grep -qx "$version" <<<"$applied" ||
        stop "_sqlx_migrations has no row of migration $version with success = t (server-back parks it): the server that runs could not read the board's notice; nothing was changed"
    # The release of "After the window" runs (a migration beyond the release checked out): no
    # server from before the second factor starts on the database any more.
    if [ "$(tail -n 1 <<<"$applied")" -gt "$(tail -n 1 <<<"$migrations" | cut -d' ' -f1)" ]; then
        echo "$version"
        return 0
    fi
    runs=$(container_image qa-server) || stop "docker cannot say which image qa-server runs; nothing was changed"
    [ "$(server_tag)" = "$(cat "$W/sha")" ] && [ "$runs" = "$(release_image server)" ] ||
        stop "qa-server runs tag $(server_tag) (image $runs), not release $(cat "$W/sha") (image $(release_image server)) that $W/sha names: the server that runs (the build from before after server-back, or while server-update has not started the new one) could not read the board's notice; nothing was changed"
    echo "$version"
}
# SQL: a time in milliseconds as Berlin's local time.
at() { echo "to_char(to_timestamp($1 / 1000.0) AT TIME ZONE 'Europe/Berlin', 'YYYY-MM-DD HH24:MI')"; }
argument() { # <value> <usage>
    [ -n "$1" ] || stop "usage: login-support $2; nothing was changed"
}
NAME="coalesce(m.name_first || ' ' || m.name_last, m.institution, '-')"
case "$COMMAND" in
    account)
        ADDRESS=${2:-}
        argument "$ADDRESS" "account <address>"
        FOLD="fold_login_email(:'address') COLLATE \"C\""
        echo "account:"
        owner_sql_vars "SELECT format('    user %s, %s, created %s, last login %s', _id, CASE WHEN email_verified_at IS NULL THEN 'not verified (the first link verifies it)' ELSE 'verified' END, coalesce($(at created_at), 'before the own login'), coalesce($(at last_login_at), 'never')) FROM users WHERE email = $FOLD" "address=$ADDRESS"
        owner_sql_vars "SELECT format('    no account; member %s has it as contact address, user %s without login email: the link says account_needs_board; set it with login-support change-login-email', $NAME, u._id) FROM members m JOIN users u ON u._id = m.user_id WHERE fold_login_email(m.email) = $FOLD AND u.email IS NULL" "address=$ADDRESS"
        SECOND_FACTOR=$(second_factor_applied)
        echo "sessions:"
        if [ "$SECOND_FACTOR" = t ]; then
            owner_sql_vars "SELECT format('    %s logins', count(*)) FROM sessions s JOIN users u ON u._id = s.user_id WHERE u.email = $FOLD AND session_is_login(s, $NOW_MS)" "address=$ADDRESS"
            owner_sql_vars "SELECT format('    session %s is live and no login: it proved no second factor, and the account has one (%s, made %s)', s.id, s.method, $(at s.created_at)) FROM sessions s JOIN users u ON u._id = s.user_id WHERE u.email = $FOLD AND session_live(s, $NOW_MS) AND NOT session_is_login(s, $NOW_MS) ORDER BY s.id" "address=$ADDRESS"
        else
            owner_sql_vars "SELECT format('    %s logins', count(*)) FROM sessions s JOIN users u ON u._id = s.user_id WHERE u.email = $FOLD AND s.revoked_at IS NULL AND s.idle_expires_at > $NOW_MS AND s.absolute_expires_at > $NOW_MS" "address=$ADDRESS"
        fi
        echo "passkeys:"
        owner_sql_vars "SELECT format('    %s \"%s\", created %s, last used %s', c._id, c.name, $(at c.created_at), coalesce($(at c.last_used_at), 'never')) FROM webauthn_credentials c JOIN users u ON u._id = c.user_id WHERE u.email = $FOLD ORDER BY c.created_at" "address=$ADDRESS"
        if [ "$SECOND_FACTOR" = t ]; then
            # As the server reads it: a setup waits 15 minutes for its first code, and 10 wrong
            # codes in the 24 hours since the first block the app (server/src/auth/mod.rs holds
            # these figures to the server's).
            owner_sql_vars "SELECT format('Authenticator-App: %s', CASE WHEN t.user_id IS NULL THEN 'none' WHEN t.confirmed_at IS NULL AND t.created_at + 900000 > $NOW_MS THEN 'unconfirmed (set up ' || $(at t.created_at) || ', waiting for its first code)' WHEN t.confirmed_at IS NULL THEN 'unconfirmed (set up ' || $(at t.created_at) || ', no longer waiting: the next hourly purge removes it)' WHEN t.failures >= 10 AND t.failures_since + 86400000 > $NOW_MS THEN 'blocked until ' || $(at '(t.failures_since + 86400000)') || ' (too many wrong codes)' ELSE 'confirmed ' || $(at t.confirmed_at) END) FROM users u LEFT JOIN totp_secrets t ON t.user_id = u._id WHERE u.email = $FOLD" "address=$ADDRESS"
        fi
        echo "links of the last day:"
        owner_sql_vars "SELECT format('    created %s, %s', $(at created_at), CASE WHEN consumed_at IS NOT NULL THEN 'used ' || $(at consumed_at) WHEN expires_at <= $NOW_MS THEN 'expired unused' ELSE 'open' END) FROM magic_link_tokens WHERE email = $FOLD AND created_at > $NOW_MS - 86400000 ORDER BY created_at" "address=$ADDRESS"
        echo "account notices not mailed yet:"
        owner_sql_vars "SELECT format('    %s %s at %s%s', n.kind, coalesce('\"' || n.detail || '\"', ''), $(at n.changed_at), CASE WHEN n.next_try_at IS NOT NULL THEN ', a send failed, next try ' || $(at n.next_try_at) ELSE '' END) FROM account_notices n JOIN users u ON u._id = n.user_id WHERE u.email = $FOLD AND n.mailed_at IS NULL ORDER BY n.changed_at" "address=$ADDRESS"
        ;;
    without-login-email)
        owner_sql "SELECT format('%s | %s | contact %s | capabilities %s', u._id, $NAME, coalesce(m.email, '-'), u.capabilities) FROM users u LEFT JOIN members m ON m.user_id = u._id WHERE u.email IS NULL AND (u.capabilities <> '{}' OR m.status = 'Approved') ORDER BY m.name_last, m.name_first"
        ;;
    revoke-sessions)
        USER_ID=${2:-}
        argument "$USER_ID" "revoke-sessions <user id>"
        # One transaction: the account's row, then its sessions. A registration and a delete
        # of a passkey write the account's sessions in two statements under that row; without
        # it, this statement and one of them could each hold a session the other waits for.
        REVOKED=$(owner_sql_vars "BEGIN; SELECT count(*) FROM (SELECT 1 FROM users WHERE _id = :'user' FOR UPDATE) a; WITH r AS (UPDATE sessions SET revoked_at = $NOW_MS WHERE user_id = :'user' AND revoked_at IS NULL RETURNING 1) SELECT count(*) FROM r; COMMIT;" "user=$USER_ID")
        mapfile -t RESULT <<<"$REVOKED"
        [ "${RESULT[0]}" = 1 ] || stop "no user $USER_ID; nothing was changed"
        echo "sessions ended: ${RESULT[1]}"
        ;;
    delete-passkey)
        USER_ID=${2:-} PASSKEY=${3:-}
        argument "$USER_ID" "delete-passkey <user id> <passkey id>"
        argument "$PASSKEY" "delete-passkey <user id> <passkey id>"
        SECOND_FACTOR=$(second_factor_applied)
        # One transaction (psql runs a script of several statements from stdin in one only with
        # BEGIN/COMMIT), with the locks and in the order of the server's delete. The passkey is
        # locked by a statement of its own: a login that checks the passkey holds the row while
        # it verifies, so the lock waits for that login's session, which a later statement,
        # with a snapshot taken after the wait, then ends. Then the account's row, before any
        # session's: a registration of a passkey takes them in that order too. The sessions go
        # before the delete, which sets their credential_id to null: had the delete waited for
        # the login instead, its session would stay live with nothing linking it to the passkey.
        # And the sessions that are no login go before it because the delete may leave the
        # account without a second factor, with which nothing tells them from logins. Only
        # where the passkey is the account's, so a refused delete ends nothing.
        NO_LOGIN="SELECT 'none'"
        [ "$SECOND_FACTOR" = f ] || NO_LOGIN="WITH e AS (UPDATE sessions s SET revoked_at = $NOW_MS WHERE s.user_id = :'user' AND session_live(s, $NOW_MS) AND NOT session_is_login(s, $NOW_MS) AND EXISTS (SELECT 1 FROM webauthn_credentials WHERE _id = :'passkey' AND user_id = :'user') RETURNING 1) SELECT count(*) FROM e"
        DELETED=$(owner_sql_vars "BEGIN; SELECT count(*) FROM (SELECT 1 FROM webauthn_credentials WHERE _id = :'passkey' AND user_id = :'user' FOR UPDATE) l; SELECT count(*) FROM (SELECT 1 FROM users WHERE _id = :'user' FOR UPDATE) a; WITH r AS (UPDATE sessions SET revoked_at = $NOW_MS WHERE credential_id = :'passkey' AND user_id = :'user' AND revoked_at IS NULL RETURNING 1) SELECT count(*) FROM r; $NO_LOGIN; WITH d AS (DELETE FROM webauthn_credentials WHERE _id = :'passkey' AND user_id = :'user' RETURNING user_id, name), n AS (INSERT INTO account_notices (user_id, kind, detail, changed_at) SELECT user_id, 'PasskeyRemoved', name, $NOW_MS FROM d RETURNING detail) SELECT detail FROM n; COMMIT;" "user=$USER_ID" "passkey=$PASSKEY")
        mapfile -t RESULT <<<"$DELETED"
        [ "${RESULT[0]}" = 1 ] || stop "user $USER_ID has no passkey $PASSKEY; nothing was changed"
        [ "${#RESULT[@]}" = 5 ] && [ -n "${RESULT[4]}" ] || stop "the passkey $PASSKEY was locked but not deleted (output: $DELETED)"
        ENDED="sessions of its logins ended: ${RESULT[2]}"
        [ "$SECOND_FACTOR" = f ] || ENDED="$ENDED, sessions that proved no second factor ended: ${RESULT[3]}"
        echo "passkey deleted: \"${RESULT[4]}\", $ENDED; its mail goes out with the server's next minute"
        ;;
    remove-second-factors)
        USER_ID=${2:-}
        argument "$USER_ID" "remove-second-factors <user id>"
        SF=$(second_factor_server_runs)
        # One transaction. First the row of the migration that adds the notice's kind, FOR KEY
        # SHARE, so that server-back cannot park it while this runs, and a refusal (by division by
        # zero) when it is gone since the check above. Then the locks of a login in its order (the
        # comment above change_login_email in server/src/auth/store.rs): the account's passkeys in
        # the order of their ids and the row of its Authenticator-App, each a statement of its own,
        # so a login that holds them finishes first and its session is ended here; then the
        # account's row, under which alone more than one of its sessions is written (a registration
        # of the first passkey holds it while it marks its session and ends the others). The
        # sessions go before the factors: with the last factor gone, a session that proved none
        # would be a login again, and nothing would tell it from one. The notice only when a passkey
        # or a confirmed Authenticator-App went, as change-login-email --remove-second-factors does.
        REMOVED=$(owner_sql_vars "BEGIN; SELECT 1 / count(*) FROM (SELECT 1 FROM _sqlx_migrations WHERE version = :'sf' AND success FOR KEY SHARE) m; SELECT count(*) FROM (SELECT 1 FROM webauthn_credentials WHERE user_id = :'user' ORDER BY _id FOR UPDATE) p; SELECT count(*) FROM (SELECT 1 FROM totp_secrets WHERE user_id = :'user' FOR UPDATE) t; SELECT count(*) FROM (SELECT 1 FROM users WHERE _id = :'user' FOR UPDATE) a; WITH f AS (UPDATE sessions SET revoked_at = $NOW_MS WHERE user_id = :'user' AND (second_factor IS NOT NULL OR credential_id IS NOT NULL) AND revoked_at IS NULL RETURNING 1) SELECT count(*) FROM f; WITH e AS (UPDATE sessions s SET revoked_at = $NOW_MS WHERE s.user_id = :'user' AND session_live(s, $NOW_MS) AND NOT session_is_login(s, $NOW_MS) RETURNING 1) SELECT count(*) FROM e; WITH p AS (DELETE FROM webauthn_credentials WHERE user_id = :'user' RETURNING 1), t AS (DELETE FROM totp_secrets WHERE user_id = :'user' RETURNING confirmed_at IS NOT NULL AS confirmed), n AS (INSERT INTO account_notices (user_id, kind, changed_at) SELECT :'user', 'SecondFactorsRemoved', $NOW_MS WHERE EXISTS (SELECT 1 FROM p) OR EXISTS (SELECT 1 FROM t WHERE confirmed) RETURNING 1) SELECT format('%s passkeys, Authenticator-App %s, %s', (SELECT count(*) FROM p), CASE WHEN EXISTS (SELECT 1 FROM t WHERE confirmed) THEN 'removed' WHEN EXISTS (SELECT 1 FROM t) THEN 'removed (unconfirmed)' ELSE 'none' END, CASE WHEN EXISTS (SELECT 1 FROM n) THEN 'the mail goes out with the server''s next minute' ELSE 'no mail: the account had no second factor' END); COMMIT;" "user=$USER_ID" "sf=$SF") || {
            [ "$(owner_sql_vars "SELECT count(*) FROM _sqlx_migrations WHERE version = :'sf' AND success" "sf=$SF")" = 1 ] ||
                stop "the row of migration $SF went from _sqlx_migrations meanwhile (server-back parked it): nothing was changed"
            stop "the transaction did not finish (above; a deadlock with a login that took its locks out of their order is one cause): nothing was changed, run this again"
        }
        mapfile -t RESULT <<<"$REMOVED"
        [ "${RESULT[3]:-}" = 1 ] || stop "no user $USER_ID; nothing was changed"
        [ "${#RESULT[@]}" = 7 ] || stop "user $USER_ID was locked but nothing was removed (output: $REMOVED)"
        echo "second factors removed: ${RESULT[6]}; sessions that proved a second factor ended: ${RESULT[4]}, sessions that proved none ended: ${RESULT[5]}"
        ;;
    delete-account)
        USER_ID=${2:-}
        argument "$USER_ID" "delete-account <user id>"
        # One transaction, its locks in the order a login takes them: the account's passkeys in
        # the order of their ids and the row of its Authenticator-App (a login holds them from
        # its first statements on, and the app's confirmation and removal take the app's row
        # before the account's), the links to its login email (a login holds its link next),
        # and only then the users row, which a login takes last. A login that runs now finishes
        # first and its session is counted; with the users row locked first, such a login and
        # this step would wait for each other, and Postgres would end one of them (the
        # cascade of the delete also waits for an app's row that is held). A new passkey or a
        # membership of the account references the users row: one that runs now finishes first
        # as well, and any later one waits for this transaction. Each lock is a statement of
        # its own, so the statements after them take their snapshots after the waits and see
        # all of it: the fifth says why an account stays (a member record with its status, or
        # capabilities), the sixth counts and deletes, but only an account without a member
        # record and capabilities (a members row of any status would go with the cascade),
        # whatever the fifth said. Without the second factor's migration there is no app.
        KEEP="EXISTS (SELECT 1 FROM members m WHERE m.user_id = :'user') OR capabilities <> '{}'"
        APP_LOCK="SELECT 'none'" APP_FORMAT="" APP_COUNT=""
        if [ "$(second_factor_applied)" = t ]; then
            APP_LOCK="SELECT count(*) FROM (SELECT 1 FROM totp_secrets WHERE user_id = :'user' FOR UPDATE) a"
            APP_FORMAT=", %s Authenticator-Apps"
            APP_COUNT=", (SELECT count(*) FROM totp_secrets WHERE user_id IN (SELECT _id FROM u))"
        fi
        DELETED=$(owner_sql_vars "BEGIN; SELECT count(*) FROM (SELECT 1 FROM webauthn_credentials WHERE user_id = :'user' ORDER BY _id FOR UPDATE) p; $APP_LOCK; SELECT count(*) FROM (SELECT 1 FROM magic_link_tokens WHERE email IN (SELECT email FROM users WHERE _id = :'user') FOR UPDATE) t; SELECT count(*) FROM (SELECT 1 FROM users WHERE _id = :'user' FOR UPDATE) l; SELECT CASE WHEN m.user_id IS NOT NULL THEN 'member ' || coalesce(m.status::text, 'without status') WHEN u.capabilities <> '{}' THEN 'capabilities ' || u.capabilities::text ELSE 'deletable' END FROM users u LEFT JOIN members m ON m.user_id = u._id WHERE u._id = :'user'; WITH u AS (SELECT _id, email FROM users WHERE _id = :'user' AND NOT ($KEEP)), links AS (DELETE FROM magic_link_tokens WHERE email IN (SELECT email FROM u) RETURNING 1), gone AS (DELETE FROM users WHERE _id IN (SELECT _id FROM u) RETURNING 1) SELECT format('%s accounts, %s sessions, %s passkeys$APP_FORMAT, %s ceremonies, %s account notices, %s links', (SELECT count(*) FROM gone), (SELECT count(*) FROM sessions WHERE user_id IN (SELECT _id FROM u)), (SELECT count(*) FROM webauthn_credentials WHERE user_id IN (SELECT _id FROM u))$APP_COUNT, (SELECT count(*) FROM webauthn_ceremonies WHERE user_id IN (SELECT _id FROM u)), (SELECT count(*) FROM account_notices WHERE user_id IN (SELECT _id FROM u)), (SELECT count(*) FROM links)); COMMIT;" "user=$USER_ID")
        mapfile -t RESULT <<<"$DELETED"
        [ "${RESULT[3]:-}" = 1 ] || stop "no user $USER_ID; nothing was changed"
        case "${RESULT[4]:-}" in
            deletable) ;;
            "member Left" | "member Rejected" | "member Expelled")
                stop "user $USER_ID has the member record of an ended membership (${RESULT[4]#member }): the member data would go with the account, and no step deletes them (README \"Login support\"); nothing was changed"
                ;;
            member*) stop "user $USER_ID has a member record (${RESULT[4]#member }): a membership or an application for one ends by the board's decision, not here; nothing was changed" ;;
            capabilities*) stop "user $USER_ID has the ${RESULT[4]}: remove them first (admin page, or SQL as in README \"Documents\"); nothing was changed" ;;
            *) stop "user $USER_ID: unexpected answer (output: $DELETED); nothing was changed" ;;
        esac
        [[ ${RESULT[5]:-} == "1 accounts, "* ]] || stop "user $USER_ID was locked but not deleted (output: $DELETED)"
        echo "deleted: ${RESULT[5]#1 accounts, }"
        ;;
    change-login-email)
        USAGE="change-login-email <user id> <address> [--revoke-sessions] [--remove-second-factors | --remove-passkeys]"
        USER_ID=${2:-} ADDRESS=${3:-}
        argument "$USER_ID" "$USAGE"
        argument "$ADDRESS" "$USAGE"
        shift 3
        for OPTION in "$@"; do
            case "$OPTION" in
                --revoke-sessions | --remove-second-factors | --remove-passkeys) ;;
                *) stop "unknown option '$OPTION'; usage: login-support $USAGE; nothing was changed" ;;
            esac
        done
        TAG=$(server_tag)
        short_sha "$TAG" "QA_SERVER_IMAGE_TAG"
        for OPTION in "$@"; do
            if [ "$OPTION" = --remove-second-factors ]; then second_factor_server_runs >/dev/null; fi
        done
        STATUS=0
        DATABASE_URL="postgres://qa_app:$(sed -n 's/^POSTGRES_APP_PASSWORD_QA=//p' "$RESULTS/.env")@qa-pg:5432/queer-augsburg" \
            docker run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email "$SERVER:$TAG" \
            --user "$USER_ID" --email "$ADDRESS" "$@" || STATUS=$?
        case "$STATUS" in
            0) ;;
            125 | 126 | 127) stop "docker could not run /app/change-login-email of $SERVER:$TAG (a server from before the own login has none); nothing was changed" ;;
            *) stop "change-login-email refused (exit $STATUS, its reason above); nothing was changed" ;;
        esac
        ;;
    *)
        stop "unknown command '$COMMAND': account, without-login-email, revoke-sessions, delete-passkey, remove-second-factors, delete-account, change-login-email"
        ;;
esac
echo "LOGIN SUPPORT $(tr '[:lower:]-' '[:upper:] ' <<<"$COMMAND") DONE"
