#!/usr/bin/env bash
# The steps of the own login's rollout (deployment/own-auth/*.sh), run as on-turing.sh sends
# them: its --print stream fed to `bash -s` on stdin, against stand-ins for docker, git, curl,
# date and sleep. Every step: what it does, its STOP lines with nothing changed, its success
# line. The docker stand-in keeps image IDs (local, in the registry, per container), reads stdin
# on `exec -i` as docker does, and runs day step 2's dump command with /backup in a directory of
# its own. Each step runs on compose files with four-space and two-space indentation (production's
# config renders the latter) and, where mows-cli is installed (MPM, default `mpm`), on the one
# render.sh renders from a production-like config. What the steps' SQL does is tested on a real
# Postgres by deployment/tests/own-auth-sql.sh.
#
#     bash deployment/tests/own-auth-drill.sh

set -euo pipefail

DEPLOYMENT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
OWN=$DEPLOYMENT/own-auth
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}
# shellcheck source-path=SCRIPTDIR source=stand-ins.sh
. "$DEPLOYMENT/tests/stand-ins.sh"

# The steps run with GNU coreutils, as on turing (CI's alpine image installs them).
command -v sha384sum >/dev/null && sha256sum --quiet --help >/dev/null 2>&1 && [[ $(date +%N) =~ ^[0-9]{9}$ ]] ||
    fail "needs GNU coreutils (sha384sum, sha256sum --quiet, date +%N), as turing has them"
diff -r -x x /dev/null /dev/null >/dev/null 2>&1 || fail "needs GNU diffutils (diff -x), as turing has them"

# --- Stand-ins --------------------------------------------------------------------------------
mkdir -p "$work/bin" "$work/pgbin"
stand_in_git "$work/bin"
stand_in_sleep "$work/bin"
REAL_DATE=$(command -v date)
# date: STUB_DATE answers day step 2's name, STUB_ASIDE_TIME the first time of a directory set
# aside; everything else is the real one.
cat >"$work/bin/date" <<STUB
#!/usr/bin/env bash
if [ -n "\${STUB_DATE:-}" ] && [ "\$*" = "-u +%Y%m%d-%H%M%S-%N" ]; then echo "\$STUB_DATE"; exit 0; fi
if [ -n "\${STUB_ASIDE_TIME:-}" ] && [ "\$*" = "-u +%Y%m%dT%H%M%S%NZ" ] && ! grep -q '^date aside' "\$STUB_LOG"; then
    echo "date aside" >>"\$STUB_LOG"
    echo "\$STUB_ASIDE_TIME"
    exit 0
fi
exec "$REAL_DATE" "\$@"
STUB
chmod +x "$work/bin/date"
REAL_MV=$(command -v mv)
# mv: refuses the move to STUB_MV_FAILS_ON (a disk that fills up); everything else is the real one.
cat >"$work/bin/mv" <<STUB
#!/usr/bin/env bash
if [ -n "\${STUB_MV_FAILS_ON:-}" ] && [ "\${*: -1}" = "\$STUB_MV_FAILS_ON" ]; then
    echo "mv: cannot move '\${*: -2:1}' to '\$STUB_MV_FAILS_ON': No space left on device" >&2
    exit 1
fi
exec "$REAL_MV" "\$@"
STUB
chmod +x "$work/bin/mv"
# pg_dump for day step 2's command: writes its -f file.
cat >"$work/pgbin/pg_dump" <<'STUB'
#!/usr/bin/env bash
while [ "$#" -gt 0 ]; do if [ "$1" = -f ]; then echo "dump $STUB_DUMP_MARK" >"$2"; fi; shift; done
STUB
chmod +x "$work/pgbin/pg_dump"
# Day step 6 asks the live site for its header. traefik answers 404 without it for about 2 s
# after the recreate: STUB_CURL_404S calls do so first, all with STUB_CURL_NEVER.
cat >"$work/bin/curl" <<'STUB'
#!/usr/bin/env bash
echo "curl $*" >>"$STUB_LOG"
calls=$(grep -c '^curl ' "$STUB_LOG")
if [ -n "${STUB_CURL_NEVER:-}" ] || [ "$calls" -le "${STUB_CURL_404S:-0}" ]; then
    printf 'HTTP/2 404\ncontent-type: text/plain; charset=utf-8\n'
    exit 0
fi
printf 'HTTP/2 200\npermissions-policy: publickey-credentials-create=(self), publickey-credentials-get=(self)\n'
STUB
chmod +x "$work/bin/curl"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$STUB_LOG"
key() { printf '%s' "$1" | tr '/:@' '___'; }
# The registry: an image's ID is sha256:id-<ref> unless $STUB_REGISTRY/<ref> says otherwise (a
# tag pushed again).
registry_id() {
    if [ -s "$STUB_REGISTRY/$(key "$1")" ]; then cat "$STUB_REGISTRY/$(key "$1")"; else echo "sha256:id-$(key "$1")"; fi
}
pull() {
    # STUB_PUSHED_AGAIN: the tag is pushed again after its first pull.
    if [ "$1" = "${STUB_PUSHED_AGAIN:-}" ]; then
        if [ -e "$STUB_IMAGES/pulled-once" ]; then echo sha256:rebuilt >"$STUB_REGISTRY/$(key "$1")"; else touch "$STUB_IMAGES/pulled-once"; fi
    fi
    if [ "$1" = "${STUB_MISSING_IMAGE:-}" ]; then
        echo "Error response from daemon: manifest for $1 not found: manifest unknown" >&2
        exit 1
    fi
    registry_id "$1" >"$STUB_IMAGES/$(key "$1")"
}
# The image a service of the compose file names (run in results/).
service_ref() {
    case "$1" in
        qa-server) echo "ghcr.io/firstdorsal/queer-augsburg-server:$(sed -n 's/^QA_SERVER_IMAGE_TAG=//p' .env)" ;;
        qa-web) sed -n 's/^ *image: \(ghcr\.io\/firstdorsal\/queer-augsburg-web.*\)$/\1/p' docker-compose.yml ;;
        *) echo "unexpected service $1" >&2; exit 99 ;;
    esac
}
# Like docker: `exec -i` hands its whole stdin to the container, which a step fed to `bash -s`
# would lose the rest of itself to. Without `-i` nothing is read, and a psql COPY FROM STDIN
# gets no data.
interactive=
if [ "$1 $2" = "exec -i" ]; then
    interactive=1
    set -- exec "${@:3}"
fi
case "$*" in
    "exec qa-pg psql "*)
        sql=${*: -1}
        case "$sql" in
            "COPY _sqlx_migrations FROM STDIN")
                row=
                if [ -n "$interactive" ]; then row=$(cat); fi
                # The database goes away at this COPY (STUB_RESTORE_FAILS_AT: its number).
                if [ "$(grep -c 'COPY _sqlx_migrations FROM STDIN$' "$STUB_LOG")" = "${STUB_RESTORE_FAILS_AT:-}" ]; then
                    echo 'server closed the connection unexpectedly' >&2
                    exit 2
                fi
                [ -n "$row" ] || exit 0
                if grep -q "^${row%%$'\t'*}"$'\t' "$STUB_ROWS"; then echo 'duplicate key value violates unique constraint' >&2; exit 1; fi
                printf '%s\n' "$row" >>"$STUB_ROWS"
                exit 0
                ;;
            # A script on stdin: day step 4's pg-owner-check.sql.
            queer-augsburg)
                [ -n "$interactive" ] && grep -q 'not owned by qa_app' || { echo "no owner check on stdin" >&2; exit 99; }
                [ -z "${STUB_OWNER_FAILS:-}" ] || { echo "ERROR:  not owned by qa_app, so a later migration cannot change them: table x (owner qa_owner)" >&2; exit 3; }
                exit 0
                ;;
        esac
        # A script on stdin with psql variables: remove-second-factors' transaction (its output
        # lines as Postgres gives them, or a deadlock with STUB_DEADLOCK).
        case "$sql" in
            user=* | sf=*)
                script=$(cat)
                sfv=$(sed -n 's/.* -v sf=\([0-9]*\).*/\1/p' <<<"$* ")
                case "$script" in
                    "SELECT count(*) FROM _sqlx_migrations WHERE version = :'sf' AND success")
                        awk -F'\t' -v v="$sfv" '$1 == v && $4 == "t"' "$STUB_ROWS" | wc -l
                        exit 0
                        ;;
                    *"DELETE FROM totp_secrets WHERE user_id = :'user' RETURNING"*)
                        # The row of the second factor's migration, held FOR KEY SHARE: gone, the
                        # division by zero ends the transaction.
                        [ -n "$(awk -F'\t' -v v="$sfv" '$1 == v && $4 == "t"' "$STUB_ROWS")" ] || { echo "ERROR:  division by zero" >&2; exit 3; }
                        [ -z "${STUB_DEADLOCK:-}" ] || { echo "ERROR:  deadlock detected" >&2; exit 3; }
                        printf '%s\n' 1 2 1 1 3 1 "2 passkeys, Authenticator-App removed, the mail goes out with the server's next minute"
                        exit 0
                        ;;
                esac
                echo "unexpected SQL on stdin: $script" >&2
                exit 99
                ;;
        esac
        if [ -n "$interactive" ]; then cat >/dev/null; fi
        # _sqlx_migrations: version 1, and the rows of $STUB_ROWS as COPY writes them (the
        # version first, `success` fourth).
        case "$sql" in
            "SELECT version FROM _sqlx_migrations WHERE version > 1 ORDER BY version")
                if [ -n "${STUB_NO_DATABASE:-}" ]; then exit 2; fi
                if [ -n "${STUB_VERSIONS:-}" ]; then echo "$STUB_VERSIONS"; exit 0; fi
                cut -f1 "$STUB_ROWS" | sort -n
                ;;
            # STUB_COPY: what the copy of a row answers instead of the row.
            "COPY (SELECT * FROM _sqlx_migrations WHERE version = "*") TO STDOUT")
                version=${sql#*version = }
                if [ -n "${STUB_COPY+set}" ]; then
                    printf '%s' "$STUB_COPY"
                else
                    awk -F'\t' -v version="${version%%)*}" '$1 == version' "$STUB_ROWS"
                fi
                ;;
            "SELECT to_regclass('magic_link_tokens') IS NOT NULL") echo "${STUB_LOGIN_TABLES-t}" ;;
            "SELECT to_regclass('public.totp_secrets') IS NOT NULL") echo "${STUB_SECOND_FACTOR_TABLE-t}" ;;
            "WITH s AS (DELETE FROM sessions RETURNING 1), "*) echo "3 sessions, 2 links, 1 ceremonies, 4 account notices (mailed, older than a day, or of the second factor; tell the owner: 1 security notices were not mailed)" ;;
            "WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND changed_at < "*) echo 2 ;;
            "DELETE FROM _sqlx_migrations WHERE version IN ("*")" | "DELETE FROM _sqlx_migrations WHERE version IN ("*"); WITH n AS (DELETE FROM account_notices "*)
                # One transaction: a failing statement (STUB_PARK_FAILS) deletes nothing.
                case "$sql" in *"; WITH n AS"*) [ -z "${STUB_PARK_FAILS:-}" ] || { echo "ERROR:  canceling statement due to lock timeout" >&2; exit 1; } ;; esac
                versions=${sql#*IN (}
                awk -F'\t' -v versions="${versions%%)*}" 'BEGIN { split(versions, list, ","); for (i in list) gone[list[i]] = 1 } !($1 in gone)' \
                    "$STUB_ROWS" >"$STUB_ROWS.left"
                mv "$STUB_ROWS.left" "$STUB_ROWS"
                # server-back's deletion of the notices, in the same statement.
                case "$sql" in *"; WITH n AS (DELETE FROM account_notices "*)
                    printf 'security notice not mailed, deleted: user u-1, TotpAdded\nsecurity notice not mailed, deleted: user u-2, TotpAdded\nsecurity notices not mailed, deleted: TotpAdded 2\ntell the owner: 2 security notices were not mailed\n' ;;
                esac
                ;;
            "WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND kind::text IN ("*)
                [ -z "${STUB_PARK_FAILS:-}" ] || { echo "ERROR:  canceling statement due to lock timeout" >&2; exit 1; }
                printf 'security notices not mailed, deleted: none\ntell the owner: 0 security notices were not mailed\n' ;;
            "SHOW log_error_verbosity") echo "${STUB_VERBOSITY-terse}" ;;
            # after-restore: the rows with success = f, and whether what a migration makes is there.
            "SELECT coalesce(string_agg(version::text, ' ' ORDER BY version), '') FROM _sqlx_migrations WHERE NOT success") echo "${STUB_FAILED_ROWS-}" ;;
            "SELECT CASE count(*) FILTER (WHERE x.there) WHEN 0 THEN 'none' WHEN count(*) THEN 'all' ELSE 'some' END FROM (VALUES "*) echo "${STUB_MADE-all}" ;;
            "SELECT coalesce(string_agg(format('role %s, database %s', "*) echo "${STUB_ROLE_SETTINGS-}" ;;
            "SELECT CASE WHEN (SELECT source FROM pg_settings WHERE name = 'log_error_verbosity') = 'command line' "*) echo "${STUB_FILE_VERBOSITY-terse}" ;;
            "SELECT oid FROM pg_database WHERE datname = current_database()")
                [ -z "${STUB_DB_OID_FAILS:-}" ] || { echo 'server closed the connection unexpectedly' >&2; exit 2; }
                echo "${STUB_DB_OID-16384}"
                ;;
            "SELECT version || ' ' || encode(checksum, 'hex') FROM _sqlx_migrations WHERE success ORDER BY version")
                sort -n "$STUB_ROWS" | awk -F'\t' '$4 == "t" { sub(/^\\\\x/, "", $5); print $1 " " $5 }'
                ;;
            "SELECT format('accounts with a second factor: %s; "*)
                [ -z "${STUB_COUNT_FAILS:-}" ] || { echo 'server closed the connection unexpectedly' >&2; exit 2; }
                echo "accounts with a second factor: 2; their live sessions that proved none, no login from now on: 3"
                ;;
            "SELECT version, success FROM _sqlx_migrations ORDER BY version")
                echo "1|t"
                sort -n "$STUB_ROWS" | awk -F'\t' '{ print $1 "|" $4 }'
                ;;
            "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
                if [ -n "${STUB_NO_DATABASE:-}" ]; then exit 2; fi
                echo 1
                sort -n "$STUB_ROWS" | awk -F'\t' '$4 == "t" { print $1 }'
                ;;
            "SELECT format('%s login emails, "*) echo "7 login emails, 3 passkeys, 0 sessions, 0 links" ;;
            "SELECT count(*) FROM totp_secrets") echo 2 ;;
            *"DROP FUNCTION session_live, "*) printf '%s\n' "$sql" >"$STUB_DROPPED" ;;
            *) echo "unexpected SQL: $sql" >&2; exit 99 ;;
        esac
        ;;
    "compose -p results config --images") sed -n 's/^ *image: //p' docker-compose.yml ;;
    "compose -p results config --no-interpolate") cat docker-compose.yml ;;
    "compose -p results -f "*" --project-directory . config --no-interpolate") cat "$5" ;;
    "compose -p results pull "*) pull "$(service_ref "$5")" ;;
    "compose -p results up -d --no-deps "*)
        service=${*: -1}
        ref=$(service_ref "$service")
        # compose pulls an image that is not here (pull_policy: missing).
        [ -s "$STUB_IMAGES/$(key "$ref")" ] || pull "$ref"
        cp "$STUB_IMAGES/$(key "$ref")" "$STUB_IMAGES/container-$service"
        # The server of a tag whose release tree is known ($STUB_TREES/<tag>) migrates as sqlx
        # does at its start: an applied migration its release does not have, or one whose
        # checksum is not its file's, and it exits without listening (its log says why); with
        # STUB_SERVER_APPLIES it applies the release's migrations the database lacks, with the
        # rows sqlx writes.
        rm -f "$STUB_IMAGES/refused-$service"
        tree=$STUB_TREES/${ref##*:}
        if [ "$service" = qa-server ] && [ -e "$tree" ]; then
            while IFS=$'\t' read -r version _ _ _ checksum _; do
                [ -n "$version" ] || continue
                file=$(find "$tree/server/migrations-sql/" -name "$(printf '%04d' "$version")_*.sql")
                if [ -z "$file" ]; then
                    printf 'Error: applying the database migrations\nCaused by:\n    migration %s was previously applied but is missing in the resolved migrations\n' "$version" >"$STUB_IMAGES/refused-$service"
                elif [ "$checksum" != "\\\\x$(sha384sum "$file" | cut -d' ' -f1)" ]; then
                    printf 'Error: applying the database migrations\nCaused by:\n    migration %s was previously applied but has been modified\n' "$version" >"$STUB_IMAGES/refused-$service"
                fi
            done <"$STUB_ROWS"
            if [ ! -e "$STUB_IMAGES/refused-$service" ] && [ -n "${STUB_SERVER_APPLIES:-}" ]; then
                for file in "$tree"/server/migrations-sql/*.sql; do
                    version=$((10#$(basename "$file" | cut -c1-4)))
                    if [ "$version" -gt 1 ] && ! grep -q "^$version"$'\t' "$STUB_ROWS"; then
                        printf '%s\tmigration %s\t2026-11-20 10:00:00+00\tt\t\\\\x%s\t123\n' "$version" "$version" "$(sha384sum "$file" | cut -d' ' -f1)" >>"$STUB_ROWS"
                    fi
                done
                sort -n -o "$STUB_ROWS" "$STUB_ROWS"
            fi
        fi
        # The container came up on another image than the tag names (STUB_UP_RUNS).
        if [ -n "${STUB_UP_RUNS:-}" ]; then echo "$STUB_UP_RUNS" >"$STUB_IMAGES/container-$service"; fi
        ;;
    "compose -p results "*) ;;
    "pull "*) pull "$2" ;;
    "image inspect sha256:0ld --format "*) printf 'ghcr.io/firstdorsal/queer-augsburg-web@sha256:%s\n' "$(printf 'a%.0s' $(seq 64))" ;;
    "image inspect "*" --format {{.Id}}")
        [ -s "$STUB_IMAGES/$(key "$3")" ] || { echo "Error: No such image: $3" >&2; exit 1; }
        cat "$STUB_IMAGES/$(key "$3")"
        ;;
    "inspect qa-server --format {{.State.Running}}") echo "${STUB_QA_SERVER_RUNNING:-false}" ;;
    "inspect qa-server --format {{.Image}}" | "inspect qa-web --format {{.Image}}")
        [ -z "${STUB_INSPECT_FAILS:-}" ] || { echo "Error response from daemon: No such object: $2" >&2; exit 1; }
        cat "$STUB_IMAGES/container-$2"
        ;;
    # Day step 2's dump: its own shell command, with /backup in $STUB_BACKUP and pg_dump writing
    # its -f file.
    "exec qa-pg sh -c "*)
        cmd=$5
        PATH="$STUB_PGBIN:$PATH" sh -c "${cmd//\/backup\//$STUB_BACKUP/}"
        ;;
    "exec qa-pg sh -s -- /backup/"*)
        [ -n "$interactive" ] && grep -q . || { echo "no check script on stdin" >&2; exit 99; }
        [ -z "${STUB_CHECK_FAILS:-}" ] || { echo "restore check failed" >&2; exit 1; }
        ;;
    "exec qa-pg test -e /backup/"*) test -e "$STUB_BACKUP/${5#/backup/}" ;;
    "exec qa-pg pg_restore -l /backup/"*) cat "$STUB_BACKUP/${5#/backup/}" ;;
    "exec qa-backup test -s /backup/"*) test -s "$STUB_BACKUP/${5#/backup/}" ;;
    "exec qa-backup python3 -c "*"backup_script.send_backup()"*) [ -z "${STUB_UPLOAD_FAILS:-}" ] || exit 1 ;;
    "exec qa-backup python3 -c "*"head_object"*) grep -qxF -- "${*: -1}" <<<"${STUB_S3_KEYS:-}" ;;
    "exec qa-interossea-db bash -c "*countDocuments*) echo "${STUB_INTEROSSEA_USERS-42}" ;;
    "exec qa-interossea-db bash -c "*mongodump*) ;;
    "run --rm --network qa-pg "*"/app/import-login-emails "*" check "*) echo "users 42"; echo "LOGIN EMAILS CHECKED (nothing written)" ;;
    "run --rm --network qa-pg "*"/app/import-login-emails "*" import "*)
        if [ -e "$STUB_IMPORTED" ] && [ -z "${STUB_IMPORT_WRITES_AGAIN:-}" ]; then n=0; else n=5; fi
        touch "$STUB_IMPORTED"
        echo "LOGIN EMAILS VERIFIED written=$n"
        ;;
    "ps -a --format {{.Names}}") printf '%s' "${STUB_CONTAINERS:-}" ;;
    "inspect qa-ofelia --format {{.State.StartedAt}}") echo "$STUB_OFELIA_STARTED" ;;
    # The newest file among what the cleanup removes: its own shell command, /backup in
    # $STUB_BACKUP.
    "run --rm -v qa-backup:/backup:ro postgres:18.6-alpine sh -c "*)
        script=$8
        args=("${@:10}")
        sh -c "${script//\/backup\//$STUB_BACKUP/}" sh "${args[@]//\/backup\//$STUB_BACKUP/}"
        ;;
    "run --rm -v qa-backup:/backup postgres:18.6-alpine rm -rf "*) ;;
    # abandon's own shell command on the backup volume, /backup in $STUB_BACKUP.
    "run --rm -v qa-backup:/backup postgres:18.6-alpine sh -c "*) sh -c "${8//\/backup\//$STUB_BACKUP/}" ;;
    "volume inspect "*) grep -qxF "$3" <<<"${STUB_VOLUMES:-}" ;;
    "volume rm "*) ;;
    "logs qa-server") if [ -e "$STUB_IMAGES/refused-qa-server" ]; then cat "$STUB_IMAGES/refused-qa-server"; exit 0; fi; printf '%s\n' "${STUB_SERVER_LOG-$'auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)\nauth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release\nListening on http://[::]:80'}" ;;
    # The owner's tool, in the image qa-server runs: its arguments one per line, quoted for
    # bash, and the database it was handed in the environment.
    "run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email "*)
        printf '%q\n' "${@:10}" >"$STUB_TOOL_ARGS"
        printf '%s' "${DATABASE_URL:-}" >"$STUB_TOOL_DB"
        case "${STUB_TOOL_EXIT:-0}" in
            0) echo "LOGIN EMAIL CHANGED sessions_revoked=1 passkeys_removed=2 authenticator_app_removed=yes old_address_told=yes" ;;
            1) echo "another account has this login email: nothing changed" >&2; echo "LOGIN EMAIL NOT CHANGED" ;;
            2) echo "usage: change-login-email --user <id> --email <address> [--revoke-sessions] [--remove-second-factors]" >&2 ;;
        esac
        exit "${STUB_TOOL_EXIT:-0}"
        ;;
    "build "*)
        echo "docker: server-update's record $([ -s "$OWN_AUTH_W/pre-second-factor/migrations" ] && echo is there || echo is missing)" >>"$STUB_LOG"
        [ -z "${STUB_BUILD_FAILS:-}" ] || { echo "ERROR: failed to solve: no space left on device" >&2; exit 1; }
        built="$*"
        built=${built#*-t }
        echo "sha256:built-$(key "${built%% *}")" >"$STUB_IMAGES/$(key "${built%% *}")"
        ;;
    "update "* | "run --rm --network qa-interossea-server "* | "image rm "*) ;;
    *) echo "unexpected docker $*" >&2; exit 99 ;;
esac
STUB
chmod +x "$work/bin/docker"

DIGEST_LINE="ghcr.io/firstdorsal/queer-augsburg-web@sha256:$(printf 'a%.0s' $(seq 64))"
RELEASE_TAG=ghcr.io/firstdorsal/queer-augsburg-web:9c8d7e6f
key() { printf '%s' "$1" | tr '/:@' '___'; }
id_of() { echo "sha256:id-$(key "$1")"; }

# --- Fixtures ---------------------------------------------------------------------------------
# The compose files the steps meet: four-space indentation as the local config renders it,
# two-space as production's does, and, with mows-cli, the one render.sh renders from a
# production-like config (TLS, public routing, no builds, traefik's address).
mkdir -p "$work/fixtures"
printf 'services:\n    qa-web:\n        image: ghcr.io/firstdorsal/queer-augsburg-web\n    qa-pg:\n        image: postgres:18.6-alpine\n' >"$work/fixtures/four-space.yml"
printf 'services:\n  qa-web:\n    image: ghcr.io/firstdorsal/queer-augsburg-web\n  qa-pg:\n    image: postgres:18.6-alpine\n' >"$work/fixtures/two-space.yml"
fixtures=(four-space two-space)
mpm=${MPM:-mpm}
if command -v "$mpm" >/dev/null && "$mpm" template --help >/dev/null 2>&1; then
    production_like_config "$DEPLOYMENT/config.yml" "$work/production.yml" --no-builds
    MPM=$mpm bash "$DEPLOYMENT/render.sh" "$work/rendered" "$work/production.yml" >"$work/render.log" 2>&1 ||
        fail "render.sh with a production-like config: $(cat "$work/render.log")"
    cp "$work/rendered/docker-compose.yml" "$work/fixtures/rendered.yml"
    fixtures+=(rendered)
else
    echo "skipped: no mows-cli ($mpm), the steps run on the hand-written compose files only"
fi
# The release tree the stand-in for git checks out: its migrations, and a render.sh that writes
# the staged files (the compose file of the fixture in use).
mkdir -p "$work/release/server/migrations-sql" "$work/release/deployment"
cp "$DEPLOYMENT/../server/migrations-sql/"*.sql "$work/release/server/migrations-sql/"
cat >"$work/release/deployment/render.sh" <<'STUB'
#!/usr/bin/env bash
mkdir -p "$1/config" "$1/email-templates" "$1/data"
[ -z "${STUB_RENDER_FAILS:-}" ] || { echo "render failed" >&2; exit 1; }
cp "$STUB_STAGED_COMPOSE" "$1/docker-compose.yml"
# The backup job's state, as the template renders it: an empty log and the seed.
mkdir -p "$1/data/backup/app_data"
: >"$1/data/backup/app_data/backup.log"
echo 1000000000 >"$1/data/backup/app_data/last_backup"
echo "server: release" >"$1/config/qa-server.yml"
echo "web: release" >"$1/config/qa-web.yml"
STUB
cp "$DEPLOYMENT/set-server-image.sh" "$DEPLOYMENT/pg-restore-check.sh" "$DEPLOYMENT/pg-owner-check.sql" "$work/release/deployment/"
# Its privacy notice with the owner's values filled in, as a release must have it.
mkdir -p "$work/release/web/src/pages"
sed -e 's/{"<MAIL_OPERATOR>"}/Beispiel GmbH/' -e 's/{"<RETENTION_MONTHS>"}/12/' "$DEPLOYMENT/../web/src/pages/Impressum.tsx" \
    >"$work/release/web/src/pages/Impressum.tsx"
grep -qF -e '<MAIL_OPERATOR>' -e '<RETENTION_MONTHS>' "$work/release/web/src/pages/Impressum.tsx" &&
    fail "the release's Impressum.tsx still has a placeholder after filling it in"
# The release has the migrations of server/migrations-sql, 0001 to $LAST (turing-blocks.sh holds
# them unbroken). Three more trees around it, so that no case depends on how many there are:
# `older` has 0001 and 0002 alone, `newer` one migration more than the release, `gap` skips one.
LAST=$(find "$work/release/server/migrations-sql" -name '*.sql' | wc -l)
NEXT=$((LAST + 1))
[ "$LAST" -ge 2 ] || fail "server/migrations-sql has $LAST migrations, not at least 0001 and 0002"
for tree in older newer gap first; do cp -r "$work/release" "$work/$tree"; done
# `first`: 0001 alone, what the server from before the own login knows.
find "$work/first/server/migrations-sql" -name '*.sql' ! -name '0001_*' -delete
find "$work/older/server/migrations-sql" -name '*.sql' ! -name '0001_*' ! -name '0002_*' -delete
printf 'CREATE TABLE later (\n    id bigint\n);\n' >"$work/newer/server/migrations-sql/$(printf '%04d' "$NEXT")_later.sql"
printf 'CREATE TABLE later (\n    id bigint\n);\n' >"$work/gap/server/migrations-sql/$(printf '%04d' "$((NEXT + 1))")_later.sql"
migration_file() { # <tree> <version>: the tree's migration file of that version
    find "$work/$1/server/migrations-sql" -name "$(printf '%04d' "$2")_*.sql"
}
changed_tree() { # <tree>: a copy of it as the tree `changed`, for a case to change
    rm -rf "$work/changed"
    cp -r "$work/$1" "$work/changed"
}
# row_of <tree> <version>: the migration's row as COPY writes it. Its checksum is the SHA-384 of
# the file, a bytea in COPY's text form.
row_of() {
    printf '%s\tmigration %s\t2026-11-20 10:00:00+00\tt\t\\\\x%s\t123\n' "$2" "$2" "$(sha384sum "$(migration_file "$1" "$2")" | cut -d' ' -f1)"
}
rows_of() { # <tree>: the rows of its migrations after 0001, ascending
    local version
    for version in $(seq 2 "$(find "$work/$1/server/migrations-sql" -name '*.sql' | wc -l)"); do row_of "$1" "$version"; done
}
later_versions() { rows_of "$1" | cut -f1; } # <tree>: the versions of its migrations after 0001

D=$work/drill
R=$D/repo/deployment/results
drill_setup() { # [fixture]: the state of the rollout's day, after day step 1
    local fixture=${1:-four-space}
    rm -rf "$D" && mkdir -p "$D/W/pre-own-auth" "$R/config" "$R/email-templates" "$R/data" "$D/backup" "$D/images" "$D/registry" "$D/trees"
    # The release tree of each server tag, for the stand-in server's migrations.
    ln -s "$work/first" "$D/trees/1a2b3c4d"
    ln -s "$work/release" "$D/trees/9c8d7e6f"
    ln -s "$work/release" "$D/W/src"
    echo 1a2b3c4d >"$D/W/pre-own-auth/server-tag"
    id_of ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d >"$D/W/pre-own-auth/server-image"
    echo 9c8d7e6f >"$D/W/sha"
    printf 'server %s\nweb %s\n' "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)" "$(id_of "$RELEASE_TAG")" >"$D/W/release-images"
    echo "sha256:0ld $DIGEST_LINE" >"$D/W/web-image"
    printf 'A=1\nQA_SERVER_IMAGE_TAG=5e6f7a8b\nPOSTGRES_APP_PASSWORD_QA=AppPassword1\n' >"$R/.env"
    cp "$work/fixtures/$fixture.yml" "$R/docker-compose.yml"
    echo "server: live" >"$R/config/qa-server.yml"
    echo "web: live" >"$R/config/qa-web.yml"
    printf 'reverseProxy:\n    trustedProxies: ["192.168.160.27/32"]\n' >"$D/repo/deployment/config.yml"
    # Images: the running server's tag is here, qa-web runs O0's image, whose digest the
    # registry names.
    id_of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b >"$D/images/$(key ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b)"
    cp "$D/images/$(key ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b)" "$D/images/container-qa-server"
    echo sha256:0ld >"$D/images/container-qa-web"
    echo sha256:0ld >"$D/registry/$(key "$DIGEST_LINE")"
    # The indentation of the web's image line, which every step must keep.
    IND=$(sed -n 's/^\( *\)image: ghcr\.io\/firstdorsal\/queer-augsburg-web$/\1/p' "$R/docker-compose.yml")
    [ -n "$IND" ] || fail "fixture $fixture has no plain web image line"
    FIXTURE=$fixture
    : >"$D/rows"
    : >"$D/log"
}
applied() { # <tree>: _sqlx_migrations has the rows of its migrations
    rows_of "$1" >"$D/rows"
}
parked_file() { printf '%s/W/sqlx-%04d.row' "$D" "$1"; } # <version>
park() { # <tree> [version…]: the rows of these versions (default: all after 0001) parked in their files
    local tree=$1 version
    shift
    # shellcheck disable=SC2046 # one word per version
    [ "$#" -gt 0 ] || set -- $(later_versions "$tree")
    for version in "$@"; do
        row_of "$tree" "$version" >"$(parked_file "$version")"
        echo 16384 >"${D}/W/$(printf 'sqlx-%04d.database' "$version")"
    done
}
checked_out() { # <tree>: the release checked out in $W/src, and the tree of its server's tag
    ln -sfn "$work/$1" "$D/W/src"
    if [ -s "$D/W/sha" ]; then ln -sfn "$work/$1" "$D/trees/$(cat "$D/W/sha")"; fi
}
old_tag_runs() { # results/.env names the tag day step 1 noted: before day step 4, and after "Going back"
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=1a2b3c4d/' "$R/.env"
}
before_day1() { # the state between O2 and day step 1: no way back yet, the release checked out
    rm -rf "$D/W/pre-own-auth"
    mkdir -p "$D/W/staged/config" "$D/W/staged/email-templates" "$D/W/staged/data"
    cp "$work/fixtures/$FIXTURE.yml" "$D/W/staged/docker-compose.yml"
    echo "server: release" >"$D/W/staged/config/qa-server.yml"
    echo "web: release" >"$D/W/staged/config/qa-web.yml"
    o2_record
}
o2_record() { # what O2 records: a checksum of the live and the staged files
    sha256sum "$R/docker-compose.yml" "$R/config/qa-server.yml" "$R/config/qa-web.yml" \
        "$D/W/staged/docker-compose.yml" "$D/W/staged/config/qa-server.yml" "$D/W/staged/config/qa-web.yml" \
        >"$D/W/o2-compared.sha256"
}
web_is() { # <image>: the compose file's web line names it, at the fixture's indentation
    grep -qxF "${IND}image: $1" "$R/docker-compose.yml"
}
container() { cat "$D/images/container-$1"; }
aside_of() { # <sha>: the one directory a release of that sha was set aside into, $W/release-<sha>-<UTC time>
    local found
    found=$(compgen -G "$D/W/release-$1-*") || fail "release $1 was not set aside: $(ls "$D/W")"
    [ "$(wc -l <<<"$found")" = 1 ] || fail "release $1 was set aside more than once: $found"
    echo "$found"
}
# drill [NAME=value…] <step> [argument…]: the step as on-turing.sh sends it, fed to `bash -s`.
drill() {
    local envs=()
    while [[ ${1:-} =~ ^[A-Z_][A-Z0-9_]*= ]]; do
        envs+=("$1")
        shift
    done
    bash "$OWN/on-turing.sh" --print "$@" >"$D/stream" || fail "on-turing.sh --print $*"
    feed "$D/stream" "$D/out" "$work/bin" OWN_AUTH_W="$D/W" OWN_AUTH_REPO="$D/repo" \
        STUB_LOG="$D/log" STUB_ROWS="$D/rows" STUB_RELEASE="$work/release" STUB_BACKUP="$D/backup" \
        STUB_IMAGES="$D/images" STUB_REGISTRY="$D/registry" STUB_PGBIN="$work/pgbin" \
        STUB_DROPPED="$D/dropped" STUB_IMPORTED="$D/imported" STUB_DUMP_MARK="${STUB_DUMP_MARK:-1}" \
        STUB_TOOL_ARGS="$D/tool-args" STUB_TOOL_DB="$D/tool-db" STUB_TREES="$D/trees" OWN_AUTH_WINDOW_CLOSED="$D/window-closed" \
        STUB_SHA="${STUB_SHA:-9c8d7e6f}" STUB_STAGED_COMPOSE="$work/fixtures/$FIXTURE.yml" "${envs[@]}"
}
ends_with() { last_line_is "$D/out" "$1"; }
out() { cat "$D/out"; }
refused() { # <what> <STOP regex> [NAME=value…] <step> [argument…]: stops and says why
    local what=$1 regex=$2
    shift 2
    if drill "$@"; then fail "$what went on: $(out)"; fi
    grep -qE -- "$regex" "$D/out" || fail "$what did not say why: $(out)"
}
line_of() { grep -nE -m 1 -- "$1" "$D/log" | cut -d: -f1; }
logged() { grep -qE -- "$1" "$D/log"; }

# --- The runner -------------------------------------------------------------------------------
if bash "$OWN/on-turing.sh" --print nonesuch >/dev/null 2>&1; then fail "on-turing.sh printed an unknown step"; fi
if bash "$OWN/on-turing.sh" --print lib >/dev/null 2>&1; then fail "on-turing.sh printed lib.sh as a step"; fi
bash "$OWN/on-turing.sh" --print web-update "a b'c" >"$work/args.sh"
[ "$(head -n 1 "$work/args.sh")" = "set -- a\\ b\\'c" ] || fail "on-turing.sh does not quote the arguments for bash: $(head -n 1 "$work/args.sh")"
if (cd "$work" && OWN_AUTH_W=$work/x bash "$OWN/o0-pin-web.sh") >"$work/direct.out" 2>&1; then fail "a step ran without on-turing.sh"; fi
grep -q 'STOP: run the steps of the own login through deployment/own-auth/on-turing.sh' "$work/direct.out" ||
    fail "a step run as a file did not say how to run it: $(cat "$work/direct.out")"
[ ! -e "$work/x" ] || fail "a step run as a file changed something"
pass "on-turing.sh: known steps only, arguments quoted for bash, and a step refuses to run without it"

# --- O0, day step 6, web updates, the old web: the web's line, at every indentation -----------
for fixture in "${fixtures[@]}"; do
    drill_setup "$fixture"
    rm "$D/W/web-image"
    drill o0-pin-web || fail "O0 ($fixture): $(out)"
    ends_with "WEB PINNED $DIGEST_LINE" || fail "O0 ($fixture) did not end on its line: $(out)"
    web_is "$DIGEST_LINE" || fail "O0 ($fixture) did not pin the digest"
    [ "$(cat "$D/W/web-image")" = "sha256:0ld $DIGEST_LINE" ] || fail "O0 ($fixture) did not record the image"
    diff <(grep -v queer-augsburg-web "$work/fixtures/$fixture.yml") <(grep -v queer-augsburg-web "$R/docker-compose.yml") >/dev/null ||
        fail "O0 ($fixture) changed another line"
    refused "a second O0 ($fixture)" '^STOP: .*web-image exists' o0-pin-web
    rm "$D/W/web-image"
    refused "O0 over a pin without its record ($fixture)" 'docker-compose.before-web-pin.yml' o0-pin-web
    echo "sha256:0ld $DIGEST_LINE" >"$D/W/web-image"

    # A web update before day step 6 (qa-web on O0's digest): refused, nothing changed.
    cp "$R/docker-compose.yml" "$work/compose.before"
    refused "a web update on O0's digest ($fixture)" "^STOP: qa-web is not on a short-sha tag" web-update 5a4b3c2d
    cmp -s "$work/compose.before" "$R/docker-compose.yml" || fail "a refused web update changed the compose file"
    # Day step 6 from O0's digest (after "Forward again"): the release's web by its tag; then a
    # web update by its own sha; then "Going back" step 2 pins O0's digest again, twice.
    drill day6-web || fail "day step 6 ($fixture): $(out)"
    ends_with "NEW WEB RUNNING $RELEASE_TAG" || fail "day step 6 ($fixture) did not end on its line: $(out)"
    web_is "$RELEASE_TAG" || fail "day step 6 ($fixture) did not replace O0's digest with the release's tag"
    [ "$(container qa-web)" = "$(id_of "$RELEASE_TAG")" ] || fail "day step 6 ($fixture): qa-web does not run the release's image"
    drill web-update 5a4b3c2d || fail "web update ($fixture): $(out)"
    ends_with "NEW WEB RUNNING ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d (BEFORE: $RELEASE_TAG)" ||
        fail "web update ($fixture) did not end on its line naming the tag it replaced: $(out)"
    web_is ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d || fail "web update ($fixture) did not set its tag"
    [ "$(container qa-web)" = "$(id_of ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d)" ] || fail "web update ($fixture): qa-web does not run the pulled image"
    refused "a web update without a short sha ($fixture)" "^STOP: the web commit is 'latest', not a short sha" web-update latest
    drill back2-old-web || fail "old web ($fixture): $(out)"
    ends_with "OLD WEB RUNNING $DIGEST_LINE" || fail "old web ($fixture) did not end on its line: $(out)"
    [ "$(container qa-web)" = sha256:0ld ] || fail "old web ($fixture): qa-web does not run O0's image"
    drill back2-old-web || fail "old web again ($fixture): $(out)"
    web_is "$DIGEST_LINE" || fail "the old web ($fixture) is not pinned to O0's digest"
    drill_setup "$fixture"
    drill day6-web || fail "day step 6 from the staged file ($fixture): $(out)"
    web_is "$RELEASE_TAG" || fail "day step 6 ($fixture) did not pin the staged plain name to the release's tag"
    pass "compose file ($fixture): O0, day step 6, a web update and the old web edit the web's line in place"
done
[ "${#fixtures[@]}" -lt 3 ] || pass "the same on the compose file render.sh renders from a production-like config"

drill_setup
rm "$D/W/web-image"
sed -i 's#image: ghcr.io/firstdorsal/queer-augsburg-web$#build: ../../web/#' "$R/docker-compose.yml"
refused "O0 without the web's image line" "^STOP: docker-compose.yml has 0 image lines 'ghcr.io/firstdorsal/queer-augsburg-web', not 1; nothing was changed$" o0-pin-web
[ ! -e "$D/W/web-image" ] || fail "O0 recorded an image it did not pin"
pass "O0 stops with a STOP line when the web is not one plain image line"

# A web update by a sha CI pushed no web tag for: nothing changes. One whose container runs
# another image than the pull got: a STOP naming the way back.
drill_setup
drill day6-web || fail "day step 6 before the web updates: $(out)"
cp "$R/docker-compose.yml" "$work/compose.before"
: >"$D/log"
refused "a web update by a sha without a web tag" "^STOP: ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d cannot be pulled .*; nothing was changed$" \
    STUB_MISSING_IMAGE=ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d web-update 5a4b3c2d
cmp -s "$work/compose.before" "$R/docker-compose.yml" || fail "a web update whose image cannot be pulled changed the compose file"
[ "$(container qa-web)" = "$(id_of "$RELEASE_TAG")" ] && ! logged 'up -d' || fail "a web update whose image cannot be pulled recreated qa-web"
refused "a web update whose qa-web runs another image" "^STOP: qa-web runs image 'sha256:other', not '$(id_of ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d)' of ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d; the way back: web-update 9c8d7e6f$" \
    STUB_UP_RUNS=sha256:other web-update 5a4b3c2d
pass "a web update pulls before it edits the compose file, checks the image qa-web runs and names the tag it replaced"

# The old web runs another image than O0 noted (the digest's image is gone and was pulled anew).
drill_setup
echo sha256:other >"$D/registry/$(key "$DIGEST_LINE")"
refused "the old web on another image" "^STOP: qa-web runs image 'sha256:other', not 'sha256:0ld' that O0 noted" back2-old-web
pass "the old web stops when qa-web does not run O0's image"

# --- O1 ---------------------------------------------------------------------------------------
o1_setup() { # [fixture]: the state before O1: O0 done, nothing checked out
    drill_setup "${1:-two-space}"
    rm -r "$D/W/src" "$D/W/sha" "$D/W/release-images" "$D/W/pre-own-auth"
}
o1_setup
drill o1-checkout 9c8d7e6f || fail "O1: $(out)"
ends_with 'RELEASE 9c8d7e6f PULLED, CHECKED OUT, RENDERED AND BUILT' || fail "O1 did not end on its line: $(out)"
[ "$(cat "$D/W/sha")" = 9c8d7e6f ] && [ -L "$D/W/src" ] && [ -s "$D/W/staged/docker-compose.yml" ] ||
    fail "O1 did not check out, record and render the release"
[ "$(cat "$D/W/release-images")" = "$(printf 'server %s\nweb %s' "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)" "$(id_of "$RELEASE_TAG")")" ] ||
    fail "O1 did not record the release's image IDs: $(cat "$D/W/release-images")"
server_pull=$(line_of '^docker pull ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f$')
web_pull=$(line_of '^docker pull ghcr.io/firstdorsal/queer-augsburg-web:9c8d7e6f$')
checked_out=$(line_of '^git -C .* worktree add ')
[ -n "$server_pull" ] && [ -n "$web_pull" ] && [ -n "$checked_out" ] &&
    [ "$server_pull" -lt "$checked_out" ] && [ "$web_pull" -lt "$checked_out" ] ||
    fail "O1 must pull both release images before it checks anything out: $(cat "$D/log")"
refused "a second O1" '^STOP: a release is checked out' o1-checkout 9c8d7e6f
pass "O1: both release images pulled and their IDs recorded before the checkout; once"

for missing in ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f ghcr.io/firstdorsal/queer-augsburg-web:9c8d7e6f; do
    o1_setup
    if drill STUB_MISSING_IMAGE="$missing" o1-checkout 9c8d7e6f; then fail "O1 went on without $missing"; fi
    [ ! -e "$D/W/src" ] && [ ! -e "$D/W/sha" ] && ! logged 'worktree add' || fail "O1 checked out a release whose $missing is missing"
done
pass "O1 stops on a release image CI never pushed, before anything is checked out"

o1_setup
refused "O1 without a short sha" "^STOP: the release is '9c8d7e6', not a short sha" o1-checkout 9c8d7e6
o1_setup
printf 'reverseProxy:\n    create: false\n' >"$D/repo/deployment/config.yml"
refused "O1 without traefik as the trusted proxy" "trustedProxies: \[\"192.168.160.27/32\"\]' under reverseProxy" o1-checkout 9c8d7e6f
! logged 'pull' || fail "O1 pulled without traefik as the trusted proxy"
o1_setup
rm "$D/W/web-image"
refused "O1 before O0" "^STOP: .*web-image is missing: O0 first" o1-checkout 9c8d7e6f
pass "O1 stops without a short sha, without traefik as the trusted proxy and before O0"

# A release whose privacy notice still has one of the owner's placeholders: nothing pulled or
# checked out.
cp "$work/release/web/src/pages/Impressum.tsx" "$work/Impressum.filled"
for placeholder in '<MAIL_OPERATOR>' '<RETENTION_MONTHS>'; do
    o1_setup
    printf '                    {"%s"}\n' "$placeholder" >>"$work/release/web/src/pages/Impressum.tsx"
    refused "O1 with $placeholder in the privacy notice" "^STOP: the release's privacy notice \(web/src/pages/Impressum.tsx\) still has the owner's placeholder $placeholder: .*; nothing was changed$" \
        o1-checkout 9c8d7e6f
    cp "$work/Impressum.filled" "$work/release/web/src/pages/Impressum.tsx"
    ! logged 'pull|worktree' && [ ! -e "$D/W/src" ] && [ ! -e "$D/W/sha" ] || fail "O1 with $placeholder in the privacy notice changed something"
done
pass "O1 stops on a release whose privacy notice still has a placeholder of the owner's, before anything is pulled or checked out"

# The release's migrations: an unbroken 0001, 0002, …, however many, and every parked row must
# be the row of the release's file of its version.
o1_not_checked_out() { # <what>: a refused O1 pulled the images at most
    [ ! -e "$D/W/src" ] && [ ! -e "$D/W/sha" ] && ! logged 'worktree add' || fail "O1 checked out $1"
}
for tree in older release newer; do
    o1_setup
    park "$tree"
    drill STUB_RELEASE="$work/$tree" o1-checkout 9c8d7e6f || fail "O1 refused the release ($tree) whose migrations are the parked rows': $(out)"
    ends_with 'RELEASE 9c8d7e6f PULLED, CHECKED OUT, RENDERED AND BUILT' || fail "O1 of the release ($tree) did not end on its line: $(out)"
done
pass "O1 takes a release with 0001 and 0002, with 0001 to $(printf '%04d' "$LAST") and with one migration more, each with every later row parked"
# A parked row of a version the release does not have is no reason to stop: it stays parked.
o1_setup
park newer
drill o1-checkout 9c8d7e6f || fail "O1 refused a release that lacks a parked version: $(out)"
grep -qx "migration $NEXT stays parked ($(parked_file "$NEXT")): the release has no migration $NEXT, so the newer release that applied it is not the one checked out" "$D/out" ||
    fail "O1 did not say that the row of migration $NEXT stays parked: $(out)"
pass "O1 takes a release that lacks a parked version, and says that its row stays parked"
o1_setup
refused "O1 with a gap in the migrations" "^STOP: the release's migrations are not an unbroken 0001, 0002, …: it has $(printf '%04d' "$((NEXT + 1))")_later.sql where $(printf '%04d' "$NEXT") belongs; nothing was changed\$" \
    STUB_RELEASE="$work/gap" o1-checkout 9c8d7e6f
o1_not_checked_out "a release with a gap in its migrations"
o1_setup
changed_tree older
rm "$work/changed/server/migrations-sql/0001_initial.sql"
refused "O1 without 0001" "^STOP: the release's migrations are not an unbroken 0001, 0002, …: it has 0002_own_auth.sql where 0001 belongs; nothing was changed\$" \
    STUB_RELEASE="$work/changed" o1-checkout 9c8d7e6f
o1_not_checked_out "a release without 0001"
o1_setup
changed_tree older
rm "$work/changed/server/migrations-sql/0002_own_auth.sql"
refused "O1 with 0001 alone" '^STOP: the release has one migration, not at least 0001 and 0002; nothing was changed$' \
    STUB_RELEASE="$work/changed" o1-checkout 9c8d7e6f
o1_not_checked_out "a release with 0001 alone"
o1_setup
changed_tree release
echo "notes" >"$work/changed/server/migrations-sql/0002_own_auth.down.sql"
refused "O1 with a file that is no migration" "^STOP: the release's server/migrations-sql has '0002_own_auth.down.sql', no migration <four digits>_<name>.sql; nothing was changed\$" \
    STUB_RELEASE="$work/changed" o1-checkout 9c8d7e6f
o1_not_checked_out "a release with a file that is no migration"
pass "O1 stops on migrations with a gap, without 0001, with 0001 alone and on a file that is no migration"
# A changed file of a parked version, the first and the last of them alike.
for version in 2 "$NEXT"; do
    o1_setup
    park newer
    changed_tree newer
    changed=$(migration_file changed "$version")
    echo "-- changed" >>"$changed"
    refused "O1 with a changed file of the parked migration $version" "^STOP: the release's $(basename "$changed") is not the one whose row is parked \($(parked_file "$version")\): a migration never changes after it ran in production; nothing was changed\$" \
        STUB_RELEASE="$work/changed" o1-checkout 9c8d7e6f
    o1_not_checked_out "a release whose migration $version differs from the parked row's"
done
o1_setup
park newer
{ row_of newer 2; row_of newer 2; } >"$(parked_file 2)"
refused "O1 with a parked file of two lines" "^STOP: $(parked_file 2) is not one line; nothing was changed\$" STUB_RELEASE="$work/newer" o1-checkout 9c8d7e6f
o1_not_checked_out "a release although a parked file is not one row"
o1_setup
park newer
row_of newer 2 >"$(parked_file "$NEXT")"
refused "O1 with a parked file that holds another migration's row" "^STOP: $(parked_file "$NEXT") holds the row of migration '2', not of migration $NEXT; nothing was changed\$" \
    STUB_RELEASE="$work/newer" o1-checkout 9c8d7e6f
o1_not_checked_out "a release although a parked file holds another migration's row"
pass "O1 stops on a migration file that is not the one whose row is parked, whichever version, and on a parked file that is not the row of its version"

o1_setup
printf 'services:\n  qa-web:\n    build: ../../web/\n' >"$work/fixtures/nowebimage.yml"
FIXTURE=nowebimage
refused "O1 with a staged compose without the web's image line" "^STOP: the staged compose file has 0 image lines" o1-checkout 9c8d7e6f
[ ! -e "$D/W/sha" ] && [ ! -e "$D/W/release-images" ] || fail "O1 recorded a release whose staged compose it refused"
[ ! -e "$D/W/src" ] && [ ! -e "$D/W/staged" ] && ends_with "STOP: O1 did not finish (above); its checkout and $D/W/staged are removed again: O1 again once the cause is fixed" ||
    fail "O1 with a staged compose without the web's image line left its checkout: $(out)"
pass "O1 stops when the staged compose file does not name the web once, and removes its checkout"

# A failure after the checkout (the render, the staged compose file, the import image's build)
# removes the checkout and the staged files again, and O1 then simply runs again.
o1_failed() { # <what> [NAME=value…]: O1 fails after its checkout and leaves nothing behind
    local what=$1
    shift
    refused "O1 whose $what fails" "^STOP: O1 did not finish \(above\); its checkout and $D/W/staged are removed again: O1 again once the cause is fixed$" \
        "$@" o1-checkout 9c8d7e6f
    logged 'worktree add' || fail "O1 whose $what fails did not get to the checkout"
    [ ! -e "$D/W/src" ] && [ ! -e "$D/W/staged" ] && [ ! -e "$D/W/sha" ] && [ ! -e "$D/W/release-images" ] ||
        fail "O1 whose $what fails left $(cd "$D/W" && ls -d src staged sha release-images 2>/dev/null | tr '\n' ' ')"
    logged 'worktree remove --force '"$D/W/src"'$' || fail "O1 whose $what fails did not remove its worktree from git"
    drill o1-checkout 9c8d7e6f || fail "O1 again after its $what failed: $(out)"
    ends_with 'RELEASE 9c8d7e6f PULLED, CHECKED OUT, RENDERED AND BUILT' || fail "O1 again after its $what failed did not finish: $(out)"
}
o1_setup
o1_failed "import image build" STUB_BUILD_FAILS=1
o1_setup
o1_failed render STUB_RENDER_FAILS=1
# Cut off where it could not clean up (a lost connection, a reboot): the STOP names the commands.
o1_setup
ln -s "$work/release" "$D/W/src"
refused "O1 over the remains of a cut-off O1" "^STOP: an earlier O1 was cut off before it could clean up: git -C $D/repo worktree remove --force $D/W/src; rm -rf $D/W/staged, then O1 again; nothing was changed$" \
    o1-checkout 9c8d7e6f
! logged 'pull|worktree' || fail "O1 over the remains of a cut-off O1 changed something"
# The step for after "Going back" refuses before day step 1, and says why.
o1_setup
drill o1-checkout 9c8d7e6f || fail "O1 before a set aside: $(out)"
refused "set aside before day step 1" "^STOP: $D/W/pre-own-auth/server-tag is missing: day step 1 first; nothing was changed$" \
    new-release-set-aside
[ -e "$D/W/src" ] && [ -s "$D/W/sha" ] && ! compgen -G "$D/W/release-*-*" >/dev/null || fail "set aside before day step 1 changed something"
pass "O1 removes its checkout when its render or import image fails and then runs again; a cut-off O1's remains and a set aside before day step 1 stop with what to do"

# --- O2 and O3 --------------------------------------------------------------------------------
drill_setup two-space
before_day1
echo "server: release" >"$R/config/qa-server.yml"
drill o2-compare || fail "O2: $(out)"
ends_with "COMPARED: read every diff above (1 of 4 differ)" || fail "O2 did not end on its line: $(out)"
grep -q '^+web: release' "$D/out" || fail "O2 did not print the diff of qa-web.yml: $(out)"
sha256sum --quiet -c "$D/W/o2-compared.sha256" || fail "O2's checksums do not match the files it compared"
[ "$(wc -l <"$D/W/o2-compared.sha256")" = 6 ] || fail "O2 did not record the six files of day step 1"
rm -r "$D/W/staged"
refused "O2 without a release" '^STOP: no release is checked out' o2-compare
pass "O2 prints every diff, counts them and records the six files' checksums"

drill_setup
mkdir -p "$D/W/staged"
drill o3-dry-run || fail "O3: $(out)"
ends_with "DRY RUN DONE: read $D/W/check.txt" || fail "O3 did not end on its line: $(out)"
logged 'import-login-emails qa-migrate:9c8d7e6f check --dump /backup/own-auth --expect-interossea-users 42' ||
    fail "O3 did not check with the live count: $(cat "$D/log")"
refused "O3 with a count that is no number" "^STOP: the count of Interossea users is 'MongoServerError'" STUB_INTEROSSEA_USERS=MongoServerError o3-dry-run
pass "O3: the dry run checks against the live count of Interossea users, and stops on one that is no number"

# --- Day step 1 -------------------------------------------------------------------------------
drill_setup
before_day1
drill day1-way-back-and-files || fail "day step 1: $(out)"
ends_with "WAY BACK KEPT, NEW FILES IN PLACE" || fail "day step 1 did not end on its line: $(out)"
[ "$(cat "$D/W/pre-own-auth/server-tag")" = 5e6f7a8b ] || fail "day step 1 did not note the server's tag"
[ "$(cat "$D/W/pre-own-auth/server-image")" = "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b)" ] ||
    fail "day step 1 did not note the server's image ID"
[ "$(cat "$D/W/pre-own-auth/qa-server.yml")" = "server: live" ] && [ "$(cat "$R/config/qa-server.yml")" = "server: release" ] ||
    fail "day step 1 did not keep the live files and put the staged ones in place"
refused "a second day step 1" '^STOP: .*pre-own-auth exists from an earlier run' day1-way-back-and-files
drill_setup
before_day1
echo "edited by hand" >>"$R/config/qa-web.yml"
refused "day step 1 over a file changed since O2" '^STOP: a file changed since O2 compared it' day1-way-back-and-files
[ ! -e "$D/W/pre-own-auth" ] || fail "day step 1 kept a way back although it stopped"
drill_setup
before_day1
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=latest/' "$R/.env"
refused "day step 1 on a server not pinned by a short sha" "^STOP: QA_SERVER_IMAGE_TAG is 'latest', not a short sha" day1-way-back-and-files
drill_setup
before_day1
echo sha256:rebuilt >"$D/images/container-qa-server"
refused "day step 1 while qa-server runs another build than its tag" "^STOP: qa-server runs image 'sha256:rebuilt', but ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b is" day1-way-back-and-files
[ ! -e "$D/W/pre-own-auth" ] && [ "$(cat "$R/config/qa-server.yml")" = "server: live" ] || fail "day step 1 changed something before it stopped"
pass "day step 1: notes tag and image ID, keeps the live files, puts the staged ones in place; stops on a second run, a file changed since O2, a tag that is no short sha and a server that runs another build"

# --- Day steps 2 and 9: a checked dump of its own per attempt, uploaded ------------------------
drill_setup
old_tag_runs
drill day2-dump || fail "day step 2: $(out)"
D1=$(cat "$D/W/dumps")
[[ $D1 =~ ^pre-own-auth-[0-9]{8}-[0-9]{6}-[0-9]{9}$ ]] || fail "day step 2 listed '$D1'"
ends_with "API DOWN, DUMP $D1 CHECKED" || fail "day step 2 did not end on its line: $(out)"
[ -s "$D/backup/$D1.pgdump" ] && [ ! -e "$D/backup/$D1.pgdump.part" ] || fail "day step 2 wrote no $D1.pgdump"
if logged 'queer-augsburg\.pgdump'; then fail "day step 2 wrote the weekly job's file"; fi
dumped=$(line_of "exec qa-pg sh -c .*pg_dump .*$D1\.pgdump" || true)
checked=$(line_of "exec -i qa-pg sh -s -- /backup/$D1\.pgdump" || true)
stopped=$(line_of 'compose -p results stop qa-server' || true)
[ -n "$stopped" ] && [ -n "$dumped" ] && [ -n "$checked" ] && [ "$stopped" -lt "$dumped" ] && [ "$dumped" -lt "$checked" ] ||
    fail "day step 2 must stop the API, dump, then check: $(cat "$D/log")"
# The next attempt, right away: a name of its own, without waiting for the next second.
drill day2-dump || fail "day step 2 again: $(out)"
[ "$(wc -l <"$D/W/dumps")" = 2 ] && [ "$(sort -u "$D/W/dumps" | wc -l)" = 2 ] && [ "$(head -n 1 "$D/W/dumps")" = "$D1" ] ||
    fail "day step 2 again did not add a dump of its own: $(cat "$D/W/dumps")"
D2=$(tail -n 1 "$D/W/dumps")
# The same name twice (a clock that answers the same): the second refuses, the first dump stays.
drill STUB_DATE=20261120-100000-000000001 STUB_DUMP_MARK=first day2-dump || fail "day step 2 with a fixed name: $(out)"
refused "day step 2 on a name taken" '^STOP: .*/pre-own-auth-20261120-100000-000000001.pgdump exists; run this step again' \
    STUB_DATE=20261120-100000-000000001 STUB_DUMP_MARK=second day2-dump
[ "$(cat "$D/backup/pre-own-auth-20261120-100000-000000001.pgdump")" = "dump first" ] || fail "day step 2 wrote over a dump of the same name"
[ "$(grep -c 20261120-100000-000000001 "$D/W/dumps")" = 1 ] || fail "day step 2 listed one name twice"
sed -i '/20261120-100000-000000001/d' "$D/W/dumps"
refused "day step 2 with a failed restore check" 'restore check failed' STUB_CHECK_FAILS=1 day2-dump
[ "$(wc -l <"$D/W/dumps")" = 2 ] || fail "day step 2 listed a dump whose check failed"
pass "day step 2: a checked dump of its own name per attempt, never over another, listed only after its check"
drill day9-upload || fail "day step 9: $(out)"
ends_with "DUMPS UPLOADED: $D1 $D2 " || fail "day step 9 did not end on its line: $(out)"
cmp -s "$D/W/dumps" "$D/W/dumps-uploaded" || fail "day step 9 did not record the uploaded dumps"
rm "$D/W/dumps-uploaded"
refused "day step 9 with a failed upload" '^STOP: the upload failed' STUB_UPLOAD_FAILS=1 day9-upload
[ ! -e "$D/W/dumps-uploaded" ] || fail "day step 9 recorded a failed upload"
rm "$D/backup/$D1.pgdump"
: >"$D/log"
refused "day step 9 without a listed dump" "^STOP: .*names '$D1', and the backup volume has no such dump; nothing was uploaded$" day9-upload
if logged 'send_backup'; then fail "day step 9 uploaded although a dump is missing"; fi
pass "day step 9: the listed dumps are there, uploaded, and recorded only after the upload"

# --- Day steps 3 to 6 -------------------------------------------------------------------------
drill_setup
old_tag_runs
drill day3-import || fail "day step 3: $(out)"
ends_with "LOGIN EMAILS IMPORTED" || fail "day step 3 did not end on its line: $(out)"
grep -qx 'LOGIN EMAILS VERIFIED written=5' "$D/W/import.txt" && grep -qx 'LOGIN EMAILS VERIFIED written=0' "$D/W/import-again.txt" ||
    fail "day step 3 did not import twice"
drill_setup
old_tag_runs
refused "day step 3 whose second run writes" '^STOP: the second import did not end with LOGIN EMAILS VERIFIED written=0' STUB_IMPORT_WRITES_AGAIN=1 day3-import
pass "day step 3: imports twice, and the second run must write nothing"

drill_setup
old_tag_runs
applied release
drill day4-server || fail "day step 4: $(out)"
ends_with "NEW SERVER LISTENING $(id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)" || fail "day step 4 did not end on its line: $(out)"
logged '^docker exec -i qa-pg psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg$' || fail "day step 4 did not run the owner check: $(cat "$D/log")"
grep -qx 'QA_SERVER_IMAGE_TAG=9c8d7e6f' "$R/.env" || fail "day step 4 did not set the release's tag"
[ "$(container qa-server)" = "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)" ] || fail "day step 4: qa-server does not run the release's image"
# The tag pushed again between O1 and the day: another build.
drill_setup
old_tag_runs
echo sha256:rebuilt >"$D/registry/$(key ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)"
refused "day step 4 on a tag pushed again" "^STOP: ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f is now image 'sha256:rebuilt', not '$(id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f)' that O1 pulled" day4-server
if logged 'up -d --no-deps qa-server'; then fail "day step 4 started a server whose tag names another build"; fi
drill_setup
old_tag_runs
rm "$D/W/release-images"
refused "day step 4 without O1's record" '^STOP: .*release-images names no server image' day4-server
# The checks after the start: each stops the step, the new server left running.
PROXIES_OK='auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)'
LEGACY_OK='auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release'
day4_refused() { # <what> <STOP regex> [NAME=value…]
    drill_setup
old_tag_runs
    applied release
    refused "day step 4 with $1" "$2" "${@:3}" day4-server
    grep -q '"Going back"$' <(tail -n 1 "$D/out") || fail "day step 4 with $1 did not send to \"Going back\": $(out)"
}
day4_refused "a server that never listens" '^STOP: the new server does not listen within 60 s' STUB_SERVER_LOG="$PROXIES_OK"
[ "$(grep -c '^docker logs qa-server$' "$D/log")" = 30 ] || fail "day step 4 did not wait 60 s for the server to listen"
day4_refused "the dev login in the log" '^STOP: the new server.s log mentions the dev login: auth: dev login and mail log ENABLED' \
    STUB_SERVER_LOG="$(printf '%s\n' 'auth: dev login and mail log ENABLED (dev.enabled), never in production' "$PROXIES_OK" "$LEGACY_OK" 'Listening on http://[::]:80')"
day4_refused "no trusted proxies" '^STOP: the new server logs .auth: trusted proxies: none \(X-Forwarded-For is never read\)., not' \
    STUB_SERVER_LOG="$(printf '%s\n' 'auth: trusted proxies: none (X-Forwarded-For is never read)' "$LEGACY_OK" 'Listening on http://[::]:80')"
day4_refused "Docker's whole pools as trusted proxies" '^STOP: the new server logs .auth: trusted proxies: 172.16.0.0/12' \
    STUB_SERVER_LOG="$(printf '%s\n' 'auth: trusted proxies: 172.16.0.0/12, 192.168.0.0/16 (X-Forwarded-For is read from these peers only)' "$LEGACY_OK" 'Listening on http://[::]:80')"
day4_refused "no line about the trusted proxies" '^STOP: the new server logs .no line about its trusted proxies.' \
    STUB_SERVER_LOG="$(printf '%s\n' "$LEGACY_OK" 'Listening on http://[::]:80')"
# Without auth.interosseaLegacyRoutes the server routes no legacy endpoint and logs nothing about
# them; a line in other words is no proof either.
day4_refused "no line about the legacy routes" "^STOP: the new server does not log 'auth: Interossea legacy routes ON \\(auth\\.interosseaLegacyRoutes\\), until the cleanup release': its qa-server.yml lacks auth\\.interosseaLegacyRoutes: true" \
    STUB_SERVER_LOG="$(printf '%s\n' "$PROXIES_OK" 'Listening on http://[::]:80')"
day4_refused "the legacy routes line in other words" "^STOP: the new server does not log 'auth: Interossea legacy routes ON" \
    STUB_SERVER_LOG="$(printf '%s\n' "$PROXIES_OK" 'auth: Interossea legacy routes ON' 'Listening on http://[::]:80')"
# Every migration of the release must be applied, and nothing else: one that failed, and the
# last one missing (the release checked out has one more than the database).
ALL=$(seq -s ' ' 1 "$LAST")
drill_setup
old_tag_runs
rows_of release | awk -F'\t' -v OFS='\t' 'NR == 1 { $4 = "f" } { print }' >"$D/rows"
# shellcheck disable=SC2046 # one word per version
refused "day step 4 with migration 2 failed" "^STOP: _sqlx_migrations has the migrations '$(echo 1 $(seq 3 "$LAST"))' with success = t, not '$ALL' of the release: \"Going back\"\$" day4-server
drill_setup
old_tag_runs
applied release
checked_out newer
refused "day step 4 with the release's last migration not applied" "^STOP: _sqlx_migrations has the migrations '$ALL' with success = t, not '$ALL $NEXT' of the release: \"Going back\"\$" day4-server
logged 'up -d --no-deps qa-server' || fail "day step 4 did not start the server before it asked for the migrations"
drill_setup
old_tag_runs
applied newer
checked_out newer
drill day4-server || fail "day step 4 of a release with one migration more, all applied: $(out)"
drill_setup
old_tag_runs
applied newer
# The release's server refuses such a database, as sqlx does (VersionMissing), and never listens.
refused "day step 4 with a migration applied that the release does not have" '^STOP: the new server does not listen within 60 s \(docker logs qa-server\): "Going back"$' day4-server
day4_refused "_sqlx_migrations that cannot be read" '^STOP: cannot read the versions in _sqlx_migrations: "Going back"$' STUB_NO_DATABASE=1
# A checkout whose migrations are not a release's: nothing is set or started.
day4_unchanged() { # <what> <STOP regex>
    refused "day step 4 with $1" "$2" day4-server
    ! logged 'compose' && grep -qx 'QA_SERVER_IMAGE_TAG=1a2b3c4d' "$R/.env" || fail "day step 4 with $1 changed something: $(cat "$D/log")"
}
drill_setup
old_tag_runs
checked_out gap
day4_unchanged "a gap in the checkout's migrations" "^STOP: the release's migrations are not an unbroken 0001, 0002, …: it has $(printf '%04d' "$((NEXT + 1))")_later.sql where $(printf '%04d' "$NEXT") belongs; nothing was changed\$"
drill_setup
old_tag_runs
changed_tree release
echo "notes" >"$work/changed/server/migrations-sql/notes.txt"
checked_out changed
day4_unchanged "a foreign file in the checkout's migrations" "^STOP: the release's server/migrations-sql has 'notes.txt', no migration <four digits>_<name>.sql; nothing was changed\$"
day4_refused "an object qa_app does not own" '^STOP: pg-owner-check.sql names objects qa_app does not own' STUB_OWNER_FAILS=1
pass "day step 4: the release's server by the image ID O1 pulled, not started when its tag names another build; then it must listen, trust traefik alone, route the legacy endpoints, have no dev login, exactly the release's migrations and qa_app's ownership; a checkout whose migrations have a gap or a foreign file changes nothing"

drill_setup
drill day5-stop-interossea || fail "day step 5: $(out)"
ends_with "INTEROSSEA STOPPED" && logged '^docker update --restart=no qa-interossea-web qa-interossea-server$' ||
    fail "day step 5 did not stop Interossea and take its restart policy: $(out)"
pass "day step 5: Interossea stopped, without its restart policy"

# Day step 6 waits for traefik, and refuses a tag pushed again.
drill_setup
drill STUB_CURL_404S=3 day6-web || fail "day step 6 while traefik still answers 404: $(out)"
ends_with "NEW WEB RUNNING $RELEASE_TAG" || fail "day step 6 did not end on its line after the 404s: $(out)"
[ "$(grep -c '^curl ' "$D/log")" = 4 ] || fail "day step 6 did not ask until the header came: $(cat "$D/log")"
drill_setup
DAY6_WAY_OUT='STOP: day step 6 did not finish (above): "Going back"'
refused "day step 6 without the header" '^STOP: the new web does not answer with the passkey permissions-policy \(docker logs qa-web\)$' STUB_CURL_NEVER=1 day6-web
ends_with "$DAY6_WAY_OUT" || fail "day step 6 without the header did not end on the way out: $(out)"
[ "$(grep -c '^curl ' "$D/log")" = 30 ] || fail "day step 6 did not give up after 30 tries"
# A tag pushed again since O1, or one that cannot be pulled: the compose file and qa-web stay as
# they were (O0's image), so no later `up` deploys an unchecked build.
day6_unchanged() { # <what> <STOP regex> <command run after the setup> [NAME=value…]
    drill_setup
    eval "$3"
    cp "$R/docker-compose.yml" "$work/compose.before"
    refused "day step 6 $1" "$2" "${@:4}" day6-web
    ends_with "$DAY6_WAY_OUT" || fail "day step 6 $1 did not end on the way out: $(out)"
    cmp -s "$work/compose.before" "$R/docker-compose.yml" || fail "day step 6 $1 changed the compose file: $(cat "$R/docker-compose.yml")"
    [ "$(container qa-web)" = sha256:0ld ] && ! logged 'up -d' || fail "day step 6 $1 recreated qa-web"
}
# shellcheck disable=SC2016 # evaluated by day6_unchanged
day6_unchanged "on a tag pushed again" "^STOP: $RELEASE_TAG is now image 'sha256:rebuilt', not '$(id_of "$RELEASE_TAG")' that O1 pulled: the tag was pushed again; the compose file and qa-web are unchanged$" \
    'echo sha256:rebuilt >"$D/registry/$(key "$RELEASE_TAG")"'
day6_unchanged "on a tag that cannot be pulled" "^STOP: $RELEASE_TAG cannot be pulled; the compose file and qa-web are unchanged$" \
    : STUB_MISSING_IMAGE="$RELEASE_TAG"
pass "day step 6 waits up to 30 s for traefik and the new header; on a tag pushed again or missing it changes nothing; every STOP ends with the way out"

# --- An attempt starts from the server day step 1 noted ---------------------------------------
# Day steps 2 and 3 and "Forward again" belong to the server from before the own login, with the
# way back kept. Before day step 1, and while the release's server runs (a finished rollout),
# they stop before they call anything: the API stays up, nothing is dumped, imported or put
# back. Day step 4 does not set the release's tag without the way back.
NO_WAY_BACK="^STOP: $D/W/pre-own-auth/server-tag is missing: day step 1 first; nothing was changed\$"
for step in day2-dump day3-import forward-again; do
    drill_setup
    old_tag_runs
    rm -r "$D/W/pre-own-auth"
    park release
    refused "$step before day step 1" "$NO_WAY_BACK" "$step"
    [ ! -s "$D/log" ] && [ ! -e "$D/W/dumps" ] && [ ! -e "$D/imported" ] && [ ! -s "$D/rows" ] ||
        fail "$step before day step 1 did something: $(cat "$D/log")"
    drill_setup
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=9c8d7e6f/' "$R/.env"
    applied release
    refused "$step while the release's server runs" "^STOP: QA_SERVER_IMAGE_TAG is '9c8d7e6f', not '1a2b3c4d' that day step 1 noted from before the own login: from the new server the way here is \"Going back\", after server-back the way forward is server-update; nothing was changed\$" \
        "$step"
    [ ! -s "$D/log" ] && [ ! -e "$D/W/dumps" ] && [ ! -e "$D/imported" ] && [ "$(cat "$D/rows")" = "$(rows_of release)" ] ||
        fail "$step while the release's server runs did something: $(cat "$D/log")"
done
drill_setup
rm -r "$D/W/pre-own-auth"
refused "day step 4 before day step 1" "$NO_WAY_BACK" day4-server
[ ! -s "$D/log" ] && grep -qx 'QA_SERVER_IMAGE_TAG=5e6f7a8b' "$R/.env" || fail "day step 4 before day step 1 did something: $(cat "$D/log")"
pass "day steps 2 and 3 and forward again stop before they call anything without day step 1's way back and while the release's server runs; day step 4 without the way back"

# --- "Going back" step 1 ----------------------------------------------------------------------
parked_are() { # <tree> <what>: the file of each later version of the tree holds its row, and no .new file is left
    local version
    for version in $(later_versions "$1"); do
        [ "$(cat "$(parked_file "$version")" 2>/dev/null)" = "$(row_of "$1" "$version")" ] ||
            fail "$2: $(parked_file "$version") does not hold the row of migration $version"
    done
    if compgen -G "$D/W/sqlx-*.new" >/dev/null; then fail "$2 left a .new file"; fi
}
drill_setup
applied release
drill back1-old-server || fail "park: $(out)"
parked_are release park
[ ! -s "$D/rows" ] || fail "park left rows in _sqlx_migrations: $(cat "$D/rows")"
for version in $(later_versions release); do
    grep -qx "migration $version: row parked in $(parked_file "$version")" "$D/out" || fail "park did not say where it parked migration $version: $(out)"
done
grep -qx 'QA_SERVER_IMAGE_TAG=1a2b3c4d' "$R/.env" || fail "park did not set the old tag"
ends_with 'OLD SERVER LISTENING' || fail "park did not end on the old server listening: $(out)"
[ "$(container qa-server)" = "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d)" ] || fail "park: qa-server does not run the old image"
grep -qx 'own login deleted: 3 sessions, 2 links, 1 ceremonies, 4 account notices (mailed, older than a day, or of the second factor; tell the owner: 1 security notices were not mailed)' "$D/out" ||
    fail "park did not print what it deleted: $(out)"
pulled=$(line_of '^docker pull ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d$' || true)
stopped=$(line_of 'compose -p results stop qa-server' || true)
copied=$(line_of "COPY \(SELECT \* FROM _sqlx_migrations WHERE version = $LAST\) TO STDOUT" || true)
unlisted=$(line_of "DELETE FROM _sqlx_migrations WHERE version IN \($(seq -s , 2 "$LAST")\)\$" || true)
deleted=$(line_of 'WITH s AS \(DELETE FROM sessions' || true)
old_server=$(line_of 'compose -p results up -d --no-deps qa-server' || true)
[ -n "$pulled" ] && [ -n "$stopped" ] && [ -n "$copied" ] && [ -n "$unlisted" ] && [ -n "$deleted" ] && [ -n "$old_server" ] &&
    [ "$pulled" -lt "$copied" ] && [ "$copied" -lt "$stopped" ] && [ "$stopped" -lt "$unlisted" ] &&
    [ "$unlisted" -lt "$deleted" ] && [ "$deleted" -lt "$old_server" ] ||
    fail "park must have the old image first, copy every later row while the server runs, then stop it, delete the rows, delete the own login's rows, and only then start the old server: $(cat "$D/log")"
[ "$(grep -c 'DELETE FROM _sqlx_migrations' "$D/log")" = 1 ] || fail "park must delete the parked rows in one statement: $(cat "$D/log")"
policy=$(line_of 'update --restart=always qa-interossea')
started=$(line_of 'compose -p results start qa-interossea-server')
answered=$(line_of 'run --rm --network qa-interossea-server')
[ -n "$policy" ] && [ -n "$started" ] && [ -n "$answered" ] && [ "$policy" -lt "$started" ] &&
    [ "$started" -lt "$answered" ] && [ "$answered" -lt "$old_server" ] ||
    fail "park must give Interossea its restart policy, start it, wait for it, then start the server: $(cat "$D/log")"
pass "park: the old image at hand, the row of every migration after 0001 (to $(printf '%04d' "$LAST")) copied before the server stops, kept in its own file and then deleted in one statement, the own login's rows deleted, the old tag set, Interossea answers before the old server starts"
: >"$D/log"
drill back1-old-server || fail "park again: $(out)"
parked_are release "a second park"
for version in $(later_versions release); do
    grep -qx "migration $version is parked already ($(parked_file "$version"))" "$D/out" || fail "a second park did not say that migration $version is parked already: $(out)"
done
grep -qx 'no migration after 0001 is in _sqlx_migrations: nothing to park' "$D/out" || fail "a second park did not say that there is nothing to park: $(out)"
if logged 'COPY \(SELECT|DELETE FROM _sqlx_migrations'; then fail "a second park copied or deleted a row: $(cat "$D/log")"; fi
pass "park twice: the parked rows survive, and the second run says that they are parked already"
for tree in older newer; do
    drill_setup
    applied "$tree"
    checked_out "$tree"
    drill back1-old-server || fail "park ($tree): $(out)"
    parked_are "$tree" "park ($tree)"
    [ ! -s "$D/rows" ] && ends_with 'OLD SERVER LISTENING' || fail "park ($tree) left rows in _sqlx_migrations or did not start the old server: $(out)"
done
# A migration beyond the release checked out is applied: the release of "After the window" ran,
# and there is no way back.
drill_setup
applied newer
refused "park after the release of \"After the window\"" "^STOP: _sqlx_migrations has migration $NEXT, beyond the release checked out: the release of \"After the window\" ran, and there is no way back from it; nothing was changed\$" back1-old-server
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] && ! logged 'compose|COPY \(SELECT' && ! compgen -G "$D/W/sqlx-*" >/dev/null ||
    fail "park after the release of \"After the window\" changed something: $(cat "$D/log")"
pass "park with migration 2 alone and with one migration more than server/migrations-sql has: each row in its own file"

# The last migration's row is parked already (a way back to the release before it parked that
# one alone), the others are not: they join it, and its file is not written again.
drill_setup
rows_of release >"$D/rows"
park newer "$NEXT"
inode=$(stat -c %i "$(parked_file "$NEXT")")
drill back1-old-server || fail "park beside a row parked already: $(out)"
parked_are newer "park beside a row parked already"
[ "$(stat -c %i "$(parked_file "$NEXT")")" = "$inode" ] || fail "park wrote the file of a row that was parked already again"
grep -qx "migration $NEXT is parked already ($(parked_file "$NEXT"))" "$D/out" || fail "park did not say that migration $NEXT was parked already: $(out)"
[ ! -s "$D/rows" ] && ends_with 'OLD SERVER LISTENING' || fail "park beside a row parked already left rows or did not start the old server: $(out)"
pass "park while the last migration's row is parked already: the other rows join it, its file stays as it is"

# After "Forward again" a row is in the table and in its file. The next way back deletes the
# row and leaves the file, which holds that very row.
drill_setup
applied release
park release
inode=$(stat -c %i "$(parked_file 2)")
drill back1-old-server || fail "park after forward again: $(out)"
parked_are release "park after forward again"
[ "$(stat -c %i "$(parked_file 2)")" = "$inode" ] || fail "park after forward again wrote the parked file again"
[ ! -s "$D/rows" ] && ends_with 'OLD SERVER LISTENING' || fail "park after forward again left rows or did not start the old server: $(out)"
# What an earlier run left in a .new file is no copy of a row: it is written anew.
drill_setup
applied release
echo "left by a run that was cut off" >"$(parked_file 2).new"
drill back1-old-server || fail "park over a stale .new file: $(out)"
parked_are release "park over a stale .new file"
[ ! -s "$D/rows" ] && ends_with 'OLD SERVER LISTENING' || fail "park over a stale .new file left rows or did not start the old server: $(out)"
pass "park after forward again deletes the rows and leaves their files; a stale .new file is written anew"

# Everything that only reads comes before the stop: a refusal leaves qa-server running, the
# rows in the table, the tag as it was and no parked file that was not there.
park_refused() { # <what> <STOP regex, without its end> [NAME=value…]
    refused "park $1" "$2; nothing was changed\$" "${@:3}" back1-old-server
    if logged 'compose -p results stop|DELETE FROM|up -d --no-deps qa-server|start qa-interossea'; then
        fail "park $1 stopped qa-server, deleted or started something: $(cat "$D/log")"
    fi
    [ "$(cat "$D/rows")" = "$(rows_of release)" ] && grep -qx 'QA_SERVER_IMAGE_TAG=5e6f7a8b' "$R/.env" || fail "park $1 changed the rows or the tag"
}
# A file with another row than the table's is never written over.
drill_setup
applied release
park release
row_of release 2 | sed 's/123$/456/' >"$(parked_file 2)"
cp "$(parked_file 2)" "$work/parked.before"
park_refused "over a parked file with another row" "^STOP: $(parked_file 2) is not the row _sqlx_migrations has of migration 2 \(copied to $(parked_file 2)\.new\), and a parked row is never written over: .*"
cmp -s "$work/parked.before" "$(parked_file 2)" || fail "park wrote over a parked file with another row"
[ "$(cat "$(parked_file 2).new")" = "$(row_of release 2)" ] || fail "park over a parked file with another row did not keep its copy of the table's row"
pass "park never writes over a parked file: with another row than the table's it refuses while qa-server still runs"
# The copy must be the row before it becomes the parked file: one line of six fields, the
# version asked for, success t, a checksum of 96 hex digits.
COPY_OF_2="the copy of migration 2's row \($(parked_file 2)\.new\)"
not_a_row() { # <what> <fault regex> <what the copy answers>
    drill_setup
    applied release
    park_refused "whose copy of a row $1" "^STOP: $COPY_OF_2 $2" STUB_COPY="$3"
    [ ! -e "$(parked_file 2)" ] || fail "park kept a copy that $1 as the parked row"
}
not_a_row "is empty" "is not one line" ""
not_a_row "is several lines" "is not one line" "$(row_of release 2)"$'\n'"$(row_of release 2)"$'\n'
not_a_row "has five fields" "has 5 tab-separated fields, not the 6 of a row of _sqlx_migrations" "$(row_of release 2 | cut -f1-5)"$'\n'
not_a_row "has seven fields" "has 7 tab-separated fields, not the 6 of a row of _sqlx_migrations" "$(row_of release 2)"$'\t1\n'
not_a_row "is another migration's" "holds the row of migration '$NEXT', not of migration 2" "$(row_of newer "$NEXT")"$'\n'
not_a_row "has success f" "has success 'f', not t" "$(row_of release 2 | awk -F'\t' -v OFS='\t' '{ $4 = "f"; print }')"$'\n'
not_a_row "has a short checksum" "has no checksum of 96 hex digits" "$(row_of release 2 | awk -F'\t' -v OFS='\t' '{ $5 = substr($5, 1, 60); print }')"$'\n'
not_a_row "has a checksum that is no bytea" "has no checksum of 96 hex digits" "$(row_of release 2 | awk -F'\t' -v OFS='\t' '{ $5 = substr($5, 4); print }')"$'\n'
drill_setup
applied release
park_refused "without an answer from qa-pg" '^STOP: cannot read the versions in _sqlx_migrations' STUB_NO_DATABASE=1
drill_setup
applied release
park_refused "on an answer that is no list of versions" "^STOP: _sqlx_migrations answered 'ERROR:  relation does not exist', not its versions" STUB_VERSIONS='ERROR:  relation does not exist'
pass "park copies only what is a row (one line, six fields, its version, success t, a checksum of 96 hex digits), and refuses with nothing changed when qa-pg does not answer with the versions"

# The old tag names another build than ran before the own login: nothing changed.
drill_setup
applied release
echo sha256:rebuilt >"$D/registry/$(key ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d)"
refused "park with the old tag pushed again" "^STOP: ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d is image 'sha256:rebuilt', not '$(id_of ghcr.io/firstdorsal/queer-augsburg-server:1a2b3c4d)'.*docker tag" back1-old-server
if logged 'compose -p results stop'; then fail "park stopped the server although the old build is not at hand"; fi
[ "$(cat "$D/rows")" = "$(rows_of release)" ] && grep -qx 'QA_SERVER_IMAGE_TAG=5e6f7a8b' "$R/.env" || fail "park changed something although the old build is not at hand"
drill_setup
rm "$D/W/pre-own-auth/server-image"
refused "park without day step 1's image ID" '^STOP: .*pre-own-auth has no server-tag and server-image' back1-old-server
pass "park stops before anything when the old tag does not name the build that ran before"

# After an import that stopped before migration 2: nothing to park, the old server still starts,
# forward finds nothing parked.
drill_setup
drill STUB_LOGIN_TABLES=f back1-old-server || fail "park without migration 2: $(out)"
if compgen -G "$D/W/sqlx-*" >/dev/null; then fail "park without migration 2 wrote a row"; fi
grep -qx 'no migration after 0001 is in _sqlx_migrations: nothing to park' "$D/out" || fail "park without migration 2 did not say that there is nothing to park: $(out)"
grep -qx 'no tables of the own login: nothing to delete' "$D/out" || fail "park without the own login's tables did not say so"
if logged 'DELETE FROM sessions'; then fail "park deleted from tables that are not there"; fi
ends_with 'OLD SERVER LISTENING' || fail "park without migration 2 did not start the old server"
drill STUB_LOGIN_TABLES=f forward-again || fail "forward without a parked row: $(out)"
[ ! -s "$D/rows" ] || fail "forward without a parked row wrote one"
for version in $(later_versions release); do
    grep -qx "migration $version is neither applied nor parked: day step 3 applies it" "$D/out" || fail "forward without a parked row did not leave migration $version to day step 3: $(out)"
done
pass "park and forward after an import that stopped before migration 2"
drill_setup
applied release
refused "park without knowing the own login's tables" "^STOP: cannot look for the own login's tables; qa-server stays stopped$" STUB_LOGIN_TABLES= back1-old-server
if logged 'DELETE FROM sessions|up -d --no-deps qa-server|start qa-interossea'; then
    fail "park deleted or started something without knowing the own login's tables"
fi
pass "park stops with qa-server stopped when the own login's tables cannot be looked for"

# A row is copied into a new file and checked while qa-server runs (later_rows_to_park of
# lib.sh); the copy gets its file's name, never over a file that is there, and the rows are
# deleted once qa-server is stopped (park_later_rows).
lib=$OWN/lib.sh
copy_line=$(grep -nE 'TO STDOUT" >"\$file\.new" \|\|$' "$lib" | cut -d: -f1)
check_line=$(grep -nE '^ *fault=\$\(row_fault "\$file\.new" "\$version"\)$' "$lib" | cut -d: -f1)
compare_line=$(grep -nE '^ *cmp -s "\$file\.new" "\$file" \|\|$' "$lib" | cut -d: -f1)
move_line=$(grep -nE '^ *mv "\$file\.new" "\$file"$' "$lib" | cut -d: -f1)
delete_line=$(grep -nE 'DELETE FROM _sqlx_migrations' "$lib" | cut -d: -f1)
[[ $copy_line =~ ^[0-9]+$ ]] && [[ $check_line =~ ^[0-9]+$ ]] && [[ $compare_line =~ ^[0-9]+$ ]] && [[ $move_line =~ ^[0-9]+$ ]] &&
    [[ $delete_line =~ ^[0-9]+$ ]] && [ "$copy_line" -lt "$check_line" ] && [ "$check_line" -lt "$compare_line" ] &&
    [ "$compare_line" -lt "$move_line" ] && [ "$move_line" -lt "$delete_line" ] ||
    fail "lib.sh must copy a row to a new file, check it, compare it with a parked file, move it into place, then delete the rows, each in one place"
[ "$(sed -n "$((move_line - 3)),$((move_line - 1))p" "$lib")" = "$(printf '        if [ -e "$file" ]; then\n            rm "$file.new"\n        else')" ] ||
    fail "lib.sh must move a copy into place only where no parked file is"
check_before=$(grep -nx 'TO_PARK=$(later_rows_to_park "nothing was changed")' "$OWN/back1-old-server.sh" | cut -d: -f1)
stop_line=$(grep -nx 'docker compose -p results stop qa-server' "$OWN/back1-old-server.sh" | cut -d: -f1)
park_line=$(grep -nx 'park_later_rows "$TO_PARK"' "$OWN/back1-old-server.sh" | cut -d: -f1)
[[ $check_before =~ ^[0-9]+$ ]] && [[ $stop_line =~ ^[0-9]+$ ]] && [[ $park_line =~ ^[0-9]+$ ]] &&
    [ "$check_before" -lt "$stop_line" ] && [ "$stop_line" -lt "$park_line" ] ||
    fail "back1-old-server.sh must copy and check the rows before it stops qa-server, and park them once, after"
pass "a row is copied, checked and compared before qa-server stops; after it the copy is kept, never over a parked file, and the rows are deleted"

# --- Forward again ----------------------------------------------------------------------------
drill_setup
old_tag_runs
park release
sed -i -E "s#^( *image: )ghcr.io/firstdorsal/queer-augsburg-web\$#\\1$DIGEST_LINE#" "$R/docker-compose.yml"
drill forward-again || fail "forward: $(out)"
ends_with 'FORWARD READY: day step 2 next' || fail "forward did not end on its line: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "forward did not put the rows back, in ascending order: $(cat "$D/rows")"
parked_are release forward
grep -qx 'account notices older than a day, not mailed, deleted: 2' "$D/out" || fail "forward did not delete the stale notices: $(out)"
web_is "$DIGEST_LINE" || fail "forward changed the web before day step 6"
drill forward-again || fail "forward again: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "a second forward changed the rows"
for version in $(later_versions release); do
    grep -qx "migration $version is applied already" "$D/out" || fail "a second forward did not say that migration $version is applied: $(out)"
done
touch "$D/W/abandoned"
: >"$D/log"
refused "forward after abandoning" '^STOP: the own login was abandoned' forward-again
if logged 'compose'; then fail "forward after abandoning touched the stack"; fi
pass "forward again: the parked rows go back once, in ascending order, stale notices go, the web stays on O0's digest; refused once abandoned"

# The release checked out is older than a parked row: a newer release applied that migration and
# is not the one checked out. Its row stays parked, and the step says so; the rows of the
# migrations the release has go back.
for tree in older release; do
    drill_setup
    old_tag_runs
    checked_out "$tree"
    park newer
    drill forward-again || fail "forward with a release ($tree) older than a parked row: $(out)"
    still=$(for version in $(later_versions newer); do [ -n "$(migration_file "$tree" "$version")" ] || echo "$version"; done | paste -sd' ' | sed 's/ / AND /g')
    ends_with "FORWARD READY: day step 2 next (STILL PARKED: MIGRATION $still)" || fail "forward with a release ($tree) older than a parked row did not end on its line naming the rows left: $(out)"
    [ "$(cat "$D/rows")" = "$(rows_of "$tree")" ] || fail "forward ($tree) did not put back exactly the rows of the release's migrations: $(cat "$D/rows")"
    parked_are newer "forward ($tree)"
    for version in $(later_versions newer); do
        [ -n "$(migration_file "$tree" "$version")" ] ||
            grep -qx "migration $version stays parked ($(parked_file "$version")): the release has no migration $version, so the newer release that applied it is not the one checked out" "$D/out" ||
            fail "forward ($tree) did not say that the row of migration $version stays parked: $(out)"
    done
done
pass "forward again with a release that has 0001 and 0002 alone, and with one a migration behind: the rows of later migrations stay parked, and the step and its success line say so"

# Then the newer release is checked out ("Forward with a new release commit") and forward again
# runs once more: the rows that stayed parked go back, in ascending order, beside the ones the
# older release's run put back. The files stay.
drill_setup
old_tag_runs
checked_out older
park newer
drill forward-again || fail "forward with the older release: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of older)" ] || fail "forward with the older release did not put back migration 2's row alone: $(cat "$D/rows")"
checked_out newer
drill forward-again || fail "forward with the newer release after the older one: $(out)"
ends_with 'FORWARD READY: day step 2 next' || fail "forward with the newer release did not end on its plain line: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] || fail "forward with the newer release did not put the rows left parked back, in ascending order: $(cat "$D/rows")"
grep -qx 'migration 2 is applied already' "$D/out" || fail "forward with the newer release did not say that migration 2 is applied: $(out)"
for version in $(seq 3 "$NEXT"); do
    grep -qx "migration $version: parked row put back" "$D/out" || fail "forward with the newer release did not say that it put migration $version back: $(out)"
done
parked_are newer "forward with the newer release"
pass "forward again with the older release and then with the newer one: migration 2's row first, the rows left parked after it, the files stay"

# The database goes away after the first row went back: the step ends without its success line,
# and the next run puts back the rest.
drill_setup
old_tag_runs
checked_out newer
park newer
if drill STUB_RESTORE_FAILS_AT=2 forward-again; then fail "forward went on although a row could not be put back: $(out)"; fi
if grep -q '^FORWARD READY' "$D/out"; then fail "forward ended on its success line although a row could not be put back: $(out)"; fi
[ "$(cat "$D/rows")" = "$(row_of newer 2)" ] || fail "forward whose second row failed did not stop after the first: $(cat "$D/rows")"
: >"$D/log"
drill forward-again || fail "forward again after a row could not be put back: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] && ends_with 'FORWARD READY: day step 2 next' || fail "forward again after a row could not be put back did not put back the rest: $(cat "$D/rows")"
pass "forward again that loses the database after the first row ends without its success line, and its next run puts back the rest"

# Nothing goes back, and qa-server is not stopped, when a parked row does not fit the release,
# the checkout's migrations are not a release's or the table has a migration the release lacks.
forward_unchanged() { # <what>
    [ ! -s "$D/rows" ] && ! logged 'compose' || fail "forward $1 stopped qa-server or put a row back: $(cat "$D/log")"
}
drill_setup
old_tag_runs
park newer
changed_tree newer
echo "-- changed" >>"$(migration_file changed "$NEXT")"
checked_out changed
refused "forward with a changed file of a parked migration" "^STOP: the release's $(printf '%04d' "$NEXT")_later\.sql is not the one whose row is parked \($(parked_file "$NEXT")\): a migration never changes after it ran in production; nothing was changed\$" \
    forward-again
forward_unchanged "with a changed file of a parked migration"
drill_setup
old_tag_runs
park release
{ row_of release 2; row_of release 2; } >"$(parked_file 2)"
refused "forward with a parked file of two lines" "^STOP: $(parked_file 2) is not one line; nothing was changed\$" forward-again
forward_unchanged "with a parked file of two lines"
# A parked file must hold the row of the version in its name, with success t: here the last
# file holds migration 2's row, then migration 2's row says f, then the same in a file of a
# version the release does not have (it would stay parked, and is the only copy).
drill_setup
old_tag_runs
checked_out newer
park newer
row_of newer 2 >"$(parked_file "$NEXT")"
refused "forward with a parked file that holds another migration's row" "^STOP: $(parked_file "$NEXT") holds the row of migration '2', not of migration $NEXT; nothing was changed\$" forward-again
forward_unchanged "with a parked file that holds another migration's row"
drill_setup
old_tag_runs
park release
row_of release 2 | awk -F'\t' -v OFS='\t' '{ $4 = "f"; print }' >"$(parked_file 2)"
refused "forward with a parked row whose success is f" "^STOP: $(parked_file 2) has success 'f', not t; nothing was changed\$" forward-again
forward_unchanged "with a parked row whose success is f"
drill_setup
old_tag_runs
park newer
row_of newer "$NEXT" | awk -F'\t' -v OFS='\t' '{ $4 = "f"; print }' >"$(parked_file "$NEXT")"
refused "forward with a faulty parked row of a version the release lacks" "^STOP: $(parked_file "$NEXT") has success 'f', not t; nothing was changed\$" forward-again
forward_unchanged "with a faulty parked row of a version the release lacks"
drill_setup
old_tag_runs
park release
checked_out gap
refused "forward with a gap in the checkout's migrations" "^STOP: the release's migrations are not an unbroken 0001, 0002, …: it has $(printf '%04d' "$((NEXT + 1))")_later.sql where $(printf '%04d' "$NEXT") belongs; nothing was changed\$" forward-again
forward_unchanged "with a gap in the checkout's migrations"
drill_setup
old_tag_runs
park release
changed_tree release
echo "notes" >"$work/changed/server/migrations-sql/notes.txt"
checked_out changed
refused "forward with a foreign file in the checkout's migrations" "^STOP: the release's server/migrations-sql has 'notes.txt', no migration <four digits>_<name>.sql; nothing was changed\$" forward-again
forward_unchanged "with a foreign file in the checkout's migrations"
drill_setup
old_tag_runs
park release
changed_tree release
rm "$work/changed/server/migrations-sql/"*.sql
checked_out changed
refused "forward with a checkout without migrations" '^STOP: the release has no migration, not at least 0001 and 0002; nothing was changed$' forward-again
forward_unchanged "with a checkout without migrations"
drill_setup
old_tag_runs
park release
rm "$D/W/src"
refused "forward without a checkout" "^STOP: $D/W/src has no server/migrations-sql: no release is checked out; nothing was changed\$" forward-again
forward_unchanged "without a checkout"
# The table has a row of a migration the release does not have (forward again ran for the newer
# release, then the older one was checked out): its server would refuse the database.
drill_setup
old_tag_runs
applied newer
park newer
refused "forward while the table has a migration the release lacks" "^STOP: _sqlx_migrations has migration $NEXT, which the release does not have: \"Going back\" step 1 parks its row, then this again; nothing was changed\$" \
    forward-again
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] && ! logged 'compose' || fail "forward while the table has a migration the release lacks stopped qa-server or changed the rows: $(cat "$D/log")"
drill_setup
old_tag_runs
park release
refused "forward without an answer from qa-pg" '^STOP: cannot read the versions in _sqlx_migrations; nothing was changed$' STUB_NO_DATABASE=1 forward-again
forward_unchanged "without an answer from qa-pg"
pass "forward again stops with nothing changed and qa-server running: on a parked file that is not the row of its version or not the release's file, without a checkout, on a checkout whose migrations have a gap or a foreign file, on a row in the table that the release does not have, and without an answer from qa-pg"

# --- Forward with a new release commit --------------------------------------------------------
for fixture in "${fixtures[@]}"; do
    drill_setup "$fixture"
    rm "$D/W/src" "$D/W/sha" "$D/W/release-images"
    park release
    drill o1-checkout 9c8d7e6f || fail "O1 of the first release ($fixture): $(out)"
    sed -i -E "s#^( *image: )ghcr.io/firstdorsal/queer-augsburg-web\$#\\1$DIGEST_LINE#" "$R/docker-compose.yml"
    refused "set aside while qa-server runs the new tag ($fixture)" '^STOP: QA_SERVER_IMAGE_TAG is .*, not .* that day step 1 noted' new-release-set-aside
    [ -e "$D/W/src" ] && [ -e "$D/W/sha" ] || fail "set aside changed something before it stopped"
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=1a2b3c4d/' "$R/.env"
    echo report >"$D/W/import.txt"
    drill new-release-set-aside || fail "set aside ($fixture): $(out)"
    ends_with "RELEASE 9c8d7e6f SET ASIDE IN $(basename "$(aside_of 9c8d7e6f)"): O1 AND O2 FOR THE NEW COMMIT NEXT" || fail "set aside did not end on its line: $(out)"
    for kept in staged sha release-images import.txt; do
        [ -e "$(aside_of 9c8d7e6f)/$kept" ] || fail "set aside did not keep $kept"
    done
    [ ! -e "$D/W/src" ] && [ ! -e "$D/W/sha" ] && [ -s "$D/W/pre-own-auth/server-tag" ] || fail "set aside left the old checkout or took the way back"
    logged '^docker image rm qa-migrate:9c8d7e6f$' || fail "set aside did not remove the old import image"
    if drill new-release-set-aside; then fail "set aside ran twice"; fi
    # The new commit has one migration more than the release that was parked.
    STUB_SHA=7e6f5a4b drill STUB_RELEASE="$work/newer" o1-checkout 7e6f5a4b || fail "O1 of the new release ($fixture): $(out)"
    ends_with 'RELEASE 7e6f5a4b PULLED, CHECKED OUT, RENDERED AND BUILT' || fail "O1 of the new release did not end on its line"
    o2_record
    echo "edited by hand" >>"$R/config/qa-web.yml"
    refused "new files over a file changed since O2 ($fixture)" '^STOP: a file changed since O2' new-release-files
    sed -i '$d' "$R/config/qa-web.yml"
    drill new-release-files || fail "new files ($fixture): $(out)"
    ends_with "NEW RELEASE FILES IN PLACE, WEB ON O0'S DIGEST (sha256:0ld)" || fail "new files did not end on its line: $(out)"
    web_is "$DIGEST_LINE" || fail "the new release's files unpinned the web ($fixture)"
    [ "$(cat "$R/config/qa-server.yml")" = "server: release" ] || fail "new files did not put the new config in place"
    drill forward-again || fail "forward again with the new release ($fixture): $(out)"
    [ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "forward again with the new release did not put the parked rows back: $(cat "$D/rows")"
    grep -qx "migration $NEXT is neither applied nor parked: day step 3 applies it" "$D/out" ||
        fail "forward again with the new release did not leave its new migration to day step 3: $(out)"
    pass "compose file ($fixture): a new release commit goes aside, checks out, its files go in with the web on O0's digest, and forward again puts the parked rows back"
done

# --- Abandoning the own login -----------------------------------------------------------------
abandon_setup() {
    drill_setup
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=1a2b3c4d/' "$R/.env"
    printf '%s\n' pre-own-auth-20261120-100000-000000001 pre-own-auth-20261124-090000-000000002 >"$D/W/dumps"
    echo '1; 1259 1 TABLE public members qa_app' >"$D/backup/pre-own-auth-20261120-100000-000000001.pgdump"
    printf '1; 1259 1 TABLE public members qa_app\n2; 1259 2 TABLE public magic_link_tokens qa_app\n' >"$D/backup/pre-own-auth-20261124-090000-000000002.pgdump"
    cp "$D/backup/pre-own-auth-20261124-090000-000000002.pgdump" "$D/backup/queer-augsburg.pgdump"
    # The dumps of Interossea: the rollout's own (O3, day step 3) and the weekly one.
    mkdir -p "$D/backup/own-auth/interossea" "$D/backup/interossea/interossea"
    for f in own-auth/interossea/users.bson own-auth/interossea/users.metadata.json interossea/interossea/users.bson; do echo x >"$D/backup/$f"; done
}
abandon_untouched() { # <what>: a refused abandon dropped nothing, recorded nothing and left the backup volume alone
    [ ! -e "$D/dropped" ] && [ ! -e "$D/W/abandoned" ] && [ -s "$D/backup/own-auth/interossea/users.bson" ] ||
        fail "abandon $1 dropped or removed something"
}
abandon_setup
refused "abandon without --drop" '^STOP: abandon drops the own login.s data for good' abandon
abandon_untouched "without --drop"
abandon_setup
applied older
refused "abandon with migration 2 applied" '^STOP: _sqlx_migrations still has the row of migration 2: "Going back" step 1 first; nothing was dropped$' abandon --drop
abandon_untouched "with migration 2 applied"
# Every migration after 0001 counts, not only the own login's first: here the last one alone.
abandon_setup
row_of newer "$NEXT" >"$D/rows"
park newer 2
refused "abandon with the last migration applied" "^STOP: _sqlx_migrations still has the row of migration $NEXT: \"Going back\" step 1 first; nothing was dropped\$" abandon --drop
abandon_untouched "with the last migration applied"
abandon_setup
applied newer
refused "abandon with several migrations applied" "^STOP: _sqlx_migrations still has the row of migration $(later_versions newer | paste -sd' ' | sed 's/ / and /g'): \"Going back\" step 1 first; nothing was dropped\$" abandon --drop
abandon_untouched "with several migrations applied"
abandon_setup
refused "abandon without an answer from qa-pg" '^STOP: cannot read the versions in _sqlx_migrations; nothing was dropped$' STUB_NO_DATABASE=1 abandon --drop
abandon_untouched "without an answer from qa-pg"
abandon_setup
refused "abandon without knowing whether the second factor's table is there" "^STOP: cannot look for the second factor's table; nothing was dropped\$" STUB_SECOND_FACTOR_TABLE= abandon --drop
abandon_untouched "without knowing whether the second factor's table is there"
abandon_setup
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=9c8d7e6f/' "$R/.env"
refused "abandon on the new server" '^STOP: qa-server does not run the tag from before' abandon --drop
abandon_untouched "on the new server"
# What migration 2 made goes in one statement, as it always did; what the second factor's
# migration made goes around it when its table is there, its functions before the tables and
# the function they read and its type after the table that uses it.
OWN_LOGIN_DROP='DROP FUNCTION session_live, slide_session, login_needs_board; DROP TABLE webauthn_ceremonies, account_notices, sessions, webauthn_credentials, magic_link_tokens, auth_keys; DROP TYPE webauthn_ceremony_kind, account_notice_kind, session_method; DROP INDEX members_folded_email; ALTER TABLE users DROP COLUMN email, DROP COLUMN email_verified_at, DROP COLUMN created_at, DROP COLUMN last_login_at, DROP COLUMN webauthn_user_id; DROP FUNCTION fold_login_email'
abandon_setup
drill STUB_SECOND_FACTOR_TABLE=f abandon --drop || fail "abandon without the second factor's migration: $(out)"
[ "$(cat "$D/dropped")" = "$OWN_LOGIN_DROP" ] || fail "abandon without the second factor's migration did not drop exactly what migration 2 made: $(cat "$D/dropped")"
grep -qx "dropped: 7 login emails, 3 passkeys, 0 sessions, 0 links, and every table, type and users column of the own login's migrations" "$D/out" ||
    fail "abandon without the second factor's migration did not count what it dropped: $(out)"
if logged 'FROM totp_secrets'; then fail "abandon counted a table that is not there"; fi
abandon_setup
park release
drill abandon --drop || fail "abandon: $(out)"
ends_with "OWN LOGIN DROPPED" || fail "abandon did not end on its line: $(out)"
[ -e "$D/dropped" ] && [ -s "$D/W/abandoned" ] || fail "abandon did not drop and record it"
[ "$(cat "$D/dropped")" = "DROP FUNCTION session_is_login(sessions, bigint); DROP FUNCTION has_second_factor(text); DROP TABLE totp_secrets; $OWN_LOGIN_DROP; DROP TYPE session_second_factor" ] ||
    fail "abandon did not drop what the second factor's migration made around what migration 2 made, in one statement: $(cat "$D/dropped")"
[ "$(grep -c 'DROP ' "$D/log")" = 1 ] || fail "abandon dropped in more than one statement: $(cat "$D/log")"
grep -qx "dropped: 7 login emails, 3 passkeys, 0 sessions, 0 links, 2 Authenticator-App keys, and every table, type and users column of the own login's migrations" "$D/out" ||
    fail "abandon did not count what it dropped: $(out)"
parked_are release "abandon (the parked rows stay)"
grep -qx '    /backup/pre-own-auth-20261124-090000-000000002.pgdump' "$D/out" && grep -qx '    /backup/queer-augsburg.pgdump' "$D/out" ||
    fail "abandon did not name the dumps that hold the own login: $(out)"
if grep -q 'pre-own-auth-20261120-100000-000000001' <(grep '^    /backup' "$D/out"); then fail "abandon named a dump from before migration 2"; fi
grep -q 'Off-host: every S3 archive uploaded since pre-own-auth-20261120-100000-000000001' "$D/out" || fail "abandon did not name the archives: $(out)"
# The rollout's own dump of Interossea goes (the cleanup that would remove it refuses from here
# on), the weekly one stays; a second run finds it gone.
grep -qx "removed from the backup volume: /backup/own-auth, the rollout's dump of Interossea (2 files)" "$D/out" ||
    fail "abandon did not say that it removed the rollout's dump of Interossea: $(out)"
[ ! -e "$D/backup/own-auth" ] || fail "abandon left the rollout's dump of Interossea in the backup volume"
[ -s "$D/backup/interossea/interossea/users.bson" ] || fail "abandon took Interossea's weekly dump"
drill STUB_LOGIN_TABLES=f abandon --drop || fail "abandon again: $(out)"
grep -qx "/backup/own-auth (the rollout's dump of Interossea): not there" "$D/out" || fail "a second abandon did not say that the dump is gone: $(out)"
pass "abandon: refused without --drop, on the new server and with any migration after 0001 applied; drops what the own login's migrations made in one statement (the second factor's only when its table is there), records it, removes the rollout's dump of Interossea and names the dumps that still hold the own login"

# --- After the window -------------------------------------------------------------------------
cleanup_setup() { # the release of "After the window" runs: a migration beyond those of the release checked out
    drill_setup
    applied newer
    printf '[job-exec "backup-qa-pg"]\nschedule = @weekly\n' >"$R/config/ofelia.conf"
    printf '%s\n' pre-own-auth-20261120-100000-000000001 pre-own-auth-20261124-090000-000000002 >"$D/W/dumps"
    cp "$D/W/dumps" "$D/W/dumps-uploaded"
    mkdir -p "$D/backup/interossea" "$D/backup/own-auth"
    for f in interossea/users.bson own-auth/users.bson pre-own-auth-20261120-100000-000000001.pgdump pre-own-auth-20261124-090000-000000002.pgdump; do
        echo x >"$D/backup/$f"
        touch -d '2026-12-01 03:00:00 UTC' "$D/backup/$f"
    done
    ARCHIVE='[2026-12-08 04:00:00.123456+01:00]_QA-Backup.7z'
    written=$(stat -c %Y "$R/config/ofelia.conf")
    AFTER=$(date -u -d "@$((written + 60))" +%Y-%m-%dT%H:%M:%S.123456789Z)
    BEFORE=$(date -u -d "@$((written - 60))" +%Y-%m-%dT%H:%M:%S.123456789Z)
}
cleanup_refused() { # <what> <STOP regex> [NAME=value…] [argument…]
    local what=$1 regex=$2 envs=()
    shift 2
    while [[ ${1:-} =~ ^[A-Z_][A-Z0-9_]*= ]]; do envs+=("$1"); shift; done
    refused "cleanup with $what" "$regex" "${envs[@]}" after-window-cleanup "$@"
    if logged 'rm -rf|volume rm|image rm' || [ ! -e "$D/W/sha" ]; then fail "cleanup with $what removed something"; fi
}
OK_ENV=(STUB_CONTAINERS=$'qa-pg\nqa-web\n' STUB_VOLUMES=$'qa-interossea-db\nqa-interossea-keys\n')
cleanup_setup
cleanup_refused "an Interossea container left" '^STOP: Interossea.s containers are still there' \
    STUB_CONTAINERS=$'qa-pg\nqa-interossea-db\nqa-web\n' STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
echo '[job-exec "backup-interossea-db"]' >>"$R/config/ofelia.conf"
touch -d "@$written" "$R/config/ofelia.conf"
cleanup_refused "the job still in ofelia.conf" '^STOP: config/ofelia.conf still has the backup-interossea-db job' \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
cleanup_refused "qa-ofelia started before its config" '^STOP: qa-ofelia started before config/ofelia.conf was written' \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$BEFORE" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
echo 'queer-augsburg' >>"$D/W/dumps"
cleanup_refused "a dump list it does not know" "^STOP: .*names 'queer-augsburg', no dump of day step 2" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
echo pre-own-auth-20261120-100000-000000001 >"$D/W/dumps-uploaded"
cleanup_refused "a dump never uploaded" '^STOP: dump pre-own-auth-20261124-090000-000000002 was never uploaded by day step 9: run day step 9 first; nothing was removed$' \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
rm "$D/W/dumps-uploaded"
cleanup_refused "no upload recorded at all" '^STOP: dump pre-own-auth-20261120-100000-000000001 was never uploaded by day step 9' \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
# The off-host archive: named, the backup job's, newer than every dump it removes, in the bucket.
cleanup_setup
cleanup_refused "no archive named" "^STOP: '' is not the key of a backup archive" "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER"
cleanup_setup
cleanup_refused "an archive key that is not the job's" "^STOP: 'backup.7z' is not the key of a backup archive" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS=backup.7z backup.7z
cleanup_setup
touch -d '2026-12-09 01:00:00 UTC' "$D/backup/interossea/users.bson"
cleanup_refused "a dump newer than the archive" "^STOP: a dump to remove was written at 2026-12-09T01:00:00Z, after \[2026-12-08" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
touch -d '2026-12-09 01:00:00 UTC' "$D/backup/pre-own-auth-20261124-090000-000000002.pgdump"
cleanup_refused "a day step 2 dump newer than the archive" "^STOP: a dump to remove was written at 2026-12-09T01:00:00Z" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
cleanup_refused "an archive the bucket does not have" '^STOP: the bucket did not confirm' \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS=other "$ARCHIVE"
cleanup_setup
cleanup_refused "an unknown second argument" "^STOP: unknown argument '--yes'" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE" --yes
cleanup_setup
touch "$D/W/abandoned"
cleanup_refused "an abandoned own login" '^STOP: the own login was abandoned' "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
cleanup_setup
# Two releases set aside: server-update kept the import image of the one it set aside,
# new-release-set-aside removed its own.
mkdir -p "$D/W/release-3a4b5c6d" "$D/W/release-1b2c3d4e"
for image in qa-migrate:9c8d7e6f qa-migrate:3a4b5c6d; do echo "sha256:$image" >"$D/images/$(key "$image")"; done
drill "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" after-window-cleanup "$ARCHIVE" || fail "cleanup: $(out)"
ends_with "ROLLOUT LEFTOVERS REMOVED, ARCHIVED IN $ARCHIVE" || fail "cleanup did not end on its line: $(out)"
logged '^docker image rm qa-migrate:9c8d7e6f qa-migrate:3a4b5c6d$' || fail "cleanup did not remove the import images of the release and of the release set aside with its image: $(cat "$D/log")"
[ -s "$D/window-closed" ] || fail "cleanup did not leave the marker that the window is closed"
logged '^docker run --rm -v qa-backup:/backup postgres:18.6-alpine rm -rf /backup/own-auth /backup/interossea /backup/pre-own-auth-20261120-100000-000000001.pgdump /backup/pre-own-auth-20261124-090000-000000002.pgdump$' ||
    fail "cleanup did not remove the Interossea dumps and day step 2's: $(cat "$D/log")"
logged '^docker volume rm qa-interossea-db$' && logged '^docker volume rm qa-interossea-keys$' || fail "cleanup did not remove Interossea's volumes: $(cat "$D/log")"
removed=$(line_of 'rm -rf /backup/own-auth')
checked=$(line_of 'head_object')
[ "$checked" -lt "$removed" ] || fail "cleanup removed before the bucket confirmed the archive"
[ ! -e "$D/W" ] || fail "cleanup left $D/W"
# The bucket's policy may not let qa-backup ask: checked by hand, --seen-in-bucket.
cleanup_setup
drill STUB_CONTAINERS=$'qa-pg\n' STUB_VOLUMES= STUB_OFELIA_STARTED="$AFTER" after-window-cleanup "$ARCHIVE" --seen-in-bucket || fail "cleanup --seen-in-bucket: $(out)"
if logged 'head_object|volume rm'; then fail "cleanup --seen-in-bucket asked the bucket or removed a volume that is not there"; fi
grep -qx 'volume qa-interossea-db: not there' "$D/out" || fail "cleanup did not say a volume was gone already: $(out)"
# Before the release of "After the window" (no migration beyond those of the release checked out),
# nothing goes: server-back and "Going back" still lead to servers that need it.
cleanup_setup
applied release
cleanup_refused "no migration beyond the release's" "^STOP: _sqlx_migrations has no migration beyond $LAST, the last of release 9c8d7e6f checked out: deploy the release of \"After the window\" first" \
    "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" "$ARCHIVE"
[ ! -e "$D/window-closed" ] || fail "a refused cleanup left the marker"
pass "after the window: the leftovers, the import images of every release set aside and Interossea's volumes go only once the release of \"After the window\" runs and nothing writes them, every dump was uploaded and an archive newer than every dump is off-host; the marker of the closed window stays"

# A release set aside, then another, then the first again and a fourth: each goes aside into a
# directory of its own, and the cleanup removes each import image once, where it is there.
drill_setup
old_tag_runs
rm "$D/W/src" "$D/W/sha" "$D/W/release-images"
for release in 9c8d7e6f 7e6f5a4b 9c8d7e6f 5a4b3c2d; do
    STUB_SHA=$release drill o1-checkout "$release" || fail "O1 of $release: $(out)"
    [ "$release" = 5a4b3c2d ] || drill new-release-set-aside || fail "set aside $release: $(out)"
done
[ "$(compgen -G "$D/W/release-9c8d7e6f-*" | wc -l)" = 2 ] && [ "$(compgen -G "$D/W/release-7e6f5a4b-*" | wc -l)" = 1 ] ||
    fail "the releases did not each go into a directory of their own: $(ls "$D/W")"
# new-release-set-aside removed its images; one is here again (pulled back by hand, say).
rm "$D/images/$(key qa-migrate:7e6f5a4b)" 2>/dev/null || true
echo sha256:back >"$D/images/$(key qa-migrate:9c8d7e6f)"
printf '[job-exec "backup-qa-pg"]\nschedule = @weekly\n' >"$R/config/ofelia.conf"
applied newer
checked_out release
written=$(stat -c %Y "$R/config/ofelia.conf")
: >"$D/log"
drill "${OK_ENV[@]}" STUB_OFELIA_STARTED="$(date -u -d "@$((written + 60))" +%Y-%m-%dT%H:%M:%S.123456789Z)" after-window-cleanup "$ARCHIVE" --seen-in-bucket || fail "cleanup after a release set aside twice: $(out)"
logged '^docker image rm qa-migrate:5a4b3c2d qa-migrate:9c8d7e6f$' || fail "cleanup did not remove each import image once, and only those there: $(grep 'image rm' "$D/log")"
pass "a release set aside twice gets a directory each time, A, B, A, C; the cleanup removes each import image once"

# --- Login support: change-login-email ---------------------------------------------------------
# A server that can read the board's notice runs: the release $W/sha names (here with every
# migration of server/migrations-sql, the second factor's among them, all applied), by its tag
# and image ID. No record of server-update: the release may have come by the day steps.
second_factor_runs() {
    drill_setup
    applied release
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=9c8d7e6f/' "$R/.env"
    id_of ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f >"$D/images/container-qa-server"
}
# The version of the migration that adds the board's notice.
SF=$(basename "$(grep -lxF "ALTER TYPE account_notice_kind ADD VALUE 'SecondFactorsRemoved';" "$work/release/server/migrations-sql/"*.sql)" | cut -c1-4)
SF=$((10#$SF))
second_factor_runs
drill login-support change-login-email u-1 "a b'c@example.org" --remove-second-factors --revoke-sessions ||
    fail "change-login-email: $(out)"
ends_with "LOGIN SUPPORT CHANGE LOGIN EMAIL DONE" || fail "change-login-email did not end on its line: $(out)"
grep -qx 'LOGIN EMAIL CHANGED sessions_revoked=1 passkeys_removed=2 authenticator_app_removed=yes old_address_told=yes' "$D/out" ||
    fail "change-login-email did not show the tool's report: $(out)"
logged '^docker run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f ' ||
    fail "change-login-email did not run the tool of the image qa-server runs: $(cat "$D/log")"
[ "$(cat "$D/tool-args")" = "$(printf '%q\n' --user u-1 --email "a b'c@example.org" --remove-second-factors --revoke-sessions)" ] ||
    fail "change-login-email did not hand the tool user, address and options as they were typed: $(cat "$D/tool-args")"
[ "$(cat "$D/tool-db")" = "postgres://qa_app:AppPassword1@qa-pg:5432/queer-augsburg" ] ||
    fail "change-login-email did not hand the tool qa_app's database in the environment: $(cat "$D/tool-db")"
if logged 'AppPassword1'; then fail "change-login-email put the password on a command line"; fi
drill_setup
refused "change-login-email that the tool refuses" '^STOP: change-login-email refused \(exit 1, its reason above\); nothing was changed$' \
    STUB_TOOL_EXIT=1 login-support change-login-email u-1 taken@example.org
grep -qx 'LOGIN EMAIL NOT CHANGED' "$D/out" || fail "change-login-email hid the tool's answer: $(out)"
drill_setup
refused "change-login-email on a server image without the tool" '^STOP: docker could not run /app/change-login-email of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b' \
    STUB_TOOL_EXIT=127 login-support change-login-email u-1 neu@example.org
# Both names of the flag reach the tool as typed: the image decides. One that does not know the
# name answers with its usage (exit 2), and the step stops.
drill_setup
refused "change-login-email with a flag the image does not take" '^STOP: change-login-email refused \(exit 2, its reason above\); nothing was changed$' \
    STUB_TOOL_EXIT=2 login-support change-login-email u-1 neu@example.org --remove-passkeys
[ "$(cat "$D/tool-args")" = "$(printf '%q\n' --user u-1 --email neu@example.org --remove-passkeys)" ] ||
    fail "change-login-email did not hand the tool --remove-passkeys as typed: $(cat "$D/tool-args")"
for args in "u-1" "u-1 neu@example.org --everything" ""; do
    drill_setup
    # shellcheck disable=SC2086 # the words of each case
    refused "change-login-email with '$args'" '^STOP: (usage|unknown option)' login-support change-login-email $args
    if logged 'change-login-email'; then fail "change-login-email with '$args' ran the tool"; fi
done
drill_setup
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=latest/' "$R/.env"
refused "change-login-email without a pinned server" "^STOP: QA_SERVER_IMAGE_TAG is 'latest', not a short sha" login-support change-login-email u-1 neu@example.org
if logged 'change-login-email'; then fail "change-login-email ran the tool of an unpinned server"; fi
pass "login support: change-login-email runs the tool of the image qa-server runs, as typed, with the database in the environment; refusals stop the step"

# Removing second factors writes a notice the build from before the second factor cannot read:
# remove-second-factors and change-login-email --remove-second-factors refuse unless that
# server runs, each before it writes anything or runs the tool. remove-second-factors' own SQL
# runs on Postgres in own-auth-sql.sh.
support_refused() { # <what> <STOP regex> <command run after the setup>
    local command
    for command in "remove-second-factors u-1" "change-login-email u-1 neu@example.org --revoke-sessions --remove-second-factors"; do
        second_factor_runs
        eval "$3"
        # shellcheck disable=SC2086 # the words of each command
        refused "${command%% *} $1" "$2.*; nothing was changed\$" login-support $command
        if logged 'change-login-email|BEGIN|-v user='; then fail "${command%% *} $1 ran the tool or wrote: $(cat "$D/log")"; fi
    done
}
# shellcheck disable=SC2016 # evaluated by support_refused
support_refused "while the build from before runs (server-back)" "^STOP: qa-server runs tag 5e6f7a8b \(image $(id_of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b)\), not release 9c8d7e6f" \
    'sed -i "s/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=5e6f7a8b/" "$R/.env"; id_of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b >"$D/images/container-qa-server"'
# shellcheck disable=SC2016
support_refused "while the old server runs under the new tag (server-update before the start)" "^STOP: qa-server runs tag 9c8d7e6f \(image sha256:old-build\), not release 9c8d7e6f" \
    'echo sha256:old-build >"$D/images/container-qa-server"'
# shellcheck disable=SC2016
support_refused "while the second factor's migration is parked" "^STOP: _sqlx_migrations has no row of migration $SF with success = t \(server-back parks it\)" \
    'sed -i "/^$SF\t/d" "$D/rows"'
# shellcheck disable=SC2016
support_refused "while the second factor's migration failed" "^STOP: _sqlx_migrations has no row of migration $SF with success = t" \
    'awk -F"\t" -v OFS="\t" -v v="$SF" "\$1 == v { \$4 = \"f\" } { print }" "$D/rows" >"$D/rows.f" && mv "$D/rows.f" "$D/rows"'
# shellcheck disable=SC2016
support_refused "on a release without the second factor's migration" "^STOP: release 9c8d7e6f, checked out in $D/W/src, has no migration that adds the board's notice" \
    'checked_out older'
# shellcheck disable=SC2016
support_refused "on a checkout with a gap" "^STOP: the release's migrations are not an unbroken 0001, 0002, …" 'checked_out gap'
[ "$(grep -c '^STOP' "$D/out")" = 1 ] || fail "a checkout with a gap gave more or less than one STOP: $(out)"
support_refused "when docker cannot say which image runs" "^STOP: docker cannot say which image qa-server runs" 'export STUB_INSPECT_FAILS=1'
unset STUB_INSPECT_FAILS
# shellcheck disable=SC2016
support_refused "without a release checked out, the window open" "^STOP: no release is checked out in $D/W and the window is not closed" 'rm "$D/W/sha"'
# A release without a record of server-update (it came by the day steps): the guard passes.
second_factor_runs
drill login-support remove-second-factors u-1 || fail "remove-second-factors on the release that runs: $(out)"
grep -qx "second factors removed: 2 passkeys, Authenticator-App removed, the mail goes out with the server's next minute; sessions that proved a second factor ended: 3, sessions that proved none ended: 1" "$D/out" ||
    fail "remove-second-factors did not print its line: $(out)"
second_factor_runs
refused "remove-second-factors in a deadlock" "^STOP: the transaction did not finish \(above; a deadlock with a login that took its locks out of their order is one cause\): nothing was changed, run this again\$" \
    STUB_DEADLOCK=1 login-support remove-second-factors u-1
# The other options need none of it: the image decides what it takes.
drill_setup
drill login-support change-login-email u-1 neu@example.org --revoke-sessions || fail "change-login-email --revoke-sessions without the second factor: $(out)"
drill_setup
refused "change-login-email --remove-passkeys on an image without it" '^STOP: change-login-email refused \(exit 2' STUB_TOOL_EXIT=2 login-support change-login-email u-1 neu@example.org --remove-passkeys
pass "login support: remove-second-factors and change-login-email --remove-second-factors refuse, before they write or run the tool, without server-update's record, on the recorded tag or image, and while a migration beyond the recorded build's is not applied with success; the other options do not ask"

# --- Server updates inside the window ---------------------------------------------------------
NEW=7e6f5a4b
NEW_SERVER=ghcr.io/firstdorsal/queer-augsburg-server:$NEW
OLD_SERVER=ghcr.io/firstdorsal/queer-augsburg-server:9c8d7e6f
window_setup() { # [fixture]: the own login runs: release 9c8d7e6f (0001 and 0002), its web by a tag, one dump of the day
    drill_setup "${1:-four-space}"
    checked_out older
    applied older
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=9c8d7e6f/' "$R/.env"
    id_of "$OLD_SERVER" >"$D/images/$(key "$OLD_SERVER")"
    cp "$D/images/$(key "$OLD_SERVER")" "$D/images/container-qa-server"
    mkdir -p "$D/W/staged/config"
    cp "$work/fixtures/$FIXTURE.yml" "$D/W/staged/docker-compose.yml"
    echo "server: release" >"$D/W/staged/config/qa-server.yml"
    echo "web: release" >"$D/W/staged/config/qa-web.yml"
    cp "$D/W/staged/config/qa-server.yml" "$D/W/staged/config/qa-web.yml" "$R/config/"
    mkdir -p "$R/data/backup/app_data"
    : >"$R/data/backup/app_data/backup.log"
    echo 1000000000 >"$R/data/backup/app_data/last_backup"
    sed -i -E "s#^( *image: )ghcr.io/firstdorsal/queer-augsburg-web\$#\\1$RELEASE_TAG#" "$R/docker-compose.yml"
    echo pre-own-auth-20261124-090000-000000002 >"$D/W/dumps"
    echo dump >"$D/backup/pre-own-auth-20261124-090000-000000002.pgdump"
}
update() { # [NAME=value…] <sha> [tree]: server-update of the release <sha>, the tree its commit has (default: release)
    local envs=()
    while [[ ${1:-} =~ ^[A-Z_][A-Z0-9_]*= ]]; do envs+=("$1"); shift; done
    ln -sfn "$work/${2:-release}" "$D/trees/$1"
    STUB_SHA=$1 drill STUB_RELEASE="$work/${2:-release}" STUB_SERVER_APPLIES=1 "${envs[@]}" server-update "$1"
}
snapshot() { # what a refused server-update or server-back must leave as it was (a checked copy of a row, *.new, is written over by the next run)
    (cd "$D" && find W repo \( -type f -o -type l \) ! -name '*.new' | sort | while read -r f; do echo "$f $(readlink "$f" || md5sum <"$f")"; done) >"$work/snapshot"
    cat "$D/rows" "$D/images/container-qa-server" >>"$work/snapshot"
    : >"$D/log"
}
unchanged() { # <what> [checked out]: nothing is changed since snapshot, and qa-server was neither stopped nor started; a checkout made is removed again
    local now forbidden='compose -p results (stop|up)|worktree add|COPY _sqlx_migrations FROM|DELETE FROM'
    now=$(cd "$D" && find W repo \( -type f -o -type l \) ! -name '*.new' | sort | while read -r f; do echo "$f $(readlink "$f" || md5sum <"$f")"; done; cat "$D/rows" "$D/images/container-qa-server")
    [ "$now" = "$(cat "$work/snapshot")" ] || fail "$1 changed something: $(diff <(echo "$now") "$work/snapshot")"
    if [ -n "${2:-}" ]; then
        forbidden='compose -p results (stop|up)|COPY _sqlx_migrations FROM|DELETE FROM'
        logged "worktree remove --force $D/W/src.new\$" || fail "$1 did not remove its checkout: $(cat "$D/log")"
    fi
    if logged "$forbidden"; then fail "$1 stopped, started, checked out or wrote: $(cat "$D/log")"; fi
}
update_refused() { # [--checked-out] <what> <STOP regex> [NAME=value…] <sha> [tree]: refused with nothing changed
    local checked_out=
    if [ "$1" = --checked-out ]; then checked_out=1; shift; fi
    local what=$1 regex=$2
    shift 2
    snapshot
    if update "$@"; then fail "server-update $what went on: $(out)"; fi
    grep -qE -- "$regex" "$D/out" || fail "server-update $what did not say why: $(out)"
    unchanged "server-update $what" "$checked_out"
}

for fixture in "${fixtures[@]}"; do
    window_setup "$fixture"
    update "$NEW" || fail "server-update ($fixture): $(out)"
    ends_with "SERVER UPDATED TO $NEW ($(id_of "$NEW_SERVER")): web-update $NEW AND day9-upload NEXT" || fail "server-update ($fixture) did not end on its line: $(out)"
    [ "$(cat "$D/W/pre-second-factor/server-tag")" = 9c8d7e6f ] && [ "$(cat "$D/W/pre-second-factor/server-image")" = "$(id_of "$OLD_SERVER")" ] &&
        [ "$(cat "$D/W/pre-second-factor/migrations")" = "$(printf '1\n2')" ] || fail "server-update ($fixture) did not record the way back: $(cat "$D/W/pre-second-factor/"*)"
    if compgen -G "$D/W/pre-second-factor/*.new" >/dev/null; then fail "server-update left a .new file"; fi
    for kept in staged sha release-images; do [ -e "$(aside_of 9c8d7e6f)/$kept" ] || fail "server-update ($fixture) did not set aside $kept"; done
    [ "$(cat "$(aside_of 9c8d7e6f)/sha")" = 9c8d7e6f ] && [ "$(cat "$D/W/sha")" = "$NEW" ] && [ "$(readlink "$D/W/src")" = "$work/release" ] &&
        [ -s "$D/W/staged/docker-compose.yml" ] && [ ! -e "$D/W/src.new" ] || fail "server-update ($fixture) did not put the new release in place of the old one"
    [ "$(cat "$D/W/release-images")" = "$(printf 'server %s\nweb %s' "$(id_of "$NEW_SERVER")" "$(id_of "ghcr.io/firstdorsal/queer-augsburg-web:$NEW")")" ] ||
        fail "server-update ($fixture) did not record the release's image IDs: $(cat "$D/W/release-images")"
    logged "^docker build -f Dockerfile.migrate -t qa-migrate:$NEW \.\$" && ! logged 'image rm' || fail "server-update ($fixture) did not build the new import image, or removed one"
    grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" && [ "$(container qa-server)" = "$(id_of "$NEW_SERVER")" ] || fail "server-update ($fixture): qa-server does not run the release"
    [ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "server-update ($fixture): the new server's migrations are not all applied: $(cat "$D/rows")"
    web_is "$RELEASE_TAG" || fail "server-update ($fixture) changed the web"
    [ "$(wc -l <"$D/W/dumps")" = 2 ] || fail "server-update ($fixture) did not list its dump"
    DUMP=$(tail -n 1 "$D/W/dumps")
    logged "^docker exec -i qa-pg sh -s -- /backup/$DUMP\.pgdump --live-may-differ\$" || fail "server-update ($fixture) did not check its dump as one taken while the server writes"
    grep -qx 'accounts with a second factor: 2; their live sessions that proved none, no login from now on: 3' "$D/out" &&
        grep -qx "web: $RELEASE_TAG; the release's web: web-update $NEW; then day9-upload uploads $DUMP" "$D/out" || fail "server-update ($fixture) did not print the counts and what is next: $(out)"
    if logged 'compose -p results stop'; then fail "server-update ($fixture) stopped the API"; fi
    pulled=$(line_of "^docker pull $NEW_SERVER\$")
    checked_out=$(line_of 'worktree add --detach .*/W/src\.new ')
    built=$(line_of 'docker build ')
    aside=$(line_of 'worktree remove .*/W/src$')
    dumped=$(line_of "exec -i qa-pg sh -s -- /backup/$DUMP")
    started=$(line_of 'compose -p results up -d --no-deps qa-server')
    [ -n "$pulled" ] && [ -n "$checked_out" ] && [ -n "$built" ] && [ -n "$aside" ] && [ -n "$dumped" ] && [ -n "$started" ] &&
        [ "$pulled" -lt "$checked_out" ] && [ "$checked_out" -lt "$built" ] && [ "$built" -lt "$dumped" ] && [ "$dumped" -lt "$aside" ] && [ "$aside" -lt "$started" ] ||
        fail "server-update ($fixture) must pull, check out, build, dump, set aside and only then start: $(cat "$D/log")"
    # The record is written after the build and the dump, before the old release goes aside.
    [ "$(sed -n "$((built + 1))p" "$D/log")" = "docker: server-update's record is missing" ] &&
        [ "$(sed -n "$((aside + 1))p" "$D/log")" = "git: server-update's record is there" ] ||
        fail "server-update ($fixture) must write the record after the build and before it sets the old release aside: $(cat "$D/log")"
    pass "server-update ($fixture): the way back recorded, the old release set aside, the new one checked out, rendered and built, a checked dump listed, the new server started on its migrations"
done

# Nothing is changed when it refuses before the checkout.
window_setup
touch "$D/W/abandoned"
update_refused "after an abandon" '^STOP: the own login was abandoned' "$NEW"
window_setup
rm "$D/W/sha"
update_refused "without a release checked out" '^STOP: no release is checked out' "$NEW"
window_setup
echo sha256:other >"$D/images/container-qa-server"
update_refused "while qa-server runs another build" "^STOP: qa-server runs tag '9c8d7e6f' \(image 'sha256:other'\): not release 9c8d7e6f that $D/W/sha names .*, not the build .*, and not the release .*; nothing was changed\$" "$NEW"
window_setup
update_refused "to the release that runs" '^STOP: qa-server runs release 9c8d7e6f already; nothing was changed$' 9c8d7e6f older
# A record of the build that runs (its tag) with another image or other migrations: never
# written over.
window_setup
mkdir -p "$D/W/pre-second-factor"
echo 9c8d7e6f >"$D/W/pre-second-factor/server-tag"
echo sha256:other >"$D/W/pre-second-factor/server-image"
update_refused "over a record of another build" "^STOP: $D/W/pre-second-factor/server-image records 'sha256:other', not '$(id_of "$OLD_SERVER")' of the build that runs now, and a recorded way back is never written over; nothing was changed\$" "$NEW"
window_setup
mkdir -p "$D/W/pre-second-factor"
printf '1\n2\n3\n' >"$D/W/pre-second-factor/migrations"
update_refused "over a record of other migrations" "^STOP: $D/W/pre-second-factor/migrations records '1 2 3', not '1 2' of the build that runs now" "$NEW"
# A later release runs with a record of another tag: the record must be complete, its image not
# the running one, its migrations applied.
window_setup
mkdir -p "$D/W/pre-second-factor"
echo 0f0f0f0f >"$D/W/pre-second-factor/server-tag"
update_refused "with a record without its image and migrations" "^STOP: $D/W/pre-second-factor has a server-tag but not its server-image and migrations; nothing was changed\$" "$NEW"
window_setup
mkdir -p "$D/W/pre-second-factor"
echo 0f0f0f0f >"$D/W/pre-second-factor/server-tag"
id_of "$OLD_SERVER" >"$D/W/pre-second-factor/server-image"
printf '1\n2\n' >"$D/W/pre-second-factor/migrations"
update_refused "with a record of the running image under another tag" "^STOP: qa-server runs image $(id_of "$OLD_SERVER"), the one $D/W/pre-second-factor records under another tag; nothing was changed\$" "$NEW"
window_setup
mkdir -p "$D/W/pre-second-factor"
echo 0f0f0f0f >"$D/W/pre-second-factor/server-tag"
echo sha256:before >"$D/W/pre-second-factor/server-image"
printf '1\n2\n%s\n' "$NEXT" >"$D/W/pre-second-factor/migrations"
update_refused "with a record of a migration not applied" "^STOP: $D/W/pre-second-factor/migrations \(1 2 $NEXT\) are not fewer than the migrations applied now \(1 2\): a record of another attempt; move $D/W/pre-second-factor away, then this again; nothing was changed\$" "$NEW"
window_setup
mkdir -p "$D/W/pre-second-factor"
echo 0f0f0f0f >"$D/W/pre-second-factor/server-tag"
echo sha256:before >"$D/W/pre-second-factor/server-image"
printf '1\n2\n' >"$D/W/pre-second-factor/migrations"
update_refused "with a record of as many migrations as applied" "^STOP: $D/W/pre-second-factor/migrations \(1 2\) are not fewer than the migrations applied now \(1 2\): a record of another attempt" "$NEW"
window_setup
update_refused "while qa-pg logs failing rows" "^STOP: qa-pg's log_error_verbosity is 'default' for qa_app, not terse: .*ALTER SYSTEM SET log_error_verbosity = terse.*; nothing was changed\$" STUB_VERBOSITY=default "$NEW"
window_setup
update_refused "while the configuration files would turn terse off" "^STOP: qa-pg's configuration files set log_error_verbosity to 'default', not terse, and the next reload or start would apply it: .*; nothing was changed\$" STUB_FILE_VERBOSITY=default "$NEW"
window_setup
update_refused "without an answer from qa-pg" '^STOP: cannot read the versions in _sqlx_migrations; nothing was changed$' STUB_NO_DATABASE=1 "$NEW"
for missing in "$NEW_SERVER" "ghcr.io/firstdorsal/queer-augsburg-web:$NEW"; do
    window_setup
    update_refused "without $missing" "^STOP: $missing cannot be pulled: .*; nothing was changed\$" STUB_MISSING_IMAGE="$missing" "$NEW"
done
window_setup
ln -s "$work/release" "$D/W/src.new"
update_refused "over a cut-off run's checkout" "^STOP: an earlier server-update was cut off before it could clean up: git -C $D/repo worktree remove --force $D/W/src.new; rm -r $D/W/staged.new, then this again; nothing was changed\$" "$NEW"
window_setup
mkdir "$D/W/staged.new"
update_refused "over a cut-off run's rendered files" "^STOP: an earlier server-update was cut off before it could clean up" "$NEW"
window_setup
update_refused "of a release with a gap in its migrations" "^STOP: the release's migrations are not an unbroken 0001, 0002, …" "$NEW" gap
window_setup
park release
changed_tree release
echo "-- changed" >>"$(migration_file changed "$LAST")"
update_refused "of a release whose migration is not the parked row's" "^STOP: the release's $(basename "$(migration_file changed "$LAST")") is not the one whose row is parked" "$NEW" changed
window_setup
applied newer
update_refused "of a release that lacks an applied migration" "^STOP: _sqlx_migrations has migration $NEXT, which the release does not have: a release older than the one that runs is no update; nothing was changed\$" "$NEW"
pass "server-update refuses with nothing changed: after an abandon, without a release, on another build or the same release, on a record of another build or attempt, while qa-pg does not log tersely, without an image, over a cut-off checkout or rendered files, and on migrations that do not fit"

# A release that renders other files: its checkout is removed again, nothing else changes.
for differs in 'echo "server: hand edit" >"$R/config/qa-server.yml"' 'echo "web: hand edit" >"$R/config/qa-web.yml"' \
    'echo "{}" >"$R/config/qa-web-ui.json"' 'echo "<p>" >"$R/email-templates/hand.html"' 'echo x >"$R/data/hand"' \
    'printf "  qa-extra:\n    image: x\n" >>"$R/docker-compose.yml"'; do
    window_setup
    eval "$differs"
    update_refused --checked-out "of a release that renders another file than results/ has" "^STOP: server-update did not finish \(above\); its checkout and rendered files are removed again, nothing else was changed\$" "$NEW"
    grep -q '^STOP: the release renders other files than results/ has (above)' "$D/out" || fail "server-update did not say which files differ: $(out)"
done
window_setup
update_refused --checked-out "whose import image fails to build" "^STOP: server-update did not finish \(above\); its checkout and rendered files are removed again" STUB_BUILD_FAILS=1 "$NEW"
# The backup job's own state in data/ differs in production at every run: not a difference.
window_setup
echo "run" >"$R/data/backup/app_data/backup.log"
echo 1796000000 >"$R/data/backup/app_data/last_backup"
update "$NEW" || fail "server-update with the backup job's state in data/: $(out)"
# The old release's worktree with changes of its own: git would refuse to remove it in the swap.
window_setup
update_refused "with changes in the old release's worktree" "^STOP: $D/W/src, the old release's worktree, has changes of its own .*; nothing was changed\$" \
    STUB_GIT_STATUS=' M deployment/README.md' "$NEW"
pass "server-update stops on a rendered file that differs from production's (compose file but the web's image line, config/, email-templates/, data/ but the backup job's state) and on a failed build, and removes its checkout and rendered files again; on changes in the old worktree it refuses before the checkout"

# git refuses the worktree remove in the middle of the swap: the STOP names the commands still
# needed (the old records are in the directory set aside already), and nothing was started.
window_setup
if update STUB_WORKTREE_REMOVE_FAILS=1 "$NEW"; then fail "server-update went on although the old worktree could not be removed: $(out)"; fi
ends_with "STOP: server-update stopped while it put release $NEW in place of 9c8d7e6f (above); the old server runs on. What is left: git -C $D/repo worktree remove $D/W/src; git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha. Then server-update $NEW again" ||
    fail "server-update stopped in the swap did not name the state and the way to finish: $(out)"
! logged 'up -d|COPY _sqlx_migrations FROM' && grep -qx QA_SERVER_IMAGE_TAG=9c8d7e6f "$R/.env" && [ "$(wc -l <"$D/W/dumps")" = 2 ] ||
    fail "server-update stopped in the swap put a row back or started something, or listed no dump"
pass "server-update stopped in the middle of the swap names what is done and how to finish"

# A failed dump check: taken before the swap, so its checkout goes again with the dump, nothing is
# listed and the old server keeps running.
window_setup
if update STUB_CHECK_FAILS=1 "$NEW"; then fail "server-update went on after a failed dump check: $(out)"; fi
[ "$(cat "$D/W/dumps")" = pre-own-auth-20261124-090000-000000002 ] || fail "server-update listed a dump whose check failed: $(cat "$D/W/dumps")"
grep -q '^STOP: the dump failed its check (above); /backup/pre-second-factor-[0-9]\{8\}-[0-9]\{6\}-[0-9]\{9\}\.pgdump is removed again, nothing is listed$' "$D/out" &&
    ends_with "STOP: server-update did not finish (above); its checkout and rendered files are removed again, the import image qa-migrate:$NEW it built stays (the next run builds it again), nothing else was changed" ||
    fail "server-update with a failed dump check did not say that the dump is gone, the import image stays, and what to do: $(out)"
if compgen -G "$D/backup/pre-second-factor-*" >/dev/null; then fail "server-update left a dump that failed its check in the backup volume: $(ls "$D/backup")"; fi
[ "$(cat "$D/W/sha")" = 9c8d7e6f ] && [ ! -e "$D/W/src.new" ] && [ ! -e "$D/W/pre-second-factor" ] && grep -qx QA_SERVER_IMAGE_TAG=9c8d7e6f "$R/.env" && ! logged 'up -d' ||
    fail "server-update with a failed dump check changed something"
: >"$D/log"
update "$NEW" || fail "server-update again after a failed dump check: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] && [ "$(wc -l <"$D/W/dumps")" = 2 ] || fail "server-update again did not start the new server or list its dump"
[[ $(tail -n 1 "$D/W/dumps") =~ ^pre-second-factor-[0-9]{8}-[0-9]{6}-[0-9]{9}$ ]] && [ -s "$D/backup/$(tail -n 1 "$D/W/dumps").pgdump" ] ||
    fail "server-update's dump is not pre-second-factor-<date>-<time>-<ns>: $(tail -n 1 "$D/W/dumps")"
# The same release again after server-back: no checkout, its dump fails before any row goes back.
drill server-back >/dev/null || fail "server-back before a failed dump of the same release: $(out)"
: >"$D/log"
if update STUB_CHECK_FAILS=1 "$NEW"; then fail "server-update of the same release went on after a failed dump check: $(out)"; fi
ends_with "STOP: server-update did not finish (above): the old server runs on and no dump is listed; fix the cause, then server-update $NEW again" &&
    [ "$(cat "$D/rows")" = "$(rows_of older)" ] && ! logged 'worktree add|docker build' || fail "server-update of the same release with a failed dump: $(out)"
update "$NEW" || fail "server-update of the same release after a failed dump: $(out)"
pass "server-update lists no dump whose check failed and changes nothing then (before the swap); the same release again dumps before it puts a row back"

# The tag names another build when it is set: qa-server is not started.
window_setup
if update STUB_PUSHED_AGAIN="$NEW_SERVER" "$NEW"; then fail "server-update started a server whose tag was pushed again: $(out)"; fi
ends_with "STOP: $NEW_SERVER is now image 'sha256:rebuilt', not '$(id_of "$NEW_SERVER")' that this step pulled: the tag was pushed again; qa-server is not started, the old server runs on: server-update $NEW again once the tag names that build, or server-back" ||
    fail "server-update with the tag pushed again did not say so, and nothing after: $(out)"
[ "$(container qa-server)" = "$(id_of "$OLD_SERVER")" ] && ! logged 'up -d' && grep -qx QA_SERVER_IMAGE_TAG=9c8d7e6f "$R/.env" ||
    fail "server-update started qa-server or set its tag although the tag was pushed again"
# Once the tag names the build again, server-update of the release finishes from there.
echo "$(id_of "$NEW_SERVER")" >"$D/registry/$(key "$NEW_SERVER")"
update "$NEW" || fail "server-update after the tag names the build again: $(out)"
window_setup
if update STUB_SERVER_LOG='Listening on http://[::]:80' "$NEW"; then fail "server-update passed a server without its start lines: $(out)"; fi
ends_with "STOP: the new server logs 'no line about its trusted proxies', not '$PROXIES_OK': fix reverseProxy.trustedProxies in turing's config.yml; server-back" ||
    fail "server-update with a server without its start lines did not stop with the way out: $(out)"
pass "server-update runs the checks of day step 4 on the new server, with server-back as the way out"

# --- server-back --------------------------------------------------------------------------------
updated() { # the second factor's release runs after a server-update
    window_setup
    update "$NEW" >/dev/null || fail "server-update before server-back: $(out)"
    : >"$D/log"
}
back_parked_are() { # every version the old release lacks has its row parked, and only those
    local version
    for version in $(seq 3 "$LAST"); do
        [ "$(cat "$(parked_file "$version")" 2>/dev/null)" = "$(row_of release "$version")" ] || fail "server-back did not park the row of migration $version"
    done
    [ ! -e "$(parked_file 2)" ] || fail "server-back parked migration 2's row, which the old release has"
    [ "$(cat "$D/rows")" = "$(rows_of older)" ] || fail "server-back left other rows than the old release's: $(cat "$D/rows")"
}
updated
drill server-back || fail "server-back: $(out)"
ends_with "OLD SERVER 9c8d7e6f LISTENING: NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS" || fail "server-back did not end on its line: $(out)"
back_parked_are
grep -qx 'QA_SERVER_IMAGE_TAG=9c8d7e6f' "$R/.env" && [ "$(container qa-server)" = "$(id_of "$OLD_SERVER")" ] || fail "server-back: qa-server does not run the recorded build"
grep -qx 'security notices not mailed, deleted: TotpAdded 2' "$D/out" && grep -qx 'tell the owner: 2 security notices were not mailed' "$D/out" ||
    fail "server-back did not print the notices it deleted: $(out)"
[ "$(grep -c 'DELETE FROM' "$D/log")" = 1 ] && logged "DELETE FROM _sqlx_migrations WHERE version IN \($(seq -s , 3 "$LAST")\); WITH n AS \(DELETE FROM account_notices WHERE mailed_at IS NULL AND kind::text IN \('TotpAdded', 'TotpRemoved', 'SecondFactorsRemoved', 'TotpBlocked'\)" ||
    fail "server-back must park the rows and delete the notices in one statement: $(cat "$D/log")"
copied=$(line_of "COPY \(SELECT \* FROM _sqlx_migrations WHERE version = $LAST\) TO STDOUT")
stopped=$(line_of 'compose -p results stop qa-server')
deleted=$(line_of 'DELETE FROM _sqlx_migrations')
started=$(line_of 'compose -p results up -d --no-deps qa-server')
[ -n "$copied" ] && [ -n "$stopped" ] && [ -n "$deleted" ] && [ -n "$started" ] && [ "$copied" -lt "$stopped" ] && [ "$stopped" -lt "$deleted" ] && [ "$deleted" -lt "$started" ] ||
    fail "server-back must copy the rows while the server runs, then stop it, park and delete, then start the old build: $(cat "$D/log")"
if logged 'COPY \(SELECT \* FROM _sqlx_migrations WHERE version = 2\)'; then fail "server-back copied migration 2's row, which the old release has"; fi
: >"$D/log"
drill server-back || fail "server-back again: $(out)"
for version in $(seq 3 "$LAST"); do grep -qx "migration $version is parked already ($(parked_file "$version"))" "$D/out" || fail "a second server-back did not say migration $version is parked: $(out)"; done
grep -qx 'no migration the build to go back to lacks is in _sqlx_migrations: nothing to park' "$D/out" && grep -qx 'tell the owner: 0 security notices were not mailed' "$D/out" ||
    fail "a second server-back did not say there is nothing to park, or did not delete the notices: $(out)"
if grep -q 'migration 2 is parked already' "$D/out"; then fail "server-back called migration 2 parked"; fi
back_parked_are
pass "server-back: the rows of the migrations the recorded build lacks copied while the server runs, parked and the unmailed notices of the second factor deleted in one statement once it stops, the recorded build started; twice"

back_refused() { # <what> <STOP regex> [NAME=value…]
    local what=$1 regex=$2
    shift 2
    snapshot
    refused "server-back $what" "$regex" "$@" server-back
    unchanged "server-back $what"
}
updated
echo sha256:rebuilt >"$D/registry/$(key "$OLD_SERVER")"
rm "$D/images/$(key "$OLD_SERVER")"
back_refused "with the recorded tag pushed again" "^STOP: $OLD_SERVER is image 'sha256:rebuilt', not '$(id_of "$OLD_SERVER")' that server-update recorded\. .*docker tag .*; nothing was changed\$"
updated
rm "$D/W/pre-second-factor/migrations"
back_refused "without the recorded migrations" "^STOP: $D/W/pre-second-factor has no migrations: server-update did not record the way back; nothing was changed\$"
window_setup
back_refused "before any server-update" "^STOP: $D/W/pre-second-factor has no server-tag"
updated
touch "$D/W/abandoned"
back_refused "after an abandon" '^STOP: the own login was abandoned'
updated
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=1a2b3c4d/' "$R/.env"
back_refused "while the server from before the own login runs" "^STOP: qa-server runs tag '1a2b3c4d': not the release $D/W/sha names, not 9c8d7e6f that server-update recorded, not the release $D/W/previous names"
updated
back_refused "on a copy that is no row" "^STOP: the copy of migration $LAST's row .* is not one line; nothing was changed\$" STUB_COPY=
pass "server-back refuses with nothing changed: the recorded tag names another build, no record, after an abandon, from the server before the own login, on a copy that is no row"

# After server-back: the same release again (its parked row goes back), and a fixed release.
updated
drill server-back >/dev/null || fail "server-back before the second server-update: $(out)"
: >"$D/log"
update "$NEW" || fail "server-update after server-back: $(out)"
for version in $(seq 3 "$LAST"); do grep -qx "migration $version: parked row put back" "$D/out" || fail "server-update after server-back did not put migration $version back: $(out)"; done
[ "$(cat "$D/rows")" = "$(rows_of release)" ] && grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" || fail "server-update after server-back did not start the release on its rows"
if logged 'worktree add|docker build'; then fail "server-update of the same release after server-back checked out again"; fi
[ "$(cat "$D/W/pre-second-factor/server-tag")" = 9c8d7e6f ] || fail "server-update after server-back changed the record"
put_back=$(line_of 'COPY _sqlx_migrations FROM STDIN')
dumped=$(line_of 'exec -i qa-pg sh -s -- /backup/')
started=$(line_of 'compose -p results up -d --no-deps qa-server')
[ "$dumped" -lt "$put_back" ] && [ "$put_back" -lt "$started" ] || fail "server-update must dump before it puts a row back, and put it back before the start: $(cat "$D/log")"
drill server-back >/dev/null || fail "server-back before the fixed release: $(out)"
update 6d5c4b3a newer || fail "server-update to a fixed release after server-back: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] && [ "$(cat "$D/W/sha")" = 6d5c4b3a ] && [ -s "$(aside_of "$NEW")/sha" ] || fail "server-update to a fixed release did not set aside the release that went back, or start the fixed one on every row"
grep -qx "migration $NEXT is neither applied nor parked: the new server applies it at its start" "$D/out" || fail "server-update did not leave the fixed release's new migration to its server: $(out)"
pass "after server-back, server-update of the same release puts its parked row back after the dump; a fixed release sets the one that went back aside"

# From the second factor's release a fix release goes straight on: the record stays the way back
# to the build from before the second factor, and server-back from the fix lands there, with the
# rows of every migration after that build's parked.
updated
record_before=$(cat "$D/W/pre-second-factor/"*)
update 6d5c4b3a newer || fail "server-update from the second factor's release to a fix: $(out)"
[ "$(cat "$D/W/pre-second-factor/"*)" = "$record_before" ] || fail "server-update to a fix release changed the record"
[ "$(cat "$D/rows")" = "$(rows_of newer)" ] && [ "$(cat "$D/W/sha")" = 6d5c4b3a ] && [ "$(container qa-server)" = "$(id_of ghcr.io/firstdorsal/queer-augsburg-server:6d5c4b3a)" ] ||
    fail "server-update to a fix release did not start it on its rows"
if logged 'compose -p results stop|OLD SERVER'; then fail "server-update to a fix release went back on the way"; fi
: >"$D/log"
drill server-back || fail "server-back from the fix release: $(out)"
ends_with "OLD SERVER 9c8d7e6f LISTENING: NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS" && [ "$(cat "$D/rows")" = "$(rows_of older)" ] &&
    [ "$(cat "$(parked_file "$NEXT")")" = "$(row_of newer "$NEXT")" ] && [ "$(cat "$(parked_file 3)")" = "$(row_of newer 3)" ] ||
    fail "server-back from the fix release did not land on the recorded build with every later row parked: $(out)"
pass "from the second factor's release a fix release goes straight on with the record unchanged, and server-back from it lands on the recorded build"

# server-back, back1, forward-again, day step 4: back to the server from before the own login
# and forward with the second factor's release checked out.
updated
drill server-back >/dev/null || fail "server-back before going back: $(out)"
drill back1-old-server || fail "going back after server-back: $(out)"
for version in $(seq 3 "$LAST"); do grep -qx "migration $version is parked already ($(parked_file "$version"))" "$D/out" || fail "going back after server-back did not find migration $version parked: $(out)"; done
grep -qx "migration 2: row parked in $(parked_file 2)" "$D/out" && [ ! -s "$D/rows" ] || fail "going back after server-back did not park migration 2's row beside the others: $(out)"
drill forward-again || fail "forward again after server-back: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] && ends_with 'FORWARD READY: day step 2 next' || fail "forward again with the second factor's release did not put every row back: $(cat "$D/rows")"
drill day4-server || fail "day step 4 with the second factor's release: $(out)"
[ "$(container qa-server)" = "$(id_of "$NEW_SERVER")" ] || fail "day step 4 after forward again did not start the second factor's release"
pass "server-back, going back, forward again and day step 4: every row parked beside the others, put back, the second factor's release started"

# --- Where the steps belong ---------------------------------------------------------------------
# Day step 4 after server-back: the build from before the second factor runs, not the tag of day
# step 1; the release's server would start without its parked row. Nothing changes.
updated
drill server-back >/dev/null || fail "server-back before day step 4: $(out)"
snapshot
refused "day step 4 after server-back" "^STOP: QA_SERVER_IMAGE_TAG is '9c8d7e6f', not '1a2b3c4d' that day step 1 noted from before the own login: .*; nothing was changed\$" day4-server
unchanged "day step 4 after server-back"
# After an abandon, day steps 2 to 4, O1 and the set aside refuse before anything.
for step in day2-dump day3-import day4-server o1-checkout new-release-set-aside; do
    drill_setup
    old_tag_runs
    touch "$D/W/abandoned"
    if [ "$step" = o1-checkout ]; then rm "$D/W/src" "$D/W/sha"; fi
    snapshot
    # shellcheck disable=SC2046 # O1 takes the sha
    refused "$step after an abandon" '^STOP: the own login was abandoned' "$step" $([ "$step" != o1-checkout ] || echo 9c8d7e6f)
    unchanged "$step after an abandon"
done
# Day step 2 asks for terse logging before the API goes down: the import that follows brings the
# second factor's migration.
for verbosity in STUB_VERBOSITY=default 'STUB_ROLE_SETTINGS=role qa_app, database all' STUB_FILE_VERBOSITY=verbose; do
    drill_setup
    old_tag_runs
    snapshot
    refused "day step 2 while qa-pg does not log tersely ($verbosity)" "^STOP: qa-pg('s log_error_verbosity is 'default' for qa_app| has a setting of log_error_verbosity of its own for role qa_app, database all|'s configuration files set log_error_verbosity to 'verbose').*; nothing was changed\$" "$verbosity" day2-dump
    unchanged "day step 2 while qa-pg does not log tersely ($verbosity)"
done
window_setup
update_refused "while a role or the database sets log_error_verbosity" "^STOP: qa-pg has a setting of log_error_verbosity of its own for role all, database queer-augsburg" 'STUB_ROLE_SETTINGS=role all, database queer-augsburg' "$NEW"
pass "day step 4 refuses after server-back; day steps 2 to 4, O1 and the set aside refuse after an abandon; day step 2 and server-update refuse while qa-pg does not log tersely, also by a role's or the database's setting"

# server-back stopped after it stopped qa-server, and after it set the recorded tag: each STOP
# ends with its way out. Without start lines, server-update of the release brings it back.
updated
if drill STUB_PARK_FAILS=1 server-back; then fail "server-back went on although its transaction failed: $(out)"; fi
ends_with "STOP: server-back did not finish (above) and qa-server is stopped: run server-back again; while _sqlx_migrations still has the rows (the parking is one transaction), the release starts again with docker compose -p results up -d --no-deps qa-server" ||
    fail "server-back with a failed transaction did not name its way out: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] && grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" || fail "server-back with a failed transaction parked a row or set the tag"
drill server-back >/dev/null || fail "server-back again after a failed transaction: $(out)"
updated
if drill STUB_SERVER_LOG='auth: trusted proxies: none' server-back; then fail "server-back passed an old server that never listens: $(out)"; fi
ends_with "STOP: the old server does not listen within 60 s (docker logs qa-server): docker logs qa-server; server-update $NEW brings the release back and puts its parked rows back" ||
    fail "server-back whose old server does not listen did not name its way out: $(out)"
update "$NEW" || fail "server-update after a server-back whose old server did not listen: $(out)"
[ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "server-update after a failed server-back did not put the rows back"
# server-back names each security notice it deletes by user id and kind.
updated
drill server-back >/dev/null || fail "server-back: $(out)"
grep -qx 'security notice not mailed, deleted: user u-1, TotpAdded' "$D/out" && grep -qx 'security notice not mailed, deleted: user u-2, TotpAdded' "$D/out" ||
    fail "server-back did not name each notice it deleted: $(out)"
pass "server-back: a failed transaction and an old server that does not listen end with their way out, and server-update brings the release back; each deleted notice by user id and kind"

# The board's removal after the cleanup ($W is gone, the window closed) and on a release that
# came by "Forward with a new release commit" and the day steps (no record of server-update).
cleanup_setup
drill "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" after-window-cleanup "$ARCHIVE" >/dev/null || fail "cleanup before login support: $(out)"
[ ! -e "$D/W" ] && [ -s "$D/window-closed" ] || fail "the cleanup did not remove $D/W and leave the marker"
drill login-support remove-second-factors u-1 || fail "remove-second-factors after the cleanup: $(out)"
drill login-support change-login-email u-1 neu@example.org --remove-second-factors || fail "change-login-email --remove-second-factors after the cleanup: $(out)"
window_setup
drill back1-old-server >/dev/null || fail "going back before a new release: $(out)"
drill new-release-set-aside >/dev/null || fail "set aside before a new release: $(out)"
ln -sfn "$work/release" "$D/trees/$NEW"
STUB_SHA=$NEW drill o1-checkout "$NEW" >/dev/null || fail "O1 of the second factor's release: $(out)"
drill forward-again >/dev/null || fail "forward again with the second factor's release: $(out)"
applied release
drill day4-server >/dev/null || fail "day step 4 of the second factor's release: $(out)"
[ ! -e "$D/W/pre-second-factor" ] || fail "the day steps wrote a record of server-update"
drill login-support remove-second-factors u-1 || fail "remove-second-factors on a release that came by the day steps: $(out)"
pass "the board's removal works after the cleanup and on a release brought by the day steps without a record"

# The stand-in server migrates as sqlx does: an applied migration its release does not have, or
# one whose checksum is not its file's, and it does not listen.
window_setup
applied release
stand_in_start() { (cd "$R" && env STUB_LOG="$D/log" STUB_ROWS="$D/rows" STUB_IMAGES="$D/images" STUB_REGISTRY="$D/registry" STUB_TREES="$D/trees" \
    "$work/bin/docker" compose -p results up -d --no-deps qa-server && env STUB_IMAGES="$D/images" STUB_LOG="$D/log" "$work/bin/docker" logs qa-server); }
[ "$(stand_in_start | tail -n 1)" = "    migration $LAST was previously applied but is missing in the resolved migrations" ] || fail "the stand-in server started on a migration its release does not have"
applied older
row_of older 2 | sed 's/\\\\x[0-9a-f]*/\\\\x00/' >"$D/rows"
[ "$(stand_in_start | tail -n 1)" = "    migration 2 was previously applied but has been modified" ] || fail "the stand-in server started on a migration with another checksum"
applied older
grep -q '^Listening on ' <<<"$(stand_in_start)" || fail "the stand-in server did not start on its own migrations"
pass "the stand-in server refuses a database as sqlx does (an unknown migration, another checksum)"

# --- After the second review ---------------------------------------------------------------------
# A fix release after the second factor's (record 9c8d7e6f, the second factor's release runs):
# a stop before the swap changes nothing, one in the swap or while a row goes back leaves the
# release set aside running, $W/previous naming it; server-update of the fix finishes from each,
# and server-back works from there too.
FIX=6d5c4b3a
updated
snapshot
if update STUB_CHECK_FAILS=1 "$FIX" newer; then fail "server-update to a fix went on after a failed dump check: $(out)"; fi
unchanged "server-update to a fix with a failed dump check" checked-out
update "$FIX" newer >/dev/null || fail "server-update to the fix after a failed dump check: $(out)"
ends_with "SERVER UPDATED TO $FIX ($(id_of "ghcr.io/firstdorsal/queer-augsburg-server:$FIX")): web-update $FIX AND day9-upload NEXT" && [ ! -e "$D/W/previous" ] ||
    fail "server-update to the fix after a failed dump check did not finish: $(out)"
updated
if update STUB_WORKTREE_REMOVE_FAILS=1 "$FIX" newer; then fail "server-update to a fix went on although the old worktree stayed: $(out)"; fi
[ "$(head -n 2 "$D/W/previous")" = "$(printf 'sha %s\nserver %s' "$NEW" "$(id_of "$NEW_SERVER")")" ] && [[ $(sed -n 3p "$D/W/previous") =~ ^aside\ $D/W/release-$NEW-[0-9]{8}T[0-9]{15}Z$ ]] ||
    fail "the swap did not name the release it sets aside and its directory in previous: $(cat "$D/W/previous")"
# The commands the STOP names, as the operator runs them.
rm "$D/W/src"
mv "$D/W/src.new" "$D/W/src"
mv "$D/W/staged.new" "$D/W/staged"
mv "$D/W/release-images.new" "$D/W/release-images"
mv "$D/W/sha.new" "$D/W/sha"
update "$FIX" newer >/dev/null || fail "server-update to the fix after the swap was finished by hand: $(out)"
ends_with "SERVER UPDATED TO $FIX ($(id_of "ghcr.io/firstdorsal/queer-augsburg-server:$FIX")): web-update $FIX AND day9-upload NEXT" && [ ! -e "$D/W/previous" ] &&
    [ "$(cat "$D/rows")" = "$(rows_of newer)" ] || fail "server-update to the fix after the swap by hand did not finish: $(out)"
for then in update back; do
    updated
    park newer "$NEXT"
    if update STUB_RESTORE_FAILS_AT=1 "$FIX" newer; then fail "server-update to a fix went on although a row could not be put back: $(out)"; fi
    ends_with "STOP: server-update did not finish (above), the old server runs on: server-update $FIX again, or server-back" ||
        fail "server-update to a fix whose row could not be put back did not name its way out: $(out)"
    [ "$(container qa-server)" = "$(id_of "$NEW_SERVER")" ] && grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" && [ "$(cat "$D/W/sha")" = "$FIX" ] ||
        fail "server-update to a fix whose row could not be put back left another state"
    : >"$D/log"
    if [ "$then" = update ]; then
        update "$FIX" newer >/dev/null || fail "server-update to the fix again after a row could not be put back: $(out)"
        ends_with "SERVER UPDATED TO $FIX ($(id_of "ghcr.io/firstdorsal/queer-augsburg-server:$FIX")): web-update $FIX AND day9-upload NEXT" && ! logged 'worktree add' ||
            fail "server-update to the fix again did not finish on the checkout it has: $(out)"
    else
        drill server-back || fail "server-back between the swap and the start: $(out)"
        ends_with "OLD SERVER 9c8d7e6f LISTENING: NO SECOND FACTOR IS ASKED FOR, TELL THE MEMBERS" && [ "$(cat "$D/rows")" = "$(rows_of older)" ] && [ ! -e "$D/W/previous" ] ||
            fail "server-back between the swap and the start did not land on the recorded build: $(out)"
    fi
done
pass "a fix release: a failed dump changes nothing; after a stop in the swap (finished by hand) or while a row goes back, server-update of the fix finishes, and server-back works from there"

# Every applied migration must be the release's file, as the server checks it at its start.
updated
changed_tree newer
echo "-- changed" >>"$(migration_file changed "$LAST")"
update_refused "of a release whose applied migration is another file" "^STOP: the release's $(basename "$(migration_file changed "$LAST")") is not the file migration $LAST ran from \(its checksum in _sqlx_migrations differs\): a migration never changes after it ran in production; nothing was changed\$" "$FIX" changed
pass "server-update refuses a release whose applied migration's file changed, before anything changes"

# The board's removal after the release of "After the window" (a migration beyond the release
# checked out), before the cleanup and without server-update: both commands pass.
second_factor_runs
applied newer
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=5e6f7a8b/' "$R/.env"
id_of ghcr.io/firstdorsal/queer-augsburg-server:5e6f7a8b >"$D/images/container-qa-server"
drill login-support remove-second-factors u-1 || fail "remove-second-factors after the release of After the window: $(out)"
drill login-support change-login-email u-1 neu@example.org --remove-second-factors || fail "change-login-email --remove-second-factors after the release of After the window: $(out)"
# Two migrations that add the board's notice: no guess which one.
second_factor_runs
changed_tree release
cp "$(migration_file release "$SF")" "$work/changed/server/migrations-sql/$(printf '%04d' "$NEXT")_again.sql"
checked_out changed
refused "remove-second-factors with two migrations that add the notice" "^STOP: more than one migration in $D/W/src/server/migrations-sql adds the board's notice: .*; nothing was changed\$" login-support remove-second-factors u-1
pass "the board's removal passes after the release of After the window without server-update, and refuses when two migrations add the notice"

# server-back to a record whose build has the second factor's migration: nothing it cannot read,
# so no notice goes, and the success line says nothing of a missing second factor.
updated
printf '%s\n' 1 $(seq 2 "$LAST") >"$D/W/pre-second-factor/migrations"
ln -sfn "$work/release" "$D/trees/9c8d7e6f"
applied newer
checked_out newer
: >"$D/log"
drill server-back || fail "server-back to a build with the second factor: $(out)"
ends_with "OLD SERVER 9c8d7e6f LISTENING" && ! logged 'DELETE FROM account_notices' ||
    fail "server-back to a build with the second factor deleted notices or told of a missing second factor: $(out)"
pass "server-back to a recorded build that has the second factor deletes no notice and says nothing of a missing second factor"

# A parked row goes back only into the database it was parked from.
for step in forward-again update; do
    if [ "$step" = forward-again ]; then drill_setup; old_tag_runs; park release; else updated; drill server-back >/dev/null; fi
    snapshot
    if [ "$step" = forward-again ]; then
        refused "forward again into another database" "^STOP: $D/W/sqlx-0002.database does not name this database \(OID 99999\): .*echo 99999 >$D/W/sqlx-0002.database.*; nothing was changed\$" STUB_DB_OID=99999 forward-again
    else
        refused "server-update into another database" "^STOP: $D/W/sqlx-0003.database does not name this database \(OID 99999\)" STUB_DB_OID=99999 STUB_SHA="$NEW" STUB_RELEASE="$work/release" server-update "$NEW"
    fi
    unchanged "$step into another database"
done
drill_setup
old_tag_runs
park release
rm "$D/W/sqlx-0002.database"
refused "forward again with a row parked before rows recorded their database" "^STOP: $D/W/sqlx-0002.database does not name this database" forward-again
pass "forward again and server-update put a parked row back only into the database it was parked from"

# The undo of a failed checkout cannot remove it: the STOP names what is left.
window_setup
if update STUB_RENDER_FAILS=1 STUB_FORCED_REMOVE_FAILS=1 "$NEW"; then fail "server-update went on after its render failed: $(out)"; fi
ends_with "STOP: server-update did not finish (above), and what it made could not all be removed: rm -r $D/W/staged.new; git -C $D/repo worktree remove --force $D/W/src.new; then this again; nothing else was changed" ||
    ends_with "STOP: server-update did not finish (above), and what it made could not all be removed: git -C $D/repo worktree remove --force $D/W/src.new; then this again; nothing else was changed" ||
    fail "server-update whose undo failed did not name what is left: $(out)"
pass "server-update's undo names what it could not remove"

# --- After the third review ----------------------------------------------------------------------
# finish_swap <output>: the commands a STOP in server-update's swap names, run as the operator
# runs them.
finish_swap() {
    local cmds
    cmds=$(sed -n 's/^STOP: server-update stopped while it put release .* in place of .* (above); the old server runs on\. What is left: \(.*\)\. Then server-update [0-9a-f]* again$/\1/p' "$1")
    [ -n "$cmds" ] || fail "server-update's swap named no commands: $(out)"
    env PATH="$work/bin:$PATH" STUB_LOG="$D/log" OWN_AUTH_W="$D/W" bash -c "set -e; $cmds" || fail "the commands of the swap's STOP failed: $cmds"
}
updated_line() { ends_with "SERVER UPDATED TO $1 ($(id_of "ghcr.io/firstdorsal/queer-augsburg-server:$1")): web-update $1 AND day9-upload NEXT"; } # <sha>

# After server-back, the same release again pulls its image before a row goes back: the tag
# pushed again stops it with the table as the recorded build has it, and the next run finishes.
updated
drill server-back >/dev/null || fail "server-back before the tag is pushed again: $(out)"
if update STUB_PUSHED_AGAIN="$NEW_SERVER" "$NEW"; then fail "server-update after server-back started a server whose tag was pushed again: $(out)"; fi
grep -q "^STOP: $NEW_SERVER is now image 'sha256:rebuilt'" "$D/out" && [ "$(cat "$D/rows")" = "$(rows_of older)" ] && ! logged 'COPY _sqlx_migrations FROM' ||
    fail "server-update after server-back with the tag pushed again put a row back: $(out)"
id_of "$NEW_SERVER" >"$D/registry/$(key "$NEW_SERVER")"
update "$NEW" >/dev/null || fail "server-update after server-back once the tag names the build again: $(out)"
updated_line "$NEW" && [ "$(cat "$D/rows")" = "$(rows_of release)" ] || fail "server-update after server-back and a pushed tag did not finish: $(out)"
# Two rows parked: the first goes back, the second cannot, and the recorded build runs on with
# the first row in the table. The next run counts it as put back (its parked file is the row)
# and finishes.
updated
update "$FIX" newer >/dev/null || fail "server-update to the fix before server-back: $(out)"
drill server-back >/dev/null || fail "server-back from the fix: $(out)"
[ -s "$(parked_file 3)" ] && [ -s "$(parked_file "$NEXT")" ] || fail "server-back from the fix did not park two rows"
: >"$D/log"
if update STUB_RESTORE_FAILS_AT=2 "$FIX" newer; then fail "server-update went on although its second row could not be put back: $(out)"; fi
ends_with "STOP: server-update did not finish (above), the old server runs on: server-update $FIX again, or server-back" &&
    [ "$(cat "$D/rows")" = "$(rows_of older; row_of newer 3)" ] || fail "server-update whose second row could not be put back left another state: $(out) $(cat "$D/rows")"
update "$FIX" newer >/dev/null || fail "server-update after one of two rows went back was refused: $(out)"
updated_line "$FIX" && grep -qx "migration 3 is applied already" "$D/out" && grep -qx "migration $NEXT: parked row put back" "$D/out" &&
    [ "$(cat "$D/rows")" = "$(rows_of newer)" ] || fail "server-update after one of two rows went back did not finish: $(out)"
pass "after server-back, server-update pulls before it puts a row back, and a run that put one of two rows back is finished by the next"

# The worktree move fails after the old worktree is removed: server-back refuses with nothing
# changed (no release checked out), and the commands the STOP names finish the swap.
updated
if update STUB_WORKTREE_MOVE_FAILS=1 "$FIX" newer; then fail "server-update went on although the worktree move failed: $(out)"; fi
ends_with "STOP: server-update stopped while it put release $FIX in place of $NEW (above); the old server runs on. What is left: git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha. Then server-update $FIX again" ||
    fail "server-update whose worktree move failed did not name what is left: $(out)"
[ ! -e "$D/W/src" ] || fail "the stand-in left the old worktree"
cp "$D/out" "$work/swap-out"
snapshot
refused "server-back without a release checked out" "^STOP: server-back waits for a server-update that stopped in its swap \(a server-update stopped in its swap; what is left: git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha, then server-update $FIX again\); then this again; nothing was changed\$" server-back
unchanged "server-back without a release checked out"
finish_swap "$work/swap-out"
update "$FIX" newer >/dev/null || fail "server-update after the swap's commands: $(out)"
updated_line "$FIX" || fail "server-update after the swap's commands did not finish: $(out)"
# The directory to set aside into cannot be made: the STOP names a new one and every move.
window_setup
BLOCKED=$D/W/release-9c8d7e6f-20261205T120000000000000Z
touch "$BLOCKED"
if update STUB_ASIDE_TIME=20261205T120000000000000Z "$NEW"; then fail "server-update went on although it could not set the old release aside: $(out)"; fi
aside=$(sed -n 's/.*What is left: mkdir \([^;]*\);.*/\1/p' "$D/out")
[[ $aside =~ ^$D/W/release-9c8d7e6f-[0-9]{8}T[0-9]{15}Z$ ]] && [ "$aside" != "$BLOCKED" ] || fail "server-update named no new directory to set aside into: $(out)"
ends_with "STOP: server-update stopped while it put release $NEW in place of 9c8d7e6f (above); the old server runs on. What is left: mkdir $aside; mv $D/W/staged $aside/; mv $D/W/sha $aside/; mv $D/W/release-images $aside/; git -C $D/repo worktree remove $D/W/src; git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha. Then server-update $NEW again" ||
    fail "server-update that could not make the directory did not name every command: $(out)"
cp "$D/out" "$work/swap-out"
refused "server-update of the release after a half swap with the old sha in place" "^STOP: a server-update stopped in its swap \(a server-update stopped in its swap; what is left: mkdir $D/W/release-9c8d7e6f-" STUB_SHA="$NEW" STUB_RELEASE="$work/release" server-update "$NEW"
finish_swap "$work/swap-out"
update "$NEW" >/dev/null || fail "server-update after the set aside by hand: $(out)"
updated_line "$NEW" && [ "$(cat "$aside/sha")" = 9c8d7e6f ] || fail "server-update after the set aside by hand did not finish: $(out)"
# A move of the new release's records fails: the old ones went aside already, the new ones in
# place stay where they are.
for target in release-images sha; do
    window_setup
    if update STUB_MV_FAILS_ON="$D/W/$target" "$NEW"; then fail "server-update went on although the move to $target failed: $(out)"; fi
    case "$target" in
        release-images) left="mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha" ;;
        sha) left="mv $D/W/sha.new $D/W/sha" ;;
    esac
    ends_with "STOP: server-update stopped while it put release $NEW in place of 9c8d7e6f (above); the old server runs on. What is left: $left. Then server-update $NEW again" ||
        fail "server-update whose move to $target failed did not name only what is left: $(out)"
    finish_swap "$D/out"
    update "$NEW" >/dev/null || fail "server-update after the move to $target by hand: $(out)"
    updated_line "$NEW" || fail "server-update after the move to $target by hand did not finish: $(out)"
done
pass "a STOP in the swap names only the commands still needed, also the moves into the directory set aside, and they finish it; server-back refuses while no release is checked out"

# server-back after a stop of the first server-update between its swap and the start: the
# second factor's migration never ran, so no notice goes and nothing is said of a second factor.
window_setup
if update STUB_PUSHED_AGAIN="$NEW_SERVER" "$NEW"; then fail "server-update started a server whose tag was pushed again: $(out)"; fi
: >"$D/log"
drill server-back || fail "server-back before the second factor ever ran: $(out)"
ends_with "OLD SERVER 9c8d7e6f LISTENING" && ! logged 'DELETE FROM account_notices' ||
    fail "server-back before the second factor ever ran deleted notices or told of a missing second factor: $(out)"
pass "server-back warns of the missing second factor and deletes the notices only where its migration ran"

# server-back records the database it parks a row from, also over an older record; and it reads
# the OID while qa-server still runs.
updated
drill server-back >/dev/null || fail "server-back before the second park: $(out)"
update "$NEW" >/dev/null || fail "server-update between the parks: $(out)"
SF_DATABASE=$(printf '%s/W/sqlx-%04d.database' "$D" "$SF")
echo 99999 >"$SF_DATABASE"
drill server-back >/dev/null || fail "server-back over an older record of the database: $(out)"
[ "$(cat "$SF_DATABASE")" = 16384 ] || fail "server-back did not record the database it parked from: $(cat "$SF_DATABASE")"
updated
snapshot
refused "server-back that cannot read the database's OID" "^STOP: cannot read the database's OID; nothing was changed\$" STUB_DB_OID_FAILS=1 server-back
unchanged "server-back that cannot read the database's OID"
pass "server-back records the database of every row it parks, over an older record, and reads it before qa-server stops"

# A failure in the record writes, after the dump is listed: the STOP names the dump and the
# record files there are, and the next run finishes.
window_setup
mkdir -p "$D/W/pre-second-factor/server-image.new"
if update "$NEW"; then fail "server-update went on although its record could not be written: $(out)"; fi
ends_with "STOP: server-update did not finish (above); its checkout and rendered files are removed again, the import image qa-migrate:$NEW it built stays (the next run builds it again); its dump $(tail -n 1 "$D/W/dumps") is listed in $D/W/dumps (day9-upload uploads it), and $D/W/pre-second-factor holds server-tag (the next run writes what is missing), nothing else was changed" ||
    fail "server-update whose record could not be written did not name the dump and the record: $(out)"
rmdir "$D/W/pre-second-factor/server-image.new"
update "$NEW" >/dev/null || fail "server-update after its record could not be written: $(out)"
updated_line "$NEW" && [ "$(cat "$D/W/pre-second-factor/server-image")" = "$(id_of "$OLD_SERVER")" ] || fail "server-update after its record could not be written did not finish: $(out)"
pass "a failure after the dump names the listed dump, the record files there are and the import image that stays"

# --- After the fourth review ---------------------------------------------------------------------
# A failed write of the swap's new records, in the record phase: the STOP names them.
window_setup
mkdir "$D/W/sha.new"
if update "$NEW"; then fail "server-update went on although sha.new could not be written: $(out)"; fi
ends_with "STOP: server-update did not finish (above); its checkout and rendered files are removed again, the import image qa-migrate:$NEW it built stays (the next run builds it again); its dump $(tail -n 1 "$D/W/dumps") is listed in $D/W/dumps (day9-upload uploads it), and $D/W/pre-second-factor holds migrations server-image server-tag (the next run writes what is missing); $D/W holds previous.new release-images.new sha.new, which the next run writes again, nothing else was changed" ||
    fail "server-update whose sha.new could not be written did not name the new records: $(out)"
rmdir "$D/W/sha.new"
update "$NEW" >/dev/null || fail "server-update after sha.new could not be written: $(out)"
updated_line "$NEW" || fail "server-update after sha.new could not be written did not finish: $(out)"
pass "a failed write of the swap's new records names them"

# The counts after the update cannot be read: the STOP says the update is done.
window_setup
if update STUB_COUNT_FAILS=1 "$NEW"; then fail "server-update ended on its line without its counts: $(out)"; fi
ends_with "STOP: the update to $NEW is done, only its counts could not be read (above): web-update $NEW and day9-upload next, which uploads $(tail -n 1 "$D/W/dumps")" &&
    grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" && [ "$(cat "$D/rows")" = "$(rows_of release)" ] ||
    fail "server-update whose counts failed did not say that the update is done: $(out)"
pass "server-update whose counts cannot be read says that the update is done"

# server-back, then server-update to another release with two rows to put back; the second
# cannot go back: the recorded build runs on, and the next run finishes.
FIX2=5c4b3a29
updated
update "$FIX" newer >/dev/null || fail "server-update to the fix before server-back: $(out)"
drill server-back >/dev/null || fail "server-back from the fix: $(out)"
: >"$D/log"
if update STUB_RESTORE_FAILS_AT=2 "$FIX2" newer; then fail "server-update to another release went on although its second row could not be put back: $(out)"; fi
ends_with "STOP: server-update did not finish (above), the old server runs on: server-update $FIX2 again, or server-back" &&
    [ "$(cat "$D/rows")" = "$(rows_of older; row_of newer 3)" ] && grep -qx QA_SERVER_IMAGE_TAG=9c8d7e6f "$R/.env" ||
    fail "server-update to another release whose second row could not be put back left another state: $(out)"
update "$FIX2" newer >/dev/null || fail "server-update to another release after one of two rows went back: $(out)"
updated_line "$FIX2" && [ "$(cat "$D/rows")" = "$(rows_of newer)" ] || fail "server-update to another release after one of two rows went back did not finish: $(out)"
pass "after server-back, server-update to another release that put one of two rows back is finished by the next run"

# --- After the fifth review ----------------------------------------------------------------------
# after-restore and the tags it accepts: the release $W/previous names (a stop of server-update
# between its swap and the start), the release of "After the window" (a tag whose commit's
# migrations extend the release checked out); a half swap and a tag of neither are refused, and
# a restored row the release lacks names the case.
updated
if update STUB_WORKTREE_MOVE_FAILS=1 "$FIX" newer; then fail "server-update went on although the worktree move failed: $(out)"; fi
snapshot
refused "after-restore after a half swap" "^STOP: the restore waits for a server-update that stopped in its swap \(a server-update stopped in its swap; what is left: git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha, then server-update $FIX again\); then this again; nothing was changed\$" after-restore
unchanged "after-restore after a half swap"
refused "server-update of the release after a half swap" "^STOP: no release is checked out in $D/W \(a server-update stopped in its swap; what is left: git -C $D/repo worktree move" STUB_SHA="$FIX" server-update "$FIX"
updated
if update STUB_PUSHED_AGAIN="ghcr.io/firstdorsal/queer-augsburg-server:$FIX" "$FIX" newer; then fail "server-update started a server whose tag was pushed again: $(out)"; fi
grep -qx "QA_SERVER_IMAGE_TAG=$NEW" "$R/.env" && [ "$(cat "$D/W/sha")" = "$FIX" ] || fail "the stop after the swap left another state"
drill STUB_RELEASE="$work/release" STUB_MADE=none after-restore || fail "after-restore under the release \$W/previous names: $(out)"
ends_with "RESTORE FITS $NEW: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore under the release \$W/previous names did not end on its line: $(out)"
updated
applied newer
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=5e6f7a8b/' "$R/.env"
drill STUB_RELEASE="$work/newer" after-restore || fail "after-restore under the release of After the window: $(out)"
ends_with "RESTORE FITS 5e6f7a8b: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore under the release of After the window did not end on its line: $(out)"
snapshot
refused "after-restore under a tag that does not descend from the release" "^STOP: QA_SERVER_IMAGE_TAG is '5e6f7a8b': not the release .*, and not a later release whose migrations extend those of the release checked out" STUB_RELEASE="$work/newer" STUB_NOT_ANCESTOR=1 after-restore
unchanged "after-restore under a tag that does not descend from the release"
snapshot
refused "after-restore under a tag whose migrations do not extend the release" "^STOP: QA_SERVER_IMAGE_TAG is '5e6f7a8b': not the release .*, and not a later release whose migrations extend those of the release checked out" STUB_RELEASE="$work/older" after-restore
unchanged "after-restore under a tag of neither"
sed -i "s/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=$NEW/" "$R/.env"
snapshot
refused "after-restore under the release with a row it lacks" "^STOP: the restored database has the row of migration $NEXT, which the release $NEW does not have: a dump taken while another release with that migration ran \(the release of \"After the window\", or a release set aside\), which goes back only under that release's tag; nothing was changed\$" after-restore
unchanged "after-restore under the release with a row it lacks"
pass "after-restore accepts the release \$W/previous names and the release of After the window, refuses a half swap and a tag of neither, and names a dump of After the window under the release"

# --- After the sixth review ----------------------------------------------------------------------
# The release of "After the window" whose migration file differs from the one a restored row ran
# from: refused (each restored row must be the build's file).
updated
applied newer
sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=5e6f7a8b/' "$R/.env"
changed_tree newer
echo "-- changed" >>"$(migration_file changed 3)"
snapshot
refused "after-restore under a later release whose file of a restored row changed" "^STOP: the release's $(basename "$(migration_file changed 3)") is not the file migration 3 ran from" STUB_RELEASE="$work/changed" after-restore
unchanged "after-restore under a later release whose file of a restored row changed"
# The same under the release $W/sha names: a restored row that is not its file.
updated
row_of release 3 | sed 's/\\\\x[0-9a-f]*/\\\\x'"$(printf 'f%.0s' $(seq 96))"'/' >"$work/row3"
{ rows_of older; cat "$work/row3"; } >"$D/rows"
snapshot
refused "after-restore with a restored row that is not the release's file" "^STOP: the release's $(basename "$(migration_file release 3)") is not the file migration 3 ran from" after-restore
unchanged "after-restore with a restored row that is not the release's file"
pass "after-restore holds every restored row to the build's file, under the release and under the release of After the window"

# A parked row of a migration neither $W/src nor the tag has: its file comes from a release set
# aside, and what the dump holds decides; one that is not that file's row is refused.
updated
park newer "$NEXT"
drill STUB_RELEASE="$work/newer" STUB_MADE=all after-restore || fail "after-restore with a parked row of a release set aside: $(out)"
grep -qx "migration $NEXT: its parked row names this database (OID 16384)" "$D/out" && [ -e "$(parked_file "$NEXT")" ] ||
    fail "after-restore did not keep the parked row of a release set aside whose tables are there: $(out)"
drill STUB_RELEASE="$work/newer" STUB_MADE=none after-restore || fail "after-restore with a parked row of a release set aside, its tables not there: $(out)"
[ ! -e "$(parked_file "$NEXT")" ] && compgen -G "$D/W/not-restored-*/$(basename "$(parked_file "$NEXT")")" >/dev/null ||
    fail "after-restore did not move away the parked row of a release set aside whose tables are not there: $(out)"
updated
park newer "$NEXT"
changed_tree newer
echo "-- changed" >>"$(migration_file changed "$NEXT")"
snapshot
refused "after-restore with a parked row that is not its release's file" "^STOP: $(parked_file "$NEXT") is not the row of migration $NEXT of the release set aside \(9c8d7e6f\)" STUB_RELEASE="$work/changed" after-restore
unchanged "after-restore with a parked row that is not its release's file"
pass "after-restore finds the file of a parked row through the releases set aside, decides by what the dump holds, and refuses a row that is not that file's"

# What a later migration of the release drops does not count as made by the one before it.
updated
changed_tree newer
printf 'DROP TABLE webauthn_ceremonies, totp_secrets CASCADE;\n' >"$(migration_file changed "$NEXT")"
checked_out changed
applied older
park release 3
: >"$D/log"
drill STUB_MADE=none after-restore || fail "after-restore with a later migration that drops a table: $(out)"
grep -q "FROM (VALUES .*('sessions', 'second_factor')" "$D/log" && ! grep -q "('totp_secrets', '')" "$D/log" ||
    fail "after-restore looked for a table a later migration drops: $(grep VALUES "$D/log")"
pass "after-restore does not look for what a later migration of the release drops"

# No QA_SERVER_IMAGE_TAG in results/.env.
updated
sed -i '/^QA_SERVER_IMAGE_TAG=/d' "$R/.env"
snapshot
refused "after-restore without QA_SERVER_IMAGE_TAG" "^STOP: results/.env names no QA_SERVER_IMAGE_TAG" after-restore
unchanged "after-restore without QA_SERVER_IMAGE_TAG"
pass "after-restore refuses without QA_SERVER_IMAGE_TAG"

# --- After the seventh review --------------------------------------------------------------------
# The move of previous.new fails, the first act of the swap: the directory previous.new records is
# made by the commands, not a new one.
window_setup
if update STUB_MV_FAILS_ON="$D/W/previous" "$NEW"; then fail "server-update went on although previous could not be moved: $(out)"; fi
recorded=$(sed -n 's/^aside //p' "$D/W/previous.new")
ends_with "STOP: server-update stopped while it put release $NEW in place of 9c8d7e6f (above); the old server runs on. What is left: mv $D/W/previous.new $D/W/previous; mkdir $recorded; mv $D/W/staged $recorded/; mv $D/W/sha $recorded/; mv $D/W/release-images $recorded/; git -C $D/repo worktree remove $D/W/src; git -C $D/repo worktree move $D/W/src.new $D/W/src; mv $D/W/staged.new $D/W/staged; mv $D/W/release-images.new $D/W/release-images; mv $D/W/sha.new $D/W/sha. Then server-update $NEW again" ||
    fail "server-update whose move of previous failed did not name the directory previous.new records: $(out)"
finish_swap "$D/out"
update "$NEW" >/dev/null || fail "server-update after its move of previous by hand: $(out)"
updated_line "$NEW" || fail "server-update after its move of previous by hand did not finish: $(out)"
# A first update stopped between its swap and the start (previous in place), then an update to
# another release whose write of sha.new failed before its swap (it left previous.new,
# release-images.new and an empty sha.new): no half swap, and server-update of it goes on.
window_setup
if update STUB_PUSHED_AGAIN="$NEW_SERVER" "$NEW"; then fail "server-update started a server whose tag was pushed again: $(out)"; fi
id_of "$NEW_SERVER" >"$D/registry/$(key "$NEW_SERVER")"
printf 'sha %s\nserver %s\naside %s\n' "$NEW" "$(id_of "$NEW_SERVER")" "$D/W/release-$NEW-20261205T120000000000000Z" >"$D/W/previous.new"
printf 'server x\nweb y\n' >"$D/W/release-images.new"
: >"$D/W/sha.new"
drill STUB_MADE=none after-restore || fail "after-restore after a run stopped before its swap: $(out)"
if grep -q 'stopped in its swap' "$D/out"; then fail "after-restore took a run stopped before its swap for a half swap: $(out)"; fi
ends_with "RESTORE FITS 9c8d7e6f: docker compose -p results up -d --no-deps qa-server NEXT" || fail "after-restore after a run stopped before its swap did not fit: $(out)"
update "$FIX" newer >/dev/null || fail "server-update after a run stopped before its swap: $(out)"
updated_line "$FIX" || fail "server-update after a run stopped before its swap did not finish: $(out)"
pass "the swap's commands make the directory previous.new records; a run stopped before its swap is no half swap"

# Two releases set aside have the parked row's version: the one whose file is the row's is taken.
updated
park newer "$NEXT"
mkdir -p "$D/W/release-0a0a0a0a-20200101T000000000000000Z" "$work/git-trees"
echo 0a0a0a0a >"$D/W/release-0a0a0a0a-20200101T000000000000000Z/sha"
changed_tree newer
echo "-- changed" >>"$(migration_file changed "$NEXT")"
ln -sfn "$work/changed" "$work/git-trees/0a0a0a0a"
ln -sfn "$work/newer" "$work/git-trees/9c8d7e6f"
drill STUB_GIT_TREES="$work/git-trees" STUB_MADE=all after-restore || fail "after-restore with two releases set aside that have the version: $(out)"
grep -qx "migration $NEXT: its parked row names this database (OID 16384)" "$D/out" || fail "after-restore did not take the release set aside whose file is the parked row's: $(out)"
pass "after-restore takes the release set aside whose file is the parked row's"
