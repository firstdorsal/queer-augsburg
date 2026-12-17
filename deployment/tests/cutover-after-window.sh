#!/usr/bin/env bash
# "After the window" of the Postgres cutover (deployment/README.md): what the release removes
# and what it leaves to the own login's "After the window" (the `migration_hashes` migration and
# the `mongo-source` feature), and its three blocks for turing (render, compare, copy), read
# from the README and fed to `bash -s` on stdin as the runbook does, against stand-ins for
# docker and git. The own login pins `qa-web` from its O0 on and has config of its own in the
# live files from its day step 1 on, so the release runs before O0 or after day step 1: the
# blocks refuse between the two, refuse a commit without the own login after day step 1, carry
# the live `qa-web` image line (plain, O0's digest, a short-sha tag) into the staged compose
# file at any indentation, refuse to copy files changed since the compare and a staged compose
# file that would change `qa-web`'s image, and change nothing in `results/` when they refuse.
#
# `docker compose … config` runs for real when a compose is there (COMPOSE, a compose release
# binary, else the docker CLI's plugin; `config` needs no daemon), so `config --images qa-web`
# is compose's own answer; without one (CI's test-deployment image) a stand-in reads the files.
#
#     bash deployment/tests/cutover-after-window.sh

set -euo pipefail

DEPLOYMENT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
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
# shellcheck source-path=SCRIPTDIR source=stand-ins.sh
. "$DEPLOYMENT/tests/stand-ins.sh"

# The cutover's "After the window" alone, up to the own login's section.
awk '/^## The Postgres cutover$/ { on = 1 } /^## / && !/^## The Postgres cutover$/ { on = 0 }
    on && /^### / { after = ($0 == "### After the window") } on && after' \
    "$DEPLOYMENT/README.md" >"$work/after.md"
[ -s "$work/after.md" ] || fail "README.md has no '### After the window' in '## The Postgres cutover'"
tr -s ' \n' ' ' <"$work/after.md" >"$work/after-flat.txt"

# --- What the release removes, and what waits for the own login -------------------------------
# shellcheck disable=SC2016 # literal text of the README
for wording in 'Then one commit removes from the template the service `qa-db`' \
    '**Not in this release: the `migration_hashes` table (a migration), the `mongo-source` feature with `server/Dockerfile.migrate` and the feature'"'"'s CI steps.**' \
    'They go with the release of the own login'"'"'s "After the window"' \
    'the own login'"'"'s "Going back" parks the row of every migration after `0001`, and `abandon` then drops what the own login'"'"'s migrations made and leaves every parked row parked' \
    'The migration that drops `migration_hashes`, applied before then, would have its row parked with the others and never put back after an `abandon`' \
    'the own login'"'"'s `import-login-emails`, which brings the login emails over from Interossea, is a binary of the feature' \
    'Only if the owner gives the own login up before its O0 do they go in this release' \
    'this release runs on turing before the own login'"'"'s O0 or after its day step 1, never in between' \
    'every release the own login checks out (O1, also for a new release commit) must contain it'; do
    grep -qF "$wording" "$work/after-flat.txt" || fail "the cutover's 'After the window' does not say: $wording"
done
# The removal list itself must not name what waits.
removes=$(awk '/^`qa-db` stays 14 days/ { on = 1 } on && /^$/ { exit } on' "$work/after.md" | tr -s ' \n' ' ')
for waits in migration_hashes mongo-source Dockerfile.migrate; do
    if grep -qF "$waits" <<<"$removes"; then
        fail "the cutover's 'After the window' still removes $waits in its first paragraph: $removes"
    fi
done
pass "the cutover's 'After the window' removes qa-db alone and leaves migration_hashes and mongo-source to the own login"

# --- The three blocks -------------------------------------------------------------------------
readme_blocks "$work/after.md" "$work/blocks"
block() { readme_block_matching "$work/blocks" "$@"; }
block render "$work/render.sh" '^SHA=<short sha>$' '^A=/root/qa-cutover/after-window$' 'render\.sh" "\$A/staged"' \
    '^echo "AFTER THE WINDOW \$SHA RENDERED, QA-WEB STAYS ON \$WEB"$'
block compare "$work/compare.sh" '^diff -ru config "\$A/staged/config"$' '>"\$A/compared\.sha256" &&$'
block copy "$work/copy.sh" '^cp "\$A/staged/docker-compose.yml" docker-compose.yml$' \
    '^echo "AFTER THE WINDOW FILES IN PLACE, QA-WEB ON \$LIVE_WEB"$'
for b in render copy; do
    grep -qx 'set -euo pipefail' "$work/$b.sh" || fail "block '$b' does not stop at its first failing command"
done
pass "the cutover's 'After the window' has its render, compare and copy blocks, valid bash, each ending on its line"

# --- Stand-ins ----------------------------------------------------------------------------------
# A real compose for `config` when there is one; `config` reads files and needs no daemon.
real_compose=
if [ -n "${COMPOSE:-}" ]; then
    [ -x "$COMPOSE" ] || fail "COMPOSE=$COMPOSE is not an executable file"
    real_compose=$COMPOSE
elif command -v docker >/dev/null && docker compose version >/dev/null 2>&1; then
    real_compose="$(command -v docker) compose"
fi
mkdir -p "$work/bin"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$STUB_LOG"
[ "$1 $2 $3" = "compose -p results" ] || { echo "unexpected docker $*" >&2; exit 99; }
if [ -n "$REAL_COMPOSE" ]; then
    # shellcheck disable=SC2086 # "docker compose" is two words
    exec $REAL_COMPOSE "${@:2}"
fi
file=docker-compose.yml
args=("${@:4}")
if [ "${args[0]}" = -f ] && [ "${args[2]} ${args[3]}" = "--project-directory ." ]; then
    file=${args[1]}
    args=("${args[@]:4}")
fi
[ -s "$file" ] || { echo "no compose file $file" >&2; exit 1; }
case "${args[*]}" in
    "config --images qa-web")
        # The image of service qa-web, as compose prints it: as written.
        awk '/^ *qa-web:$/ { match($0, /^ */); ind = RLENGTH; on = 1; next }
            on && /[^ ]/ { match($0, /^ */); if (RLENGTH <= ind) exit }
            on && /^ *image: / { sub(/^ *image: /, ""); print; exit }' "$file"
        ;;
    "config --no-interpolate") cat "$file" ;;
    "config -q") ;;
    *) echo "unexpected docker $*" >&2; exit 99 ;;
esac
STUB
stand_in_git "$work/bin"
chmod +x "$work/bin/docker"
# The release tree: its render.sh writes what $STUB_RENDER holds.
mkdir -p "$work/release/deployment"
cat >"$work/release/deployment/render.sh" <<'STUB'
#!/usr/bin/env bash
mkdir -p "$1"
cp -R "$STUB_RENDER/." "$1/"
STUB

DIGEST="ghcr.io/firstdorsal/queer-augsburg-web@sha256:$(printf 'a%.0s' $(seq 64))"
TAG=ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d
PLAIN=ghcr.io/firstdorsal/queer-augsburg-web

compose_file() { # <indent> <web image line> <qa-db 1|0> <own login 1|0>
    local i=$1
    echo "services:"
    echo "${i}qa-web:"
    echo "${i}${i}image: $2"
    if [ "$4" = 1 ]; then
        echo "${i}${i}labels:"
        echo "${i}${i}${i}traefik.http.routers.qa-accounts-redirect.priority: \"1\""
    fi
    echo "${i}qa-server:"
    echo "${i}${i}image: ghcr.io/firstdorsal/queer-augsburg-server:\${QA_SERVER_IMAGE_TAG:?QA_SERVER_IMAGE_TAG is missing in .env}"
    if [ "$4" = 1 ]; then
        echo "${i}${i}labels:"
        echo "${i}${i}${i}traefik.http.routers.qa-accounts-server-legacy.priority: \"1\""
    fi
    echo "${i}qa-ofelia:"
    echo "${i}${i}image: mcuadros/ofelia:0.3.13"
    echo "${i}${i}depends_on:"
    echo "${i}${i}${i}- qa-pg"
    if [ "$3" = 1 ]; then echo "${i}${i}${i}- qa-db"; fi
    echo "${i}qa-pg:"
    echo "${i}${i}image: postgres:18.6-alpine"
    if [ "$3" = 1 ]; then
        echo "${i}qa-db:"
        echo "${i}${i}image: bitnami/mongodb:7.0"
        echo "${i}${i}volumes:"
        echo "${i}${i}${i}- qa-db:/bitnami:rw"
        echo "volumes:"
        echo "${i}qa-db:"
        echo "${i}${i}name: qa-db"
    fi
}
config_dir() { # <dir> <qa-db 1|0> <own login 1|0>
    mkdir -p "$1/config" "$1/email-templates" "$1/data"
    printf '[job-exec "backup-qa-pg"]\nschedule = @weekly\n' >"$1/config/ofelia.conf"
    if [ "$2" = 1 ]; then printf '[job-exec "backup-qa-db"]\nschedule = @weekly\n' >>"$1/config/ofelia.conf"; fi
    if [ "$3" = 1 ]; then
        printf 'db:\n    url: postgres://qa_app@qa-pg:5432/queer-augsburg\nauth:\n    trustedProxies: [192.168.160.27/32]\n' >"$1/config/qa-server.yml"
        echo 'permissions-policy: publickey-credentials-create=(self), publickey-credentials-get=(self)' >"$1/config/qa-web.yml"
    else
        printf 'db:\n    url: postgres://qa_app@qa-pg:5432/queer-augsburg\n' >"$1/config/qa-server.yml"
        echo 'permissions-policy: publickey-credentials-get=()' >"$1/config/qa-web.yml"
    fi
    echo mail >"$1/email-templates/login.html"
    echo data >"$1/data/x.json"
}
# setup <indent> <live web line> <own login state: none|o0|day1> <release has the own login 1|0>
setup() {
    local i=$1 web=$2 state=$3 own_release=$4 own_live=0
    rm -rf "$work/drill" && mkdir -p "$work/drill/results" "$work/drill/repo/deployment" "$work/drill/OA" "$work/drill/render"
    case "$state" in
        none) rmdir "$work/drill/OA" ;;
        o0) echo "sha256:0ld $DIGEST" >"$work/drill/OA/web-image" ;;
        day1)
            echo "sha256:0ld $DIGEST" >"$work/drill/OA/web-image"
            mkdir "$work/drill/OA/pre-own-auth"
            own_live=1
            ;;
    esac
    compose_file "$i" "$web" 1 "$own_live" >"$work/drill/results/docker-compose.yml"
    config_dir "$work/drill/results" 1 "$own_live"
    printf 'A=1\nQA_SERVER_IMAGE_TAG=1f601785\n' >"$work/drill/results/.env"
    compose_file "$i" "$PLAIN" 0 "$own_release" >"$work/drill/render/docker-compose.yml"
    config_dir "$work/drill/render" 0 "$own_release"
    echo 'reverseProxy: {}' >"$work/drill/repo/deployment/config.yml"
    : >"$work/drill/log"
    IND=$(sed -n -E 's/^( *)image: ghcr\.io\/firstdorsal\/queer-augsburg-web.*$/\1/p' "$work/drill/results/docker-compose.yml")
    cp -R "$work/drill/results" "$work/drill/results-before"
}
drill() { # <block> [env…]: run in the drill's directories, fed to `bash -s` on stdin
    sed -e "s#^REPO=/mnt/alpha/manifest/server/public/queer-augsburg\$#REPO=$work/drill/repo#" \
        -e "s#^D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment\$#D=$work/drill#" \
        -e "s#^cd /mnt/alpha/manifest/server/public/queer-augsburg/deployment/results\$#cd $work/drill/results#" \
        -e "s#^A=/root/qa-cutover/after-window\$#A=$work/drill/A#" \
        -e "s#^OA=/root/qa-own-auth\$#OA=$work/drill/OA#" \
        -e "s#^SHA=<short sha>\$#SHA=9c8d7e6f#" "$1" >"$work/drill/block.sh"
    if grep -nE '/mnt/alpha|/root/|<[a-z][a-z ]*>' "$work/drill/block.sh"; then
        fail "$(basename "$1"): a path or value the drill does not replace; it cannot run it"
    fi
    feed "$work/drill/block.sh" "$work/drill/out" "$work/bin" "${@:2}" STUB_LOG="$work/drill/log" \
        STUB_RELEASE="$work/release" STUB_RENDER="$work/drill/render" REAL_COMPOSE="$MODE_COMPOSE"
}
ends_with() { last_line_is "$work/drill/out" "$1"; }
web_is() { grep -qxF "${IND}image: $1" "$work/drill/results/docker-compose.yml"; }
unchanged() { diff -r "$work/drill/results-before" "$work/drill/results" >/dev/null; }
refused() { # <what> <block> <STOP regex> [env…]: stops, says why, results/ untouched
    if drill "$2" "${@:4}"; then fail "$1 went on ($MODE): $(cat "$work/drill/out")"; fi
    grep -qE "$3" "$work/drill/out" || fail "$1 did not say why ($MODE): $(cat "$work/drill/out")"
    unchanged || fail "$1 changed results/ ($MODE)"
}
full_run() { # <expected web line>: render, compare, copy; qa-db gone, the web line kept
    drill "$work/render.sh" || fail "render ($MODE, $FIX): $(cat "$work/drill/out")"
    ends_with "AFTER THE WINDOW 9c8d7e6f RENDERED, QA-WEB STAYS ON $1" ||
        fail "render did not end on its line ($MODE, $FIX): $(cat "$work/drill/out")"
    unchanged || fail "render changed results/ ($MODE, $FIX)"
    drill "$work/compare.sh" || fail "compare ($MODE, $FIX): $(cat "$work/drill/out")"
    ends_with "COMPARED: read every diff above" || fail "compare did not end on its line ($MODE, $FIX): $(cat "$work/drill/out")"
    grep -qE '^-.*qa-db' "$work/drill/out" || fail "compare did not show qa-db going ($MODE, $FIX): $(cat "$work/drill/out")"
    if grep -E '^[-+].*queer-augsburg-web' "$work/drill/out"; then fail "compare shows qa-web's image changing ($MODE, $FIX)"; fi
    if grep -qE '^[-+].*(auth:|publickey-credentials|qa-accounts)' "$work/drill/out"; then
        fail "compare shows the own login's lines changing ($MODE, $FIX): $(cat "$work/drill/out")"
    fi
    drill "$work/copy.sh" || fail "copy ($MODE, $FIX): $(cat "$work/drill/out")"
    ends_with "AFTER THE WINDOW FILES IN PLACE, QA-WEB ON $1" || fail "copy did not end on its line ($MODE, $FIX): $(cat "$work/drill/out")"
    web_is "$1" || fail "copy did not keep qa-web on $1 at its indentation ($MODE, $FIX)"
    if grep -q 'qa-db' "$work/drill/results/docker-compose.yml" "$work/drill/results/config/ofelia.conf"; then
        fail "copy left qa-db in the live files ($MODE, $FIX)"
    fi
}

modes=(stand-in)
if [ -n "$real_compose" ]; then modes+=(compose); else echo "skipped: no compose, 'config' runs on the stand-in only"; fi
for MODE in "${modes[@]}"; do
    MODE_COMPOSE=
    if [ "$MODE" = compose ]; then MODE_COMPOSE=$real_compose; fi
    for FIX in two-space four-space; do
        i='  '
        if [ "$FIX" = four-space ]; then i='    '; fi
        # Before the own login's O0: the plain line on both sides.
        setup "$i" "$PLAIN" none 0
        full_run "$PLAIN"
        # After its day step 1: on O0's digest (its "Going back"), on a short-sha tag (day
        # step 6, a web update); the release has the own login.
        for web in "$DIGEST" "$TAG"; do
            setup "$i" "$web" day1 1
            full_run "$web"
            [ "$(grep -c '^auth:' "$work/drill/results/config/qa-server.yml")" = 1 ] ||
                fail "copy took the own login's auth: away ($MODE, $FIX)"
        done
    done
    pass "render, compare, copy ($MODE): qa-db goes, qa-web stays on its plain line, O0's digest or a tag, the own login's config stays"

    # Between O0 and day step 1: both blocks refuse, nothing rendered or copied.
    setup '  ' "$DIGEST" o0 1
    refused "render between O0 and day step 1" "$work/render.sh" '^STOP: the own login is between its O0 and its day step 1'
    [ ! -e "$work/drill/A" ] && ! grep -q '^git ' "$work/drill/log" || fail "render between O0 and day step 1 checked something out ($MODE)"
    setup '  ' "$PLAIN" none 0
    drill "$work/render.sh" && drill "$work/compare.sh" || fail "render and compare before O0 ($MODE): $(cat "$work/drill/out")"
    mkdir -p "$work/drill/OA" && echo "sha256:0ld $DIGEST" >"$work/drill/OA/web-image"
    refused "copy after O0 ran since the render" "$work/copy.sh" '^STOP: the own login is between its O0 and its day step 1'
    pass "between O0 and day step 1 ($MODE): render and copy refuse, nothing changed"

    # After day step 1, a commit without the own login: refused after the render, results/
    # untouched; the next run stops on the directory and says how to remove it.
    setup '  ' "$TAG" day1 0
    refused "render of a commit without the own login" "$work/render.sh" '^STOP: the own login is live and commit 9c8d7e6f does not have it'
    [ ! -e "$work/drill/A/sha" ] || fail "render recorded a commit without the own login ($MODE)"
    refused "render over an earlier run" "$work/render.sh" '^STOP: .*/A exists from an earlier run; to render again, remove the checkout'
    pass "after day step 1 ($MODE): a commit without the own login is refused, nothing copied"

    # The live compose file without one web line, the staged one without the plain line.
    setup '  ' "$PLAIN" none 0
    sed -i 's#image: ghcr.io/firstdorsal/queer-augsburg-web$#image: ghcr.io/firstdorsal/queer-augsburg-web:latest#' "$work/drill/results/docker-compose.yml"
    rm -rf "$work/drill/results-before" && cp -R "$work/drill/results" "$work/drill/results-before"
    refused "render without a known web line live" "$work/render.sh" "^STOP: docker-compose.yml has 0 image lines of qa-web, not 1; nothing was changed$"
    [ ! -e "$work/drill/A" ] || fail "render without a web line live checked something out ($MODE)"
    setup '  ' "$PLAIN" none 0
    sed -i 's#image: ghcr.io/firstdorsal/queer-augsburg-web$#build: ../../web/#' "$work/drill/render/docker-compose.yml"
    refused "render without the plain web line staged" "$work/render.sh" "^STOP: the staged compose file has 0 image lines 'ghcr.io/firstdorsal/queer-augsburg-web', not 1; nothing was changed$"
    # The one web line live is another service's: compose's answer for qa-web decides.
    setup '  ' "$PLAIN" none 0
    sed -i -e 's#image: ghcr.io/firstdorsal/queer-augsburg-web$#image: ghcr.io/firstdorsal/queer-augsburg-web:latest#' \
        -e "s#^services:\$#services:\n  qa-web-preview:\n    image: $TAG#" "$work/drill/results/docker-compose.yml"
    rm -rf "$work/drill/results-before" && cp -R "$work/drill/results" "$work/drill/results-before"
    refused "render whose web line is another service's" "$work/render.sh" \
        "^STOP: compose names qa-web 'ghcr.io/firstdorsal/queer-augsburg-web:latest' live and '$TAG' staged, not '$TAG'; nothing was changed$"
    pass "render ($MODE): stops without one known web line live or one plain line staged, and when compose names another qa-web"

    # A file changed since the compare; then a web update between render and copy, compared
    # again: the staged file would change qa-web's image.
    setup '  ' "$TAG" day1 1
    drill "$work/render.sh" && drill "$work/compare.sh" || fail "render and compare ($MODE): $(cat "$work/drill/out")"
    echo "# by hand" >>"$work/drill/results/config/qa-web.yml"
    rm -rf "$work/drill/results-before" && cp -R "$work/drill/results" "$work/drill/results-before"
    refused "copy over a file changed since the compare" "$work/copy.sh" '^STOP: the live or the staged files are not the ones the compare compared'
    sed -i -E "s#^( *image: )ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d\$#\\1ghcr.io/firstdorsal/queer-augsburg-web:6b5c4d3e#" "$work/drill/results/docker-compose.yml"
    rm -rf "$work/drill/results-before" && cp -R "$work/drill/results" "$work/drill/results-before"
    drill "$work/compare.sh" || fail "compare after a web update ($MODE): $(cat "$work/drill/out")"
    refused "copy that would change qa-web's image" "$work/copy.sh" \
        "^STOP: the staged compose file would change qa-web's image from 'ghcr.io/firstdorsal/queer-augsburg-web:6b5c4d3e' to 'ghcr.io/firstdorsal/queer-augsburg-web:5a4b3c2d'; nothing was changed$"
    pass "copy ($MODE): refuses files changed since the compare and a staged compose file that changes qa-web's image"
done

# --- On the compose file and config render.sh renders from a production-like config ------------
# (mows-cli as MPM, default `mpm`): the web line at the indentation mows-cli gives it, compose's
# answer on the real file. The release here is this tree, so nothing goes; the run keeps the
# web line and copies the rest as rendered. With the own login in this tree its day step 1
# state (O0's digest live), without it the state before O0 (the plain line).
mpm=${MPM:-mpm}
if command -v "$mpm" >/dev/null && "$mpm" template --help >/dev/null 2>&1; then
    production_like_config "$DEPLOYMENT/config.yml" "$work/production.yml" --no-builds
    MPM=$mpm bash "$DEPLOYMENT/render.sh" "$work/rendered" "$work/production.yml" >"$work/render.log" 2>&1 ||
        fail "render.sh with a production-like config: $(cat "$work/render.log")"
    if grep -q '^auth:' "$work/rendered/config/qa-server.yml"; then state=day1 web=$DIGEST; else state=none web=$PLAIN; fi
    for MODE in "${modes[@]}"; do
        MODE_COMPOSE=
        if [ "$MODE" = compose ]; then MODE_COMPOSE=$real_compose; fi
        FIX=rendered
        setup '  ' "$PLAIN" "$state" 1
        rm -rf "$work/drill/results/config" "$work/drill/render"
        cp -R "$work/rendered" "$work/drill/render"
        cp "$work/rendered/docker-compose.yml" "$work/drill/results/docker-compose.yml"
        cp -R "$work/rendered/config" "$work/drill/results/config"
        sed -i -E "s#^( *image: )ghcr.io/firstdorsal/queer-augsburg-web\$#\\1$web#" "$work/drill/results/docker-compose.yml"
        IND=$(sed -n -E 's/^( *)image: ghcr\.io\/firstdorsal\/queer-augsburg-web.*$/\1/p' "$work/drill/results/docker-compose.yml")
        [ -n "$IND" ] || fail "the rendered compose file has no web image line"
        drill "$work/render.sh" || fail "render ($MODE, rendered): $(cat "$work/drill/out")"
        drill "$work/compare.sh" || fail "compare ($MODE, rendered): $(cat "$work/drill/out")"
        drill "$work/copy.sh" || fail "copy ($MODE, rendered): $(cat "$work/drill/out")"
        ends_with "AFTER THE WINDOW FILES IN PLACE, QA-WEB ON $web" || fail "copy did not end on its line ($MODE, rendered): $(cat "$work/drill/out")"
        web_is "$web" || fail "copy did not keep qa-web on $web ($MODE, rendered)"
        diff <(grep -v 'image: ghcr.io/firstdorsal/queer-augsburg-web' "$work/rendered/docker-compose.yml") \
            <(grep -v 'image: ghcr.io/firstdorsal/queer-augsburg-web' "$work/drill/results/docker-compose.yml") >/dev/null ||
            fail "copy changed the rendered compose file beyond the web line ($MODE, rendered)"
    done
    pass "render, compare, copy on the compose file render.sh renders from a production-like config: qa-web stays on $web"
else
    echo "skipped: no mows-cli ($mpm), the blocks run on the hand-written compose files only"
fi
