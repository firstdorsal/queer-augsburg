#!/usr/bin/env bash
# Day step 9: the dumps of day step 2 and of server-update to S3 now, not with the next weekly
# upload (README "The own login", "The day"). Uploads the whole backup volume as the weekly job
# does (`send_backup` of backup/src/backup_script.py) and leaves its schedule alone. Every dump
# $W/dumps lists must be in the volume first; only after an upload that exited 0 are they
# recorded in $W/dumps-uploaded ("After the window" removes only recorded ones). Exit 0 is an
# upload: check in the bucket that the archive holds the newest pre-own-auth-….pgdump or
# pre-second-factor-….pgdump.
#
# Stops, with nothing uploaded: no dump listed; a listed name that is no dump of day step 2 or
# server-update, or is missing from the volume. Then: a failed upload (nothing recorded).
#
#     bash deployment/own-auth/on-turing.sh day9-upload
#
# Success line: DUMPS UPLOADED: <names>

set -euo pipefail
declare -F own_auth_lib >/dev/null || {
    # shellcheck source-path=SCRIPTDIR source=lib.sh
    . "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
}

[ -s "$W/dumps" ] || stop "$W/dumps lists no dump of day step 2 or server-update; nothing was uploaded"
while read -r D; do
    if ! dump_name_ok "$D" || ! docker exec qa-backup test -s "/backup/$D.pgdump"; then
        stop "$W/dumps names '$D', and the backup volume has no such dump; nothing was uploaded"
    fi
done <"$W/dumps"
docker exec qa-backup python3 -c 'import sys; sys.path.insert(0, "/app"); import backup_script; sys.exit(0 if backup_script.send_backup() else 1)' ||
    stop "the upload failed; nothing was recorded (docker logs qa-backup)"
cp "$W/dumps" "$W/dumps-uploaded"
echo "DUMPS UPLOADED: $(tr '\n' ' ' <"$W/dumps")"
