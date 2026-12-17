#!/usr/bin/env bash
# deployment/ci/move-latest.sh against stand-ins for git and docker: :latest moves, as a copy of
# the manifest, only while the commit CI built is the head of main; an older commit leaves it
# where it is and passes; an unreadable head stops the job without moving it. Run under each sh
# there is, as registry-tag-free.sh.
#
#     bash deployment/tests/move-latest.sh

set -euo pipefail

DEPLOYMENT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SCRIPT=$DEPLOYMENT/ci/move-latest.sh
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
fail() {
    echo "FAIL: $*" >&2
    exit 1
}
pass() {
    echo "ok: $*"
}

head=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d
mkdir -p "$work/bin"
cat >"$work/bin/git" <<'STUB'
#!/usr/bin/env bash
echo "git $*" >>"$STUB_LOG"
[ "$*" = "ls-remote https://github.com/firstdorsal/queer-augsburg refs/heads/main" ] || { echo "unexpected git $*" >&2; exit 99; }
[ -z "${STUB_HEAD:-}" ] || printf '%s\trefs/heads/main\n' "$STUB_HEAD"
STUB
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$STUB_LOG"
STUB
chmod +x "$work/bin/git" "$work/bin/docker"

shells=(sh)
if command -v dash >/dev/null; then shells+=(dash); fi
if command -v busybox >/dev/null && busybox sh -c : 2>/dev/null; then shells+=("busybox sh"); fi
for shell in "${shells[@]}"; do
    read -ra run <<<"$shell"
    move() { # [NAME=value…]: moves ghcr.io/firstdorsal/queer-augsburg-web:latest to 1a2b3c4d
        : >"$work/log"
        env GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=firstdorsal/queer-augsburg GITHUB_SHA=$head \
            "$@" STUB_LOG="$work/log" PATH="$work/bin:$PATH" "${run[@]}" "$SCRIPT" ghcr.io/firstdorsal/queer-augsburg-web 1a2b3c4d >"$work/out" 2>&1
    }
    move STUB_HEAD=$head || fail "$shell: the head of main did not move :latest: $(cat "$work/out")"
    grep -qx 'docker buildx imagetools create --prefer-index=false --tag ghcr.io/firstdorsal/queer-augsburg-web:latest ghcr.io/firstdorsal/queer-augsburg-web:1a2b3c4d' "$work/log" ||
        fail "$shell: not a copy of the manifest to :latest: $(cat "$work/log")"
    grep -qx 'LATEST MOVED: .*' "$work/out" || fail "$shell: moved said: $(cat "$work/out")"
    move STUB_HEAD=ffffffffffffffffffffffffffffffffffffffff || fail "$shell: an older commit failed the job: $(cat "$work/out")"
    if grep -q '^docker' "$work/log"; then fail "$shell: an older commit moved :latest"; fi
    grep -qx 'LATEST KEPT: main is at f* by now, .*' "$work/out" || fail "$shell: kept said: $(cat "$work/out")"
    if move STUB_HEAD=; then fail "$shell: an unreadable head passed"; fi
    if grep -q '^docker' "$work/log"; then fail "$shell: an unreadable head moved :latest"; fi
    if env GITHUB_SHA=$head "${run[@]}" "$SCRIPT" ghcr.io/firstdorsal/queer-augsburg-web >/dev/null 2>&1; then fail "$shell: ran without a tag"; fi
    if env -u GITHUB_SHA "${run[@]}" "$SCRIPT" ghcr.io/firstdorsal/queer-augsburg-web 1a2b3c4d >/dev/null 2>&1; then fail "$shell: ran without GITHUB_SHA"; fi
    pass "$shell: :latest moves only for the head of main, as a copy of the manifest; an unreadable head stops"
done
