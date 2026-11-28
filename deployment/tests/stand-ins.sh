# shellcheck shell=bash
# Sourced by the tests that run steps for turing against stand-ins (cutover-after-window.sh,
# own-auth-drill.sh, own-auth-sql.sh); not a test of its own. Needs fail() of the test.
#
# stand_in_git <bin dir>: a git for turing's checkout ($REPO) and the release's worktree. The
# release tree is $STUB_RELEASE, its short sha $STUB_SHA (default 9c8d7e6f); every call is
# logged to $STUB_LOG.
stand_in_git() {
    cat >"$1/git" <<'STUB'
#!/usr/bin/env bash
echo "git $*" >>"$STUB_LOG"
[ "$1" = -C ] || { echo "unexpected git $*" >&2; exit 99; }
shift 2
case "$1 $2" in
    "fetch origin") ;;
    "ls-tree --name-only") (cd "$STUB_RELEASE" && ls -1d server/migrations-sql/*) ;;
    "cat-file blob") cat "$STUB_RELEASE/${3#*:}" ;;
    "worktree add") ln -s "$STUB_RELEASE" "$4" ;;
    "worktree remove") rm "${@: -1}" ;;
    "worktree prune") ;;
    "rev-parse --short=8") echo "${STUB_SHA:-9c8d7e6f}" ;;
    *) echo "unexpected git $*" >&2; exit 99 ;;
esac
STUB
    chmod +x "$1/git"
}

# stand_in_sleep <bin dir>: the waits of a step do not wait, they are logged.
stand_in_sleep() {
    printf '#!/usr/bin/env bash\necho "sleep $*" >>"$STUB_LOG"\n' >"$1/sleep"
    chmod +x "$1/sleep"
}

# feed <stream> <out> <bin dir> [NAME=value…]: the stream fed to `bash -s` on stdin, as
# `ssh root@turing 'bash -s'` runs it, with the stand-ins of <bin dir> first on PATH; stdout and
# stderr into <out>. Returns bash's exit code.
feed() {
    env "${@:4}" PATH="$3:$PATH" bash -s <"$1" >"$2" 2>&1
}

# last_line_is <out> <line>: the output ends with the line, so the step ran to its end.
last_line_is() {
    [ "$(tail -n 1 "$1")" = "$2" ]
}

# production_like_config <config.yml> <out> [--no-builds]: config.yml as production's copy differs
# from it in what the templates read: TLS, public routing, traefik's pinned address as the one
# trusted proxy, and with --no-builds the qa images pulled instead of built.
production_like_config() {
    [ "$(grep -cx 'reverseProxy:' "$1")" = 1 ] && grep -qx 'tls: false' "$1" && grep -qx 'routing: local' "$1" ||
        fail "$1 no longer has the lines production_like_config changes"
    if grep -q '^    trustedProxies:' "$1"; then fail "$1 names trusted proxies: production's copy must name its own"; fi
    if [ "${3:-}" = --no-builds ]; then
        awk '/^qa:/ { qa = 1 } qa && /^            enabled: true$/ { sub("true", "false") } { print }' "$1"
    else
        cat "$1"
    fi |
        sed -e 's/^tls: false$/tls: true/' -e 's/^routing: local$/routing: public/' \
            -e 's|^reverseProxy:$|reverseProxy:\n    trustedProxies: ["192.168.160.27/32"]|' >"$2"
    if [ "${3:-}" = --no-builds ]; then
        [ "$(grep -c '^            enabled: false$' "$2")" -gt "$(grep -c '^            enabled: false$' "$1")" ] ||
            fail "$1 no longer has the qa build lines production_like_config turns off"
    fi
}
