#!/bin/bash
# Start the server image and check that it answers and writes files as PUID and PGID.
# Usage: smoke.sh <image>
set -euo pipefail
dir=$(mktemp -d)
mkdir "$dir/config" "$dir/downloads"
sudo chown 99:100 "$dir/config" "$dir/downloads"

container=$(docker run -d -p 127.0.0.1:8760:8760 -e RUSTLE_PASSWORD=only-for-this-test \
  -v "$dir/config:/config" -v "$dir/downloads:/downloads" "$1")
trap 'docker logs "$container"; docker rm -f "$container" > /dev/null; sudo rm -rf "$dir"' EXIT

curl -fsS --retry 20 --retry-delay 1 --retry-all-errors http://127.0.0.1:8760/api/health
docker exec "$container" /rustle-server healthcheck
curl -fsS http://127.0.0.1:8760/ | grep '<title>' > /dev/null
owner=$(stat -c %u:%g "$dir/config/rustle.db")
if [ "$owner" != 99:100 ]; then
  echo "rustle.db belongs to $owner, not to 99:100"
  exit 1
fi
echo "ok: the image starts, and its files belong to 99:100"
