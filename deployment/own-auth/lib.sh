# shellcheck shell=bash
# What every step of the own login's rollout shares (deployment/README.md "The own login").
# on-turing.sh sends it to turing in front of the step, on bash's standard input; a step run
# as a file of its own sources it, and it then refuses: a step runs only through on-turing.sh.
#
# OWN_AUTH_W, OWN_AUTH_REPO and OWN_AUTH_WINDOW_CLOSED move the two directories and the marker
# for deployment/tests/own-auth-drill.sh; nothing on turing sets them.

if [ -z "${OWN_AUTH_RUNNER:-}" ]; then
    echo "STOP: run the steps of the own login through deployment/own-auth/on-turing.sh" >&2
    exit 2
fi

set -euo pipefail

# The state of the rollout (mode 700): the release checkout `src`, its short sha `sha`, the
# rendered files `staged`, the way back `pre-own-auth`, the reports.
W=${OWN_AUTH_W:-/root/qa-own-auth}
# turing's checkout; production runs the rendered project in its deployment/results.
REPO=${OWN_AUTH_REPO:-/mnt/alpha/manifest/server/public/queer-augsburg}
RESULTS=$REPO/deployment/results
WEB=ghcr.io/firstdorsal/queer-augsburg-web
# The web's name inside a regular expression.
WEB_RE=${WEB//./\\.}
# shellcheck disable=SC2034 # read by the steps, not by lib.sh
SERVER=ghcr.io/firstdorsal/queer-augsburg-server
# Left by after-window-cleanup outside $W, which it removes: the window is closed, the release
# of "After the window" runs, and no server from before the second factor starts any more.
# shellcheck disable=SC2034 # read by the steps, not by lib.sh
WINDOW_CLOSED=${OWN_AUTH_WINDOW_CLOSED:-/root/qa-own-auth.window-closed}
# SQL: now in milliseconds, as the server keeps its times.
# shellcheck disable=SC2034 # read by the steps, not by lib.sh
NOW_MS="(extract(epoch FROM now()) * 1000)::bigint"

# The marker the steps look for (lib.sh came first on the stream).
own_auth_lib() { :; }

# To stderr, so that a STOP inside $(…) is seen too (the substitution then fails, and the
# step with it). STOPPED tells a step's EXIT trap that the STOP said what to do.
stop() {
    # shellcheck disable=SC2034 # read by the steps' EXIT traps
    STOPPED=1
    echo "STOP: $*" >&2
    exit 1
}

# One SQL statement as qa_owner, unaligned. No `-i`: the step is bash's stdin, and
# `docker exec -i` would read the rest of it.
owner_sql() {
    docker exec qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -At -c "$1"
}

# owner_sql_vars <sql> <name=value>…: SQL with psql variables (`:'name'`), for values an
# operator types (an address, an id), which psql quotes. The statement goes to psql from a
# here-string, never from the step's own stdin.
owner_sql_vars() {
    local sql=$1 args=()
    shift
    for assignment in "$@"; do args+=(-v "$assignment"); done
    docker exec -i qa-pg psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -At "${args[@]}" <<<"$sql"
}

# Whether migration 2 made its tables: t, f, or a STOP.
own_login_tables() {
    local answer
    answer=$(owner_sql "SELECT to_regclass('magic_link_tokens') IS NOT NULL") || answer=
    case "$answer" in
        t | f) echo "$answer" ;;
        *) stop "cannot look for the own login's tables; $1" ;;
    esac
}

# --- Migrations -------------------------------------------------------------------------------
# A migration is a file <four digits>_<name>.sql of server/migrations-sql; the digits are its
# version in _sqlx_migrations (2 for 0002_own_auth.sql). Version 1 is the schema from before
# the own login, which every server knows. A later one (a version above 1) is what a server
# from before it refuses to start on (sqlx `VersionMissing`), so "Going back" parks its row of
# _sqlx_migrations in a file of its own, $W/sqlx-<the four digits>.row, and "Forward again"
# puts it back. No step names a later version: the database, the parked files and the release
# say which there are.

# release_migrations <what a STOP leaves> <the file names, one per line>: the migrations of a
# release as lines `<version> <file name>`, ascending. STOP unless they are 0001, 0002, …
# without a gap and at least 0001 and 0002 (the own login's first): sqlx applies them in this
# order, and an older server knows the first ones of them, which is what parking relies on.
release_migrations() {
    local unchanged=$1 name expected=1
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        name=${name##*/}
        [[ $name =~ ^([0-9]{4})_[^.]+\.sql$ ]] ||
            stop "the release's server/migrations-sql has '$name', no migration <four digits>_<name>.sql; $unchanged"
        [ "$((10#${BASH_REMATCH[1]}))" = "$expected" ] ||
            stop "the release's migrations are not an unbroken 0001, 0002, …: it has $name where $(printf '%04d' "$expected") belongs; $unchanged"
        echo "$expected $name"
        expected=$((expected + 1))
    done <<<"$2"
    case "$expected" in
        1) stop "the release has no migration, not at least 0001 and 0002; $unchanged" ;;
        2) stop "the release has one migration, not at least 0001 and 0002; $unchanged" ;;
    esac
}

# swap_left: the commands that finish a swap of server-update from where it stopped, read from
# what is there: $W/previous(.new) names the release set aside and its directory; the old one of
# staged, sha and release-images goes aside while its new one still waits.
swap_left() {
    local cmds='' file old aside
    # previous.new first: a previous that is there besides it is a stale one of an earlier run.
    old=$({ cat "$W/previous.new" "$W/previous" 2>/dev/null || true; } | sed -n 's/^sha //p')
    old=${old%%$'\n'*}
    aside=$({ cat "$W/previous.new" "$W/previous" 2>/dev/null || true; } | sed -n 's/^aside //p')
    aside=${aside%%$'\n'*}
    [ ! -e "$W/previous.new" ] || cmds="mv $W/previous.new $W/previous; "
    # The directory the swap recorded, made here when it is not there yet; a new name only when
    # something else holds that name.
    if [ -z "$aside" ] || { [ -e "$aside" ] && [ ! -d "$aside" ]; }; then
        aside=$W/release-$old-$(date -u +%Y%m%dT%H%M%S%NZ)
        cmds="${cmds}mkdir $aside; "
    elif [ ! -d "$aside" ]; then
        cmds="${cmds}mkdir $aside; "
    fi
    for file in staged sha release-images o2-compared.sha256 check.txt import.txt import-again.txt; do
        [ -e "$W/$file" ] || continue
        case "$file" in
            staged) [ -e "$W/staged.new" ] || continue ;;
            sha | release-images) [ -e "$W/$file.new" ] || continue ;;
        esac
        cmds="${cmds}mv $W/$file $aside/; "
    done
    if [ -e "$W/src.new" ]; then
        [ ! -e "$W/src" ] || cmds="${cmds}git -C $REPO worktree remove $W/src; "
        cmds="${cmds}git -C $REPO worktree move $W/src.new $W/src; "
    fi
    [ ! -e "$W/staged.new" ] || cmds="${cmds}mv $W/staged.new $W/staged; "
    [ ! -e "$W/release-images.new" ] || cmds="${cmds}mv $W/release-images.new $W/release-images; "
    [ ! -e "$W/sha.new" ] || cmds="${cmds}mv $W/sha.new $W/sha; "
    printf '%s' "${cmds%; }"
}

# half_swap: for a STOP of another step, what is left of a swap of server-update that stopped (its
# $W/previous is in place and no previous.new waits, its new checkout or sha still waits); nothing
# otherwise. A previous.new is a run stopped before its swap, which writes over what it left.
half_swap() {
    if [ -e "$W/previous" ] && [ ! -e "$W/previous.new" ] && { [ -e "$W/src.new" ] || [ -e "$W/sha.new" ]; }; then
        echo " (a server-update stopped in its swap; what is left: $(swap_left), then server-update $(cat "$W/sha.new" 2>/dev/null) again)"
    fi
}

# The migrations of the release checked out in $W/src, as release_migrations prints them.
checked_out_migrations() { # <what a STOP leaves>
    local names
    [ -d "$W/src/server/migrations-sql" ] || stop "$W/src has no server/migrations-sql: no release is checked out$(half_swap); $1"
    names=$(ls "$W/src/server/migrations-sql") || stop "cannot list $W/src/server/migrations-sql; $1"
    release_migrations "$1" "$names"
}

# applied_versions <the end of a STOP's text>: every version _sqlx_migrations has with
# success = t, ascending, one per line.
applied_versions() {
    owner_sql "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version" ||
        stop "cannot read the versions in _sqlx_migrations$1"
}

checked_out_file() { # <file name>: the migration file of the release checked out in $W/src
    cat "$W/src/server/migrations-sql/$1"
}

release_file_of() { # <sha> <file name>: the migration file of a release commit, through git
    git -C "$REPO" cat-file blob "$1:server/migrations-sql/$2"
}

# second_factor_version <the release's migrations> <directory of its files>: the version of the
# migration that adds the kind of the board's notice, SecondFactorsRemoved, found by what the
# file says, never by its number; empty when the release has none. A STOP unless the directory
# is there, grep answers (0, or 1 for no file) and at most one file matches.
second_factor_version() {
    local files status=0
    [ -d "$2" ] || stop "$2 is not there: no release is checked out; nothing was changed"
    files=$(cd "$2" && grep -lxF "ALTER TYPE account_notice_kind ADD VALUE 'SecondFactorsRemoved';" -- *.sql) || status=$?
    case "$status" in
        0) ;;
        1) return 0 ;;
        *) stop "grep cannot read the migrations in $2 (exit $status); nothing was changed" ;;
    esac
    [ "$(wc -l <<<"$files")" = 1 ] || stop "more than one migration in $2 adds the board's notice: $(paste -sd' ' <<<"$files"); nothing was changed"
    sed -n "s/^\([0-9]*\) $files\$/\1/p" <<<"$1"
}

parked_row_file() { # <version>: the file its row of _sqlx_migrations is parked in
    printf '%s/sqlx-%04d.row\n' "$W" "$1"
}

# The versions whose rows are parked, ascending, one per line.
parked_versions() {
    local file digits
    for file in "$W"/sqlx-[0-9][0-9][0-9][0-9].row; do
        [ -e "$file" ] || continue
        digits=${file##*/sqlx-}
        echo "$((10#${digits%.row}))"
    done
}

# The later versions _sqlx_migrations has, ascending, one per line.
applied_later_versions() { # <what a STOP leaves>
    local versions
    versions=$(owner_sql "SELECT version FROM _sqlx_migrations WHERE version > 1 ORDER BY version") ||
        stop "cannot read the versions in _sqlx_migrations; $1"
    [[ -z $versions || $versions =~ ^[0-9]+($'\n'[0-9]+)*$ ]] ||
        stop "_sqlx_migrations answered '$versions', not its versions; $1"
    echo "$versions"
}

# row_fault <file> <version>: what keeps the file from being that migration's row of
# _sqlx_migrations as COPY writes it; prints nothing when it is that row. A row is one line of
# six tab-separated fields: the version first, `success` fourth, the checksum fifth (a bytea,
# `\\x` and the 96 hex digits of a SHA-384). Only a row with success t is one a server starts
# on, so only such a row is parked or put back.
row_fault() {
    local row tabs
    [ "$(wc -l <"$1")" = 1 ] || {
        echo "is not one line"
        return 0
    }
    row=$(cat "$1")
    tabs=${row//[!$'\t']/}
    if [ "${#tabs}" != 5 ]; then
        echo "has $((${#tabs} + 1)) tab-separated fields, not the 6 of a row of _sqlx_migrations"
    elif [ "$(cut -f1 <<<"$row")" != "$2" ]; then
        echo "holds the row of migration '$(cut -f1 <<<"$row")', not of migration $2"
    elif [ "$(cut -f4 <<<"$row")" != t ]; then
        echo "has success '$(cut -f4 <<<"$row")', not t"
    elif ! [[ $(cut -f5 <<<"$row") =~ ^\\\\x[0-9a-f]{96}$ ]]; then
        echo "has no checksum of 96 hex digits"
    fi
}

# later_rows_to_park <what a STOP leaves> [<versions to keep>]: what "Going back" can find out
# about the rows to park while qa-server still runs, so that a refusal leaves the site as it
# is. Copies the row of every later migration _sqlx_migrations has into <its file>.new (over
# what an earlier run left there) and checks the copy as a row. A parked file is never written
# over: a row whose file is there already ("Forward again" put the row back and left the file)
# must be the row in that file. The database's OID goes into <its .database file>.new beside the
# copy (a parked row records where it came from). Prints the versions to park. server-back keeps
# the rows of the versions the build it goes back to has (one per line).
later_rows_to_park() {
    local unchanged=$1 keep=${2:-} applied version file fault oid
    applied=$(applied_later_versions "$unchanged") || exit 1
    oid=$(database_oid "$unchanged") || exit 1
    for version in $applied; do
        if grep -qx "$version" <<<"$keep"; then continue; fi
        file=$(parked_row_file "$version")
        owner_sql "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT" >"$file.new" ||
            stop "cannot copy migration $version's row of _sqlx_migrations; $unchanged"
        fault=$(row_fault "$file.new" "$version")
        [ -z "$fault" ] || stop "the copy of migration $version's row ($file.new) $fault; $unchanged"
        if [ -e "$file" ]; then
            cmp -s "$file.new" "$file" ||
                stop "$file is not the row _sqlx_migrations has of migration $version (copied to $file.new), and a parked row is never written over: compare the two, move $file away if the table's row is the one to keep, then run this again; $unchanged"
        fi
        echo "$oid" >"${file%.row}.database.new"
        echo "$version"
    done
}

# park_later_rows <the versions later_rows_to_park printed> [<versions kept> [<statement>]]: "Going
# back" parks them once qa-server is stopped. Each checked copy gets its file's name unless that
# file is there (it holds the same row), its .database file the OID read beside the copy (also over
# an older one: the row is parked from this database now), then the rows are deleted in one
# statement. A file without its row in the table is parked already; one of a version kept has its
# row in the table. server-back hands a statement of its own, which runs in the same transaction as
# that delete (alone when there is nothing to park); its output is printed.
park_later_rows() {
    local versions=$1 keep=${2:-} statement=${3:-} version file
    for version in $(parked_versions); do
        grep -qx "$version" <<<"$versions" || grep -qx "$version" <<<"$keep" ||
            echo "migration $version is parked already ($(parked_row_file "$version"))"
    done
    if [ -z "$versions" ]; then
        if [ -z "$keep" ]; then
            echo "no migration after 0001 is in _sqlx_migrations: nothing to park"
        else
            echo "no migration the build to go back to lacks is in _sqlx_migrations: nothing to park"
        fi
        [ -z "$statement" ] || owner_sql "$statement"
        return 0
    fi
    for version in $versions; do
        file=$(parked_row_file "$version")
        if [ -e "$file" ]; then
            rm "$file.new"
        else
            mv "$file.new" "$file"
        fi
        mv "${file%.row}.database.new" "${file%.row}.database"
    done
    owner_sql "DELETE FROM _sqlx_migrations WHERE version IN (${versions//$'\n'/,})${statement:+; $statement}"
    for version in $versions; do
        echo "migration $version: row parked in $(parked_row_file "$version")"
    done
}

# parked_rows_fit_release <the release's migrations> <what a STOP leaves> <command…>: every
# parked file against a release (as release_migrations prints it), before the release is checked
# out or a row put back; `<command…> <file name>` prints the release's migration file. Each
# file must hold the row of the version in its name (row_fault). The checksum in a row is the
# SHA-384 of the file sqlx applied, and the server refuses a database whose row has another
# checksum than its file: the release's file of a parked version must be that file byte for
# byte. A parked row of a version the release does not have stays parked, which this says: the
# release it came from is a newer one that is not checked out.
parked_rows_fit_release() {
    local migrations=$1 unchanged=$2 version file fault name parked release
    shift 2
    for version in $(parked_versions); do
        file=$(parked_row_file "$version")
        fault=$(row_fault "$file" "$version")
        [ -z "$fault" ] || stop "$file $fault; $unchanged"
        name=$(sed -n "s/^$version //p" <<<"$migrations")
        if [ -z "$name" ]; then
            echo "migration $version stays parked ($file): the release has no migration $version, so the newer release that applied it is not the one checked out"
            continue
        fi
        parked=$(cut -f5 "$file" | sed 's/^\\\\x//')
        release=$("$@" "$name" | sha384sum | cut -d' ' -f1) || stop "cannot read the release's $name; $unchanged"
        [ "$parked" = "$release" ] ||
            stop "the release's $name is not the one whose row is parked ($file): a migration never changes after it ran in production; $unchanged"
    done
}

# applied_rows_are_release_files <the release's migrations> <what a STOP leaves> <command…>: the
# checksum of every applied migration the release has must be the SHA-384 of the release's file
# (`<command…> <file name>` prints it), as the server compares it at its start: a release whose
# file changed after it ran would not start on the database.
applied_rows_are_release_files() {
    local migrations=$1 unchanged=$2 rows version checksum name release
    shift 2
    rows=$(owner_sql "SELECT version || ' ' || encode(checksum, 'hex') FROM _sqlx_migrations WHERE success ORDER BY version") ||
        stop "cannot read the checksums in _sqlx_migrations; $unchanged"
    while read -r version checksum; do
        [ -n "$version" ] || continue
        name=$(sed -n "s/^$version //p" <<<"$migrations")
        [ -n "$name" ] || continue
        release=$("$@" "$name" | sha384sum | cut -d' ' -f1) || stop "cannot read the release's $name; $unchanged"
        [ "$checksum" = "$release" ] ||
            stop "the release's $name is not the file migration $version ran from (its checksum in _sqlx_migrations differs): a migration never changes after it ran in production; $unchanged"
    done <<<"$rows"
}

# The OID of the database the steps work on. A parked row records it ($W/sqlx-<version>.database):
# put back into another database (a restore into a fresh one), it would claim a migration whose
# objects that database may lack.
database_oid() { # <what a STOP leaves>
    owner_sql "SELECT oid FROM pg_database WHERE datname = current_database()" || stop "cannot read the database's OID; $1"
}

# parked_rows_of_this_database <the release's migrations> <what a STOP leaves>: every parked row
# that would go back (a version the release has and _sqlx_migrations lacks) was parked from this
# database. Asked before anything changes.
parked_rows_of_this_database() {
    local migrations=$1 unchanged=$2 applied oid version file
    applied=$(applied_later_versions "$unchanged")
    oid=$(database_oid "$unchanged")
    for version in $(parked_versions); do
        grep -q "^$version " <<<"$migrations" || continue
        if grep -qx "$version" <<<"$applied"; then continue; fi
        file=$(parked_row_file "$version")
        [ "$(cat "${file%.row}.database" 2>/dev/null)" = "$oid" ] ||
            stop "${file%.row}.database does not name this database (OID $oid): the row of migration $version was parked from another one, or before parked rows recorded it. After a restore into a fresh database, after-restore decides each parked row; if the database was not restored since the row was parked, write the OID into that file by hand (echo $oid >${file%.row}.database), then this again; $unchanged"
    done
}

# The parked versions the release (as release_migrations prints it) does not have, one per line.
parked_versions_release_lacks() { # <the release's migrations>
    local version
    for version in $(parked_versions); do
        grep -q "^$version " <<<"$1" || echo "$version"
    done
}

# applied_rows_fit_release <the release's migrations> <what a STOP leaves> [<what to do>]: a row
# of a version the release does not have must not be in the table, since the release's server
# would refuse the database. "Forward again" and server-update ask while qa-server still runs.
applied_rows_fit_release() {
    local migrations=$1 unchanged=$2 todo=${3:-'"Going back" step 1 parks its row, then this again'} applied version
    applied=$(applied_later_versions "$unchanged")
    for version in $applied; do
        grep -q "^$version " <<<"$migrations" ||
            stop "_sqlx_migrations has migration $version, which the release does not have: $todo; $unchanged"
    done
}

# restore_parked_rows <the release's migrations> <what a STOP leaves> [<who applies the rest>]:
# "Forward again" and server-update put back, ascending, the parked row of every version the
# release has and _sqlx_migrations lacks (parked_rows_fit_release checked them). The file stays:
# the row is in it and in the table. A migration neither applied nor parked is applied by day
# step 3's import, or by the new server at its start (server-update).
restore_parked_rows() {
    local migrations=$1 unchanged=$2 applies=${3:-day step 3 applies it} applied parked version
    applied=$(applied_later_versions "$unchanged")
    parked=$(parked_versions)
    while read -r version _; do
        [ "$version" != 1 ] || continue
        if grep -qx "$version" <<<"$applied"; then
            echo "migration $version is applied already"
        elif grep -qx "$version" <<<"$parked"; then
            # The one command that needs stdin gets the parked row from its file.
            docker exec -i qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -At \
                -c "COPY _sqlx_migrations FROM STDIN" <"$(parked_row_file "$version")"
            echo "migration $version: parked row put back"
        else
            echo "migration $version is neither applied nor parked: $applies"
        fi
    done <<<"$migrations"
}

short_sha() { # <value> <what>: a short sha as CI tags the images (8 hex digits)
    [[ $1 =~ ^[0-9a-f]{8}$ ]] || stop "$2 is '$1', not a short sha (8 hex digits); nothing was changed"
}

server_tag() { # the tag QA_SERVER_IMAGE_TAG of results/.env names
    sed -n 's/^QA_SERVER_IMAGE_TAG=//p' "$RESULTS/.env"
}

# After abandon, Interossea is the login for good: no step of an attempt runs any more.
not_abandoned() {
    if [ -e "$W/abandoned" ]; then
        stop "the own login was abandoned ($W/abandoned): there is no way forward from here; nothing was changed"
    fi
}

# Day step 1 kept the way back (the tag from before the own login): without it "Going back" has
# no server to go back to, so no step of an attempt runs before it.
way_back_kept() {
    not_abandoned
    [ -s "$W/pre-own-auth/server-tag" ] || stop "$W/pre-own-auth/server-tag is missing: day step 1 first; nothing was changed"
}

# The state an attempt starts from: the way back kept, and results/.env still names the tag day
# step 1 noted (before day step 4, and again after "Going back"). On any other tag the API that
# would go down is the new server's, or a build the way back does not lead to.
on_old_server() {
    local tag old
    way_back_kept
    tag=$(server_tag)
    old=$(cat "$W/pre-own-auth/server-tag")
    [ "$tag" = "$old" ] ||
        stop "QA_SERVER_IMAGE_TAG is '$tag', not '$old' that day step 1 noted from before the own login: from the new server the way here is \"Going back\", after server-back the way forward is server-update; nothing was changed"
}

image_id() { # <image>: its local image ID, empty when it is not there
    docker image inspect "$1" --format '{{.Id}}' 2>/dev/null || true
}

container_image() { # <container>: the image ID it runs
    docker inspect "$1" --format '{{.Image}}'
}

# old_build_at_hand <tag> <image ID> <who noted it>: the build a way back starts must be here
# under its tag, pulled when it is not; a tag that names another build stops with nothing changed.
old_build_at_hand() {
    local have
    if [ -z "$(image_id "$SERVER:$1")" ]; then
        docker pull "$SERVER:$1"
    fi
    have=$(image_id "$SERVER:$1")
    if [ "$have" != "$2" ]; then
        stop "$SERVER:$1 is image '$have', not '$2' that $3. If 'docker image inspect $2' still finds it: docker tag $2 $SERVER:$1, then run this again; nothing was changed"
    fi
}

# wait_until_listening <what> <way out>: qa-server logs `Listening on` within 60 s; its log is
# then in LISTEN_LOG (a variable, not a substitution, so that a STOP here is the step's own).
wait_until_listening() {
    local _
    for _ in $(seq 30); do
        LISTEN_LOG=$(docker logs qa-server 2>&1)
        if grep -q '^Listening on ' <<<"$LISTEN_LOG"; then
            return 0
        fi
        sleep 2
    done
    stop "$1 does not listen within 60 s (docker logs qa-server)${2:+: $2}"
}

# log_errors_tersely: qa-pg logs a failing statement without its row and parameters
# (log_error_verbosity = terse). At the default a CHECK or NOT NULL violation on totp_secrets logs
# "Failing row contains (…)" with the Authenticator-App's key whole, and a logged statement its
# parameters. What counts is what the server's sessions get: SHOW as qa_app, the role the server
# connects as; no setting of a role or a database at all (one of them would decide for the
# sessions it covers); and the configuration files' own entry terse too (in any case), so that a
# change not yet reloaded cannot turn it off at the next reload or start, unless the server was
# started with the setting on its command line, which no file overrides. Every step that can
# bring the second factor's migration asks first, with nothing changed.
log_errors_tersely() {
    local verbosity settings files
    verbosity=$(docker exec qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_app -d queer-augsburg -At -c "SHOW log_error_verbosity") ||
        stop "cannot read qa-pg's log_error_verbosity as qa_app; nothing was changed"
    settings=$(owner_sql "SELECT coalesce(string_agg(format('role %s, database %s', coalesce(r.rolname, 'all'), coalesce(d.datname, 'all')), '; '), '') FROM pg_db_role_setting s LEFT JOIN pg_roles r ON r.oid = s.setrole LEFT JOIN pg_database d ON d.oid = s.setdatabase, unnest(s.setconfig) c WHERE c LIKE 'log_error_verbosity=%'") ||
        stop "cannot read qa-pg's per-role and per-database settings; nothing was changed"
    files=$(owner_sql "SELECT CASE WHEN (SELECT source FROM pg_settings WHERE name = 'log_error_verbosity') = 'command line' THEN 'command line' ELSE lower(coalesce((SELECT setting FROM pg_file_settings WHERE name = 'log_error_verbosity' AND error IS NULL ORDER BY seqno DESC LIMIT 1), 'default')) END") ||
        stop "cannot read qa-pg's configuration files; nothing was changed"
    local how="docker exec qa-pg psql -X -U qa_owner -d queer-augsburg -c 'ALTER SYSTEM SET log_error_verbosity = terse' -c 'SELECT pg_reload_conf()'"
    [ -z "$settings" ] ||
        stop "qa-pg has a setting of log_error_verbosity of its own for $settings (pg_db_role_setting): reset each (ALTER ROLE <role> RESET log_error_verbosity, ALTER DATABASE \"queer-augsburg\" RESET log_error_verbosity, or ALTER ROLE <role> IN DATABASE … RESET …), then run this again; nothing was changed"
    [ "$verbosity" = terse ] ||
        stop "qa-pg's log_error_verbosity is '$verbosity' for qa_app, not terse: a failing statement on totp_secrets would log its row with the Authenticator-App's key, and a logged statement its parameters. Set it once: $how, then run this again; nothing was changed"
    [ "$files" = terse ] || [ "$files" = "command line" ] ||
        stop "qa-pg's configuration files set log_error_verbosity to '$files', not terse, and the next reload or start would apply it: $how, then run this again; nothing was changed"
}

# The image IDs O1 pulled for the release (`server <id>` and `web <id>`); empty without them.
release_image() { # <server|web>
    if [ -s "$W/release-images" ]; then sed -n "s/^$1 //p" "$W/release-images"; fi
}

web_lines() { # <file> <suffix regex>: how many image lines name the web with that suffix
    grep -cE "^ *image: $WEB_RE$2\$" "$1" || true
}

# set_web_image <suffix regex of the line it replaces> <image>: the web's image line of the
# live compose file, at any indentation (`render.sh` re-serialises the file, two spaces for
# production's config), then compose must name the new image. compose's output is read whole
# first: `grep -q` stops at its match, and compose, still writing, fails on the closed pipe.
set_web_image() {
    local images
    sed -i -E "s#^( *image: )$WEB_RE$1\$#\\1$2#" "$RESULTS/docker-compose.yml"
    images=$(cd "$RESULTS" && docker compose -p results config --images)
    grep -qxF "$2" <<<"$images" || stop "compose does not name $2 after the edit of docker-compose.yml"
}

# The dumps of the steps: pre-own-auth-<UTC date>-<time>-<nanoseconds> (day step 2) and
# pre-second-factor-<…> (server-update).
dump_name_ok() {
    [[ $1 =~ ^pre-(own-auth|second-factor)-[0-9]{8}-[0-9]{6}-[0-9]{9}$ ]]
}

# new_dump_name <own-auth|second-factor>: a dump name of that pattern for now. A STOP when date
# cannot give one (GNU date).
new_dump_name() {
    local name
    name=pre-$1-$(date -u +%Y%m%d-%H%M%S-%N)
    dump_name_ok "$name" || stop "the dump name '$name' is not pre-$1-<date>-<time>-<nanoseconds> (GNU date needed)"
    echo "$name"
}

# dump_and_check <name> <checkout> [--live-may-differ]: the database dumped to
# /backup/<name>.pgdump in the backup volume, never over a dump of that name, restored and
# compared by pg-restore-check.sh of that checkout (with --live-may-differ, for a dump taken
# while qa-server writes),
# and only then listed in $W/dumps, which day step 9 uploads. A dump that fails or fails its
# check is removed again: unlisted, nothing would upload or remove it, and every weekly archive
# would carry it.
dump_and_check() {
    local dump=/backup/$1.pgdump
    docker exec qa-pg sh -c "[ ! -e $dump ] && [ ! -e $dump.part ]" || stop "$dump exists; run this step again"
    if ! docker exec qa-pg sh -c "pg_dump -Fc -U qa_owner -d queer-augsburg -f $dump.part && mv $dump.part $dump"; then
        docker exec qa-pg sh -c "rm -f $dump $dump.part"
        stop "pg_dump failed (above); $dump is removed again, nothing is listed"
    fi
    if ! docker exec -i qa-pg sh -s -- "$dump" "${@:3}" <"$2/deployment/pg-restore-check.sh"; then
        docker exec qa-pg sh -c "rm -f $dump"
        stop "the dump failed its check (above); $dump is removed again, nothing is listed"
    fi
    echo "$1" >>"$W/dumps"
}

# --- Releases ---------------------------------------------------------------------------------
# What O1 and server-update share when they take a release, and new-release-set-aside and
# server-update when they put the one checked out aside.

# pull_release_images <sha>: both images of the release pulled (CI pushes both `:<short sha>` only
# for the last commit of a push to main, after its tests); prints `server <image ID>` and
# `web <image ID>`, the lines of $W/release-images.
pull_release_images() {
    local server_id web_id
    docker pull "$SERVER:$1" >&2 || stop "$SERVER:$1 cannot be pulled: the release commit must be one whose docker-build-server job ran green; nothing was changed"
    docker pull "$WEB:$1" >&2 || stop "$WEB:$1 cannot be pulled: the release commit must be one whose docker-build-web job ran green; nothing was changed"
    server_id=$(image_id "$SERVER:$1")
    web_id=$(image_id "$WEB:$1")
    [ -n "$server_id" ] && [ -n "$web_id" ] || stop "the pulled release images have no image ID; nothing was changed"
    printf 'server %s\nweb %s\n' "$server_id" "$web_id"
}

# release_migrations_of <sha> <what a STOP leaves>: the migrations of a release commit fetched
# into turing's checkout, read through git (as release_migrations prints them).
release_migrations_of() {
    local listed
    listed=$(git -C "$REPO" ls-tree --name-only "$1" server/migrations-sql/)
    release_migrations "$2" "$listed"
}

# check_out_release <sha> <directory>: a worktree of turing's checkout at the release commit.
check_out_release() {
    git -C "$REPO" worktree add --detach "$2" "$1"
    [ "$(git -C "$2" rev-parse --short=8 HEAD)" = "$1" ] || stop "$2 is not at $1"
}

# render_release <checkout> <directory>: the release's files rendered with production's
# config.yml; the compose file must name the web's image once, as a plain line.
render_release() {
    local lines
    bash "$1/deployment/render.sh" "$2" "$REPO/deployment/config.yml"
    lines=$(web_lines "$2/docker-compose.yml" '')
    if [ "$lines" != 1 ]; then
        stop "the staged compose file has $lines image lines '$WEB', not 1"
    fi
}

# build_import_image <checkout> <sha>: the image with the import tool, qa-migrate:<sha>.
build_import_image() {
    (cd "$1/server" && docker build -f Dockerfile.migrate -t "qa-migrate:$2" .)
}

# set_release_aside <sha> [<directory>]: the records of the release checked out go into a
# directory of their own, $W/release-<sha>-<UTC time to the nanosecond> unless named (its rendered
# files, sha, image IDs, O2's checksums and the reports; a release can be set aside more than
# once), then its worktree is removed. ASIDE names the directory. A directory that is there
# already stops it (mkdir): server-update's STOP then names a new one.
set_release_aside() {
    local file
    ASIDE=${2:-$W/release-$1-$(date -u +%Y%m%dT%H%M%S%NZ)}
    mkdir "$ASIDE"
    for file in staged sha release-images o2-compared.sha256 check.txt import.txt import-again.txt; do
        if [ -e "$W/$file" ]; then
            mv "$W/$file" "$ASIDE/"
        fi
    done
    git -C "$REPO" worktree remove "$W/src"
}

# --- A new server ---------------------------------------------------------------------------
# The start lines day step 4 and server-update require word for word (server/src/auth/mod.rs
# holds them to what the server logs).
PROXIES_WANT='auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)'
LEGACY_WANT='auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release'

# check_started_server <image ID> <the release's migrations> <way out>: the checks of "After a
# server update" on the server just started, each a STOP that ends with the way out (the new
# server is left running): qa-server runs exactly that image and logs `Listening on` within
# 60 s; its start line about the trusted proxies names traefik's address alone (what O1 required
# of turing's config.yml), it logs that the Interossea login's legacy routes are on (cached old
# bundles renew without pause on a 404), and nothing mentions a dev login; _sqlx_migrations has
# exactly the release's migrations with success = t; pg-owner-check.sql of the release passes.
check_started_server() {
    local want=$1 migrations=$2 way_out=$3 runs log proxies release_versions applied_versions
    runs=$(container_image qa-server)
    [ "$runs" = "$want" ] || stop "qa-server runs image '$runs', not '$want': $way_out"
    wait_until_listening "the new server" "$way_out"
    log=$LISTEN_LOG
    if grep -qi 'dev login' <<<"$log"; then
        stop "the new server's log mentions the dev login: $(grep -i -m 1 'dev login' <<<"$log"); $way_out"
    fi
    proxies=$(grep '^auth: trusted proxies: ' <<<"$log" | sort -u || true)
    [ "$proxies" = "$PROXIES_WANT" ] ||
        stop "the new server logs '${proxies:-no line about its trusted proxies}', not '$PROXIES_WANT': fix reverseProxy.trustedProxies in turing's config.yml; $way_out"
    grep -qxF "$LEGACY_WANT" <<<"$log" ||
        stop "the new server does not log '$LEGACY_WANT': its qa-server.yml lacks auth.interosseaLegacyRoutes: true, and cached old bundles would renew without pause; $way_out"
    release_versions=$(cut -d' ' -f1 <<<"$migrations")
    applied_versions=$(applied_versions ": $way_out")
    [ "$applied_versions" = "$release_versions" ] ||
        stop "_sqlx_migrations has the migrations '${applied_versions//$'\n'/ }' with success = t, not '${release_versions//$'\n'/ }' of the release: $way_out"
    docker exec -i qa-pg psql -X -q -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg <"$W/src/deployment/pg-owner-check.sql" ||
        stop "pg-owner-check.sql names objects qa_app does not own (above): $way_out"
}
