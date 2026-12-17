#!/bin/sh
# Moves <repository>:latest to the image of <short sha> (CI jobs docker-build-server and
# docker-build-web, after the push), but only while the commit CI built ($GITHUB_SHA) is still the
# head of main: a slower build of an older push, or a rerun of one, never moves :latest back to an
# older build. Copies the manifest itself (--prefer-index=false), so :latest is the same single
# manifest as :<short sha> and has its digest. Needs buildx and a login to the registry.
#
#     sh deployment/ci/move-latest.sh <repository> <short sha>

set -eu

if [ "$#" != 2 ] || [ -z "$1" ] || [ -z "$2" ] || [ -z "${GITHUB_SHA:-}" ]; then
    echo "usage: GITHUB_SHA=<sha> move-latest.sh <repository> <short sha>" >&2
    exit 2
fi
repository=$1
tag=$2

head=$(git ls-remote "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" refs/heads/main | cut -f1)
if [ -z "$head" ]; then
    echo "STOP: the head of main could not be read; $repository:latest stays where it is"
    exit 1
fi
if [ "$head" != "$GITHUB_SHA" ]; then
    echo "LATEST KEPT: main is at $head by now, its build moves $repository:latest"
    exit 0
fi
docker buildx imagetools create --prefer-index=false --tag "$repository:latest" "$repository:$tag"
echo "LATEST MOVED: $repository:latest is $repository:$tag"
