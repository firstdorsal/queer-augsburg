#!/usr/bin/env bash
# Writes the config start.sh renders the local stack from: config.yml, plus the local stack's
# trusted proxies when config.yml names none. config.yml has none on purpose (a production
# copy without them must not render). The local proxy `rp` gets an address from Docker's default
# pools, so the local value is those pools, which the server accepts only because the template
# sets allowBroadTrustedProxies for `routing: local`; any other routing is refused here.
#
#     bash local-config.sh <config.yml> <out file>

set -euo pipefail

LOCAL_PROXIES='    trustedProxies: ["172.16.0.0/12", "192.168.0.0/16", "fd00::/8"]'

if [ "$#" != 2 ]; then
    echo "usage: local-config.sh <config.yml> <out file>" >&2
    exit 2
fi
if grep -q '^    trustedProxies:' "$1"; then
    cp "$1" "$2"
    exit 0
fi
grep -qx 'routing: local' "$1" || {
    echo "$1 has no reverseProxy.trustedProxies and is not routing: local: name the proxy there" >&2
    exit 1
}
[ "$(grep -cx 'reverseProxy:' "$1")" = 1 ] || {
    echo "$1 has not exactly one 'reverseProxy:' line" >&2
    exit 1
}
awk -v line="$LOCAL_PROXIES" '{ print } /^reverseProxy:$/ { print line }' "$1" >"$2"
