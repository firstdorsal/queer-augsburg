#!/usr/bin/env bash
# The deployment templates as the own login needs them, in one place. Two parts:
#
# 1. The template text, always (CI's test-deployment): config.yml names no trusted proxies;
#    qa-server.yml renders them from config.yml with no default, lets broad prefixes through only
#    for `routing: local`, routes the Interossea login's legacy endpoints until the cleanup
#    release, never renders `adminEmails` (capabilities come only from SQL or the admin page)
#    nor the dev login; qa-web.yml allows the passkey API for the site itself and
#    changes no other permission, and keeps its CSP; the compose template keeps the API and its
#    socket in connect-src and routes Interossea's two old hosts with priority 1, the login host
#    to `<website>/login`, the server host to qa-server.
# 2. The same rendered by render.sh with mows-cli (MPM, default `mpm`), as start.sh
#    (local-config.sh) and the rollout render it, plus `docker compose config` of the local
#    project (local daemon only): a production-like config renders the trusted proxy and the
#    labels; a config.yml without trusted proxies does not render, nor does local-config.sh take
#    a public one; the mail settings still come from the interossea block; against the tree
#    production's files were rendered from, the rendered files differ in exactly what the
#    README's O2 tells the operator to expect. mows-cli cannot run
#    in CI (no release binary that CI could take is checked here), so this part is a merge
#    precondition (README "The own login"): `MPM=mows bash deployment/tests/templates.sh
#    --render` fails instead of skipping it.
#
#     bash deployment/tests/templates.sh [--render]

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
# shellcheck source-path=SCRIPTDIR source=stand-ins.sh
. "$DEPLOYMENT/tests/stand-ins.sh"

require_render=
case "${1:-}" in
    "") ;;
    --render) require_render=1 ;;
    *) fail "usage: templates.sh [--render]" ;;
esac

SERVER_TEMPLATE=$DEPLOYMENT/templates/config/qa-server.yml
WEB_TEMPLATE=$DEPLOYMENT/templates/config/qa-web.yml
COMPOSE_TEMPLATE=$DEPLOYMENT/templates/docker-compose.yml

# block <file> <key> [nth]: the lines of a key (a router, a middleware) up to the next key at its
# indentation or less (template actions, `{{ … }}`, do not end it); nth (from 0) picks among keys
# of the same name.
block() {
    awk -v key="$2:" -v nth="${3:-0}" '
        function indent(s) { match(s, /^ */); return RLENGTH }
        !on { t = $0; sub(/^ +/, "", t); if (t == key && seen++ == nth) { on = 1; ind = indent($0); print; next } }
        on && /[^ ]/ && !/^ *\{\{/ && indent($0) <= ind { exit }
        on { print }' "$1"
}
has() { # <text> <extended regex> <what>
    grep -qE -- "$2" <<<"$1" || fail "$3"
}

# --- 1. the template text -------------------------------------------------------------------

if grep -q 'trustedProxies' <(grep -v '^ *#' "$DEPLOYMENT/config.yml"); then
    fail "config.yml names trusted proxies: production's copy must name its own, a lost edit must fail the render"
fi
auth=$(block "$SERVER_TEMPLATE" auth)
has "$auth" '^    trustedProxies:$' "qa-server.yml's auth block has no trustedProxies"
has "$auth" '^\{\{- range \$config\.reverseProxy\.trustedProxies \}\}$' "qa-server.yml does not render the trusted proxies from config.yml"
if grep -qE 'default|hasKey|coalesce|else' <(grep -v '^ *#' <<<"$auth"); then
    fail "qa-server.yml gives the trusted proxies a default"
fi
has "$auth" '^    allowBroadTrustedProxies: \{\{ eq \$config\.routing "local" \}\}$' \
    "qa-server.yml does not tie allowBroadTrustedProxies to routing: local"
has "$auth" '^    interosseaLegacyRoutes: true$' \
    "qa-server.yml does not route the Interossea login's legacy endpoints (auth.interosseaLegacyRoutes: true): old bundles would renew without pause"
if grep -q 'adminEmails' "$SERVER_TEMPLATE"; then fail "qa-server.yml still has adminEmails"; fi
dev=$(block "$SERVER_TEMPLATE" dev)
if grep -qE '^ +(enabled|logMail):' <<<"$dev"; then fail "qa-server.yml renders the dev login: $dev"; fi
pass "qa-server.yml: trusted proxies from config.yml without a default, broad ones only locally, the legacy routes on, no adminEmails, no dev login"

# The feature policy before the own login (production's and the image's were the same); the
# login only opens WebAuthn to the site itself.
BEFORE_OWN_LOGIN="accelerometer=(), ambient-light-sensor=(), autoplay=(), battery=(), camera=(), cross-origin-isolated=(), display-capture=(), document-domain=(), encrypted-media=(), execution-while-not-rendered=(), execution-while-out-of-viewport=(), fullscreen=(self), geolocation=(), gyroscope=(), keyboard-map=(), magnetometer=(), microphone=(), midi=(), navigation-override=(), payment=(), picture-in-picture=(), publickey-credentials-get=(), screen-wake-lock=(), sync-xhr=(), usb=(), web-share=(), xr-spatial-tracking=(), clipboard-read=(), clipboard-write=(self), gamepad=(), speaker-selection=(), conversion-measurement=(), focus-without-user-activation=(), hid=(), idle-detection=(), interest-cohort=(), serial=(), sync-script=(), trust-token-redemption=(), window-placement=(), vertical-scroll=()"
entries() { tr ',' '\n' | sed -e 's/^ *//' -e 's/ *$//' | grep -v '^$'; }
policy=$(sed -n 's/^ *permissions-policy: *//p' "$WEB_TEMPLATE")
[ -n "$policy" ] && [ "$(printf '%s\n' "$policy" | wc -l)" = 1 ] || fail "qa-web.yml has not exactly one permissions-policy"
entries <<<"$policy" >"$work/policy"
grep -qxF 'publickey-credentials-get=(self)' "$work/policy" || fail "qa-web.yml: no publickey-credentials-get=(self)"
grep -qxF 'publickey-credentials-create=(self)' "$work/policy" || fail "qa-web.yml: no publickey-credentials-create=(self)"
[ "$(cut -d= -f1 "$work/policy" | sort | uniq -d)" = "" ] || fail "qa-web.yml names a feature twice"
diff <(entries <<<"$BEFORE_OWN_LOGIN" | grep -v '^publickey-credentials-' | sort) \
    <(grep -v '^publickey-credentials-' "$work/policy" | sort) >"$work/policy.diff" ||
    fail "qa-web.yml changed another permission: $(cat "$work/policy.diff")"
grep -qE "^ +script-src 'self';" "$WEB_TEMPLATE" || fail "qa-web.yml's CSP no longer has script-src 'self'"
grep -qE "^ +form-action 'none'; *$" "$WEB_TEMPLATE" || fail "qa-web.yml's CSP no longer has form-action 'none'"
pass "qa-web.yml: passkeys for the site itself, every other permission as before, CSP kept"

connect=$(grep -m 1 'CSP_CONNECT_SRC' "$COMPOSE_TEMPLATE")
has "$connect" 'ternary "https://" "http://".*\{\{ ?\$qaServerHostname ?\}\}' "connect-src lost the API"
has "$connect" 'ternary "wss://" "ws://".*\{\{ ?\$qaServerHostname ?\}\}' "connect-src lost the API's socket"
router=$(block "$COMPOSE_TEMPLATE" qa-accounts-redirect 0)
has "$router" '\$interosseaWebHostname' "qa-accounts-redirect does not route Interossea's login host"
has "$router" '^ +middlewares: qa-accounts-redirect *$' "qa-accounts-redirect has not its middleware"
has "$router" '^ +priority: 1 *$' "qa-accounts-redirect has not priority 1"
middleware=$(block "$COMPOSE_TEMPLATE" qa-accounts-redirect 1)
has "$middleware" 'redirectregex:' "the qa-accounts-redirect middleware is no redirectregex"
has "$middleware" '^ +regex: "\^\.\*" *$' "the redirect does not take every old address"
has "$middleware" '^ +replacement: ".*\{\{ ?\$qaWebHostname ?\}\}/login" *$' "the redirect does not go to the website's /login"
legacy=$(block "$COMPOSE_TEMPLATE" qa-accounts-server-legacy)
has "$legacy" '\$interosseaServerHostname' "qa-accounts-server-legacy does not route Interossea's server host"
has "$legacy" '^ +priority: 1 *$' "qa-accounts-server-legacy has not priority 1"
pass "compose template: API and socket in connect-src, Interossea's hosts to /login and qa-server with priority 1"

# --- 2. rendered with mows-cli ----------------------------------------------------------------

mpm=${MPM:-mpm}
if ! command -v "$mpm" >/dev/null || ! "$mpm" template --help >/dev/null 2>&1; then
    [ -z "$require_render" ] || fail "--render: no mows-cli with a template command ($mpm); set MPM"
    echo "skipped: no mows-cli ($mpm), the rendered part is a merge precondition (--render)"
    exit 0
fi
command -v jq >/dev/null || fail "the rendered part needs jq"
# shellcheck source=deployment/tests/local-docker.sh
. "$DEPLOYMENT/tests/local-docker.sh"

render() { # <config.yml> <out dir>
    MPM=$mpm bash "$DEPLOYMENT/render.sh" "$2" "$1" >"$work/render.log" 2>&1
}
json() { # <yaml file> -> its JSON on stdout; a file of its own per call, since the two sides
    # of a diff convert at the same time.
    local out
    out=$(mktemp "$work/converted.XXXXXX")
    "$mpm" tools yaml-to-json -i "$1" -o "$out" >/dev/null
    cat "$out"
}
no_admin_emails() { # <rendered qa-server.yml as JSON> <what>
    if jq -e '[paths | .[] | strings] | index("adminEmails")' <<<"$1" >/dev/null; then
        fail "$2: the rendered qa-server.yml has an adminEmails key"
    fi
}

bash "$DEPLOYMENT/local-config.sh" "$DEPLOYMENT/config.yml" "$work/local.yml"
render "$work/local.yml" "$work/local" || fail "render: $(cat "$work/render.log")"
server=$(json "$work/local/config/qa-server.yml")
[ "$(jq -c .auth <<<"$server")" = '{"trustedProxies":["172.16.0.0/12","192.168.0.0/16","fd00::/8"],"allowBroadTrustedProxies":true,"interosseaLegacyRoutes":true}' ] ||
    fail "local qa-server.yml auth block: $(jq -c .auth <<<"$server")"
no_admin_emails "$server" local
[ "$(jq -c .dev <<<"$server")" = '{"insecureSkipInterossea":false,"importOldMeetings":false}' ] ||
    fail "qa-server.yml dev block must keep the old keys and never enable the dev login: $(jq -c .dev <<<"$server")"
jq -e '.interossea.assertionValiditySeconds == 600 and .serviceId == "qa"' <<<"$server" >/dev/null ||
    fail "qa-server.yml lost a key a rolled-back image reads"
[ "$(jq -c '.services[0].allowedOrigins' <<<"$server")" = '["http://web.localhost"]' ] ||
    fail "allowedOrigins: $(jq -c '.services[0].allowedOrigins' <<<"$server")"
pass "local render (local-config.sh): Docker's pools, broad prefixes allowed, no adminEmails, no dev login, old keys kept"
# The mail block (the login's mails) is filled from `interossea.server.mail` of config.yml
# today. README "After the window" moves it to a key of its own before the interossea block
# goes; that release turns this check around.
config=$(json "$DEPLOYMENT/config.yml")
for key in username smtpServer fromAddress userAgent replyTo; do
    [ "$(jq -r ".mail.$key" <<<"$server")" = "$(jq -r ".interossea.server.mail.$key" <<<"$config")" ] ||
        fail "qa-server.yml mail.$key is not interossea.server.mail.$key of config.yml"
done
grep -q '^    password: \$MAIL_PASSWORD$' "$SERVER_TEMPLATE" || fail "qa-server.yml's mail password is no longer \$MAIL_PASSWORD"
grep -q '^            MAIL_PASSWORD: \$INTEROSSEA_MAIL_PASSWORD$' "$COMPOSE_TEMPLATE" ||
    fail "qa-server's MAIL_PASSWORD is no longer the secret INTEROSSEA_MAIL_PASSWORD"
pass "qa-server.yml's mail settings still come from the interossea block (moved first after the window)"

production_like_config "$DEPLOYMENT/config.yml" "$work/production.yml"
render "$work/production.yml" "$work/production" || fail "render: $(cat "$work/render.log")"
server=$(json "$work/production/config/qa-server.yml")
[ "$(jq -c .auth <<<"$server")" = '{"trustedProxies":["192.168.160.27/32"],"allowBroadTrustedProxies":false,"interosseaLegacyRoutes":true}' ] ||
    fail "production auth block: $(jq -c .auth <<<"$server")"
no_admin_emails "$server" production
[ "$(jq -r .uiOrigin <<<"$server")" = https://web.queer-augsburg.de ] || fail "uiOrigin: $(jq -r .uiOrigin <<<"$server")"
compose=$(json "$work/production/docker-compose.yml")
labels() { jq -r --arg s "$1" '.services[$s].labels | to_entries[] | "\(.key)=\(.value)"' <<<"$compose"; }
expect_label() { # <service> <label=value>
    grep -qxF -- "$2" <<<"$(labels "$1")" || fail "$1 lacks the label $2"
}
expect_label qa-web 'traefik.http.routers.qa-accounts-redirect.rule=Host(`accounts.queer-augsburg.de`)'
expect_label qa-web 'traefik.http.routers.qa-accounts-redirect.priority=1'
expect_label qa-web 'traefik.http.routers.qa-accounts-redirect.middlewares=qa-accounts-redirect'
expect_label qa-web 'traefik.http.routers.qa-accounts-redirect.entrypoints=websecure'
expect_label qa-web 'traefik.http.routers.qa-accounts-redirect.tls.certresolver=default'
expect_label qa-web 'traefik.http.middlewares.qa-accounts-redirect.redirectregex.regex=^.*'
expect_label qa-web 'traefik.http.middlewares.qa-accounts-redirect.redirectregex.replacement=https://web.queer-augsburg.de/login'
expect_label qa-web 'traefik.http.middlewares.qa-accounts-redirect.redirectregex.permanent=false'
expect_label qa-server 'traefik.http.routers.qa-accounts-server-legacy.rule=Host(`accounts-server.queer-augsburg.de`)'
expect_label qa-server 'traefik.http.routers.qa-accounts-server-legacy.priority=1'
expect_label qa-server 'traefik.http.routers.qa-accounts-server-legacy.service=qa-server'
# Interossea's own routers for the same hosts stay, without a priority: they win while it runs.
expect_label qa-interossea-web 'traefik.http.routers.qa-interossea-web.rule=Host(`accounts.queer-augsburg.de`)'
expect_label qa-interossea-server 'traefik.http.routers.qa-interossea-server.rule=Host(`accounts-server.queer-augsburg.de`)'
if grep -q 'priority' <<<"$(labels qa-interossea-web)"; then fail "qa-interossea-web got a priority"; fi
if grep -q 'priority' <<<"$(labels qa-interossea-server)"; then fail "qa-interossea-server got a priority"; fi
# No `$` in the new labels: compose would read it as a variable.
if grep -qF '$' <<<"$(labels qa-web | grep 'qa-accounts')"; then fail "a \$ in the redirect labels"; fi
pass "production-like render: traefik as the one trusted proxy, no broad prefixes, Interossea's hosts to /login and qa-server with priority 1"

# The rendered permissions: every one but the passkey API as rendered before the own login.
policy() { # <qa-web.yml> -> its permissions-policy, one entry per line, sorted
    json "$1" | jq -r '.headers.document["permissions-policy"]' | entries | sort
}
git -C "$DEPLOYMENT" show e88d53d:deployment/templates/config/qa-web.yml >"$work/qa-web-before.yml"
mkdir -p "$work/before-in" && cp "$work/qa-web-before.yml" "$work/before-in/qa-web.yml"
"$mpm" template -i "$work/before-in/" -o "$work/before-out/" --variable "config:$work/production.yml" >/dev/null
diff <(policy "$work/before-out/qa-web.yml" | grep -v '^publickey-credentials-') \
    <(policy "$work/production/config/qa-web.yml" | grep -v '^publickey-credentials-') >"$work/policy.diff" ||
    fail "rendered: other permissions changed: $(cat "$work/policy.diff")"
pass "rendered qa-web.yml: no permission but the passkey API changed"

# O2 of the rollout prints the diff of these files against production's, which the cutover
# rendered from 1f60178, and the README lists what the operator is to expect there "and nothing
# else": anything more reads as a hand edit on turing. So the same comparison here, both trees
# rendered with the production-like config, must show exactly that list.
O2_LIST='README "The own login", O2, lists the expected differences: change the list and this check together'
mkdir "$work/before-tree"
git -C "$DEPLOYMENT/.." archive 1f60178 deployment/templates deployment/render.sh | tar -x -C "$work/before-tree"
MPM=$mpm bash "$work/before-tree/deployment/render.sh" "$work/before" "$work/production.yml" >"$work/render.log" 2>&1 ||
    fail "render of 1f60178: $(cat "$work/render.log")"
# hunks <old> <new> <dir>: each hunk of their diff, without context, as <dir>/<n> (its header,
# then its lines); prints how many.
hunks() {
    mkdir "$3"
    diff -U0 "$1" "$2" | awk -v out="$3" '/^@@ / { n++ } n { print >(out "/" n) } END { print n + 0 }' || true
}
added() { sed -n 's/^+//p' "$1"; }
removed() { sed -n 's/^-//p' "$1"; }
after() { # <hunk> <new file>: the line of the new file that follows the hunk
    local start count
    read -r start count < <(sed -n '1s/^@@ [^+]*+\([0-9]*\),\{0,1\}\([0-9]*\) @@.*/\1 \2/p' "$1")
    sed -n "$((start + ${count:-1}))p" "$2"
}
differing=$(LC_ALL=C diff -rq "$work/before/config" "$work/production/config" | sed "s#$work/##g" || true)
[ "$differing" = "$(printf 'Files before/config/%s and production/config/%s differ\n' qa-server.yml qa-server.yml qa-web.yml qa-web.yml)" ] ||
    fail "config/ differs from 1f60178's in other files than qa-server.yml and qa-web.yml ($O2_LIST): $differing"
h=$work/server-hunks
[ "$(hunks "$work/before/config/qa-server.yml" "$work/production/config/qa-server.yml" "$h")" = 3 ] ||
    fail "qa-server.yml differs from 1f60178's in other places than the comment above dev:, allowedOrigins and the auth block ($O2_LIST): $(cat "$h"/*)"
[ -z "$(removed "$h/1")" ] && [ -n "$(added "$h/1")" ] && [ "$(added "$h/1" | grep -cv '^#')" = 0 ] &&
    [ "$(after "$h/1" "$work/production/config/qa-server.yml")" = "dev:" ] ||
    fail "qa-server.yml's first difference is not a comment above dev: ($O2_LIST): $(cat "$h/1")"
[ "$(removed "$h/2")" = "      allowedOrigins: [https://web.queer-augsburg.de, http://localhost:5173]" ] &&
    [ "$(added "$h/2")" = "      allowedOrigins: [https://web.queer-augsburg.de]" ] ||
    fail "qa-server.yml's second difference is not allowedOrigins losing http://localhost:5173 ($O2_LIST): $(cat "$h/2")"
[ -z "$(removed "$h/3")" ] &&
    [ "$(added "$h/3" | grep -vE '^ *(#|$)')" = "$(printf '%s\n' 'auth:' '    trustedProxies:' '        - "192.168.160.27/32"' '    allowBroadTrustedProxies: false' '    interosseaLegacyRoutes: true')" ] ||
    fail "qa-server.yml's third difference is not the auth block with its comments ($O2_LIST): $(cat "$h/3")"
h=$work/web-hunks
[ "$(hunks "$work/before/config/qa-web.yml" "$work/production/config/qa-web.yml" "$h")" = 2 ] ||
    fail "qa-web.yml differs from 1f60178's in other places than style-src and permissions-policy ($O2_LIST): $(cat "$h"/*)"
grep -qE "^ *style-src 'self' 'sha256-" <<<"$(removed "$h/1")" &&
    [ "$(added "$h/1")" = "$(removed "$h/1" | sed -E "s# 'sha256-[A-Za-z0-9+/=]+' 'sha256-[A-Za-z0-9+/=]+'##")" ] ||
    fail "qa-web.yml's first difference is not style-src losing its two hashes ($O2_LIST): $(cat "$h/1")"
grep -q '^ *permissions-policy: ' <<<"$(removed "$h/2")" &&
    [ "$(added "$h/2")" = "$(removed "$h/2" | sed 's/publickey-credentials-get=()/publickey-credentials-create=(self), publickey-credentials-get=(self)/')" ] ||
    fail "qa-web.yml's second difference is not the passkey API in permissions-policy ($O2_LIST): $(cat "$h/2")"
for dir in email-templates data; do
    diff -r "$work/before/$dir" "$work/production/$dir" >"$work/dir.diff" || fail "$dir/ differs from 1f60178's ($O2_LIST): $(cat "$work/dir.diff")"
done
diff "$work/before/docker-compose.yml" "$work/production/docker-compose.yml" >"$work/compose.diff" || true
if grep -E '^[<>]' "$work/compose.diff" |
    grep -vE '^> +traefik\.http\.(routers\.qa-accounts-redirect|middlewares\.qa-accounts-redirect\.redirectregex|routers\.qa-accounts-server-legacy)\.[^ ]+: '; then
    fail "the compose file differs from 1f60178's in more than the labels of the two priority-1 routers and the redirect ($O2_LIST)"
fi
pass "against 1f60178, which production's files were rendered from, the rendered files differ in exactly what README O2 lists"

# Refusals: production's copy without trusted proxies, and local-config.sh on a public config.
grep -v '^    trustedProxies:' "$work/production.yml" >"$work/no-proxies.yml"
if render "$work/no-proxies.yml" "$work/no-proxies"; then fail "a config.yml without reverseProxy.trustedProxies rendered"; fi
grep -q 'trustedProxies' "$work/render.log" || fail "the refusal does not name trustedProxies: $(cat "$work/render.log")"
if bash "$DEPLOYMENT/local-config.sh" "$work/no-proxies.yml" "$work/x.yml" 2>"$work/local.err"; then
    fail "local-config.sh gave a routing: public config Docker's pools"
fi
grep -q 'is not routing: local' "$work/local.err" || fail "local-config.sh did not say why: $(cat "$work/local.err")"
pass "a config.yml without trusted proxies does not render, and local-config.sh adds them only for routing: local"

local_docker "$work"
(cd "$work/local" && docker compose --env-file /dev/null config --quiet) >"$work/compose.log" 2>&1 ||
    fail "docker compose config: $(cat "$work/compose.log")"
pass "docker compose config accepts the rendered local project"
