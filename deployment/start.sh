#!/bin/bash
# The local stack: renders config.yml into results/ and starts it. Never for production.
#
# config.yml names no trusted proxies (a production copy without them must not render);
# local-config.sh adds the local stack's.

set -euo pipefail

export RUST_LOG=trace

config=$(mktemp --suffix=.yml)
trap 'rm -f "$config"' EXIT
bash local-config.sh config.yml "$config"

bash render.sh results "$config"

mpm template -i templates/admin.yml -o results/admin.yml --variable "config:$config" --variable secrets:./results/.env

#mkdir -p results/config/mattermost
#chmod 0777 results/config/mattermost/


docker compose -p qa --project-directory results/ up --build -d --remove-orphans 
