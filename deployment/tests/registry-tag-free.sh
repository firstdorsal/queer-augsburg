#!/usr/bin/env bash
# deployment/ci/registry-tag-free.sh against a stand-in for curl: a tag the registry does not
# have (404) is free; one it has (200) stops the build; every other answer, a failed token
# included, also stops it. The token goes with the HEAD request for the tag's manifest, and is
# asked for pull and push with REGISTRY_TOKEN, for pull alone without it. Run under each sh
# there is: dash, as the build jobs run it on the GitHub runner, and busybox sh.
#
#     bash deployment/tests/registry-tag-free.sh

set -euo pipefail

DEPLOYMENT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SCRIPT=$DEPLOYMENT/ci/registry-tag-free.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}

mkdir -p "$work/bin"
cat >"$work/bin/curl" <<'STUB'
#!/usr/bin/env bash
echo "curl $*" >>"$STUB_LOG"
# A config on stdin (-K -) is logged as its lines.
if [[ " $* " == *" -K - "* ]]; then sed 's/^/config: /' >>"$STUB_LOG"; fi
url=${*: -1}
case "$url" in
    "https://ghcr.io/token?service=ghcr.io&scope=repository:"*)
        [ -z "${STUB_TOKEN_FAILS:-}" ] || exit 22
        printf '{"token":"%s","access_token":"%s","expires_in":300}\n' "${STUB_TOKEN-tok3n}" "${STUB_TOKEN-tok3n}"
        ;;
    https://ghcr.io/v2/*/manifests/*)
        grep -qF -- '-H Authorization: Bearer tok3n ' <<<"$* " || { echo "no token" >&2; exit 98; }
        [ -z "${STUB_HEAD_FAILS:-}" ] || exit 6
        printf '%s' "$STUB_STATUS"
        ;;
    *) echo "unexpected curl $*" >&2; exit 99 ;;
esac
STUB
chmod +x "$work/bin/curl"

shells=(sh)
if command -v dash >/dev/null; then shells+=(dash); fi
if command -v busybox >/dev/null && busybox sh -c : 2>/dev/null; then shells+=("busybox sh"); fi
for shell in "${shells[@]}"; do
    read -ra run <<<"$shell"
    check() { # [NAME=value…]: runs the script for ghcr.io/firstdorsal/queer-augsburg-web 1a2b3c4d
        : >"$work/log"
        env "$@" STUB_LOG="$work/log" PATH="$work/bin:$PATH" "${run[@]}" "$SCRIPT" ghcr.io/firstdorsal/queer-augsburg-web 1a2b3c4d >"$work/out" 2>&1
    }
    check STUB_STATUS=404 || fail "$shell: a tag the registry does not have stopped the build: $(cat "$work/out")"
    [ "$(cat "$work/out")" = "TAG FREE: ghcr.io/firstdorsal/queer-augsburg-web:1a2b3c4d" ] || fail "$shell: free tag said: $(cat "$work/out")"
    grep -qE '^curl .*https://ghcr\.io/token\?service=ghcr\.io&scope=repository:firstdorsal/queer-augsburg-web:pull$' "$work/log" &&
        grep -qE '^curl .* -I .*https://ghcr\.io/v2/firstdorsal/queer-augsburg-web/manifests/1a2b3c4d$' "$work/log" ||
        fail "$shell: not an anonymous pull token and HEAD of the tag's manifest: $(cat "$work/log")"
    if grep -q -- ' -K \|^config: ' "$work/log"; then fail "$shell: sent credentials without REGISTRY_TOKEN"; fi
    check STUB_STATUS=404 REGISTRY_TOKEN=s3cret || fail "$shell: a free tag with REGISTRY_TOKEN stopped the build: $(cat "$work/out")"
    grep -qE '^curl .* -K - .*scope=repository:firstdorsal/queer-augsburg-web:pull,push$' "$work/log" &&
        grep -qx 'config: user = "token:s3cret"' "$work/log" ||
        fail "$shell: REGISTRY_TOKEN did not ask for pull and push with it: $(cat "$work/log")"
    if grep -q '^curl .*s3cret' "$work/log"; then fail "$shell: the token is in curl's arguments"; fi
    if check STUB_STATUS=200; then fail "$shell: a tag the registry has did not stop the build"; fi
    grep -qx 'STOP: ghcr.io/firstdorsal/queer-augsburg-web:1a2b3c4d exists; .*' "$work/out" || fail "$shell: taken tag said: $(cat "$work/out")"
    for status in 401 403 429 500 000 ''; do
        if check STUB_STATUS="$status"; then fail "$shell: the answer '$status' let the build push"; fi
        grep -q "^STOP: the registry answered '" "$work/out" || fail "$shell: answer '$status' said: $(cat "$work/out")"
    done
    if check STUB_STATUS=404 STUB_HEAD_FAILS=1; then fail "$shell: a failed HEAD let the build push"; fi
    if check STUB_STATUS=404 STUB_TOKEN_FAILS=1; then fail "$shell: a failed token request let the build push"; fi
    grep -q '^STOP: the registry gave no token' "$work/out" || fail "$shell: failed token said: $(cat "$work/out")"
    if check STUB_STATUS=404 STUB_TOKEN=; then fail "$shell: an empty token let the build push"; fi
    if "${run[@]}" "$SCRIPT" ghcr.io/firstdorsal/queer-augsburg-web >/dev/null 2>&1; then fail "$shell: ran without a tag"; fi
    if "${run[@]}" "$SCRIPT" firstdorsal/queer-augsburg-web 1a2b3c4d >/dev/null 2>&1; then fail "$shell: ran for another registry"; fi
    pass "$shell: a free tag passes, with a pull and push token from REGISTRY_TOKEN or an anonymous one; a taken one, any other answer and a failed or empty token stop the build"
done
