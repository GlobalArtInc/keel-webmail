#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
  echo "usage: hack/stand/run.sh <the binary keel-webmail for Linux> [<a directory for the letters as they are answered>]" >&2
  exit 2
fi
binary=$(realpath "$1")
letters=$(realpath -m "${2:-$(mktemp -d)}")
mkdir -p "$letters"
cd "$(dirname "$0")"

docker build --quiet --tag keel-webmail-stand . >/dev/null
docker run --rm --ulimit nofile=65535:65535 --memory 256m --memory-swap 256m \
  --cap-add SYS_ADMIN --cap-add SYS_PTRACE --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
  --volume "$binary:/stand/keel-webmail:ro" --volume "$letters:/answered" \
  keel-webmail-stand
