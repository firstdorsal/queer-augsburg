#!/usr/bin/env bash
# Runs one step of the own login's rollout on turing (deployment/README.md "The own login"):
#
#     bash deployment/own-auth/on-turing.sh <step> [argument…]
#     bash deployment/own-auth/on-turing.sh --print <step> [argument…]
#
# <step> is the name of a script in this directory without `.sh` (o0-pin-web, o1-checkout, …).
# Run it from a checkout of the release commit (before the merge: of the branch). root's login
# shell on turing is fish, so the step goes to `bash -s` on standard input: first the arguments
# (`set -- …`, quoted for bash, so no shell on the way reads them), then lib.sh, then the step.
# With --print the stream goes to stdout instead (deployment/tests/own-auth-drill.sh runs it
# through `bash -s` against stand-ins for docker, git and curl).
#
# Every step stops at its first failing command and ends with a line in capitals saying what it
# did: output that does not end with it did not finish, whatever the exit code says.

set -euo pipefail

dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
print=
if [ "${1:-}" = --print ]; then
    print=1
    shift
fi
step=${1:-}
case "$step" in
    "" | lib | on-turing | */* | .*)
        echo "usage: on-turing.sh [--print] <step> [argument…]; steps: $(cd "$dir" && ls ./*.sh | sed -e 's#^\./##' -e 's#\.sh$##' | grep -vxE 'lib|on-turing' | tr '\n' ' ')" >&2
        exit 2
        ;;
esac
[ -f "$dir/$step.sh" ] || {
    echo "on-turing.sh: no step $step in $dir" >&2
    exit 2
}
shift

stream() {
    printf 'set --'
    if [ "$#" -gt 0 ]; then printf ' %q' "$@"; fi
    printf '\nOWN_AUTH_RUNNER=1\n'
    cat "$dir/lib.sh" "$dir/$step.sh"
}

if [ -n "$print" ]; then
    stream "$@"
else
    stream "$@" | ssh root@turing 'bash -s'
fi
