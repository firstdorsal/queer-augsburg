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
