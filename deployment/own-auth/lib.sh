# shellcheck shell=bash
# What every step of the own login's rollout shares (deployment/README.md "The own login").
# on-turing.sh sends it to turing in front of the step, on bash's standard input; a step run
# as a file of its own sources it, and it then refuses: a step runs only through on-turing.sh.
#
# OWN_AUTH_W and OWN_AUTH_REPO move the two directories for deployment/tests/own-auth-drill.sh;
# nothing on turing sets them.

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
WEB=firstdorsal/queer-augsburg-web
# shellcheck disable=SC2034 # read by the steps, not by lib.sh
SERVER=firstdorsal/queer-augsburg-server

# The marker the steps look for (lib.sh came first on the stream).
own_auth_lib() { :; }

# To stderr, so that a STOP inside $(…) is seen too (the substitution then fails, and the
# step with it).
stop() {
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

# The migrations of the release checked out in $W/src, as release_migrations prints them.
checked_out_migrations() { # <what a STOP leaves>
    local names
    [ -d "$W/src/server/migrations-sql" ] || stop "$W/src has no server/migrations-sql: no release is checked out; $1"
    names=$(ls "$W/src/server/migrations-sql") || stop "cannot list $W/src/server/migrations-sql; $1"
    release_migrations "$1" "$names"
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

# later_rows_to_park <what a STOP leaves>: what "Going back" can find out about the rows to park
# while qa-server still runs, so that a refusal leaves the site as it is. Copies the row of
# every later migration _sqlx_migrations has into <its file>.new (over what an earlier run left
# there) and checks the copy as a row. A parked file is never written over: a row whose file is
# there already ("Forward again" put the row back and left the file) must be the row in that
# file. Prints the versions to park.
later_rows_to_park() {
    local unchanged=$1 applied version file fault
    applied=$(applied_later_versions "$unchanged") || exit 1
    for version in $applied; do
        file=$(parked_row_file "$version")
        owner_sql "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT" >"$file.new" ||
            stop "cannot copy migration $version's row of _sqlx_migrations; $unchanged"
        fault=$(row_fault "$file.new" "$version")
        [ -z "$fault" ] || stop "the copy of migration $version's row ($file.new) $fault; $unchanged"
        if [ -e "$file" ]; then
            cmp -s "$file.new" "$file" ||
                stop "$file is not the row _sqlx_migrations has of migration $version (copied to $file.new), and a parked row is never written over: compare the two, move $file away if the table's row is the one to keep, then run this again; $unchanged"
        fi
        echo "$version"
    done
}

# park_later_rows <the versions later_rows_to_park printed>: "Going back" parks them once
# qa-server is stopped. Each checked copy gets its file's name unless that file is there (it
# holds the same row), then the rows are deleted in one statement. A file without its row in
# the table is parked already.
park_later_rows() {
    local versions=$1 version file
    for version in $(parked_versions); do
        grep -qx "$version" <<<"$versions" || echo "migration $version is parked already ($(parked_row_file "$version"))"
    done
    if [ -z "$versions" ]; then
        echo "no migration after 0001 is in _sqlx_migrations: nothing to park"
        return 0
    fi
    for version in $versions; do
        file=$(parked_row_file "$version")
        if [ -e "$file" ]; then
            rm "$file.new"
        else
            mv "$file.new" "$file"
        fi
    done
    owner_sql "DELETE FROM _sqlx_migrations WHERE version IN (${versions//$'\n'/,})"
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

# The parked versions the release (as release_migrations prints it) does not have, one per line.
parked_versions_release_lacks() { # <the release's migrations>
    local version
    for version in $(parked_versions); do
        grep -q "^$version " <<<"$1" || echo "$version"
    done
}

# applied_rows_fit_release <the release's migrations> <what a STOP leaves>: a row of a version
# the release does not have must not be in the table, since the release's server would refuse
# the database. "Forward again" asks while qa-server still runs.
applied_rows_fit_release() {
    local migrations=$1 unchanged=$2 applied version
    applied=$(applied_later_versions "$unchanged")
    for version in $applied; do
        grep -q "^$version " <<<"$migrations" ||
            stop "_sqlx_migrations has migration $version, which the release does not have: \"Going back\" step 1 parks its row, then this again; $unchanged"
    done
}

# restore_parked_rows <the release's migrations> <what a STOP leaves>: "Forward again" puts
# back, ascending, the parked row of every version the release has and _sqlx_migrations lacks
# (parked_rows_fit_release checked them). The file stays: the row is in it and in the table.
restore_parked_rows() {
    local migrations=$1 unchanged=$2 applied parked version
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
            echo "migration $version is neither applied nor parked: day step 3 applies it"
        fi
    done <<<"$migrations"
}

short_sha() { # <value> <what>: a short sha as CI tags the images (8 hex digits)
    [[ $1 =~ ^[0-9a-f]{8}$ ]] || stop "$2 is '$1', not a short sha (8 hex digits); nothing was changed"
}

server_tag() { # the tag QA_SERVER_IMAGE_TAG of results/.env names
    sed -n 's/^QA_SERVER_IMAGE_TAG=//p' "$RESULTS/.env"
}

# Day step 1 kept the way back (the tag from before the own login): without it "Going back" has
# no server to go back to, so no step of an attempt runs before it.
way_back_kept() {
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
        stop "QA_SERVER_IMAGE_TAG is '$tag', not '$old' that day step 1 noted from before the own login: from the new server the way here is \"Going back\"; nothing was changed"
}

image_id() { # <image>: its local image ID, empty when it is not there
    docker image inspect "$1" --format '{{.Id}}' 2>/dev/null || true
}

container_image() { # <container>: the image ID it runs
    docker inspect "$1" --format '{{.Image}}'
}

# The image IDs O1 pulled for the release (`server <id>` and `web <id>`); empty without them.
release_image() { # <server|web>
    if [ -s "$W/release-images" ]; then sed -n "s/^$1 //p" "$W/release-images"; fi
}

web_lines() { # <file> <suffix regex>: how many image lines name the web with that suffix
    grep -cE "^ *image: $WEB$2\$" "$1" || true
}

# set_web_image <suffix regex of the line it replaces> <image>: the web's image line of the
# live compose file, at any indentation (`render.sh` re-serialises the file, two spaces for
# production's config), then compose must name the new image. compose's output is read whole
# first: `grep -q` stops at its match, and compose, still writing, fails on the closed pipe.
set_web_image() {
    local images
    sed -i -E "s#^( *image: )$WEB$1\$#\\1$2#" "$RESULTS/docker-compose.yml"
    images=$(cd "$RESULTS" && docker compose -p results config --images)
    grep -qxF "$2" <<<"$images" || stop "compose does not name $2 after the edit of docker-compose.yml"
}

# The dumps of day step 2: pre-own-auth-<UTC date>-<time>-<nanoseconds>.
dump_name_ok() {
    [[ $1 =~ ^pre-own-auth-[0-9]{8}-[0-9]{6}-[0-9]{9}$ ]]
}
