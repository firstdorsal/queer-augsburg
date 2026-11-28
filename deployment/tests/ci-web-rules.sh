#!/usr/bin/env bash
# The CI job `test-web` runs only on the changes its `rules: changes` lists. Web tests also
# read files outside web/ (the shared validation cases, the deployment templates, the schema
# of the login's tables the privacy notice describes), so a change to one of those alone must
# run them too, or the web goes out wrong and the failure shows up on some later, unrelated
# commit. Checked both ways:
#   - every file outside web/ that web/src reads is matched by an entry of the list;
#   - every plain file of the list outside web/ is read by web/src (no stale entries).
#
#     bash deployment/tests/ci-web-rules.sh

set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# The entries of test-web's `changes:` list, comments left out.
mapfile -t listed < <(
    awk '
        /^test-web:/ { job = 1; next }
        job && /^[^ #]/ { exit }
        job && /^ +(- )?changes:/ { list = 1; next }
        list && /^ +- / { sub(/^ +- /, ""); print; next }
        list && /^ *#/ { next }
        list { exit }
    ' "$ROOT/.gitlab-ci.yml"
)
[ "${#listed[@]}" -gt 0 ] || fail "no changes list found for test-web in .gitlab-ci.yml"

# `dir/../x` and `./` folded away, as the file system would.
normalize() {
    local IFS=/ part
    local -a out=()
    for part in $1; do
        case $part in
            "" | .) ;;
            ..) [ "${#out[@]}" -gt 0 ] && unset 'out[${#out[@]}-1]' ;;
            *) out+=("$part") ;;
        esac
    done
    echo "${out[*]}"
}

# Files outside web/ that a source of web/src names by a relative path, as repository paths.
# A directory (a path ending in `/`) is the base of a helper.
read_files=()
while IFS= read -r -d '' source; do
    dir=${source%/*}
    while IFS= read -r reference; do
        path=$(normalize "${dir#"$ROOT"/}/$reference")
        case $path in
            web/*) ;;
            *) [[ $reference == */ ]] || read_files+=("$path") ;;
        esac
    done < <(grep -ohE '(\.\./)+(server|deployment)/[A-Za-z0-9_./-]*' "$source" || true)
done < <(find "$ROOT/web/src" -type f \( -name '*.ts' -o -name '*.tsx' \) -print0)
[ "${#read_files[@]}" -gt 0 ] || fail "found no file outside web/ that web/src reads"

for path in "${read_files[@]}"; do
    [ -f "$ROOT/$path" ] || fail "web/src reads $path, which does not exist"
    matched=no
    for entry in "${listed[@]}"; do
        # In [[ ]], `*` also matches `/`, so `dir/**/*` covers everything below dir.
        # shellcheck disable=SC2053
        if [[ $path == $entry ]]; then
            matched=yes
            break
        fi
    done
    [ "$matched" = yes ] || fail "web/src reads $path, but test-web's rules: changes does not list it"
done
echo "ok: test-web runs on every one of the ${#read_files[@]} reads outside web/"

for entry in "${listed[@]}"; do
    case $entry in
        web/* | .gitlab-ci.yml | *'*'*) continue ;;
    esac
    found=no
    for path in "${read_files[@]}"; do
        if [ "$path" = "$entry" ]; then
            found=yes
            break
        fi
    done
    [ "$found" = yes ] || fail "test-web lists $entry, but no source of web/src reads it"
done
echo "ok: every file test-web lists outside web/ is read by web/src"
