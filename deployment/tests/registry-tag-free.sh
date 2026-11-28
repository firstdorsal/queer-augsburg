#!/usr/bin/env bash
# deployment/ci/registry-tag-free.sh against a stand-in for curl: a tag Docker Hub does not have
# (404) is free; one it has (200) stops the build; every other answer, a failed token included,
# also stops it. The token goes with the HEAD request for the tag's manifest. Run under busybox
# sh where there is one, as in the CI image curlimages/curl.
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
url=${*: -1}
case "$url" in
    "https://auth.docker.io/token?service=registry.docker.io&scope=repository:"*":pull")
        [ -z "${STUB_TOKEN_FAILS:-}" ] || exit 22
        printf '{"token":"%s","access_token":"%s","expires_in":300}\n' "${STUB_TOKEN-tok3n}" "${STUB_TOKEN-tok3n}"
        ;;
    https://registry-1.docker.io/v2/*/manifests/*)
        grep -qF -- '-H Authorization: Bearer tok3n ' <<<"$* " || { echo "no token" >&2; exit 98; }
        [ -z "${STUB_HEAD_FAILS:-}" ] || exit 6
        printf '%s' "$STUB_STATUS"
        ;;
    *) echo "unexpected curl $*" >&2; exit 99 ;;
esac
STUB
chmod +x "$work/bin/curl"

shells=(sh)
if command -v busybox >/dev/null && busybox sh -c : 2>/dev/null; then shells+=("busybox sh"); fi
for shell in "${shells[@]}"; do
    read -ra run <<<"$shell"
    check() { # [NAME=value…]: runs the script for firstdorsal/queer-augsburg-web 1a2b3c4d
        : >"$work/log"
        env "$@" STUB_LOG="$work/log" PATH="$work/bin:$PATH" "${run[@]}" "$SCRIPT" firstdorsal/queer-augsburg-web 1a2b3c4d >"$work/out" 2>&1
    }
    check STUB_STATUS=404 || fail "$shell: a tag Docker Hub does not have stopped the build: $(cat "$work/out")"
    [ "$(cat "$work/out")" = "TAG FREE: firstdorsal/queer-augsburg-web:1a2b3c4d" ] || fail "$shell: free tag said: $(cat "$work/out")"
    grep -qF 'scope=repository:firstdorsal/queer-augsburg-web:pull' "$work/log" &&
        grep -qE '^curl .* -I .*https://registry-1\.docker\.io/v2/firstdorsal/queer-augsburg-web/manifests/1a2b3c4d$' "$work/log" ||
        fail "$shell: not the token and HEAD of the tag's manifest: $(cat "$work/log")"
    if check STUB_STATUS=200; then fail "$shell: a tag Docker Hub has did not stop the build"; fi
    grep -qx 'STOP: firstdorsal/queer-augsburg-web:1a2b3c4d exists; .*' "$work/out" || fail "$shell: taken tag said: $(cat "$work/out")"
    for status in 401 429 500 000 ''; do
        if check STUB_STATUS="$status"; then fail "$shell: the answer '$status' let the build push"; fi
        grep -q "^STOP: Docker Hub answered '" "$work/out" || fail "$shell: answer '$status' said: $(cat "$work/out")"
    done
    if check STUB_STATUS=404 STUB_HEAD_FAILS=1; then fail "$shell: a failed HEAD let the build push"; fi
    if check STUB_STATUS=404 STUB_TOKEN_FAILS=1; then fail "$shell: a failed token request let the build push"; fi
    grep -q '^STOP: Docker Hub gave no pull token' "$work/out" || fail "$shell: failed token said: $(cat "$work/out")"
    if check STUB_STATUS=404 STUB_TOKEN=; then fail "$shell: an empty token let the build push"; fi
    if "${run[@]}" "$SCRIPT" firstdorsal/queer-augsburg-web >/dev/null 2>&1; then fail "$shell: ran without a tag"; fi
    pass "$shell: a free tag passes; a taken one, any other answer and a failed or empty token stop the build"
done
