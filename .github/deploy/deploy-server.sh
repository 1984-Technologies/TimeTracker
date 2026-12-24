#!/usr/bin/env bash
set -euo pipefail

cd -- "$1"
image_sha=$2
image_owner=$3
caddy_network=$4

# Only this application's deployment files are written; Caddy stays independent.
docker network inspect "$caddy_network" > /dev/null
umask 077
if [[ ! -f production.env ]]; then
  cat > production.env <<EOF
POSTGRES_PASSWORD=$(openssl rand -hex 24)
JWT_SECRET=$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=\n')
INITIAL_ADMIN_USERNAME=admin
INITIAL_ADMIN_PASSWORD=$(openssl rand -hex 24)
PUBLIC_URL=https://shiroforbes.ru:22239
EOF
  echo "Created production.env. Retrieve INITIAL_ADMIN_PASSWORD from this file on the server."
fi

export IMAGE_SHA="$image_sha" IMAGE_OWNER="$image_owner" CADDY_NETWORK="$caddy_network"
compose=(docker compose --env-file production.env -f compose.production.yaml)
"${compose[@]}" config --quiet
# CI can exercise startup with preloaded images; production pulls on the VPS.
if [[ "${TIMETRACKER_PULL_IMAGES:-0}" == 1 ]]; then
  for attempt in 1 2 3; do
    if "${compose[@]}" pull; then
      break
    fi
    if [[ "$attempt" == 3 ]]; then
      echo "Image downloads failed after three attempts; existing containers were retained." >&2
      exit 1
    fi
    echo "Retrying image downloads in five seconds (attempt $((attempt + 1))/3)."
    sleep 5
  done
fi
"${compose[@]}" config --images | xargs docker image inspect > /dev/null
if docker container inspect timetracker-server > /dev/null 2>&1; then
  # This is the obsolete standalone demo container, not a Compose service name.
  docker rm -f timetracker-server
fi
if [[ -f release.env ]]; then
  cp release.env previous-release.env
fi
printf 'IMAGE_SHA=%s\nIMAGE_OWNER=%s\nCADDY_NETWORK=%s\n' \
  "$IMAGE_SHA" "$IMAGE_OWNER" "$CADDY_NETWORK" > release.env
"${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 180
rm -f .deployment-images.tar.gz
echo "Started PostgreSQL, server, and dashboard at commit $IMAGE_SHA."
echo "Dashboard: https://shiroforbes.ru:22239"
echo "Caddy upstream: h2c://timetracker-server:8080 on network $CADDY_NETWORK"
