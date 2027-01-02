#!/usr/bin/env bash
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: hack/smoke.sh <the binary keel-webmail with the page built in>" >&2
  exit 2
fi
binary=$(realpath "$1")
work=$(mktemp -d)

cat >"$work/config.yaml" <<YAML
socket: $work/http.sock
imap_socket: $work/imap.sock
state_dir: $work/state
base_path: /webmail
log:
  format: text
YAML
"$binary" serve --config "$work/config.yaml" 2>"$work/journal" &
program=$!
trap 'kill "$program" || true; wait "$program" || true; rm -rf "$work"' EXIT

fail() {
  echo "FAIL $1" >&2
  cat "$work/journal" >&2
  exit 1
}

ask() {
  local name=$1 path=$2 status
  status=$(curl -sS --max-time 10 --unix-socket "$work/http.sock" -H 'X-Real-IP: 192.0.2.1' \
    -D "$work/headers" -o "$work/$name" -w '%{http_code}' "http://mail.example.org/webmail/$path") ||
    fail "/webmail/$path was not answered"
  [ "$status" = 200 ] || fail "/webmail/$path is $status"
  echo "ok   /webmail/$path"
}

for _ in $(seq 100); do
  if [ -S "$work/http.sock" ]; then break; fi
  sleep 0.1
done

ask index ''
grep -qi "^content-security-policy: default-src 'none'; script-src 'self'; style-src 'self';" "$work/headers" ||
  fail "the page has no policy"
script=$(grep -oE 'main-[A-Z2-7]{8}\.js' "$work/index" | head -n 1) || fail "the page starts no program"
ask script "$script"
[ -s "$work/script" ] || fail "$script is empty"
for language in en ru; do
  ask words "words/$language.json"
  jq -e 'length > 0' "$work/words" >/dev/null || fail "there are no words in $language"
done
