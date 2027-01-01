#!/usr/bin/env bash
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: hack/stand/run.sh <the binary keel-webmail for Linux>" >&2; exit 2; }
binary=$(realpath "$1")
cd "$(dirname "$0")"

docker build --quiet --tag keel-webmail-stand . >/dev/null
docker run --rm --ulimit nofile=65535:65535 \
  --cap-add SYS_ADMIN --cap-add SYS_PTRACE --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
  --volume "$binary:/stand/keel-webmail:ro" \
  keel-webmail-stand
