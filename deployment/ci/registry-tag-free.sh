#!/bin/sh
# Refuses to push over a tag that Docker Hub already has (CI jobs docker-tag-server and
# docker-tag-web, before the image builds). The runbook pins a release by its `:<short sha>`
# tag and checks the image ID O1 pulled, so a build of a commit must never replace the image
# that tag named.
#
#     sh deployment/ci/registry-tag-free.sh <repository> <tag>
#
# Asks the registry anonymously (the repositories are public): a pull token, then HEAD on the
# tag's manifest. 404 means free (exit 0); 200 means taken (exit 1); anything else, a failed
# token included, is no answer and also exits 1, so a build never pushes on a guess. POSIX sh
# with curl and sed: the job runs in curlimages/curl, which has no bash.

set -eu

if [ "$#" != 2 ] || [ -z "$1" ] || [ -z "$2" ]; then
    echo "usage: registry-tag-free.sh <repository> <tag>" >&2
    exit 2
fi
repository=$1
tag=$2

token=$(curl -fsS "https://auth.docker.io/token?service=registry.docker.io&scope=repository:$repository:pull" |
    sed -n 's/.*"token": *"\([^"]*\)".*/\1/p') || token=
if [ -z "$token" ]; then
    echo "STOP: Docker Hub gave no pull token for $repository; the tag $tag cannot be checked"
    exit 1
fi
status=$(curl -sS -o /dev/null -w '%{http_code}' -I \
    -H "Authorization: Bearer $token" \
    -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' \
    "https://registry-1.docker.io/v2/$repository/manifests/$tag") || status=
case "$status" in
    404)
        echo "TAG FREE: $repository:$tag"
        ;;
    200)
        echo "STOP: $repository:$tag exists; a release may be pinned to it, so it is not pushed again"
        exit 1
        ;;
    *)
        echo "STOP: Docker Hub answered '${status:-nothing}' for $repository:$tag; the tag cannot be checked"
        exit 1
        ;;
esac
