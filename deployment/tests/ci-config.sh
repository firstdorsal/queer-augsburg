#!/usr/bin/env bash
# What .github/ and the server image must keep (CI job test-deployment runs it, in Alpine):
# - .github/ holds the workflow ci.yml and dependabot.yml only; the workflow runs on push and
#   pull_request and on nothing else, cancels no run on main, has no path filter, no job or
#   step that may fail (continue-on-error) and no condition but the two image jobs' and
#   sqlx-cli's cache save;
# - every action is pinned to a commit sha, the token can only read, no checkout keeps it;
# - the jobs are test-server, test-deployment, test-web, docker-build-server and
#   docker-build-web; each image is built by its own job, only by a push to main and after all
#   three test jobs, which checks with deployment/ci/registry-tag-free.sh that the registry has no
#   :<short sha> of it yet before it logs in and pushes that tag, as one manifest, and then moves
#   :latest with deployment/ci/move-latest.sh, in the GitHub container registry; only these
#   jobs may write packages and read the workflow's token, which is the only secret;
# - test-server runs on the database image and initdb arguments production runs, migrates,
#   checks .sqlx/, compiles offline and runs the tests, caches sqlx-cli and the crate downloads
#   inside the workspace, and its runs with `mongo-source` take exactly what the feature adds:
#   the migrate module's unit tests and every test file gated on the feature; test-web installs
#   the locked packages, tests and builds;
# - test-deployment runs every test of deployment/tests that needs neither docker nor mows-cli;
# - no deployment script under pipefail pipes into a reader that stops early (`grep -q`, `head`);
# - the server image ships change-login-email where the login support step runs it;
# - deployment/, .github/ and the server's Dockerfiles point to nothing outside the repository:
#   no plan file (untracked, so an operator on turing has none) and no review ID.
# Without an argument it also runs itself on broken copies of the workflow, each of which it must
# refuse. Before a change to the workflow, also run actionlint on it.
#
#     bash deployment/tests/ci-config.sh [<workflow file, default .github/workflows/ci.yml>]

# shellcheck disable=SC2016 # the literal ${{ }} expressions and $VARIABLES of the workflow
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
WORKFLOW=${1:-$ROOT/.github/workflows/ci.yml}
images="server web"
expected_jobs="test-server test-deployment test-web"
for image in $images; do expected_jobs="$expected_jobs docker-build-$image"; done

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}

# The workflow without its comment lines, which the checks below must not read as configuration.
body=$(grep -vE '^[[:space:]]*#' "$WORKFLOW" || true)
# job <name>: the lines of a job, up to the next job. The workflow is indented by 4 spaces.
job() {
    awk -v key="    $1:" '
        $0 == key { on = 1; print; next }
        on && /^    [^ ]/ { exit }
        on { print }' <<<"$body"
}
# has <text> <line>: the text has the line, leading spaces ignored on both sides.
has() {
    grep -qxF -- "$(sed 's/^ *//' <<<"$2")" < <(sed 's/^ *//' <<<"$1")
}
# line_of <text> <line>: the number of the text's first such line, empty if there is none.
line_of() {
    { sed 's/^ *//' <<<"$1" | grep -nxF -- "$2" || true; } | sed -n '1s/:.*//p'
}

jobs=$(awk '
    /^jobs:/ { on = 1; next }
    on && /^[^ ]/ { exit }
    on && /^    [^ ]/ { sub(/^ +/, ""); sub(/:.*$/, ""); print }' <<<"$body" | tr '\n' ' ')
[ "$jobs" = "$expected_jobs " ] || fail "the jobs are '$jobs', not $expected_jobs (4 spaces of indentation)"

# --- What runs it -----------------------------------------------------------------------------
if [ "$#" = 0 ]; then
    files=$(git -C "$ROOT" ls-files --cached --others --exclude-standard -- .github | sort | tr '\n' ' ')
    [ "$files" = ".github/dependabot.yml .github/workflows/ci.yml " ] || fail ".github/ holds $files, not dependabot.yml and workflows/ci.yml"
fi
[ "$(grep -cE '^on:' <<<"$body")" = 1 ] && has "$body" 'on: [push, pull_request]' ||
    fail "the workflow runs on something else than push and pull_request"
triggers=$(awk '/^jobs:/ { exit } { print }' <<<"$body" |
    grep -nE 'pull_request_target|workflow_run|workflow_dispatch|workflow_call|schedule|paths|branches|tags' || true)
[ -z "$triggers" ] || fail "a trigger or filter beyond push and pull_request: $triggers"
skips=$(grep -nE 'continue-on-error' <<<"$body" || true)
[ -z "$skips" ] || fail "a job or step that may fail: $skips"
conditions=$(grep -E '^ *(- )?if:' <<<"$body" | sed 's/^ *//' | LC_ALL=C sort | uniq -c | sed 's/^ *//' | tr '\n' '|')
[ "$conditions" = "1 - if: steps.sqlx-cli.outputs.cache-hit != 'true'|2 if: github.event_name == 'push' && github.ref == 'refs/heads/main'|" ] ||
    fail "conditions other than the two image jobs' and sqlx-cli's cache save: $conditions"
# A group keeps only one waiting run: on main each commit has its own, or a commit loses its images.
[ "$(awk '/^concurrency:/ { on = 1; print; next } on && /^    / { print; next } on { exit }' <<<"$body")" = "$(printf '%s\n' 'concurrency:' \
    "    group: ci-\${{ github.ref == 'refs/heads/main' && github.sha || github.ref }}" \
    "    cancel-in-progress: \${{ github.ref != 'refs/heads/main' }}")" ] ||
    fail "the concurrency group can cancel or drop a run on main"
pass "push and pull_request only, no path filter, nothing may fail, no condition but the image jobs' and the cache save, every main run to the end"

# --- Actions and the token --------------------------------------------------------------------
uses=$(grep -cE '^ *(- )?uses:' <<<"$body" || true)
[ "$uses" -gt 0 ] || fail "the workflow uses no action"
unpinned=$(grep -nE '^ *(- )?uses:' <<<"$body" | grep -vE 'uses: [A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+(/[A-Za-z0-9_./-]+)?@[0-9a-f]{40} # v[0-9]+(\.[0-9]+){1,2}$' || true)
[ -z "$unpinned" ] || fail "actions not pinned to a commit sha (with its version as a comment): $unpinned"
[ "$(awk '/^permissions:/ { on = 1; print; next } on && /^    / { print; next } on { exit }' <<<"$body")" = "$(printf 'permissions:\n    contents: read')" ] ||
    fail "the workflow's default permissions are not exactly contents: read"
job_permissions=$(awk '
    /^    [^ ]/ { job = $1; sub(/:$/, "", job) }
    /^        permissions:/ { print job }' <<<"$body" | sort | tr '\n' ' ')
[ "$job_permissions" = "$(for image in $images; do echo "docker-build-$image"; done | sort | tr '\n' ' ')" ] ||
    fail "jobs with permissions of their own: '$job_permissions', not the image jobs"
for image in $images; do
    [ "$(job "docker-build-$image" | awk '/^        permissions:/ { on = 1; print; next } on && /^            / { print; next } on { exit }')" = \
        "$(printf '        permissions:\n            contents: read\n            packages: write')" ] ||
        fail "docker-build-$image may do more than read the code and write packages"
done
checkouts=0
while IFS= read -r number; do
    checkouts=$((checkouts + 1))
    [ "$(sed -n "$((number + 1)),$((number + 2))p" <<<"$body" | sed 's/^ *//' | tr '\n' '|')" = "with:|persist-credentials: false|" ] ||
        fail "the checkout at line $number of the workflow without comments keeps its token in the git config"
done < <(grep -nE '^ *(- )?uses: actions/checkout@' <<<"$body" | cut -d: -f1)
[ "$checkouts" = 5 ] || fail "$checkouts checkouts, not one per job"
pass "$uses actions pinned to a commit sha, the token reads only and none of the $checkouts checkouts keeps it"

# --- Which runs build images ------------------------------------------------------------------
for image in $images; do
    name=docker-build-$image
    build_job=$(job "$name")
    grep -qx "        if: github.event_name == 'push' && github.ref == 'refs/heads/main'" <<<"$build_job" ||
        fail "$name runs on something else than a push to main"
    grep -qx '        needs: \[test-server, test-deployment, test-web\]' <<<"$build_job" || fail "$name does not wait for all three test jobs"
    has "$build_job" 'registry: ghcr.io' || fail "$name logs in to another registry than ghcr.io"
    has "$build_job" "IMAGE: ghcr.io/firstdorsal/queer-augsburg-$image" || fail "$name builds another repository than ghcr.io/firstdorsal/queer-augsburg-$image"
    has "$build_job" '- run: echo "SHORT_SHA=${GITHUB_SHA::8}" >>"$GITHUB_ENV"' || fail "$name does not tag by the first 8 characters of the sha"
    check_line=$(line_of "$build_job" '- run: sh deployment/ci/registry-tag-free.sh "$IMAGE" "$SHORT_SHA"')
    login_line=$(grep -nE '^ *- uses: docker/login-action@' <<<"$build_job" | sed -n '1s/:.*//p')
    push_line=$(grep -nE '^ *- uses: docker/build-push-action@' <<<"$build_job" | sed -n '1s/:.*//p')
    latest_line=$(line_of "$build_job" '- run: sh deployment/ci/move-latest.sh "$IMAGE" "$SHORT_SHA"')
    [ -n "$check_line" ] || fail "$name does not check \$IMAGE:\$SHORT_SHA against the registry"
    [ -n "$login_line" ] && [ -n "$push_line" ] && [ -n "$latest_line" ] &&
        [ "$check_line" -lt "$login_line" ] && [ "$login_line" -lt "$push_line" ] && [ "$push_line" -lt "$latest_line" ] ||
        fail "$name does not check its tag, log in, push and move :latest in this order"
    [ "$(grep -cE '^ *- uses: docker/build-push-action@' <<<"$build_job")" = 1 ] || fail "$name pushes in more than one step"
    [ "$(grep -cE '^ *- uses: docker/login-action@' <<<"$build_job")" = 1 ] &&
        has "$build_job" 'username: ${{ github.repository_owner }}' || fail "$name logs in more than once or as someone else"
    for line in "context: $image" 'push: true' 'provenance: false' 'sbom: false' 'tags: ${{ env.IMAGE }}:${{ env.SHORT_SHA }}' \
        'labels: org.opencontainers.image.source=${{ github.server_url }}/${{ github.repository }}' \
        "cache-to: type=gha,scope=$image,mode=max,ignore-error=true"; do
        has "$build_job" "$line" || fail "$name's build step lacks '$line'"
    done
done
secret_jobs=$(awk '
    /^    [^ ]/ { job = $1; sub(/:$/, "", job) }
    /secrets|github\.token/ { print job }' <<<"$body" | sort -u | tr '\n' ' ')
expected_secret_jobs=$(for image in $images; do echo "docker-build-$image"; done | sort | tr '\n' ' ')
[ "$secret_jobs" = "$expected_secret_jobs" ] || fail "secrets are read by the jobs '$secret_jobs', not by each image job alone"
for image in $images; do
    reads=$(job "docker-build-$image" | grep -E 'secrets|github\.token' | sed 's/^ *//' | LC_ALL=C sort | tr '\n' '|')
    [ "$reads" = 'REGISTRY_TOKEN: ${{ secrets.GITHUB_TOKEN }}|password: ${{ secrets.GITHUB_TOKEN }}|' ] ||
        fail "docker-build-$image reads the token elsewhere than for the tag check and the login, or another secret: $reads"
done
pass "images: pushes to main only, after the tests, each :<short sha> checked against the registry before the push, :latest moved after it"

# --- test-server and test-web -----------------------------------------------------------------
server_job=$(job test-server)
template=$ROOT/deployment/templates/docker-compose.yml
pg_image=$(awk '/^    qa-pg:/ { on = 1 } on && /^        image:/ { print $2; exit }' "$template")
initdb=$(grep -m 1 -E '^ +POSTGRES_INITDB_ARGS:' "$template" | sed 's/^ *//')
[ -n "$pg_image" ] && [ -n "$initdb" ] || fail "no image or POSTGRES_INITDB_ARGS of qa-pg in $template"
has "$server_job" "image: $pg_image" && has "$server_job" "$initdb" || fail "test-server's database is not $pg_image with the template's $initdb"
grep -qF -- '--health-cmd "pg_isready -h 127.0.0.1 -U postgres"' <<<"$server_job" ||
    fail "test-server's database is ready before it listens on TCP (pg_isready without -h)"
for line in 'TEST_DATABASE_URL: postgres://postgres:ci@postgres/postgres' 'DATABASE_URL: postgres://postgres:ci@postgres/postgres' \
    'echo "CARGO_HOME=$GITHUB_WORKSPACE/.cargo-home" >>"$GITHUB_ENV"' 'key: sqlx-cli-${{ env.SQLX_CLI_VERSION }}' '.cargo-home/registry/cache/' \
    'run: cargo install sqlx-cli --version "$SQLX_CLI_VERSION" --no-default-features --features postgres --locked' \
    'run: sqlx migrate run --source migrations-sql' 'run: cargo sqlx prepare --check -- --all-targets --features mongo-source' \
    'SQLX_OFFLINE=true cargo check --locked --all-targets' 'SQLX_OFFLINE=true cargo check --locked --all-targets --features mongo-source' \
    'run: cargo test --locked' 'changed=$(git status --porcelain -- web/src/apiTypes)'; do
    has "$server_job" "$line" || fail "test-server lacks '$line'"
done
[ "$(grep -c 'key: sqlx-cli-${{ env.SQLX_CLI_VERSION }}' <<<"$server_job")" = 2 ] || fail "test-server does not restore and save sqlx-cli under one key"
mapfile -t feature_runs < <(grep -E '^ +(- run: )?cargo test .*--features mongo-source' <<<"$server_job" | sed -E 's/^ +(- run: )?//')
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
web_job=$(job test-web)
for line in 'pnpm install --frozen-lockfile' 'pnpm test' 'pnpm build'; do
    has "$web_job" "$line" || fail "test-web lacks '$line'"
done
pass "test-server on $pg_image migrates, checks .sqlx/ and runs the tests, mongo-source exactly with migrate:: and $gated; test-web tests and builds"

# --- test-deployment runs every test that needs neither docker nor mows-cli --------------------
deployment_job=$(job test-deployment)
for test in "$ROOT"/deployment/tests/*.sh; do
    name=$(basename "$test")
    # Sourced helpers say so in their header.
    if grep -q 'not a test of its own' <(sed -n '1,4p' "$test"); then continue; fi
    case "$name" in
        # A real docker daemon: run by hand (README).
        cutover-remove-server-docker.sh | pin-mongo-server-docker.sh) continue ;;
    esac
    has "$deployment_job" "- run: bash deployment/tests/$name" || fail "test-deployment does not run deployment/tests/$name"
done
pass "test-deployment runs every test of deployment/tests but the helpers and the two that need a docker daemon"

# --- The checks refuse a broken workflow ------------------------------------------------------
if [ "$#" = 0 ]; then
    broken=$(mktemp -d)
    trap 'rm -r "$broken"' EXIT
    refused=0
    while IFS='|' read -r what expression; do
        sed -e "$expression" "$WORKFLOW" >"$broken/ci.yml"
        ! cmp -s "$WORKFLOW" "$broken/ci.yml" || fail "the broken copy '$what' changes nothing"
        if bash "${BASH_SOURCE[0]}" "$broken/ci.yml" >"$broken/out" 2>&1; then fail "a workflow with $what passes"; fi
        grep -q '^FAIL: ' "$broken/out" || fail "a workflow with $what stops without saying why: $(cat "$broken/out")"
        refused=$((refused + 1))
    done <<'EOF'
an unpinned action|0,/actions\/checkout@[0-9a-f]* # v7.0.1/s//actions\/checkout@v7/
a trigger more|s/^on: \[push, pull_request\]$/on: [push, pull_request, pull_request_target]/
a path filter|s/^on: \[push, pull_request\]$/on:\n    push:\n        paths: [server\/**]\n    pull_request:/
a test job that may fail|s/^    test-web:$/    test-web:\n        continue-on-error: true/
a skipped test job|s/^    test-deployment:$/    test-deployment:\n        if: false/
an image built on another branch|0,/^        if: github.event_name == 'push' \&\& github.ref == 'refs\/heads\/main'$/s//        if: github.event_name == 'push'/
cancelled runs on main|s/cancel-in-progress: \${{ github.ref != 'refs\/heads\/main' }}/cancel-in-progress: true/
an image built before a test job|0,/needs: \[test-server, test-deployment, test-web\]/s//needs: [test-server]/
packages written by a test job|s/^    test-web:$/    test-web:\n        permissions:\n            packages: write/
an image job with more permissions|0,/^            packages: write$/s//            packages: write\n            actions: write/
an image job on another registry|0,/registry: ghcr.io/s//registry: docker.io/
a second login|0,/^            - uses: docker\/build-push-action@/s//            - uses: docker\/login-action@8aa5831fb8d48d8f76594c7ddde61ae58019f550 # v4.8.0\n              with:\n                  registry: docker.io\n            - uses: docker\/build-push-action@/
a login as someone else|0,/username: \${{ github.repository_owner }}/s//username: someone-else/
a package not linked to the repository|0,/^ *labels: org.opencontainers.image.source=.*$/{/^ *labels: /d}
an image pushed without the tag check|0,/registry-tag-free.sh "\$IMAGE"/s//true "$IMAGE"/
a tag check that may fail|0,/^            - run: sh deployment\/ci\/registry-tag-free.sh/s//            - continue-on-error: true\n              run: sh deployment\/ci\/registry-tag-free.sh/
:latest moved without the head check|0,/sh deployment\/ci\/move-latest.sh/s//docker buildx imagetools create -t "$IMAGE:latest" "$IMAGE:$SHORT_SHA" #/
attestation manifests|0,/provenance: false/s//provenance: true/
a secret in a test job|s/^            - run: bash deployment\/tests\/postgres.sh$/            - run: echo ${{ secrets.GITHUB_TOKEN }}/
a secret read by index|0,/password: \${{ secrets.GITHUB_TOKEN }}/s//password: ${{ secrets["GITHUB_TOKEN"] }}/
another secret|0,/password: \${{ secrets.GITHUB_TOKEN }}/s//password: ${{ secrets.DOCKERHUB_TOKEN }}/
a job more|s/^jobs:$/jobs:\n    Extra_job:\n        runs-on: ubuntu-24.04\n        steps:\n            - run: "true"/
write permissions|s/^    contents: read$/    contents: write/
a checkout that keeps its token|0,/persist-credentials: false/s//persist-credentials: true/
a deployment test left out|/run: bash deployment\/tests\/update-deployment.sh/d
a mongo-source test file left out|s/--test migrator --test anonymize_dump --test login_emails/--test migrator --test login_emails/
another database image|0,/image: postgres:18.6-alpine/s//image: postgres:17-alpine/
a socket health check|s/pg_isready -h 127.0.0.1 -U postgres/pg_isready -U postgres/
no web build|/^                  pnpm build$/d
no tags in an image job|0,/tags: \${{ env.IMAGE }}:\${{ env.SHORT_SHA }}/s///
EOF
    pass "the checks refuse all $refused broken copies of the workflow, each with a reason"
fi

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
done < <(git -C "$ROOT" ls-files --cached --others --exclude-standard -- deployment .github server/Dockerfile server/Dockerfile.migrate)
[ "${#scanned[@]}" -gt 50 ] || fail "git lists only ${#scanned[@]} files under deployment/ and the CI configuration"
status=0
hits=$(cd "$ROOT" && grep -nE -- "$plan_or_review" "${scanned[@]}") || status=$?
case "$status" in
    0) fail "plan or review references (say the reason itself instead): $hits" ;;
    1) ;;
    *) fail "grep could not read the files (exit $status)" ;;
esac
pass "deployment/, .github/ and the server's Dockerfiles (${#scanned[@]} files) name no plan file and no review ID"
