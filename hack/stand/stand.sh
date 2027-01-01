#!/usr/bin/env bash
set -euo pipefail

PROGRAM=/stand/keel-webmail
CONFIG=/etc/keel-webmail.yaml
SOCKET=/run/keel-webmail/http.sock
STATE=/var/lib/keel-webmail
USERS=/etc/dovecot/stand-passwd
JOURNAL=/var/log/keel-webmail.log
WORK=$(mktemp -d)
PANEL=panel.example.org:1500
RIGHT='correct horse battery'
CHANGED='another staple'
ODD='naïve "café" \ straße'
FAILED='{"code":"sign_in_failed"}'
SIGNED_OUT='{"code":"signed_out"}'
AWAY='{"code":"mail_unavailable"}'
PID=
broken=0

same() {
  if [ "$2" = "$3" ]; then
    echo "ok   $1"
  else
    echo "FAIL $1: got '$2', wanted '$3'"
    broken=1
  fi
}

mailbox() {
  local address=$1 password=$2 extra=${3:-}
  touch "$USERS"
  sed -i "/^$address:/d" "$USERS"
  printf '%s:%s::::/var/vmail/%s::%s\n' \
    "$address" "$(doveadm pw -s ARGON2ID -p "$password")" "$address" "$extra" >>"$USERS"
  chown root:dovecot "$USERS"
  chmod 0640 "$USERS"
  sleep 1.1
}

start() {
  unshare --net setpriv --reuid keel-webmail --regid keel-webmail --clear-groups \
    "$PROGRAM" serve --config "$CONFIG" 2>>"$JOURNAL" &
  PID=$!
  for _ in $(seq 100); do
    curl -s -o /dev/null --unix-socket "$SOCKET" http://localhost/ && return
    sleep 0.1
  done
  echo "keel-webmail did not start" >&2
  return 1
}

stop() {
  kill -TERM "$PID"
  wait "$PID"
}

ask() {
  local name=$1 path=$2 jar=$3 host=${HOST_NAME:-$PANEL}
  shift 3
  curl -s --max-time 30 --unix-socket "$SOCKET" -H 'X-Real-IP: 192.0.2.10' -H "Cookie: $jar" \
    -D "$WORK/$name.headers" -o "$WORK/$name.body" -w "%{http_code}%output{$WORK/$name.time}%{time_total}\n" \
    "$@" "http://$host/webmail/api/$path"
}

change() {
  local name=$1 path=$2 jar=$3 host=${HOST_NAME:-$PANEL}
  shift 3
  ask "$name" "$path" "$jar" -X POST -H "Origin: https://$host" -H 'X-Keel-Mail: 1' "$@"
}

sign_in() {
  local name=$1 login=$2 password=$3
  change "$name" sign-in '' -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg login "$login" --arg password "$password" '$ARGS.named')"
}

jar() {
  sed -n 's/^set-cookie: \([^;]*\);.*/\1/ip' "$WORK/$1.headers" | paste -sd';' -
}

body() {
  cat "$WORK/$1.body"
}

sessions() {
  find "$STATE/sessions" -type f | wc -l
}

trap 'if [ $? -ne 0 ]; then tail -n 40 "$JOURNAL" /var/log/dovecot.log; fi' EXIT

install -d -m 0750 -o root -g keel-webmail /run/keel-mail
install -d -m 0750 -o keel-webmail -g keel-webmail /run/keel-webmail
install -d -m 0700 -o keel-webmail -g keel-webmail "$STATE"
: >"$JOURNAL"

cat >"$CONFIG" <<YAML
socket: $SOCKET
imap_socket: /run/keel-mail/imap.sock
state_dir: $STATE
base_path: /webmail
limits:
  recheck_seconds: 1
log:
  level: debug
YAML

mailbox anna@example.org "$RIGHT"
mailbox odd@example.org "$ODD"
mailbox idle@example.org "$RIGHT" nologin=y
dovecot
same "dovecot wants TLS for passwords elsewhere" "$(doveconf -h auth_allow_cleartext)" no

same "only the mailboxes are asked about a password" "$(doveconf -n | grep -c "^passdb")" 1

sed 's/^base_path:.*/base_path: webmail/' "$CONFIG" >"$WORK/wrong.yaml"
if "$PROGRAM" serve --config "$WORK/wrong.yaml" 2>"$WORK/wrong"; then
  same "a wrong setting stops the program" started refused
fi
same "a wrong setting is named" "$(grep -c base_path "$WORK/wrong")" 1

start
same "the process has a network namespace of its own" \
  "$([ "$(readlink "/proc/$PID/ns/net")" != "$(readlink /proc/self/ns/net)" ] && echo yes)" yes
same "nothing but a silent loopback is in it" \
  "$(nsenter --target "$PID" --net ip -br link | awk '{print $1, $2}')" "lo DOWN"
same "the socket is closed to strangers" "$(stat -c %a "$SOCKET")" 660

same "a wrong password is refused" "$(sign_in wrong anna@example.org nope) $(body wrong)" "401 $FAILED"
same "a suspended mailbox is refused alike" "$(sign_in idle idle@example.org "$RIGHT") $(body idle)" "401 $FAILED"
same "an unknown mailbox is refused alike" "$(sign_in none none@example.org "$RIGHT") $(body none)" "401 $FAILED"
same "a login without a domain is refused on the panel" "$(sign_in short anna "$RIGHT") $(body short)" "401 $FAILED"
sign_in t1 anna@example.org nope >/dev/null
sign_in t2 none@example.org "$RIGHT" >/dev/null
sign_in t3 idle@example.org "$RIGHT" >/dev/null
sign_in t4 idle@example.org nope >/dev/null
echo "     refused after: $(paste -sd" " "$WORK"/t[1-4].time | paste -sd" ")"
same "the time of a refusal does not tell the reason" \
  "$(cat "$WORK"/t[1-4].time | awk 'NR == 1 { low = high = $1 } { low = $1 < low ? $1 : low; high = $1 > high ? $1 : high }
    END { print (low >= 3 && high - low <= 0.3) ? "even" : "uneven" }')" even
same "no session was left by them" "$(sessions)" 0

same "the right password signs in" "$(sign_in one anna@example.org "$RIGHT") $(body one)" \
  '200 {"address":"anna@example.org"}'
one=$(jar one)
echo "     signed in after: $(cat "$WORK/one.time")"
same "the failures before it do not slow it" "$(awk '{ print ($1 < 2) ? "fast" : "slow" }' "$WORK/one.time")" fast
same "the cookie keeps to the host" \
  "$(grep -ci '^set-cookie: __Host-keel_mail=.*; Path=/; Secure; HttpOnly; SameSite=Strict' "$WORK/one.headers")" 1
same "the session is known" "$(ask me me "$one")" 200
same "a password with quotes and other letters signs in" "$(sign_in odd odd@example.org "$ODD")" 200
same "on a name of its own the domain is added" \
  "$(HOST_NAME=webmail.example.org sign_in own anna "$RIGHT") $(body own)" '200 {"address":"anna@example.org"}'
same "sign-out ends the session" "$(change out sign-out "$(jar own)") $(ask me me "$(jar own)") $(body me)" \
  "204 401 $SIGNED_OUT"

stop
start
same "the session outlives a restart" "$(ask me me "$one")" 200

same "a second browser signs in" "$(sign_in two anna@example.org "$RIGHT")" 200
two=$(jar two)
same "sign-out everywhere is done" "$(change all sign-out-everywhere "$one")" 204
same "the second browser is signed out by it" "$(ask me me "$two") $(body me)" "401 $SIGNED_OUT"

sign_in one anna@example.org "$RIGHT" >/dev/null
sign_in two anna@example.org "$RIGHT" >/dev/null
one=$(jar one)
two=$(jar two)
doveadm stop
while pgrep -x dovecot >/dev/null; do sleep 0.1; done
same "a silent mail server is told apart" "$(ask me me "$one") $(body me)" "503 $AWAY"
same "a sign-in says the same" "$(sign_in away anna@example.org "$RIGHT") $(body away)" "503 $AWAY"
dovecot
same "the session is still there after it" "$(ask me me "$one")" 200

mailbox anna@example.org "$CHANGED"
same "a changed password ends the session" "$(ask me me "$one") $(body me)" "401 $SIGNED_OUT"
mailbox anna@example.org "$RIGHT"
same "and the other sessions of the mailbox" "$(ask me me "$two") $(body me)" "401 $SIGNED_OUT"

sign_in one anna@example.org "$RIGHT" >/dev/null
mailbox anna@example.org "$RIGHT" nologin=y
same "a suspension ends the session" "$(ask me me "$(jar one)") $(body me)" "401 $SIGNED_OUT"
same "only the session of the other mailbox is left" "$(sessions)" 1

same "the state is closed to others" \
  "$(find "$STATE" -type d ! -perm 0700 -o -type f ! -perm 0600 | wc -l)" 0
secret=$(jar odd | sed 's/.*keel_mail=[^.]*\.\([^;]*\).*/\1/')
for hidden in "$RIGHT" "$CHANGED" naïve "$secret"; do
  same "nothing secret is in the journal or the state" \
    "$(grep -rFl -- "$hidden" "$JOURNAL" "$STATE" | wc -l)" 0
done
ended=0
stop || ended=$?
same "the program ends when it is told to" "$ended" 0
exit "$broken"
