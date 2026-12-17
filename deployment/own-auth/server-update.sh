#!/usr/bin/env bash
# A new server release inside the window, without the downtime of the day (README "The own
# login", "Server updates until After the window"): the release of the second factor, whose
# migration the server from before cannot run on once applied, and every fix release after it.
# One short sha for both images (CI builds both for the last commit of every push to main). In
# this order:
#   - nothing is changed before: the own login was not abandoned; qa-server runs the release $W/sha
#     names (its tag and the image ID O1 or the last server-update pulled), or, after server-back,
#     the build $W/pre-second-factor records, or, after a stop between the swap and the start of a
#     later release, the release $W/previous names (with $W/sha the release asked for). The record
#     is the way back to the build from before the second factor and is never written over: while
#     that build runs it must be the record (tag, image ID, the versions _sqlx_migrations has with
#     success = t); while a later release runs the record stays, its tag and image must differ from
#     the running ones and the applied versions must be more than the record's (a version whose row
#     a stopped run of this put back from its parked file counts as the record's while the recorded
#     build runs). qa-pg logs failing statements tersely (lib.sh, log_errors_tersely); both images
#     can be pulled; the release's migrations are an unbroken 0001, 0002, …, each applied one and
#     each parked row is the release's file, the table has no version the release lacks, a parked
#     row to put back comes from this database; the old release's worktree has no changes of its
#     own;
#   - a release other than $W/sha's is checked out next to it ($W/src.new) and rendered with
#     production's config.yml ($W/staged.new), compared with results/ as O2 compares them: the
#     compose file (the web's image line apart, pinned there), config/, email-templates/ and
#     data/ (the backup job's own state apart) must be the same: this step changes no rendered
#     file. Its import image is built. Then a dump of the database, checked by that release's
#     pg-restore-check.sh --live-may-differ (the old server runs on), named
#     pre-second-factor-<UTC date>-<time>-<ns>, listed in $W/dumps only after its check passed
#     and removed again when it fails. A failure up to here removes the checkout and the
#     rendered files again (the import image stays, and the STOP says so);
#   - the record's missing files are written, each through .new (a failure names the dump that
#     is listed and the record files there are); $W/previous names the release set aside; its
#     records go into $W/release-<old sha>-<UTC time> and its worktree is removed (its import
#     image stays for the cleanup of "After the window"); the new one's checkout, rendered files,
#     image IDs and sha take their place. A stop in between names the commands still needed;
#   - the release's image is pulled again and must still be the one recorded;
#   - the parked row of every version the release has and _sqlx_migrations lacks goes back
#     (after server-back);
#   - the tag is set and qa-server starts; the new server applies the rest of the release's
#     migrations at its start; then the checks of day step 4 (image, `Listening on`, the start
#     lines, exactly the release's migrations with success = t, pg-owner-check.sql of the release),
#     after which $W/previous goes;
#   - it prints how many accounts have a second factor and how many of their live sessions proved
#     none (no login from now on), which web runs, and the two steps next (counts that cannot be
#     read end with a STOP that says the update is done).
# The same release once more (after server-back, or after a stop between the swap and the start)
# keeps its checkout, rendered files and import image, and takes its dump before it puts a row
# back.
#
# Stops, with nothing changed: no short sha; the own login was abandoned; no release checked out;
# qa-server runs none of the builds above, or runs the release asked for already; a record that does
# not fit what runs; _sqlx_migrations cannot be read; log_error_verbosity not terse, for qa_app, a
# role, the database or the configuration files; an image that cannot be pulled, has no image ID, or
# (the same release again) names another build than recorded; the checkout or rendered files of a
# cut-off run; migrations that do not fit; a parked row of another database; changes in the old
# release's worktree. After the checkout, with it and the rendered files removed again: the checkout
# is not at the commit, the render, a staged compose file without exactly one plain web image line,
# a rendered file that differs, the import image's build, a dump that fails or fails its check
# (removed again). Every later STOP ends with its way out: after the dump, the dump listed and the
# record files and new records (previous.new, release-images.new, sha.new) there are, then this
# again; in the swap, the commands that finish it, then this again; while the image is pulled again
# or a row goes back (the old server runs on), this again or server-back; after the tag is set,
# server-back.
#
#     bash deployment/own-auth/on-turing.sh server-update <short sha>
#
# Success line: SERVER UPDATED TO <sha> (<image ID>): web-update <sha> AND day9-upload NEXT

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

SHA=${1:-}
short_sha "$SHA" "the release"
cd "$RESULTS"
if [ -e "$W/abandoned" ]; then
    stop "the own login was abandoned ($W/abandoned): there is no release to update; nothing was changed"
fi
[ -s "$W/sha" ] || stop "no release is checked out in $W$(half_swap); nothing was changed"
OLD=$(cat "$W/sha")
BACK=$W/pre-second-factor
PREVIOUS=$W/previous
TAG=$(server_tag)
RUNS=$(container_image qa-server) || stop "docker cannot say which image qa-server runs; nothing was changed"
previous() { # <sha|server>: what $W/previous names
    if [ -s "$PREVIOUS" ]; then sed -n "s/^$1 //p" "$PREVIOUS"; fi
}
if [ "$TAG" = "$OLD" ] && [ "$RUNS" = "$(release_image server)" ]; then
    [ "$SHA" != "$OLD" ] || stop "qa-server runs release $SHA already; nothing was changed"
elif [ "$SHA" = "$OLD" ] && [ -n "$(previous sha)" ] && [ "$TAG" = "$(previous sha)" ] && [ "$RUNS" = "$(previous server)" ]; then
    : # A stop between the swap and the start: the release set aside still runs.
elif ! [ -s "$BACK/server-tag" ] || [ "$TAG" != "$(cat "$BACK/server-tag")" ] || [ "$RUNS" != "$(cat "$BACK/server-image" 2>/dev/null)" ]; then
    stop "qa-server runs tag '$TAG' (image '$RUNS'): not release $OLD that $W/sha names (image '$(release_image server)'), not the build $BACK records, and not the release $PREVIOUS names with $SHA checked out; nothing was changed"
fi
APPLIED=$(applied_versions "; nothing was changed")
not_put_back() { # <applied versions> <recorded versions>: the applied versions but those put back
    local version file row
    for version in $1; do
        file=$(parked_row_file "$version")
        if ! grep -qx "$version" <<<"$2" && [ -e "$file" ]; then
            row=$(owner_sql "COPY (SELECT * FROM _sqlx_migrations WHERE version = $version) TO STDOUT") ||
                stop "cannot copy migration $version's row of _sqlx_migrations; nothing was changed"
            if [ "$row" = "$(cat "$file")" ]; then continue; fi
        fi
        echo "$version"
    done
}
# The record is the way back to the build from before the second factor, never written over.
refuse_other_record() { # <file> <value>
    if [ -e "$BACK/$1" ] && [ "$(cat "$BACK/$1")" != "$2" ]; then
        stop "$BACK/$1 records '$(paste -sd' ' "$BACK/$1")', not '$(paste -sd' ' <<<"$2")' of the build that runs now, and a recorded way back is never written over; nothing was changed"
    fi
}
if [ -s "$BACK/server-tag" ] && [ "$TAG" != "$(cat "$BACK/server-tag")" ]; then
    # A later release runs: the second factor's, or a fix after it. The record stays; it names a
    # build with fewer migrations than run now, or it is the record of another attempt.
    [ -s "$BACK/server-image" ] && [ -s "$BACK/migrations" ] ||
        stop "$BACK has a server-tag but not its server-image and migrations; nothing was changed"
    [ "$RUNS" != "$(cat "$BACK/server-image")" ] ||
        stop "qa-server runs image $RUNS, the one $BACK records under another tag; nothing was changed"
    NOT_APPLIED=$(grep -vxF -f <(printf '%s\n' "$APPLIED") "$BACK/migrations" || true)
    BEYOND=$(grep -vxF -f "$BACK/migrations" <(printf '%s\n' "$APPLIED") || true)
    if [ -n "$NOT_APPLIED" ] || [ -z "$BEYOND" ]; then
        stop "$BACK/migrations ($(paste -sd' ' "$BACK/migrations")) are not fewer than the migrations applied now ($(paste -sd' ' <<<"$APPLIED")): a record of another attempt; move $BACK away, then this again; nothing was changed"
    fi
else
    refuse_other_record server-tag "$TAG"
    refuse_other_record server-image "$RUNS"
    # After server-back, a server-update that put a parked row back and then stopped (a later row,
    # the pull) leaves that row in the table while the recorded build runs on: a version the
    # record lacks whose row is its parked file byte for byte counts as put back, not as the
    # build's.
    BUILD_ROWS=$APPLIED
    if [ -s "$BACK/migrations" ]; then BUILD_ROWS=$(not_put_back "$APPLIED" "$(cat "$BACK/migrations")"); fi
    refuse_other_record migrations "$BUILD_ROWS"
fi
log_errors_tersely
IMAGES=$(pull_release_images "$SHA")
NEW_SRC=$W/src.new
NEW_STAGED=$W/staged.new
UNCHANGED="nothing was changed"
OLDER="a release older than the one that runs is no update"
if [ "$SHA" = "$OLD" ]; then
    [ "$IMAGES" = "$(cat "$W/release-images")" ] ||
        stop "the images of $SHA are now '$(paste -sd' ' <<<"$IMAGES")', not '$(paste -sd' ' "$W/release-images")' that $W/release-images records: a tag was pushed again; nothing was changed"
    MIGRATIONS=$(checked_out_migrations "$UNCHANGED")
    parked_rows_fit_release "$MIGRATIONS" "$UNCHANGED" checked_out_file
    applied_rows_are_release_files "$MIGRATIONS" "$UNCHANGED" checked_out_file
else
    [ -z "$(half_swap)" ] || stop "a server-update stopped in its swap$(half_swap); nothing was changed"
    if [ -e "$NEW_SRC" ] || [ -e "$NEW_STAGED" ]; then
        stop "an earlier server-update was cut off before it could clean up: git -C $REPO worktree remove --force $NEW_SRC; rm -r $NEW_STAGED, then this again; nothing was changed"
    fi
    [ -z "$(git -C "$W/src" status --porcelain --untracked-files=all)" ] ||
        stop "$W/src, the old release's worktree, has changes of its own (git -C $W/src status): git would refuse to remove it; put them aside, then this again; nothing was changed"
    git -C "$REPO" fetch origin
    MIGRATIONS=$(release_migrations_of "$SHA" "$UNCHANGED")
    parked_rows_fit_release "$MIGRATIONS" "$UNCHANGED" release_file_of "$SHA"
    applied_rows_are_release_files "$MIGRATIONS" "$UNCHANGED" release_file_of "$SHA"
fi
applied_rows_fit_release "$MIGRATIONS" "$UNCHANGED" "$OLDER"
parked_rows_of_this_database "$MIGRATIONS" "$UNCHANGED"
# From the checkout on, a STOP ends with its way out (PHASE). After a STOP that said its own
# way out (STOPPED, from lib.sh's stop) in the phases image and checks, the trap says nothing.
PHASE=
BUILT=
OLD_IMAGE=$(release_image server)
remove_checkout() { # prints the commands for what of the checkout could not be removed
    local left=
    if [ -e "$NEW_STAGED" ]; then rm -r -- "$NEW_STAGED" || left="$left rm -r $NEW_STAGED;"; fi
    if [ -e "$NEW_SRC" ]; then
        git -C "$REPO" worktree remove --force "$NEW_SRC" >&2 || left="$left git -C $REPO worktree remove --force $NEW_SRC;"
    else
        git -C "$REPO" worktree prune >&2 || left="$left git -C $REPO worktree prune;"
    fi
    printf '%s' "$left"
}
way_out() {
    local status=$? left='' kept='' held news
    [ "$status" != 0 ] || return 0
    case "$PHASE" in
        checkout | record)
            left=$(remove_checkout)
            [ -z "$BUILT" ] || kept=", the import image qa-migrate:$SHA it built stays (the next run builds it again)"
            if [ "$PHASE" = record ]; then
                held=$(cd "$BACK" 2>/dev/null && ls -1 server-tag server-image migrations 2>/dev/null | paste -sd' ' || true)
                news=$(cd "$W" && ls -1d previous.new release-images.new sha.new 2>/dev/null | paste -sd' ' || true)
                kept="$kept; its dump $D is listed in $W/dumps (day9-upload uploads it), and $BACK holds ${held:-none of its files} (the next run writes what is missing)${news:+; $W holds $news, which the next run writes again}"
            fi
            if [ -z "$left" ]; then
                echo "STOP: server-update did not finish (above); its checkout and rendered files are removed again$kept, nothing else was changed" >&2
            else
                echo "STOP: server-update did not finish (above), and what it made could not all be removed:$left then this again$kept; nothing else was changed" >&2
            fi
            ;;
        swap) echo "STOP: server-update stopped while it put release $SHA in place of $OLD (above); the old server runs on. What is left: $(swap_left). Then server-update $SHA again" >&2 ;;
        dump) echo "STOP: server-update did not finish (above): the old server runs on and no dump is listed; fix the cause, then server-update $SHA again" >&2 ;;
        start) echo "STOP: server-update did not finish (above), the old server runs on: server-update $SHA again, or server-back" >&2 ;;
        image | checks) [ -n "${STOPPED:-}" ] || echo "STOP: server-update did not finish (above): server-back" >&2 ;;
    esac
}
trap way_out EXIT
if [ "$SHA" = "$OLD" ]; then
    STAGED=$W/staged
    CHECKOUT=$W/src
else
    PHASE=checkout
    check_out_release "$SHA" "$NEW_SRC"
    render_release "$NEW_SRC" "$NEW_STAGED"
    STAGED=$NEW_STAGED
    CHECKOUT=$NEW_SRC
fi
# The rendered files against production's, as O2 compares them: the web's image line apart
# (pinned there), and the backup job's own state in data/.
DIFFERS=0
diff -u <(sed -E "s#^( *image: )$WEB_RE(:[0-9a-f]{8}|@sha256:[0-9a-f]{64})?\$#\\1$WEB#" docker-compose.yml) "$STAGED/docker-compose.yml" || DIFFERS=1
diff -ru config "$STAGED/config" || DIFFERS=1
diff -r email-templates "$STAGED/email-templates" || DIFFERS=1
diff -r -x backup.log -x last_backup data "$STAGED/data" || DIFFERS=1
# With a checkout the way out says what goes; without one, nothing was changed.
LEFT=
[ -n "$PHASE" ] || LEFT="; nothing was changed"
[ "$DIFFERS" = 0 ] ||
    stop "the release renders other files than results/ has (above): this step changes no rendered file, a release that does goes \"Going back\" and \"Forward with a new release commit\"$LEFT"
if [ "$SHA" != "$OLD" ]; then
    build_import_image "$NEW_SRC" "$SHA"
    BUILT=1
else
    PHASE=dump
fi
D=$(new_dump_name second-factor)
dump_and_check "$D" "$CHECKOUT" --live-may-differ
# The same release again comes after a swap or server-back: its record is whole, nothing is
# written.
[ "$SHA" = "$OLD" ] || PHASE=record
record() { # <file> <value>: written through .new where it is missing
    if [ ! -e "$BACK/$1" ]; then
        printf '%s\n' "$2" >"$BACK/$1.new"
        mv "$BACK/$1.new" "$BACK/$1"
    fi
}
mkdir -p "$BACK"
record server-tag "$TAG"
record server-image "$RUNS"
record migrations "$APPLIED"
if [ "$SHA" != "$OLD" ]; then
    ASIDE=$W/release-$OLD-$(date -u +%Y%m%dT%H%M%S%NZ)
    printf 'sha %s\nserver %s\naside %s\n' "$OLD" "$OLD_IMAGE" "$ASIDE" >"$PREVIOUS.new"
    printf '%s\n' "$IMAGES" >"$W/release-images.new"
    echo "$SHA" >"$W/sha.new"
    PHASE=swap
    mv "$PREVIOUS.new" "$PREVIOUS"
    set_release_aside "$OLD" "$ASIDE"
    git -C "$REPO" worktree move "$NEW_SRC" "$W/src"
    mv "$NEW_STAGED" "$W/staged"
    mv "$W/release-images.new" "$W/release-images"
    mv "$W/sha.new" "$W/sha"
fi
# The image is pulled again before any row goes back: a tag pushed again stops here, with the
# table as the old server has it.
PHASE=start
WANT=$(release_image server)
docker pull "$SERVER:$SHA"
HAVE=$(image_id "$SERVER:$SHA")
if [ "$HAVE" != "$WANT" ]; then
    PHASE=image
    stop "$SERVER:$SHA is now image '$HAVE', not '$WANT' that this step pulled: the tag was pushed again; qa-server is not started, the old server runs on: server-update $SHA again once the tag names that build, or server-back"
fi
restore_parked_rows "$MIGRATIONS" "the old server runs" "the new server applies it at its start"
PHASE=checks
bash "$W/src/deployment/set-server-image.sh" .env "$SHA"
docker compose -p results up -d --no-deps qa-server
check_started_server "$WANT" "$MIGRATIONS" server-back
PHASE=finished
if [ -e "$PREVIOUS" ]; then rm "$PREVIOUS"; fi
owner_sql "SELECT format('accounts with a second factor: %s; their live sessions that proved none, no login from now on: %s', (SELECT count(*) FROM users WHERE has_second_factor(_id)), (SELECT count(*) FROM sessions s WHERE session_live(s, $NOW_MS) AND NOT session_is_login(s, $NOW_MS)))" ||
    stop "the update to $SHA is done, only its counts could not be read (above): web-update $SHA and day9-upload next, which uploads $D"
echo "web: $(sed -n -E "s#^ *image: ($WEB_RE.*)\$#\\1#p" docker-compose.yml); the release's web: web-update $SHA; then day9-upload uploads $D"
echo "SERVER UPDATED TO $SHA ($WANT): web-update $SHA AND day9-upload NEXT"
