#!/usr/bin/env bash
# deployment/update-deployment.sh on throwaway git repositories (an origin and turing's
# checkout of it):
# - turing's edits of deployment/config.yml survive, merged with main's changes of that file;
# - a conflict stops with STOP, the edits still in the stash and the conflict in the file;
# - without edits it pops no stash it did not push (an older stash stays);
# - another tracked file with local changes stops it before anything is reset;
# - main changing update-deployment.sh itself does not break the run.
# Needs git; isolated from the git config of whoever runs it.
#
#     bash deployment/tests/update-deployment.sh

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
command -v git >/dev/null || fail "needs git"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.org GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.org

setup() {
    rm -rf "${work:?}/origin" "${work:?}/dev" "${work:?}/turing"
    git init -q --bare -b main "$work/origin"
    git clone -q "$work/origin" "$work/dev" 2>/dev/null
    mkdir -p "$work/dev/deployment"
    cp "$DEPLOYMENT/update-deployment.sh" "$work/dev/deployment/"
    printf 'dev: true\n\nreverseProxy:\n    create: true\n    network: rp\n\ntls: false\n\nrouting: local\n' >"$work/dev/deployment/config.yml"
    echo one >"$work/dev/README.md"
    git -C "$work/dev" add -A && git -C "$work/dev" commit -q -m one && git -C "$work/dev" push -q origin main
    git clone -q "$work/origin" "$work/turing"
    # turing's own config: production's values.
    sed -i -e 's/^    create: true$/    create: false/' -e 's|^reverseProxy:$|reverseProxy:\n    trustedProxies: ["192.168.160.27/32"]|' \
        -e 's/^tls: false$/tls: true/' "$work/turing/deployment/config.yml"
    cp "$work/turing/deployment/config.yml" "$work/edited.yml"
}
upstream() { # <sed expression for config.yml> [message]
    sed -i "$1" "$work/dev/deployment/config.yml"
    echo "${2:-two}" >>"$work/dev/README.md"
    git -C "$work/dev" commit -q -am "${2:-two}" && git -C "$work/dev" push -q origin main
}
run() { bash "$work/turing/deployment/update-deployment.sh" >"$work/out" 2>&1; }
stashes() { git -C "$work/turing" stash list | wc -l; }

# Edits kept and merged with main's change of another line.
setup
upstream 's/^routing: local$/routing: public/'
run || fail "update: $(cat "$work/out")"
grep -q '^UPDATED to [0-9a-f]\{8\}; deployment/config.yml keeps its local edits' "$work/out" || fail "update did not say so: $(cat "$work/out")"
[ "$(git -C "$work/turing" rev-parse HEAD)" = "$(git -C "$work/dev" rev-parse HEAD)" ] || fail "update did not reach origin/main"
grep -qx '    trustedProxies: \["192.168.160.27/32"\]' "$work/turing/deployment/config.yml" && grep -qx 'tls: true' "$work/turing/deployment/config.yml" &&
    grep -qx 'routing: public' "$work/turing/deployment/config.yml" || fail "the config lost an edit or main's change: $(cat "$work/turing/deployment/config.yml")"
[ "$(stashes)" = 0 ] || fail "update left a stash"
pass "turing's config edits survive the update, merged with main's change"

# A conflict: STOP, edits in the stash, conflict markers in the file.
setup
upstream 's/^tls: false$/tls: maybe/'
if run; then fail "update went on over a conflict: $(cat "$work/out")"; fi
grep -q '^STOP: the local edits of deployment/config.yml conflict' "$work/out" || fail "update did not say why: $(cat "$work/out")"
[ "$(stashes)" = 1 ] || fail "the edits are not in the stash any more"
grep -q '^+    trustedProxies' <<<"$(git -C "$work/turing" stash show -p)" || fail "the stash does not hold the edits"
grep -q '^<<<<<<<' "$work/turing/deployment/config.yml" || fail "the file shows no conflict"
pass "a conflict stops the update with the edits still in the stash"

# No edits: an older stash is not popped.
setup
git -C "$work/turing" checkout -q -- deployment/config.yml
echo note >>"$work/turing/README.md"
git -C "$work/turing" stash push -q -m older -- README.md
upstream 's/^routing: local$/routing: public/'
run || fail "update without edits: $(cat "$work/out")"
grep -q 'deployment/config.yml had no local changes' "$work/out" || fail "update without edits did not say so: $(cat "$work/out")"
[ "$(stashes)" = 1 ] && grep -q 'older' <<<"$(git -C "$work/turing" stash list)" || fail "update popped a stash it did not push"
grep -qx 'one' "$work/turing/README.md" && ! grep -q note "$work/turing/README.md" || fail "the older stash was applied"
pass "without edits, no stash is popped"

# Another tracked file changed: nothing is reset.
setup
echo local >>"$work/turing/README.md"
before=$(git -C "$work/turing" rev-parse HEAD)
upstream 's/^routing: local$/routing: public/'
if run; then fail "update reset over another changed file"; fi
grep -q '^STOP: tracked files other than deployment/config.yml have local changes; nothing was reset' "$work/out" || fail "update did not say why: $(cat "$work/out")"
[ "$(git -C "$work/turing" rev-parse HEAD)" = "$before" ] && grep -qx local "$work/turing/README.md" &&
    cmp -s "$work/edited.yml" "$work/turing/deployment/config.yml" && [ "$(stashes)" = 0 ] || fail "a refused update changed something"
pass "another changed tracked file stops the update before anything is reset"

# main changes the script itself, a line near its top.
setup
sed -i '2i # a comment that main adds, which moves every line of the script' "$work/dev/deployment/update-deployment.sh"
upstream 's/^routing: local$/routing: public/' script
run || fail "update that rewrites the script: $(cat "$work/out")"
grep -q '^UPDATED to ' "$work/out" && grep -qx 'routing: public' "$work/turing/deployment/config.yml" &&
    grep -qx '    trustedProxies: \["192.168.160.27/32"\]' "$work/turing/deployment/config.yml" || fail "the update broke when main changed the script: $(cat "$work/out")"
pass "main changing update-deployment.sh does not break the run"
