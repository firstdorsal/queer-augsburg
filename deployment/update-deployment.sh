#!/usr/bin/env bash
# Brings turing's checkout to origin/main and keeps its own deployment/config.yml (production's
# hostnames, traefik's address as the trusted proxy, …), merged with what main changed in that
# file. The tracked config.yml names no trusted proxies, so a config that lost its edits fails
# the next render instead of trusting every Docker bridge.
#
#     bash deployment/update-deployment.sh
#
# Stops without resetting anything while another tracked file has local changes (`reset --hard`
# would discard them). When the config's edits do not merge with main's changes, it stops with
# the conflict in the file and the edits still in the stash (git stash list), to be resolved by
# hand. Never pops a stash it did not push. deployment/tests/update-deployment.sh tests it.

set -euo pipefail

# All in a function: `git reset --hard` may rewrite this very file while bash reads it.
main() {
    cd "$(dirname "${BASH_SOURCE[0]}")/.."
    local config=deployment/config.yml before after
    git fetch origin
    if [ -n "$(git status --porcelain --untracked-files=no -- . ":(exclude)$config")" ]; then
        git status --short --untracked-files=no -- . ":(exclude)$config" >&2
        echo "STOP: tracked files other than $config have local changes; nothing was reset" >&2
        exit 1
    fi
    before=$(git stash list | wc -l)
    git stash push --quiet -m "update-deployment: $config" -- "$config"
    after=$(git stash list | wc -l)
    git reset --quiet --hard origin/main
    if [ "$after" = "$before" ]; then
        echo "UPDATED to $(git rev-parse --short=8 HEAD); $config had no local changes"
        return
    fi
    if ! git stash pop --quiet; then
        echo "STOP: the local edits of $config conflict with main's changes. The file has the conflict" >&2
        echo "markers, the edits are still in stash@{0}: resolve the file, then 'git stash drop'." >&2
        exit 1
    fi
    echo "UPDATED to $(git rev-parse --short=8 HEAD); $config keeps its local edits: check them against main's changes"
}

main "$@"
