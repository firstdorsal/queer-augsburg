#!/usr/bin/env bash
# "After the window": what the rollout left on turing, once the release of "After the window"
# runs (README "The own login", "After the window"). Removes from the backup volume the
# Interossea dumps (/backup/own-auth holds every Interossea login email, /backup/interossea the
# weekly ones) and the dumps of day step 2 (server-update's too); the volumes qa-interossea-db
# and qa-interossea-keys; the import images of the release and of every release set aside; the
# release's worktree; $W with the reports, the parked rows and the way back of server-back. It
# leaves $WINDOW_CLOSED (lib.sh, outside $W): login support then knows that every server that
# can start has the second factor.
#
# The argument is the S3 key of an archive of the backup volume that holds every one of these
# dumps, as day step 9 or the weekly job uploads it: `[<time>]_QA-Backup.7z`, <time> being when
# the upload started reading the volume. Every dump it removes must be older than that time, and
# the bucket must have the key (asked from qa-backup with its own credentials; when its policy
# refuses that, check the key in the bucket by hand and add --seen-in-bucket). From then on
# turing's volumes hold none of them. The archive does, until the bucket's lifecycle rule
# deletes it, and so do the copies of turing's disks that the server's operator keeps (README,
# "Backups off-host").
#
# Stops, with nothing removed: the own login was abandoned (Interossea is the login then);
# _sqlx_migrations has no migration beyond those of the release checked out (the release of "After
# the window" adds one: before it, server-back and "Going back" still lead to servers that need what
# this removes); an Interossea container left; config/ofelia.conf still has the backup-interossea-db
# job, or qa-ofelia started before that file was written (it would bring the dumps back within a
# week); a name in $W/dumps that is no dump of day step 2 or server-update, or one day step 9 did
# not record as uploaded; no archive key, or one that is not the backup job's; a dump newer than the
# archive; the bucket without the key.
#
#     bash deployment/own-auth/on-turing.sh after-window-cleanup '<archive key>' [--seen-in-bucket]
#
# Success line: ROLLOUT LEFTOVERS REMOVED, ARCHIVED IN <archive key>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

ARCHIVE=${1:-}
SEEN=${2:-}
case "$SEEN" in "" | --seen-in-bucket) ;; *) stop "unknown argument '$SEEN'; nothing was removed" ;; esac
cd "$RESULTS"
if [ -e "$W/abandoned" ]; then
    stop "the own login was abandoned ($W/abandoned): Interossea is the login, nothing of it goes; nothing was removed"
fi
MIGRATIONS=$(checked_out_migrations "nothing was removed")
LAST_OF_RELEASE=$(tail -n 1 <<<"$MIGRATIONS" | cut -d' ' -f1)
# The marker names the second factor's migration for login support, which then has no $W.
SF_VERSION=$(second_factor_version "$MIGRATIONS" "$W/src/server/migrations-sql")
APPLIED=$(applied_later_versions "nothing was removed")
if [ -z "$APPLIED" ] || [ "$(tail -n 1 <<<"$APPLIED")" -le "$LAST_OF_RELEASE" ]; then
    stop "_sqlx_migrations has no migration beyond $LAST_OF_RELEASE, the last of release $(cat "$W/sha") checked out: deploy the release of \"After the window\" first (server-back and \"Going back\" lead to servers that need what this removes); nothing was removed"
fi
NAMES=$(docker ps -a --format '{{.Names}}')
if grep -E '^qa-interossea-' <<<"$NAMES"; then
    stop "Interossea's containers are still there: docker compose -p results rm -sf qa-interossea-web qa-interossea-server qa-interossea-db; nothing was removed"
fi
if grep -q 'backup-interossea-db' config/ofelia.conf; then
    stop "config/ofelia.conf still has the backup-interossea-db job: deploy the release of After the window first; nothing was removed"
fi
STARTED=$(date -d "$(docker inspect qa-ofelia --format '{{.State.StartedAt}}')" +%s)
if [ "$STARTED" -le "$(stat -c %Y config/ofelia.conf)" ]; then
    stop "qa-ofelia started before config/ofelia.conf was written and may still run backup-interossea-db: docker compose -p results up -d --no-deps --force-recreate qa-ofelia; nothing was removed"
fi
DUMPS=()
if [ -e "$W/dumps" ]; then
    while read -r D; do
        dump_name_ok "$D" || stop "$W/dumps names '$D', no dump of day step 2 or server-update; nothing was removed"
        if ! grep -qxF "$D" "$W/dumps-uploaded" 2>/dev/null; then
            stop "dump $D was never uploaded by day step 9: run day step 9 first; nothing was removed"
        fi
        DUMPS+=("/backup/$D.pgdump")
    done <"$W/dumps"
fi
# The archive: its name says when the upload began reading the volume.
[[ $ARCHIVE =~ ^\[(.+)\]_QA-Backup\.7z$ ]] ||
    stop "'$ARCHIVE' is not the key of a backup archive ([<time>]_QA-Backup.7z); nothing was removed"
ARCHIVED=$(date -d "${BASH_REMATCH[1]}" +%s) || stop "cannot read the time of '$ARCHIVE'; nothing was removed"
NEWEST=$(docker run --rm -v qa-backup:/backup:ro postgres:18.6-alpine \
    sh -c 'for f in /backup/own-auth /backup/interossea "$@"; do [ ! -e "$f" ] || find "$f" -type f -exec stat -c %Y {} +; done | sort -n | tail -n 1' \
    sh "${DUMPS[@]}")
if [ -n "$NEWEST" ] && [ "$NEWEST" -ge "$ARCHIVED" ]; then
    stop "a dump to remove was written at $(date -u -d "@$NEWEST" +%FT%TZ), after $ARCHIVE began: name a later archive; nothing was removed"
fi
if [ "$SEEN" != --seen-in-bucket ]; then
    docker exec qa-backup python3 -c 'import os, sys, boto3; boto3.client("s3").head_object(Bucket=os.environ["AWS_S3_BUCKET_NAME"], Key=sys.argv[1])' "$ARCHIVE" ||
        stop "the bucket did not confirm $ARCHIVE (missing, or qa-backup may not read it: then check it in the bucket and add --seen-in-bucket); nothing was removed"
fi
docker run --rm -v qa-backup:/backup postgres:18.6-alpine rm -rf /backup/own-auth /backup/interossea "${DUMPS[@]}"
for VOLUME in qa-interossea-db qa-interossea-keys; do
    if docker volume inspect "$VOLUME" >/dev/null 2>&1; then
        docker volume rm "$VOLUME"
    else
        echo "volume $VOLUME: not there"
    fi
done
# The import image of the release, and that of every release set aside, each once and only
# where it is here (new-release-set-aside removed its own, server-update keeps it; a release can
# have been set aside more than once): $W/release-<sha>-<UTC time>.
declare -A SEEN_SHA=()
IMPORT_IMAGES=()
for RELEASE_SHA in "$(cat "$W/sha")" $(for DIR in "$W"/release-*/; do [ ! -d "$DIR" ] || basename "$DIR"; done | sed -E 's/^release-([0-9a-f]{8}).*/\1/'); do
    [ -z "${SEEN_SHA[$RELEASE_SHA]:-}" ] || continue
    SEEN_SHA[$RELEASE_SHA]=1
    if [ -n "$(image_id "qa-migrate:$RELEASE_SHA")" ]; then IMPORT_IMAGES+=("qa-migrate:$RELEASE_SHA"); fi
done
if [ "${#IMPORT_IMAGES[@]}" -gt 0 ]; then docker image rm "${IMPORT_IMAGES[@]}"; fi
git -C "$REPO" worktree remove "$W/src"
{
    echo "closed $(date -u +%FT%TZ)"
    if [ -n "$SF_VERSION" ]; then echo "second-factor-migration $SF_VERSION"; fi
} >"$WINDOW_CLOSED"
rm -rf "$W"
echo "ROLLOUT LEFTOVERS REMOVED, ARCHIVED IN $ARCHIVE"
