#!/usr/bin/env bash
# What .gitlab-ci.yml and the image Dockerfiles must keep (CI jobs test-deployment and
# test-server run it):
# - images are built only by pushes to the default branch, never by a scheduled, manual or API
#   pipeline (their `changes` are always true): each image's rules start with
#   `if: $CI_PIPELINE_SOURCE != "push"` → `when: never`, and its tag check and its build share
#   them; the tag check runs deployment/ci/registry-tag-free.sh for the repository and the
#   `:<short sha>` the build pushes, in a stage between the tests and the builds, in a pinned
#   image;
# - the server images copy only .cargo/config.toml (audit.toml changes no build), and the server
#   image's rules name that file, not the whole directory;
# - test-server caches sqlx-cli and the crate downloads inside the project, and its runs with
#   `mongo-source` take exactly what the feature adds: the migrate module's unit tests and every
#   test file gated on the feature;
# - test-server's rules cover every file outside server/ that the server's code or tests read,
#   and test-deployment's every file outside deployment/ that deployment/tests read;
# - ci-web-rules.sh refuses a test-web list that misses a file of a directory web/src reads;
# - test-deployment runs every test of deployment/tests that needs neither docker nor mows-cli;
# - no deployment script under pipefail pipes into a reader that stops early (`grep -q`, `head`);
# - the server image ships change-login-email where the login support step runs it;
# - deployment/, .gitlab-ci.yml and the server's Dockerfiles point to nothing outside the
#   repository: no plan file (untracked, so an operator on turing has none) and no review ID.
#
#     bash deployment/tests/ci-config.sh

# shellcheck disable=SC2016 # the literal $VARIABLES of .gitlab-ci.yml
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
CI=$ROOT/.gitlab-ci.yml

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}

# top <key>: the lines of a top-level key of .gitlab-ci.yml (a job or a hidden key), up to the
# next top-level key.
top() {
    awk -v key="$1" '
        index($0, key ":") == 1 { on = 1; print; next }
        on && /^[^ #]/ { exit }
        on { print }' "$CI"
}
# changes <job>: the entries of the job's `changes:` list, comments left out.
changes() {
    top "$1" | awk '
        /^ +(- )?changes:/ { list = 1; next }
        list && /^ +- / { sub(/^ +- /, ""); print; next }
        list && /^ *#/ { next }
        list { exit }'
}
# covered <path> <job>: the job's changes list matches the repository path.
covered() {
    local entry
    while IFS= read -r entry; do
        # In [[ ]], `*` also matches `/`, so `dir/**/*` covers everything below dir; as in
        # GitLab, `**/` also matches no directory at all (a file directly in dir).
        # shellcheck disable=SC2053
        if [[ $1 == $entry ]] || [[ $1 == ${entry//\*\*\//} ]]; then return 0; fi
    done < <(changes "$2")
    return 1
}

# --- Every script entry is a string -----------------------------------------------------------
# GitLab refuses the whole file, and so runs no pipeline at all, when an entry of a job's script
# is not a string. YAML reads an unquoted entry with ": " or a trailing ":" (such as the test
# filter `migrate::`) as a mapping; a quoted or block entry is a string.
mappings=$(awk -v q="'" '
    /^ *script:[ \t]*$/ { match($0, /^ */); indent = RLENGTH; item_indent = -1; on = 1; next }
    on && /^[ \t]*(#|$)/ { next }
    on { match($0, /^ */); if (RLENGTH <= indent) on = 0 }
    on && /^ *- / {
        match($0, /^ */)
        if (item_indent < 0) item_indent = RLENGTH
        if (RLENGTH != item_indent) next
        item = $0
        sub(/^ *- /, "", item)
        first = substr(item, 1, 1)
        if (first == "\"" || first == q || first == "|" || first == ">") next
        sub(/[ \t]#.*/, "", item)
        if (item ~ /:[ \t]/ || item ~ /:[ \t]*$/) print NR ": " $0
    }' "$CI")
[ -z "$mappings" ] || fail "script entries that YAML reads as mappings, which GitLab refuses (quote them):
$mappings"
pass "every script entry is a string"

# --- Which pipelines build images -------------------------------------------------------------
stages=$(awk '/^stages:/ { on = 1; next } on && /^ +- / { sub(/^ +- /, ""); print; next } on { exit }' "$CI" | tr '\n' ' ')
[ "$stages" = "test docker-tag docker-build " ] || fail "the stages are '$stages', not test, docker-tag, docker-build"
for image in server web; do
    rules=$(top ".$image-image-rules")
    [ -n "$rules" ] || fail "no .$image-image-rules"
    [ "$(sed -n 1p <<<"$rules")" = ".$image-image-rules: &$image-image-rules" ] || fail ".$image-image-rules is no anchor"
    [ "$(sed -n '2,3p' <<<"$rules")" = "$(printf '    - if: $CI_PIPELINE_SOURCE != "push"\n      when: never')" ] ||
        fail ".$image-image-rules does not start by refusing every pipeline that is not a push"
    [ "$(sed -n 4p <<<"$rules")" = '    - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH' ] ||
        fail ".$image-image-rules builds on something else than the default branch"
    if grep -qE '^ +- (when|if):' <(sed -n '5,$p' <<<"$rules"); then fail ".$image-image-rules has a rule after the default branch's"; fi
    tag_job=$(top "docker-tag-$image")
    build_job=$(top "docker-build-$image")
    [ -n "$tag_job" ] && [ -n "$build_job" ] || fail "no docker-tag-$image or docker-build-$image"
    grep -qx '    stage: docker-tag' <<<"$tag_job" || fail "docker-tag-$image is not in stage docker-tag"
    grep -qx '    stage: docker-build' <<<"$build_job" || fail "docker-build-$image is not in stage docker-build"
    for job in tag build; do
        text=$tag_job
        [ "$job" = build ] && text=$build_job
        if [ "$(grep -c '^    rules:' <<<"$text")" != 1 ] || ! grep -qx "    rules: \\*$image-image-rules" <<<"$text"; then
            fail "docker-$job-$image does not take .$image-image-rules"
        fi
    done
    grep -qx "        - export IMAGE_NAME=firstdorsal/queer-augsburg-$image" <<<"$build_job" ||
        fail "docker-build-$image pushes another repository than firstdorsal/queer-augsburg-$image"
    grep -qF -- '--destination="${CI_PUBLIC_REGISTRY}/${IMAGE_NAME}:${CI_COMMIT_SHORT_SHA}"' <<<"$build_job" ||
        fail "docker-build-$image pushes no :<short sha>"
    grep -qx "        - sh deployment/ci/registry-tag-free.sh firstdorsal/queer-augsburg-$image \"\$CI_COMMIT_SHORT_SHA\"" <<<"$tag_job" ||
        fail "docker-tag-$image does not check firstdorsal/queer-augsburg-$image:\$CI_COMMIT_SHORT_SHA"
    grep -qE '^        name: curlimages/curl:[0-9]+\.[0-9]+\.[0-9]+$' <<<"$tag_job" || fail "docker-tag-$image runs in an unpinned image"
done
kaniko_jobs=$(awk '/^[a-z][a-z0-9-]*:/ { job = $1 } /\/kaniko\/executor/ { print job }' "$CI" | sort -u | tr '\n' ' ')
[ "$kaniko_jobs" = "docker-build-server: docker-build-web: " ] || fail "jobs that push images: $kaniko_jobs"
pass "images: pushes to the default branch only, each tag checked against Docker Hub in a pinned image before its build"

# --- The server images ------------------------------------------------------------------------
for dockerfile in Dockerfile Dockerfile.migrate; do
    file=$ROOT/server/$dockerfile
    if grep -qE '^COPY +\.cargo +\.cargo' "$file"; then fail "server/$dockerfile copies the whole .cargo directory"; fi
    grep -qx 'COPY .cargo/config.toml .cargo/config.toml' "$file" || fail "server/$dockerfile does not copy .cargo/config.toml"
done
server_rules=$(top .server-image-rules)
grep -qx '        - server/.cargo/config.toml' <<<"$server_rules" || fail "the server image's rules do not name server/.cargo/config.toml"
if grep -qE 'server/\.cargo/\*|audit\.toml' <<<"$server_rules"; then fail "the server image is rebuilt for files it does not copy"; fi
pass "the server images copy only .cargo/config.toml, and only it rebuilds them"

# --- test-server: cache and the runs with mongo-source ----------------------------------------
server_job=$(top test-server)
grep -qx '        CARGO_HOME: $CI_PROJECT_DIR/.cargo-home' <<<"$server_job" || fail "test-server's CARGO_HOME is not inside the project"
grep -qx '        - key: sqlx-cli-$SQLX_CLI_VERSION' <<<"$server_job" || fail "test-server does not cache sqlx-cli by its version"
grep -qF 'cargo install sqlx-cli --version "$SQLX_CLI_VERSION"' <<<"$server_job" || fail "test-server installs another sqlx-cli than it caches"
grep -qx '              - .cargo-home/registry/cache/' <<<"$server_job" || fail "test-server does not cache the crate downloads"
mapfile -t feature_runs < <(grep -E "^        - '?cargo test .*--features mongo-source" <<<"$server_job" | sed -E "s/^        - '?//; s/'$//")
[ "${#feature_runs[@]}" = 2 ] || fail "test-server has ${#feature_runs[@]} test runs with mongo-source, not the two that take what it adds: ${feature_runs[*]}"
[ "${feature_runs[0]}" = "cargo test --locked --features mongo-source --lib migrate::" ] || fail "test-server's first mongo-source run: ${feature_runs[0]}"
gated=$(grep -lx '#!\[cfg(feature = "mongo-source")\]' "$ROOT"/server/tests/*.rs | xargs -n 1 basename | sed 's/\.rs$//' | sort | tr '\n' ' ')
named=$(grep -oE -- '--test [a-z_]+' <<<"${feature_runs[1]}" | awk '{ print $2 }' | sort | tr '\n' ' ')
[[ ${feature_runs[1]} =~ ^cargo\ test\ --locked\ --features\ mongo-source(\ --test\ [a-z_]+)+$ ]] && [ "$gated" = "$named" ] ||
    fail "test-server's second mongo-source run names '$named', the test files gated on the feature are '$gated'"
lib_gates=$(grep -A1 -E '#\[cfg\(feature = "mongo-source"\)\]' "$ROOT/server/src/lib.rs" | grep -vE '^(#\[cfg|--$)' | tr '\n' ' ')
[ "$lib_gates" = "pub mod migrate; " ] || fail "server/src/lib.rs gates more than the migrate module on mongo-source: $lib_gates"
# busybox grep (test-deployment's image) has no --include; an exit above 1 is an error, not "none".
status=0
gates=$(cd "$ROOT/server/src" && grep -rlE 'cfg\((not\()?feature' .) || status=$?
[ "$status" -le 1 ] || fail "grep could not read server/src (exit $status)"
gates=$(grep -E '\.rs$' <<<"$gates" | grep -vx './lib.rs' || true)
[ -z "$gates" ] ||
    fail "server/src gates code on a feature outside lib.rs's migrate module: the mongo-source runs would miss its tests: $gates"
pass "test-server caches sqlx-cli and the downloads, and runs exactly what mongo-source adds: migrate:: and $gated"

# --- The rules cover the files the tests read -------------------------------------------------
# A path in include_str!/include_bytes! is relative to its source file; any other path (joined
# to CARGO_MANIFEST_DIR, ts-rs's export_to) to the crate, server/.
reads=()
while IFS= read -r -d '' source; do
    dir=${source%/*}
    while IFS= read -r reference; do
        base=$ROOT/server
        if [[ $reference == include_* ]]; then base=$dir; fi
        reference=${reference#*\"}
        reference=${reference%\"}
        [[ $reference == */ ]] && continue
        path=$(realpath -m --relative-to="$ROOT" "$base/$reference")
        reads+=("$path")
    done < <(grep -ohE '(include_(str|bytes)!\()?"(\.\./)+(deployment|web|backup)/[^"]*"' "$source" || true)
done < <(find "$ROOT/server/src" "$ROOT/server/tests" -name '*.rs' -print0)
for path in "${reads[@]}"; do
    [ -f "$ROOT/$path" ] || fail "server/ reads $path, which does not exist"
    covered "$path" test-server || fail "server/ reads $path, but test-server's rules: changes does not list it"
done
# What deployment/tests read outside deployment/ (the migrations, the stop settings of
# server-stop.sh, the archive name of backup_script.py, the privacy notice O1 checks in the drill).
for path in server/migrations-sql/0002_own_auth.sql server/Dockerfile server/src/main.rs backup/src/backup_script.py web/src/pages/Impressum.tsx; do
    [ -f "$ROOT/$path" ] || fail "$path does not exist"
    covered "$path" test-deployment || fail "deployment/tests read $path, but test-deployment's rules: changes does not list it"
done
pass "test-server's rules cover the ${#reads[@]} reads outside server/, test-deployment's those of deployment/tests"

# --- ci-web-rules.sh checks the files of a directory web/src reads ----------------------------
# The privacy notice's test reads every migration from server/migrations-sql/ by listing it;
# a test-web list without them must be refused.
narrowed=$(mktemp)
trap 'rm -f "$narrowed"' EXIT
grep -vx '            - server/migrations-sql/\*' "$CI" >"$narrowed"
! cmp -s "$CI" "$narrowed" || fail "test-web's changes no longer list server/migrations-sql/*"
if bash "$ROOT/deployment/tests/ci-web-rules.sh" "$narrowed" >/dev/null 2>&1; then
    fail "ci-web-rules.sh accepts a test-web list without the migrations the privacy notice's test reads"
fi
pass "ci-web-rules.sh refuses a test-web list that misses a file of a directory web/src reads"

# --- test-deployment runs every test that needs neither docker nor mows-cli --------------------
deployment_job=$(top test-deployment)
for test in "$ROOT"/deployment/tests/*.sh; do
    name=$(basename "$test")
    # Sourced helpers say so in their header.
    if grep -q 'not a test of its own' <(sed -n '1,4p' "$test"); then continue; fi
    case "$name" in
        # A real docker daemon: run by hand (README).
        cutover-remove-server-docker.sh | pin-mongo-server-docker.sh) continue ;;
    esac
    grep -qx "        - bash deployment/tests/$name" <<<"$deployment_job" || fail "test-deployment does not run deployment/tests/$name"
done
pass "test-deployment runs every test of deployment/tests but the helpers and the two that need a docker daemon"

# --- No reader that stops early behind a pipe -------------------------------------------------
# `… | grep -q` and `… | head` end at their first match or line while the writer may still
# write. It then dies of SIGPIPE, and under pipefail the pipeline fails by chance: busybox, in
# CI's image, writes line by line, GNU tools mostly in one piece, so it passes at home.
# `grep -m 1`, a here-string or a process substitution read the output whole.
mapfile -t scripts < <(grep -l 'pipefail' "$ROOT"/deployment/*.sh "$ROOT"/deployment/*/*.sh)
early=$(grep -nE '\|[[:space:]]*(grep -[a-zA-Z]*q|head)\b' "${scripts[@]}" | grep -vE ':[0-9]+:[[:space:]]*#|\|\| true' || true)
[ -z "$early" ] || fail "a pipeline whose reader stops early fails by chance under pipefail (SIGPIPE): $early"
pass "no deployment script under pipefail pipes into grep -q or head (${#scripts[@]} scripts)"

# --- change-login-email in the server image ---------------------------------------------------
dockerfile=$ROOT/server/Dockerfile
[ -f "$ROOT/server/src/bin/change-login-email.rs" ] || fail "server/src/bin/change-login-email.rs is missing"
[ "$(grep -c -- '--bin main --bin change-login-email' "$dockerfile")" = 2 ] || fail "server/Dockerfile does not build change-login-email with main (stub and release)"
grep -qx "    && echo 'fn main() {}' > src/bin/change-login-email.rs \\\\" "$dockerfile" || fail "server/Dockerfile has no stub for change-login-email"
grep -qx 'WORKDIR /app' "$dockerfile" &&
    grep -qx 'COPY --from=build /volume/target/x86_64-unknown-linux-musl/release/change-login-email ./change-login-email' "$dockerfile" ||
    fail "server/Dockerfile does not ship change-login-email as /app/change-login-email"
grep -qF -- '--entrypoint /app/change-login-email "$SERVER:$TAG"' "$ROOT/deployment/own-auth/login-support.sh" ||
    fail "login-support.sh does not run /app/change-login-email of the image qa-server runs"
pass "the server image ships change-login-email at /app/change-login-email, where login support runs it"

# --- No references to untracked plans or to review IDs ----------------------------------------
# What a reader of the runbook, the scripts and the CI configuration can follow is in the
# repository; the plans and the reviews are not. Plain ERE, as busybox grep reads it too. This
# file is left out: it names the patterns.
plan_or_review='\.plans/|(^|[^A-Za-z])PLAN([^A-Za-z]|$)|§|research-postgres|plan.s task|[(]task [0-9]+[)]|review [A-Z][A-Z0-9]*-|(^|[^A-Za-z0-9])(ARCH|AU[0-9]+-[A-Z]+|CI|DEVOPS|DOC[0-9]*|FUTURE|QA[0-9]*|REPO|SECURITY|SLOP|TASTE|TECH|WEBOPS(-R[0-9]+)?)-[0-9]+'
scanned=()
while IFS= read -r path; do
    # A tracked file deleted in the working tree is not there to read.
    if [ -f "$ROOT/$path" ] && [ "$path" != deployment/tests/ci-config.sh ]; then scanned+=("$path"); fi
done < <(git -C "$ROOT" ls-files --cached --others --exclude-standard -- deployment .gitlab-ci.yml server/Dockerfile server/Dockerfile.migrate)
[ "${#scanned[@]}" -gt 50 ] || fail "git lists only ${#scanned[@]} files under deployment/ and the CI configuration"
status=0
hits=$(cd "$ROOT" && grep -nE -- "$plan_or_review" "${scanned[@]}") || status=$?
case "$status" in
    0) fail "plan or review references (say the reason itself instead): $hits" ;;
    1) ;;
    *) fail "grep could not read the files (exit $status)" ;;
esac
pass "deployment/, .gitlab-ci.yml and the server's Dockerfiles (${#scanned[@]} files) name no plan file and no review ID"
