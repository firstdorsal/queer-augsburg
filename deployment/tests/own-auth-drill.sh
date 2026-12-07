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

# --- Stand-ins --------------------------------------------------------------------------------
mkdir -p "$work/bin" "$work/pgbin"
stand_in_git "$work/bin"
stand_in_sleep "$work/bin"
REAL_DATE=$(command -v date)
# date: STUB_DATE answers day step 2's name; everything else is the real one.
cat >"$work/bin/date" <<STUB
#!/usr/bin/env bash
if [ -n "\${STUB_DATE:-}" ] && [ "\$*" = "-u +%Y%m%d-%H%M%S-%N" ]; then echo "\$STUB_DATE"; exit 0; fi
exec "$REAL_DATE" "\$@"
STUB
chmod +x "$work/bin/date"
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
    if [ "$1" = "${STUB_MISSING_IMAGE:-}" ]; then
        echo "Error response from daemon: manifest for $1 not found: manifest unknown" >&2
        exit 1
    fi
    registry_id "$1" >"$STUB_IMAGES/$(key "$1")"
}
# The image a service of the compose file names (run in results/).
service_ref() {
    case "$1" in
        qa-server) echo "firstdorsal/queer-augsburg-server:$(sed -n 's/^QA_SERVER_IMAGE_TAG=//p' .env)" ;;
        qa-web) sed -n 's/^ *image: \(firstdorsal\/queer-augsburg-web.*\)$/\1/p' docker-compose.yml ;;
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
            "WITH s AS (DELETE FROM sessions RETURNING 1), "*) echo "3 sessions, 2 links, 1 ceremonies, 4 account notices (mailed, or older than a day)" ;;
            "WITH n AS (DELETE FROM account_notices WHERE mailed_at IS NULL AND changed_at < "*) echo 2 ;;
            "DELETE FROM _sqlx_migrations WHERE version IN ("*")")
                versions=${sql#*IN (}
                awk -F'\t' -v versions="${versions%)}" 'BEGIN { split(versions, list, ","); for (i in list) gone[list[i]] = 1 } !($1 in gone)' \
                    "$STUB_ROWS" >"$STUB_ROWS.left"
                mv "$STUB_ROWS.left" "$STUB_ROWS"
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
        # The container came up on another image than the tag names (STUB_UP_RUNS).
        if [ -n "${STUB_UP_RUNS:-}" ]; then echo "$STUB_UP_RUNS" >"$STUB_IMAGES/container-$service"; fi
        ;;
    "compose -p results "*) ;;
    "pull "*) pull "$2" ;;
    "image inspect sha256:0ld --format "*) printf 'firstdorsal/queer-augsburg-web@sha256:%s\n' "$(printf 'a%.0s' $(seq 64))" ;;
    "image inspect "*" --format {{.Id}}")
        [ -s "$STUB_IMAGES/$(key "$3")" ] || { echo "Error: No such image: $3" >&2; exit 1; }
        cat "$STUB_IMAGES/$(key "$3")"
        ;;
    "inspect qa-server --format {{.Image}}" | "inspect qa-web --format {{.Image}}") cat "$STUB_IMAGES/container-$2" ;;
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
    "logs qa-server") printf '%s\n' "${STUB_SERVER_LOG-$'auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)\nauth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release\nListening on http://[::]:80'}" ;;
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
    "build "*) [ -z "${STUB_BUILD_FAILS:-}" ] || { echo "ERROR: failed to solve: no space left on device" >&2; exit 1; } ;;
    "update "* | "run --rm --network qa-interossea-server "* | "image rm "*) ;;
    *) echo "unexpected docker $*" >&2; exit 99 ;;
esac
STUB
chmod +x "$work/bin/docker"

DIGEST_LINE="firstdorsal/queer-augsburg-web@sha256:$(printf 'a%.0s' $(seq 64))"
RELEASE_TAG=firstdorsal/queer-augsburg-web:9c8d7e6f
key() { printf '%s' "$1" | tr '/:@' '___'; }
id_of() { echo "sha256:id-$(key "$1")"; }

# --- Fixtures ---------------------------------------------------------------------------------
# The compose files the steps meet: four-space indentation as the local config renders it,
# two-space as production's does, and, with mows-cli, the one render.sh renders from a
# production-like config (TLS, public routing, no builds, traefik's address).
mkdir -p "$work/fixtures"
printf 'services:\n    qa-web:\n        image: firstdorsal/queer-augsburg-web\n    qa-pg:\n        image: postgres:18.6-alpine\n' >"$work/fixtures/four-space.yml"
printf 'services:\n  qa-web:\n    image: firstdorsal/queer-augsburg-web\n  qa-pg:\n    image: postgres:18.6-alpine\n' >"$work/fixtures/two-space.yml"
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
for tree in older newer gap; do cp -r "$work/release" "$work/$tree"; done
find "$work/older/server/migrations-sql" -name '*.sql' ! -name '0001_*' ! -name '0002_*' -delete
echo "CREATE TABLE later (id bigint);" >"$work/newer/server/migrations-sql/$(printf '%04d' "$NEXT")_later.sql"
echo "CREATE TABLE later (id bigint);" >"$work/gap/server/migrations-sql/$(printf '%04d' "$((NEXT + 1))")_later.sql"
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
    rm -rf "$D" && mkdir -p "$D/W/pre-own-auth" "$R/config" "$R/email-templates" "$R/data" "$D/backup" "$D/images" "$D/registry"
    ln -s "$work/release" "$D/W/src"
    echo 1a2b3c4d >"$D/W/pre-own-auth/server-tag"
    id_of firstdorsal/queer-augsburg-server:1a2b3c4d >"$D/W/pre-own-auth/server-image"
    echo 9c8d7e6f >"$D/W/sha"
    printf 'server %s\nweb %s\n' "$(id_of firstdorsal/queer-augsburg-server:9c8d7e6f)" "$(id_of "$RELEASE_TAG")" >"$D/W/release-images"
    echo "sha256:0ld $DIGEST_LINE" >"$D/W/web-image"
    printf 'A=1\nQA_SERVER_IMAGE_TAG=5e6f7a8b\nPOSTGRES_APP_PASSWORD_QA=AppPassword1\n' >"$R/.env"
    cp "$work/fixtures/$fixture.yml" "$R/docker-compose.yml"
    echo "server: live" >"$R/config/qa-server.yml"
    echo "web: live" >"$R/config/qa-web.yml"
    printf 'reverseProxy:\n    trustedProxies: ["192.168.160.27/32"]\n' >"$D/repo/deployment/config.yml"
    # Images: the running server's tag is here, qa-web runs O0's image, whose digest the
    # registry names.
    id_of firstdorsal/queer-augsburg-server:5e6f7a8b >"$D/images/$(key firstdorsal/queer-augsburg-server:5e6f7a8b)"
    cp "$D/images/$(key firstdorsal/queer-augsburg-server:5e6f7a8b)" "$D/images/container-qa-server"
    echo sha256:0ld >"$D/images/container-qa-web"
    echo sha256:0ld >"$D/registry/$(key "$DIGEST_LINE")"
    # The indentation of the web's image line, which every step must keep.
    IND=$(sed -n 's/^\( *\)image: firstdorsal\/queer-augsburg-web$/\1/p' "$R/docker-compose.yml")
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
    for version in "$@"; do row_of "$tree" "$version" >"$(parked_file "$version")"; done
}
checked_out() { # <tree>: the release checked out in $W/src
    ln -sfn "$work/$1" "$D/W/src"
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
        STUB_TOOL_ARGS="$D/tool-args" STUB_TOOL_DB="$D/tool-db" \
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
    ends_with "NEW WEB RUNNING firstdorsal/queer-augsburg-web:5a4b3c2d (BEFORE: $RELEASE_TAG)" ||
        fail "web update ($fixture) did not end on its line naming the tag it replaced: $(out)"
    web_is firstdorsal/queer-augsburg-web:5a4b3c2d || fail "web update ($fixture) did not set its tag"
    [ "$(container qa-web)" = "$(id_of firstdorsal/queer-augsburg-web:5a4b3c2d)" ] || fail "web update ($fixture): qa-web does not run the pulled image"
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
sed -i 's#image: firstdorsal/queer-augsburg-web$#build: ../../web/#' "$R/docker-compose.yml"
refused "O0 without the web's image line" "^STOP: docker-compose.yml has 0 image lines 'firstdorsal/queer-augsburg-web', not 1; nothing was changed$" o0-pin-web
[ ! -e "$D/W/web-image" ] || fail "O0 recorded an image it did not pin"
pass "O0 stops with a STOP line when the web is not one plain image line"

# A web update by a sha CI pushed no web tag for: nothing changes. One whose container runs
# another image than the pull got: a STOP naming the way back.
drill_setup
drill day6-web || fail "day step 6 before the web updates: $(out)"
cp "$R/docker-compose.yml" "$work/compose.before"
: >"$D/log"
refused "a web update by a sha without a web tag" "^STOP: firstdorsal/queer-augsburg-web:5a4b3c2d cannot be pulled .*; nothing was changed$" \
    STUB_MISSING_IMAGE=firstdorsal/queer-augsburg-web:5a4b3c2d web-update 5a4b3c2d
cmp -s "$work/compose.before" "$R/docker-compose.yml" || fail "a web update whose image cannot be pulled changed the compose file"
[ "$(container qa-web)" = "$(id_of "$RELEASE_TAG")" ] && ! logged 'up -d' || fail "a web update whose image cannot be pulled recreated qa-web"
refused "a web update whose qa-web runs another image" "^STOP: qa-web runs image 'sha256:other', not '$(id_of firstdorsal/queer-augsburg-web:5a4b3c2d)' of firstdorsal/queer-augsburg-web:5a4b3c2d; the way back: web-update 9c8d7e6f$" \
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
[ "$(cat "$D/W/release-images")" = "$(printf 'server %s\nweb %s' "$(id_of firstdorsal/queer-augsburg-server:9c8d7e6f)" "$(id_of "$RELEASE_TAG")")" ] ||
    fail "O1 did not record the release's image IDs: $(cat "$D/W/release-images")"
server_pull=$(line_of '^docker pull firstdorsal/queer-augsburg-server:9c8d7e6f$')
web_pull=$(line_of '^docker pull firstdorsal/queer-augsburg-web:9c8d7e6f$')
checked_out=$(line_of '^git -C .* worktree add ')
[ -n "$server_pull" ] && [ -n "$web_pull" ] && [ -n "$checked_out" ] &&
    [ "$server_pull" -lt "$checked_out" ] && [ "$web_pull" -lt "$checked_out" ] ||
    fail "O1 must pull both release images before it checks anything out: $(cat "$D/log")"
refused "a second O1" '^STOP: a release is checked out' o1-checkout 9c8d7e6f
pass "O1: both release images pulled and their IDs recorded before the checkout; once"

for missing in firstdorsal/queer-augsburg-server:9c8d7e6f firstdorsal/queer-augsburg-web:9c8d7e6f; do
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
refused "set aside before day step 1" "^STOP: $D/W/pre-own-auth has no server-tag: day step 1 never ran, and this step sets a release aside only after \"Going back\"; nothing was changed$" \
    new-release-set-aside
[ -e "$D/W/src" ] && [ -s "$D/W/sha" ] && [ ! -e "$D/W/release-9c8d7e6f" ] || fail "set aside before day step 1 changed something"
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
[ "$(cat "$D/W/pre-own-auth/server-image")" = "$(id_of firstdorsal/queer-augsburg-server:5e6f7a8b)" ] ||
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
refused "day step 1 while qa-server runs another build than its tag" "^STOP: qa-server runs image 'sha256:rebuilt', but firstdorsal/queer-augsburg-server:5e6f7a8b is" day1-way-back-and-files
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
refused "day step 2 on a name taken" '^STOP: .*/pre-own-auth-20261120-100000-000000001.pgdump exists; run day step 2 again' \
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
applied release
drill day4-server || fail "day step 4: $(out)"
ends_with "NEW SERVER LISTENING $(id_of firstdorsal/queer-augsburg-server:9c8d7e6f)" || fail "day step 4 did not end on its line: $(out)"
logged '^docker exec -i qa-pg psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg$' || fail "day step 4 did not run the owner check: $(cat "$D/log")"
grep -qx 'QA_SERVER_IMAGE_TAG=9c8d7e6f' "$R/.env" || fail "day step 4 did not set the release's tag"
[ "$(container qa-server)" = "$(id_of firstdorsal/queer-augsburg-server:9c8d7e6f)" ] || fail "day step 4: qa-server does not run the release's image"
# The tag pushed again between O1 and the day: another build.
drill_setup
echo sha256:rebuilt >"$D/registry/$(key firstdorsal/queer-augsburg-server:9c8d7e6f)"
refused "day step 4 on a tag pushed again" "^STOP: firstdorsal/queer-augsburg-server:9c8d7e6f is now image 'sha256:rebuilt', not '$(id_of firstdorsal/queer-augsburg-server:9c8d7e6f)' that O1 pulled" day4-server
if logged 'up -d --no-deps qa-server'; then fail "day step 4 started a server whose tag names another build"; fi
drill_setup
rm "$D/W/release-images"
refused "day step 4 without O1's record" '^STOP: .*release-images names no server image' day4-server
# The checks after the start: each stops the step, the new server left running.
PROXIES_OK='auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)'
LEGACY_OK='auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release'
day4_refused() { # <what> <STOP regex> [NAME=value…]
    drill_setup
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
rows_of release | awk -F'\t' -v OFS='\t' 'NR == 1 { $4 = "f" } { print }' >"$D/rows"
# shellcheck disable=SC2046 # one word per version
refused "day step 4 with migration 2 failed" "^STOP: _sqlx_migrations has the migrations '$(echo 1 $(seq 3 "$LAST"))' with success = t, not '$ALL' of the release: \"Going back\"\$" day4-server
drill_setup
applied release
checked_out newer
refused "day step 4 with the release's last migration not applied" "^STOP: _sqlx_migrations has the migrations '$ALL' with success = t, not '$ALL $NEXT' of the release: \"Going back\"\$" day4-server
logged 'up -d --no-deps qa-server' || fail "day step 4 did not start the server before it asked for the migrations"
drill_setup
applied newer
checked_out newer
drill day4-server || fail "day step 4 of a release with one migration more, all applied: $(out)"
drill_setup
applied newer
refused "day step 4 with a migration applied that the release does not have" "^STOP: _sqlx_migrations has the migrations '$ALL $NEXT' with success = t, not '$ALL' of the release: \"Going back\"\$" day4-server
day4_refused "_sqlx_migrations that cannot be read" '^STOP: cannot read the versions in _sqlx_migrations: "Going back"$' STUB_NO_DATABASE=1
# A checkout whose migrations are not a release's: nothing is set or started.
day4_unchanged() { # <what> <STOP regex>
    refused "day step 4 with $1" "$2" day4-server
    ! logged 'compose' && grep -qx 'QA_SERVER_IMAGE_TAG=5e6f7a8b' "$R/.env" || fail "day step 4 with $1 changed something: $(cat "$D/log")"
}
drill_setup
checked_out gap
day4_unchanged "a gap in the checkout's migrations" "^STOP: the release's migrations are not an unbroken 0001, 0002, …: it has $(printf '%04d' "$((NEXT + 1))")_later.sql where $(printf '%04d' "$NEXT") belongs; nothing was changed\$"
drill_setup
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
    refused "$step while the release's server runs" "^STOP: QA_SERVER_IMAGE_TAG is '9c8d7e6f', not '1a2b3c4d' that day step 1 noted from before the own login: from the new server the way here is \"Going back\"; nothing was changed\$" \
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
[ "$(container qa-server)" = "$(id_of firstdorsal/queer-augsburg-server:1a2b3c4d)" ] || fail "park: qa-server does not run the old image"
grep -qx 'own login deleted: 3 sessions, 2 links, 1 ceremonies, 4 account notices (mailed, or older than a day)' "$D/out" ||
    fail "park did not print what it deleted: $(out)"
pulled=$(line_of '^docker pull firstdorsal/queer-augsburg-server:1a2b3c4d$' || true)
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
    drill back1-old-server || fail "park ($tree): $(out)"
    parked_are "$tree" "park ($tree)"
    [ ! -s "$D/rows" ] && ends_with 'OLD SERVER LISTENING' || fail "park ($tree) left rows in _sqlx_migrations or did not start the old server: $(out)"
done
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
echo sha256:rebuilt >"$D/registry/$(key firstdorsal/queer-augsburg-server:1a2b3c4d)"
refused "park with the old tag pushed again" "^STOP: firstdorsal/queer-augsburg-server:1a2b3c4d is image 'sha256:rebuilt', not '$(id_of firstdorsal/queer-augsburg-server:1a2b3c4d)'.*docker tag" back1-old-server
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
sed -i -E "s#^( *image: )firstdorsal/queer-augsburg-web\$#\\1$DIGEST_LINE#" "$R/docker-compose.yml"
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
    sed -i -E "s#^( *image: )firstdorsal/queer-augsburg-web\$#\\1$DIGEST_LINE#" "$R/docker-compose.yml"
    refused "set aside while qa-server runs the new tag ($fixture)" '^STOP: qa-server does not run the tag from before' new-release-set-aside
    [ -e "$D/W/src" ] && [ -e "$D/W/sha" ] || fail "set aside changed something before it stopped"
    sed -i 's/^QA_SERVER_IMAGE_TAG=.*/QA_SERVER_IMAGE_TAG=1a2b3c4d/' "$R/.env"
    echo report >"$D/W/import.txt"
    drill new-release-set-aside || fail "set aside ($fixture): $(out)"
    ends_with 'RELEASE 9c8d7e6f SET ASIDE: O1 AND O2 FOR THE NEW COMMIT NEXT' || fail "set aside did not end on its line: $(out)"
    for kept in staged sha release-images import.txt; do
        [ -e "$D/W/release-9c8d7e6f/$kept" ] || fail "set aside did not keep $kept"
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
cleanup_setup() {
    drill_setup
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
drill "${OK_ENV[@]}" STUB_OFELIA_STARTED="$AFTER" STUB_S3_KEYS="$ARCHIVE" after-window-cleanup "$ARCHIVE" || fail "cleanup: $(out)"
ends_with "ROLLOUT LEFTOVERS REMOVED, ARCHIVED IN $ARCHIVE" || fail "cleanup did not end on its line: $(out)"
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
pass "after the window: the leftovers and Interossea's volumes go only once nothing writes them, every dump of day step 2 was uploaded and an archive newer than every dump is off-host"

# --- Login support: change-login-email ---------------------------------------------------------
drill_setup
drill login-support change-login-email u-1 "a b'c@example.org" --remove-second-factors --revoke-sessions ||
    fail "change-login-email: $(out)"
ends_with "LOGIN SUPPORT CHANGE LOGIN EMAIL DONE" || fail "change-login-email did not end on its line: $(out)"
grep -qx 'LOGIN EMAIL CHANGED sessions_revoked=1 passkeys_removed=2 authenticator_app_removed=yes old_address_told=yes' "$D/out" ||
    fail "change-login-email did not show the tool's report: $(out)"
logged '^docker run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email firstdorsal/queer-augsburg-server:5e6f7a8b ' ||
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
refused "change-login-email on a server image without the tool" '^STOP: docker could not run /app/change-login-email of firstdorsal/queer-augsburg-server:5e6f7a8b' \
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
