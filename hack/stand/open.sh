#!/usr/bin/env bash
set -euo pipefail

if [ $# -ne 2 ]; then
  echo "usage: hack/stand/open.sh <the binary keel-webmail for Linux> <a directory for its socket>" >&2
  exit 2
fi
binary=$(realpath "$1")
sockets=$(realpath -m "$2")
mkdir -p "$sockets"
cd "$(dirname "$0")"

docker build --quiet --tag keel-webmail-stand . >/dev/null
docker rm --force keel-webmail-open >/dev/null 2>&1 || true
docker run --detach --name keel-webmail-open --ulimit nofile=65535:65535 \
  --cap-add SYS_ADMIN --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
  --volume "$binary:/stand/keel-webmail:ro" --volume "$sockets:/run/keel-webmail" \
  keel-webmail-stand /stand/stand.sh open >/dev/null
for _ in $(seq 300); do
  if [ -e "$sockets/open" ]; then exit 0; fi
  sleep 0.1
done
echo "the stand did not open" >&2
docker logs keel-webmail-open >&2
exit 1
