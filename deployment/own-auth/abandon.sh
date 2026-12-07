#!/usr/bin/env bash
# "Abandoning the own login": after "Going back" steps 1 and 2, when the own login is not to
# come back (README "The own login", "Abandoning the own login"). Drops, in one transaction,
# everything the own login's migrations made. Migration 2: its tables (sessions, links,
# passkeys, account notices, ceremonies, the server's keys), its types, functions and index, and
# its columns of `users` (login email, verification, creation, last login, passkey handle). The
# migration of the second factor, only when it was applied (its table `totp_secrets` is there):
# its functions, that table (the keys of the Authenticator-Apps) and its type; its columns go
# with migration 2's tables (of `sessions`: the second factor, the id for the API and the
# device of the login, with their constraints). Interossea stays the login. Writes
# $W/abandoned, after which "Forward again" and the cleanup of "After the window" refuse. The
# parked rows stay in $W.
#
# It then removes /backup/own-auth from the backup volume, the dump of Interossea that O3 and day
# step 3 wrote for the rollout (every Interossea login email), and names every dump that still holds
# the own login's data: each dump of day step 2 or server-update and the weekly
# queer-augsburg.pgdump in the backup volume whose table of contents has the own login's tables
# (pg_restore -l), and the S3 archives uploaded since; those go only with the bucket's lifecycle
# rule, and the operator's copies of turing's disks with their own retention (README "Backups
# off-host").
#
# Stops, with nothing dropped: no --drop; no day step 1 record; qa-server does not run the tag
# from before the own login; a migration after 0001 still in _sqlx_migrations (not parked by
# "Going back" step 1); qa-pg does not answer; the schema is not the one these migrations made
# (the transaction fails whole).
#
#     bash deployment/own-auth/on-turing.sh abandon --drop
#
# Success line: OWN LOGIN DROPPED

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

[ "${1:-}" = --drop ] || stop "abandon drops the own login's data for good: run it with --drop; nothing was dropped"
cd "$RESULTS"
[ -s "$W/pre-own-auth/server-tag" ] || stop "$W/pre-own-auth/server-tag is missing: day step 1 never ran; nothing was dropped"
if [ "$(server_tag)" != "$(cat "$W/pre-own-auth/server-tag")" ]; then
    stop "qa-server does not run the tag from before the own login: \"Going back\" first; nothing was dropped"
fi
APPLIED=$(applied_later_versions "nothing was dropped")
[ -z "$APPLIED" ] ||
    stop "_sqlx_migrations still has the row of migration ${APPLIED//$'\n'/ and }: \"Going back\" step 1 first; nothing was dropped"
TABLES=$(own_login_tables "nothing was dropped")
if [ "$TABLES" = t ]; then
    COUNTS=$(owner_sql "SELECT format('%s login emails, %s passkeys, %s sessions, %s links', (SELECT count(*) FROM users WHERE email IS NOT NULL), (SELECT count(*) FROM webauthn_credentials), (SELECT count(*) FROM sessions), (SELECT count(*) FROM magic_link_tokens))")
    # What migration 2 made, one statement per kind of object.
    DROPS=(
        "DROP FUNCTION session_live, slide_session, login_needs_board"
        "DROP TABLE webauthn_ceremonies, account_notices, sessions, webauthn_credentials, magic_link_tokens, auth_keys"
        "DROP TYPE webauthn_ceremony_kind, account_notice_kind, session_method"
        "DROP INDEX members_folded_email"
        "ALTER TABLE users DROP COLUMN email, DROP COLUMN email_verified_at, DROP COLUMN created_at, DROP COLUMN last_login_at, DROP COLUMN webauthn_user_id"
        "DROP FUNCTION fold_login_email"
    )
    # The migration of the second factor may never have run here: what it made goes only when
    # its table is there. Its function has_second_factor reads that table and the passkeys, so
    # it goes before them, and session_is_login calls it and migration 2's session_live, so it
    # goes first of all; its type is used by `sessions`, so it goes after them.
    case "$(owner_sql "SELECT to_regclass('public.totp_secrets') IS NOT NULL" || true)" in
        t)
            COUNTS="$COUNTS, $(owner_sql "SELECT count(*) FROM totp_secrets") Authenticator-App keys"
            DROPS=("DROP FUNCTION session_is_login(sessions, bigint)" "DROP FUNCTION has_second_factor(text)" "DROP TABLE totp_secrets" "${DROPS[@]}" "DROP TYPE session_second_factor")
            ;;
        f) ;;
        *) stop "cannot look for the second factor's table; nothing was dropped" ;;
    esac
    # One psql -c, so one transaction. Without CASCADE: anything else that depends on these
    # fails the whole transaction.
    printf -v STATEMENT '%s; ' "${DROPS[@]}"
    owner_sql "${STATEMENT%; }"
    echo "dropped: $COUNTS, and every table, type and users column of the own login's migrations"
else
    echo "no tables of the own login: nothing to drop"
fi
date -u +%FT%TZ >"$W/abandoned"
# The rollout's own dump of Interossea: nothing refreshes it, the weekly /backup/interossea goes
# on without it, and the cleanup of "After the window", the one other step that removes it,
# refuses from here on. Left there, every weekly archive would carry it for good.
REMOVED=$(docker run --rm -v qa-backup:/backup postgres:18.6-alpine sh -c 'if [ -e /backup/own-auth ]; then find /backup/own-auth -type f | wc -l; rm -rf /backup/own-auth; else echo none; fi')
if [ "$REMOVED" = none ]; then
    echo "/backup/own-auth (the rollout's dump of Interossea): not there"
else
    echo "removed from the backup volume: /backup/own-auth, the rollout's dump of Interossea ($REMOVED files)"
fi
echo "Dumps in the backup volume that still hold the own login's tables:"
HELD=0
NAMES=()
if [ -s "$W/dumps" ]; then mapfile -t NAMES <"$W/dumps"; fi
for NAME in "${NAMES[@]}" queer-augsburg; do
    if docker exec qa-pg test -e "/backup/$NAME.pgdump"; then
        TOC=$(docker exec qa-pg pg_restore -l "/backup/$NAME.pgdump")
        if grep -qE ' TABLE public magic_link_tokens ' <<<"$TOC"; then
            echo "    /backup/$NAME.pgdump"
            HELD=$((HELD + 1))
        fi
    fi
done
[ "$HELD" != 0 ] || echo "    none"
FIRST=$(head -n 1 "$W/dumps" 2>/dev/null || true)
echo "Off-host: every S3 archive uploaded since ${FIRST:-day step 2} (day step 9 and the weekly job) holds them until the bucket's lifecycle rule deletes it; the operator's copies of turing's disks hold them as long as README \"Backups off-host\" says."
echo "OWN LOGIN DROPPED"
