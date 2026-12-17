#!/bin/sh
# Refuses to push over a tag that the GitHub container registry already has (CI jobs
# docker-build-server and docker-build-web, before they push). The runbook pins a release by its
# `:<short sha>` tag and checks the image ID it pulled, so a build of a commit must never replace
# the image that tag named.
#
#     REGISTRY_TOKEN=<token> sh deployment/ci/registry-tag-free.sh ghcr.io/<owner>/<name> <tag>
#
# Asks the registry for a token (with REGISTRY_TOKEN, the workflow's GITHUB_TOKEN, for pull and
# push: a package that was never pushed has nothing to pull; without it anonymously, which a
# public package answers), then HEAD on the tag's manifest. 404 means free (exit 0); 200 means
# taken (exit 1); anything else, a failed token included, is no answer and also exits 1, so a
# build never pushes on a guess. POSIX sh with curl and sed.

set -eu

if [ "$#" != 2 ] || [ -z "$2" ]; then
    echo "usage: registry-tag-free.sh ghcr.io/<owner>/<name> <tag>" >&2
    exit 2
fi
case "$1" in
    ghcr.io/?*/?*) ;;
    *)
        echo "usage: registry-tag-free.sh ghcr.io/<owner>/<name> <tag>" >&2
        exit 2
        ;;
esac
repository=$1
path=${repository#ghcr.io/}
tag=$2

if [ -n "${REGISTRY_TOKEN:-}" ]; then
    # The credentials go through curl's config on stdin, not its arguments, which other
    # processes can read.
    token=$(printf 'user = "token:%s"\n' "$REGISTRY_TOKEN" |
        curl -fsS --max-time 20 --retry 3 -K - "https://ghcr.io/token?service=ghcr.io&scope=repository:$path:pull,push" |
        sed -n 's/.*"token": *"\([^"]*\)".*/\1/p') || token=
else
    token=$(curl -fsS --max-time 20 --retry 3 "https://ghcr.io/token?service=ghcr.io&scope=repository:$path:pull" |
        sed -n 's/.*"token": *"\([^"]*\)".*/\1/p') || token=
fi
if [ -z "$token" ]; then
    echo "STOP: the registry gave no token for $repository; the tag $tag cannot be checked"
    exit 1
fi
status=$(curl -sS --max-time 20 --retry 3 -o /dev/null -w '%{http_code}' -I \
    -H "Authorization: Bearer $token" \
    -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' \
    "https://ghcr.io/v2/$path/manifests/$tag") || status=
case "$status" in
    404)
        echo "TAG FREE: $repository:$tag"
        ;;
    200)
        echo "STOP: $repository:$tag exists; a release may be pinned to it, so it is not pushed again"
        exit 1
        ;;
    *)
        echo "STOP: the registry answered '${status:-nothing}' for $repository:$tag; the tag cannot be checked"
        exit 1
        ;;
esac
