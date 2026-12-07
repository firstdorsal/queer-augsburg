#!/usr/bin/env bash
# What runs on turing through `bash -s`: the blocks of deployment/README.md and the steps of the
# own login (deployment/own-auth/*.sh, as on-turing.sh streams them, lib.sh first):
# - valid bash (`bash -n`);
# - no command that reads the stream by accident: the stream is bash's stdin, so `docker exec -i`
#   or `docker run -i` without a redirect of its own would read the rest of it, and bash then
#   ends with exit 0 without running it;
# - `config --images` is read whole, never piped into a command that may stop reading (compose,
#   still writing, then fails on the closed pipe and pipefail stops the block without a word);
# - the web's image line is never matched at a fixed indentation (render.sh re-serialises the
#   compose file, two spaces for production's config).
# Each step of the own login stops at its first failing command, refuses to run without
# on-turing.sh, documents its success line, and ends with that line whole (each <value> of the
# documentation one $… expansion of the script); the README's index names every step, and names
# no step that is not there, and "Server updates until After the window" names the merge's tests
# and the rehearsal item by item. server/migrations-sql/ holds what O1 takes as a
# release's migrations (an unbroken 0001, 0002, …), and the steps park, restore and count the
# migrations after 0001 by what the database, the parked files and the release say, never by a
# version written into a step (the next migration's row would stay in the table, and the old
# server would refuse the database). The S3 lifecycle rule of "Backups off-host" is valid JSON
# for the AWS CLI once its placeholder is filled, and expires the backup archives alone.
# What the steps do is deployment/tests/own-auth-drill.sh (stand-ins) and own-auth-sql.sh
# (Postgres).
#
#     bash deployment/tests/turing-blocks.sh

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
# shellcheck source-path=SCRIPTDIR source=readme-blocks.sh
. "$DEPLOYMENT/tests/readme-blocks.sh"

readme_blocks "$DEPLOYMENT/README.md" "$work/blocks"
mkdir -p "$work/streams"
steps=()
for script in "$OWN"/*.sh; do
    name=$(basename "$script" .sh)
    case "$name" in lib | on-turing) continue ;; esac
    steps+=("$name")
    bash "$OWN/on-turing.sh" --print "$name" 1a2b3c4d >"$work/streams/$name.sh" || fail "on-turing.sh cannot print $name"
done
[ "${#steps[@]}" -gt 0 ] || fail "no steps in $OWN"

checked=0
for file in "$work/blocks"/*.sh "$work/streams"/*.sh; do
    what="$(basename "$(dirname "$file")") $(basename "$file")"
    # A value to fill in, such as <short sha>, as the operator types it.
    sed -E 's/<[a-z][a-z ]*>/1a2b3c4d/g' "$file" >"$work/filled.sh"
    bash -n "$work/filled.sh" 2>"$work/syntax" || fail "$what is no valid bash: $(cat "$work/syntax")"
    # A command continued over several lines (`\` at the end) as one line.
    sed -e ':a' -e '/\\$/{N;s/\\\n/ /;ba' -e '}' "$file" >"$work/joined.sh"
    if grep -nE 'docker (exec|run)( [^<|]*)? (-i|-it|--interactive)( |$)' "$work/joined.sh" | grep -v '<'; then
        fail "$what has a docker -i without a redirect: it would read the rest of the stream"
    fi
    if grep -nE 'config --images *\|' "$work/joined.sh"; then
        fail "$what pipes 'config --images' into a command that may stop reading"
    fi
    if grep -nE "(grep|sed)[^|]*'?\^ {2,}image: (firstdorsal/queer-augsburg-web|\\\$WEB)" "$file"; then
        fail "$what matches the web's image line at a fixed indentation"
    fi
    checked=$((checked + 1))
done
pass "$checked README blocks and own-login steps: valid bash, no stray stdin reader, compose's images read whole, the web line at any indentation"

for name in "${steps[@]}"; do
    script=$OWN/$name.sh
    grep -qx 'set -euo pipefail' "$script" || fail "$name.sh does not stop at its first failing command"
    grep -qx 'declare -F own_auth_lib >/dev/null || {' "$script" || fail "$name.sh does not refuse to run without on-turing.sh"
    success=$(sed -n 's/^# Success line: //p' "$script")
    [ -n "$success" ] || fail "$name.sh documents no success line"
    grep -qE "^#     bash deployment/own-auth/on-turing.sh $name( |$)" "$script" || fail "$name.sh does not show how to run it"
    last=$(grep -v '^[[:space:]]*$' "$script" | tail -n 1)
    [[ $last =~ ^echo\ \"[A-Z]{2,} ]] || fail "$name.sh does not end with its success line: $last"
    # The echoed line is the documented one, whole: each value (<…> there, a $… expansion here)
    # stands for one.
    documented=$(sed -E 's/<[^>]*>/@/g' <<<"$success")
    echoed=${last#echo \"}
    echoed=${echoed%\"}
    while :; do
        before=$echoed
        echoed=$(sed -E -e 's/\$\{[^{}]*\}/@/g' -e 's/\$\([^()]*\)/@/g' -e 's/\$[A-Za-z_][A-Za-z0-9_]*/@/g' <<<"$echoed")
        [ "$echoed" != "$before" ] || break
    done
    [ "$echoed" = "$documented" ] || fail "$name.sh documents '$success' but ends with $last"
done
pass "every step of the own login stops at its first failure, refuses to run alone, documents and ends with its success line"

# The README's index of the own login: every step, and no other.
index=$(awk '/^## The own login$/ { on = 1; next } on && /^## / { exit } on' "$DEPLOYMENT/README.md" |
    { grep -oE 'on-turing\.sh [a-z0-9-]+' || true; } | awk '{ print $2 }' | sort -u)
[ -n "$index" ] || fail "README 'The own login' names no step"
diff <(printf '%s\n' "${steps[@]}" | sort) <(printf '%s\n' "$index") >"$work/index.diff" ||
    fail "README 'The own login' and deployment/own-auth differ (< script only, > README only): $(cat "$work/index.diff")"
pass "the README's index of the own login names each of the ${#steps[@]} steps, and nothing else"

# The release of the second factor and every fix release after it go out only after the
# rehearsal on the dev domain: "Server updates until After the window" names it, item by item.
section=$(awk '/^### Server updates until After the window$/ { on = 1; next } on && /^#/ { exit } on' "$DEPLOYMENT/README.md" | tr -s ' \n' ' ')
for item in 'MPM=mows bash deployment/tests/templates.sh --render' 'MPM=mows bash deployment/tests/own-auth-drill.sh' \
    'MPM=mows bash deployment/tests/cutover-after-window.sh' 'with a phone and with a security key, in Safari, Firefox and Chrome' \
    'The rehearsal on the dev domain has passed on a build of that tree, and the owner notes the result with the commit it ran on' \
    'the link and then "Passkey verwenden"' 'the link and then a code of an Authenticator-App' 'five wrong codes on one link' \
    'an account without a second factor' 'a browser that shows no dialog for the key' 'a tab on the web bundle from before the release' \
    '`docker-build-server` and `docker-build-web` jobs ran green'; do
    grep -qF -- "$item" <<<"$section" || fail "README \"Server updates until After the window\" does not name: $item"
done
pass "README \"Server updates until After the window\" opens with the merge's tests, the rehearsal item by item and both image jobs"

# The migrations of this tree are what O1 takes (lib.sh's own rule, run here), so a release cut
# from it is not refused on the day.
migrations=$(cd "$DEPLOYMENT/../server/migrations-sql" && ls)
taken=$(OWN_AUTH_RUNNER=1 bash -c '. "$1" && release_migrations "O1 would refuse a release with them" "$2"' bash "$OWN/lib.sh" "$migrations" 2>"$work/migrations.err") ||
    fail "server/migrations-sql/ holds $(echo "$migrations" | tr '\n' ' '): $(cat "$work/migrations.err")"
[ "$(awk '{ print $2 }' <<<"$taken")" = "$migrations" ] || fail "lib.sh's release_migrations does not name every file of server/migrations-sql/: $taken"
last=$(printf '%04d' "$(wc -l <<<"$taken")")
# "Going back" parks the row of every migration after 0001, "Forward again" puts back those the
# release has, abandon refuses while one is in the table, day step 4 asks for all of the
# release. A step that asked _sqlx_migrations for one version by its number would leave the
# next migration out: the old server would refuse the database with its row.
# The one statement that may: every version after 1, which lib.sh reads. It is left out by
# its text, so the same comparison anywhere else is caught.
later='owner_sql "SELECT version FROM _sqlx_migrations WHERE version > 1 ORDER BY version")'
[ "$(cat "$OWN"/*.sh | grep -cF -- "$later")" = 1 ] && grep -qF -- "$later" "$OWN/lib.sh" ||
    fail "lib.sh no longer reads every version after 1 from _sqlx_migrations, in one place"
numbered=$(grep -n '' "$OWN"/*.sh)
if grep -E '_sqlx_migrations.*version *(=|!=|<>|>=?|<=?|IN) *\(?[0-9]' <<<"${numbered//"$later"/}"; then
    fail "a step asks _sqlx_migrations for a version by its number (above): the migrations after 0001 are those the database, the parked files and the release name"
fi
for use in 'back1-old-server|^TO_PARK=\$\(later_rows_to_park ' 'back1-old-server|^park_later_rows ' 'forward-again|^parked_rows_fit_release ' \
    'forward-again|^applied_rows_fit_release ' 'forward-again|^restore_parked_rows ' \
    'o1-checkout|^parked_rows_fit_release ' 'o1-checkout|^MIGRATIONS=\$\(release_migrations_of ' 'abandon|^APPLIED=\$\(applied_later_versions ' \
    'day4-server|^MIGRATIONS=\$\(checked_out_migrations ' 'server-back|^TO_PARK=\$\(later_rows_to_park ' 'server-back|^park_later_rows ' \
    'server-update|^    MIGRATIONS=\$\(release_migrations_of ' 'server-update|^    MIGRATIONS=\$\(checked_out_migrations ' \
    'server-update|^    parked_rows_fit_release ' 'server-update|^restore_parked_rows ' 'server-update|^APPLIED=\$\(applied_versions ' 'server-update|^parked_rows_of_this_database ' 'forward-again|^parked_rows_of_this_database ' \
    'server-update|^    applied_rows_are_release_files ' \
    'login-support|^    migrations=\$\(checked_out_migrations ' 'after-window-cleanup|^APPLIED=\$\(applied_later_versions ' \
    'after-restore|^MIGRATIONS=\$\(checked_out_migrations ' 'after-restore|^parked_rows_fit_release '; do
    grep -qE -- "${use#*|}" "$OWN/${use%%|*}.sh" || fail "${use%%|*}.sh no longer takes the migrations from lib.sh (${use#*|})"
done
pass "server/migrations-sql/ holds an unbroken 0001 to $last, as O1 takes them, and no step names a migration after 0001 by its number"
# after-restore looks for what a migration after 0001 makes by its plain lines: each creates a
# table as `CREATE TABLE <name> (` on a line of its own (no UNLOGGED, TEMP or other kind of table),
# and adds a column only as `    ADD COLUMN <name> …` under an `ALTER TABLE <name>` line of its own
# (no `ADD <name>` without COLUMN). form_fault <file> prints what breaks the rule; the rule is
# tried on a migration of each wrong form first.
form_fault() {
    grep -qE '^CREATE TABLE [a-z_]* \($' "$1" || echo "no line 'CREATE TABLE <name> ('"
    grep -inE 'create +([a-z]+ +)*table' "$1" | grep -vE '^[0-9]+:CREATE TABLE [a-z_]* \($' | sed 's/^/a table in another form: /' || true
    grep -inE '^ *add +' "$1" | grep -viE '^[0-9]+:    ADD (COLUMN [a-z_]+ |CONSTRAINT )' | grep -viE '^[0-9]+:ALTER TYPE ' | sed 's/^/an ADD in another form: /' || true
    grep -inE 'add +column' "$1" | grep -vE '^[0-9]+:    ADD COLUMN [a-z_]+ ' | sed 's/^/a column in another form: /' || true
    grep -nE '^ALTER TABLE' "$1" | grep -vE '^[0-9]+:ALTER TABLE [a-z_]+$' | sed 's/^/an ALTER TABLE line with more than its name: /' || true
}
mkdir "$work/forms"
printf 'CREATE TABLE ok (\n    id bigint\n);\nALTER TABLE ok\n    ADD COLUMN n int,\n    ADD CONSTRAINT c CHECK (n > 0);\n' >"$work/forms/good.sql"
[ -z "$(form_fault "$work/forms/good.sql")" ] || fail "the migration-form rule refuses the plain forms: $(form_fault "$work/forms/good.sql")"
for bad in 'CREATE UNLOGGED TABLE u (\n    id bigint\n);' 'CREATE TEMP TABLE t (\n    id bigint\n);' 'CREATE TABLE IF NOT EXISTS t (\n    id bigint\n);' \
    'ALTER TABLE ok\n    ADD n int;' 'ALTER TABLE ok ADD COLUMN n int;' 'ALTER TABLE ok\n  ADD COLUMN n int;'; do
    printf "CREATE TABLE ok (\n    id bigint\n);\n$bad\n" >"$work/forms/bad.sql"
    [ -n "$(form_fault "$work/forms/bad.sql")" ] || fail "the migration-form rule takes '$bad'"
done
printf 'ALTER TABLE ok\n    ADD COLUMN n int;\n' >"$work/forms/no-table.sql"
[ -n "$(form_fault "$work/forms/no-table.sql")" ] || fail "the migration-form rule takes a migration without a CREATE TABLE line"
for migration in "$DEPLOYMENT"/../server/migrations-sql/*.sql; do
    case "$(basename "$migration")" in 0001_*) continue ;; esac
    faults=$(form_fault "$migration")
    [ -z "$faults" ] || fail "$(basename "$migration") breaks the plain forms after-restore reads: $faults"
done
pass "every migration after 0001 creates its tables and adds its columns in the plain lines after-restore looks for"

# The lifecycle rule of "Backups off-host": the one put-bucket-lifecycle-configuration line,
# its JSON argument with the owner's number of days filled in.
command -v jq >/dev/null || fail "needs jq"
rule=$(sed -n "s/^aws s3api put-bucket-lifecycle-configuration --bucket <bucket> --lifecycle-configuration '\(.*\)'$/\1/p" "$DEPLOYMENT/README.md")
[ -n "$rule" ] && [ "$(printf '%s\n' "$rule" | wc -l)" = 1 ] || fail "README: not one lifecycle command with its JSON in single quotes"
grep -qF '<RETENTION_DAYS>' <<<"$rule" || fail "the lifecycle rule no longer leaves the period to the owner (<RETENTION_DAYS>)"
jq -e '.Rules | length == 1 and (.[0] | .Status == "Enabled" and .Filter == {"Prefix": "["}
    and (.Expiration.Days | type == "number") and .NoncurrentVersionExpiration.NoncurrentDays == 1
    and .AbortIncompleteMultipartUpload.DaysAfterInitiation == 1)' \
    <<<"${rule//<RETENTION_DAYS>/357}" >/dev/null || fail "the lifecycle rule is not the one rule for the archives: $rule"
grep -qF "archive_path = f'{temp_dir}/[{dtn}]_QA-Backup.7z'" "$DEPLOYMENT/../backup/src/backup_script.py" ||
    fail "backup_script.py no longer names its archives [<time>]_QA-Backup.7z, which the rule's prefix '[' selects"
pass "the S3 lifecycle rule is valid JSON once the period is filled in, and selects the backup archives by their '[' prefix"
