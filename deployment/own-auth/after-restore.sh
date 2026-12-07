#!/usr/bin/env bash
# After a restore inside the own login's window (README "The own login", "A restore inside the
# window"): the dump restored into a fresh database, qa-server stopped (or no qa-server container).
# Makes _sqlx_migrations and the parked rows fit the build QA_SERVER_IMAGE_TAG names, so that it
# starts on the database without applying a migration again over what it made and without a row
# it does not know (VersionMissing). The build's migrations: the release $W/sha names has those of
# $W/src, the build $W/pre-second-factor records those it recorded, the build from before the own
# login 0001, the release $W/previous names (a stop of server-update between its swap and the
# start) those of its commit in turing's checkout; any other tag is the release of "After the
# window" when its commit descends from the release $W/sha names (git merge-base) and its
# migrations extend those of $W/src. Every parked file must fit the release checked out and the
# tagged release (as "Forward again" holds them), every restored row the build's file of its
# version, no row may have success = f, and a database without the own login's tables is only the
# build from before the own login's. Then, for each version after 0001 that $W/src, the tagged
# release, the restored rows or the parked rows name, all of it decided before anything changes;
# what a migration makes is the tables its file creates and the columns it adds, all or none of
# them, but for what a later migration of the same release drops or renames:
#   - its row restored: the build must have it (otherwise the STOP names the step that parks it
#     and starts that build, after which qa-server is stopped and this runs again), and a
#     parked file must be that row; the file then names this database;
#   - its row not restored, what it makes there: a parked file must hold its row, which goes
#     back when the build has it, and the file names this database;
#   - its row not restored, what it makes not there: a parked file moves to
#     $W/not-restored-<UTC time to the nanosecond>[-<n>]/ (the build applies a migration it has
#     at its start).
# The file of a parked row's migration comes from $W/src, the tagged release or a release set
# aside ($W/release-<sha>-…); without one it stops. A failure while it writes (a row put back, a
# file named or moved) ends with a STOP to run it again: it decides from what is there then.
#
# Stops, with nothing changed: the own login was abandoned; the window is closed; docker does not
# answer; qa-server runs; a server-update stopped in its swap; no release is checked out; no
# QA_SERVER_IMAGE_TAG; a tag of none of the builds above, or of a commit turing's checkout does
# not have; a parked file that does not fit; qa-pg does not answer; a restored row that is not the
# build's file; a row with success = f; no tables of the own login under another build than the
# one from before it; a restored row the build lacks; a parked file that is not the restored row;
# a parked row whose migration's file no release here has, or that is not that file's row; a
# migration file that cannot be read; a parked row of a migration that makes nothing to look for;
# some but not all of what a migration makes (no fresh database); what a migration makes without
# its row, restored or parked.
#
#     bash deployment/own-auth/on-turing.sh after-restore
#
# Success line: RESTORE FITS <tag>: docker compose -p results up -d --no-deps qa-server NEXT

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

cd "$RESULTS"
not_abandoned
[ ! -e "$WINDOW_CLOSED" ] || stop "the window is closed ($WINDOW_CLOSED): a restore needs nothing of this step; nothing was changed"
CONTAINERS=$(docker ps -a --format '{{.Names}}') || stop "docker does not answer; nothing was changed"
RUNNING=false
if grep -qx qa-server <<<"$CONTAINERS"; then
    RUNNING=$(docker inspect qa-server --format '{{.State.Running}}') || stop "docker cannot say whether qa-server runs; nothing was changed"
fi
[ "$RUNNING" = false ] || stop "qa-server runs: docker compose -p results stop qa-server, then this again; nothing was changed"
[ -z "$(half_swap)" ] || stop "the restore waits for a server-update that stopped in its swap$(half_swap); then this again; nothing was changed"
MIGRATIONS=$(checked_out_migrations "nothing was changed")
TAG=$(server_tag)
[ -n "$TAG" ] || stop "results/.env names no QA_SERVER_IMAGE_TAG: set the tag of the build that is to start on this database, then this again; nothing was changed"
TAG_MIGRATIONS=
# The build's migrations and how its files are read; what parks a restored row the build lacks
# (the way back to that build, or nothing for a release).
FILE_OF=(checked_out_file)
PARKS=
if [ "$TAG" = "$(cat "$W/sha" 2>/dev/null)" ]; then
    BUILD_FILES=$MIGRATIONS
elif [ -s "$W/pre-second-factor/migrations" ] && [ "$TAG" = "$(cat "$W/pre-second-factor/server-tag")" ]; then
    BUILD_FILES=$(grep -E "^($(paste -sd'|' "$W/pre-second-factor/migrations")) " <<<"$MIGRATIONS")
    PARKS=server-back
elif [ "$TAG" = "$(cat "$W/pre-own-auth/server-tag" 2>/dev/null)" ]; then
    BUILD_FILES=$(head -n 1 <<<"$MIGRATIONS")
    PARKS=back1-old-server
else
    LISTED=$(git -C "$REPO" ls-tree --name-only "$TAG" server/migrations-sql/) ||
        stop "turing's checkout has no commit $TAG, the tag QA_SERVER_IMAGE_TAG names: git -C $REPO fetch origin, then this again; nothing was changed"
    TAG_MIGRATIONS=$(release_migrations "nothing was changed" "$LISTED")
    if [ "$TAG" != "$(sed -n 's/^sha //p' "$W/previous" 2>/dev/null)" ] &&
        { ! git -C "$REPO" merge-base --is-ancestor "$(cat "$W/sha")" "$TAG" ||
            [ "$(head -n "$(wc -l <<<"$MIGRATIONS")" <<<"$TAG_MIGRATIONS")" != "$MIGRATIONS" ] || [ "$TAG_MIGRATIONS" = "$MIGRATIONS" ]; }; then
        stop "QA_SERVER_IMAGE_TAG is '$TAG': not the release $W/sha names, not the build $W/pre-second-factor records, not the build from before the own login, not the release $W/previous names, and not a later release whose migrations extend those of the release checked out, as the release of \"After the window\" does; set the tag of the build that is to start on this database, then this again; nothing was changed"
    fi
    BUILD_FILES=$TAG_MIGRATIONS
    FILE_OF=(release_file_of "$TAG")
fi
BUILD=$(cut -d' ' -f1 <<<"$BUILD_FILES")
parked_rows_fit_release "$MIGRATIONS" "nothing was changed" checked_out_file
[ -z "$TAG_MIGRATIONS" ] || parked_rows_fit_release "$TAG_MIGRATIONS" "nothing was changed" release_file_of "$TAG"
ROWS=$(applied_versions "; nothing was changed")
FAILED=$(owner_sql "SELECT coalesce(string_agg(version::text, ' ' ORDER BY version), '') FROM _sqlx_migrations WHERE NOT success") ||
    stop "cannot read _sqlx_migrations; nothing was changed"
[ -z "$FAILED" ] || stop "the restored _sqlx_migrations has migration $FAILED with success = f, which no server starts on: restore another dump into a fresh database; nothing was changed"
applied_rows_are_release_files "$BUILD_FILES" "nothing was changed" "${FILE_OF[@]}"
TABLES=$(own_login_tables "nothing was changed")
[ "$TABLES" = t ] || [ "$BUILD" = 1 ] ||
    stop "the restored database has no tables of the own login (a dump from before it): only the build from before the own login starts on it, and the way there is \"Going back\" (back1-old-server, which starts that build); then docker compose -p results stop qa-server and after-restore again; nothing was changed"
OID=$(database_oid "nothing was changed")

# find_migration <version>: TEXT, its file, and FILE_CMD, the command that prints it, from $W/src,
# the tagged release or a release set aside; both empty when none of them has it. At the top level
# (never in $(…)), so that its STOPs stop.
find_migration() {
    local name dir sha listed checksum
    TEXT=
    FILE_CMD=()
    name=$(sed -n "s/^$1 //p" <<<"$MIGRATIONS")
    if [ -n "$name" ]; then
        FILE_CMD=(cat "$W/src/server/migrations-sql/$name")
    else
        name=$(sed -n "s/^$1 //p" <<<"$TAG_MIGRATIONS")
        if [ -n "$name" ]; then
            FILE_CMD=(release_file_of "$TAG" "$name")
        else
            # The release set aside whose file is the parked row's (its checksum); else the first
            # that has the version, which the row is then held against.
            for dir in "$W"/release-*/; do
                [ -s "$dir/sha" ] || continue
                sha=$(cat "$dir/sha")
                listed=$(git -C "$REPO" ls-tree --name-only "$sha" server/migrations-sql/) ||
                    stop "turing's checkout has no commit $sha, the release set aside in $dir: git -C $REPO fetch origin, then this again; nothing was changed"
                name=$(sed -n "s#^server/migrations-sql/\\($(printf '%04d' "$1")_[^/]*\\.sql\\)\$#\\1#p" <<<"$listed")
                [ -n "$name" ] || continue
                [ "${#FILE_CMD[@]}" -gt 0 ] || FILE_CMD=(release_file_of "$sha" "$name")
                checksum=$(release_file_of "$sha" "$name" | sha384sum | cut -d' ' -f1) ||
                    stop "cannot read $name of $sha in turing's checkout; nothing was changed"
                if [ -e "$(parked_row_file "$1")" ] && [ "$(cut -f5 "$(parked_row_file "$1")" | sed 's/^\\\\x//')" = "$checksum" ]; then
                    FILE_CMD=(release_file_of "$sha" "$name")
                    break
                fi
            done
        fi
    fi
    if [ "${#FILE_CMD[@]}" -gt 0 ]; then
        TEXT=$("${FILE_CMD[@]}") || stop "cannot read the file of migration $1 (${FILE_CMD[*]}); nothing was changed"
    fi
}
# made_by <version>: MADE, what its file in TEXT makes ("<table>|" or "<table>|<column>", one per
# line), but for what a later migration of $W/src or the tagged release drops or renames. At the top
# level, so that its STOPs stop. The list of what is dropped always has a line ("-|-", which no
# table is): busybox grep takes an empty pattern file as matching every line.
made_by() {
    local later='' name text
    while read -r _ name; do
        text=$(cat "$W/src/server/migrations-sql/$name") || stop "cannot read $W/src's $name; nothing was changed"
        later="$later$text"$'\n'
    done < <(awk -v v="$1" '$1 > v' <<<"$MIGRATIONS")
    while read -r _ name; do
        [ -n "$name" ] || continue
        text=$(release_file_of "$TAG" "$name") || stop "cannot read $name of $TAG in turing's checkout; nothing was changed"
        later="$later$text"$'\n'
    done < <(awk -v v="$1" '$1 > v' <<<"$TAG_MIGRATIONS")
    MADE=$(awk '/^CREATE TABLE [a-z_]+ \($/ { print $3 "|" } /^ALTER TABLE [a-z_]+$/ { table = $3 } /^    ADD COLUMN [a-z_]+ / { print table "|" $3 }' <<<"$TEXT" |
        grep -vxF -f <(awk '/^DROP TABLE / { line = $0; sub(/^DROP TABLE (IF EXISTS )?/, "", line); sub(/;.*$/, "", line); sub(/ +(CASCADE|RESTRICT)$/, "", line); n = split(line, dropped, / *, */); for (i = 1; i <= n; i++) print dropped[i] "|" } /^ALTER TABLE [a-z_]+$/ { table = $3 }
            /^    (DROP|RENAME) COLUMN / { name = ($3 == "IF") ? $5 : $3; sub(/[,;]$/, "", name); print table "|" name } /^    RENAME TO / { print table "|" } END { print "-|-" }' <<<"$later") || true)
}
made_there() { # <version> <what it makes>: all or none of it there; a STOP otherwise
    local values there
    values=$(sed -E "s/^([a-z_]*)\\|([a-z_]*)$/('\\1', '\\2')/" <<<"$2" | paste -sd,)
    there=$(owner_sql "SELECT CASE count(*) FILTER (WHERE x.there) WHEN 0 THEN 'none' WHEN count(*) THEN 'all' ELSE 'some' END FROM (VALUES $values) v(t, c), LATERAL (SELECT CASE WHEN v.c = '' THEN to_regclass('public.' || v.t) IS NOT NULL ELSE EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = v.t AND column_name = v.c) END AS there) x") ||
        stop "cannot look for what migration $1 makes; nothing was changed"
    [ "$there" != some ] ||
        stop "the restored database has some but not all of what migration $1 makes ($(sed 's/|$//; s/|/./' <<<"$2" | paste -sd' ')): no restore into a fresh database (a --clean restore keeps what the dump lacks); nothing was changed"
    echo "$there"
}

PUT_BACK=
NAMES=
MOVE=
for version in $( (cut -d' ' -f1 <<<"$MIGRATIONS"; cut -d' ' -f1 <<<"$TAG_MIGRATIONS"; echo "$ROWS"; parked_versions) | grep . | sort -nu); do
    [ "$version" != 1 ] || continue
    file=$(parked_row_file "$version")
    if grep -qx "$version" <<<"$ROWS"; then
        if ! grep -qx "$version" <<<"$BUILD"; then
            [ -z "$PARKS" ] ||
                stop "the restored database has the row of migration $version, which the build $TAG does not have: $PARKS parks it and starts that build; then docker compose -p results stop qa-server and after-restore again; nothing was changed"
            stop "the restored database has the row of migration $version, which the release $TAG does not have: a dump taken while another release with that migration ran (the release of \"After the window\", or a release set aside), which goes back only under that release's tag; nothing was changed"
        fi
        if [ -e "$file" ]; then
            [ "$(owner_sql "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT")" = "$(cat "$file")" ] ||
                stop "$file is not the restored row of migration $version, and a parked row is never written over: move it away if the restored row is the one to keep, then this again; nothing was changed"
            NAMES="$NAMES $version"
        fi
        continue
    fi
    find_migration "$version"
    if [ -z "$TEXT" ]; then
        stop "$file holds the row of migration $version, whose file neither the release checked out, the tagged release nor a release set aside in $W has: whether the restored database has what it makes cannot be told; move it out of $W when the dump is from before that migration, then this again; nothing was changed"
    fi
    if [ "${FILE_CMD[0]}" = release_file_of ] && [ "${FILE_CMD[1]}" != "$TAG" ] &&
        [ "$(cut -f5 "$file" | sed 's/^\\\\x//')" != "$("${FILE_CMD[@]}" | sha384sum | cut -d' ' -f1)" ]; then
        stop "$file is not the row of migration $version of the release set aside (${FILE_CMD[1]}): a migration never changes after it ran in production; nothing was changed"
    fi
    made_by "$version"
    if [ -z "$MADE" ]; then
        [ ! -e "$file" ] || stop "migration $version makes nothing to look for (no table it creates, no column it adds that stays), so its parked row cannot be decided here. Decide by hand: a dump from before that migration, move $file out of $W; one from after it, when the build has the migration, put the row back (docker exec -i qa-pg psql -X -U qa_owner -d queer-augsburg -c 'COPY _sqlx_migrations FROM STDIN' <$file); then this again; nothing was changed"
        continue
    fi
    THERE=$(made_there "$version" "$MADE")
    if [ "$THERE" = none ]; then
        if [ -e "$file" ]; then MOVE="$MOVE $version"; fi
    elif [ ! -e "$file" ]; then
        # The newest copy moved away: by the time in the directory's name, then its -<n>.
        AWAY=$(for moved in "$W"/not-restored-*/"$(basename "$file")"; do
            [ -e "$moved" ] || continue
            stamp=${moved%/*}
            stamp=${stamp##*/not-restored-}
            n=${stamp#*Z}
            n=${n#-}
            echo "${stamp%%Z*} ${n:-1} $moved"
        done | sort -k1,1 -k2,2n | tail -n 1 | cut -d' ' -f3-)
        if [ -n "$AWAY" ]; then
            stop "the restored database has what migration $version makes but neither its row nor a parked one: a build with it would apply it again over that; a parked row moved away earlier is $AWAY: move it back into $W, then this again; nothing was changed"
        fi
        stop "the restored database has what migration $version makes but neither its row nor a parked one: a build with it would apply it again over that; restore a dump that has its row, or put its parked row back into $W from a copy of it, then this again; nothing was changed"
    else
        if grep -qx "$version" <<<"$BUILD"; then PUT_BACK="$PUT_BACK $version"; fi
        NAMES="$NAMES $version"
    fi
done

# From here on it writes; a failure ends with this STOP (a STOP of its own says what to do).
trap 'status=$?; [ "$status" = 0 ] || [ -n "${STOPPED:-}" ] || echo "STOP: after-restore stopped while it wrote (above): run it again, it decides from what is there then" >&2' EXIT
for version in $PUT_BACK; do
    # The one command that needs stdin gets the parked row from its file.
    docker exec -i qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -At \
        -c "COPY _sqlx_migrations FROM STDIN" <"$(parked_row_file "$version")"
    echo "migration $version: parked row put back"
done
for version in $NAMES; do
    file=$(parked_row_file "$version")
    echo "$OID" >"${file%.row}.database.new"
    mv "${file%.row}.database.new" "${file%.row}.database"
    echo "migration $version: its parked row names this database (OID $OID)"
done
if [ -n "$MOVE" ]; then
    # Named to the nanosecond, and never over a directory that is there: a name taken already
    # (two runs at one time) gets the next free -<n>.
    BASE=$W/not-restored-$(date -u +%Y%m%dT%H%M%S%NZ)
    AWAY=$BASE
    n=1
    until mkdir "$AWAY" 2>/dev/null; do
        [ -e "$AWAY" ] || stop "cannot make $AWAY: run it again, it decides from what is there then"
        n=$((n + 1))
        AWAY=$BASE-$n
    done
    for version in $MOVE; do
        file=$(parked_row_file "$version")
        mv "$file" "$AWAY/"
        if [ -e "${file%.row}.database" ]; then mv "${file%.row}.database" "$AWAY/"; fi
        echo "migration $version: not in the restored database, its parked row moved to $AWAY"
    done
fi
echo "RESTORE FITS $TAG: docker compose -p results up -d --no-deps qa-server NEXT"
