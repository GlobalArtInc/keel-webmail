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
READER=reader@example.org
WRITER=writer@example.org
FRIEND=friend@example.org
HIDDEN=hidden@example.org
PIECE=524288
PID=
LISTENER=
RELAY=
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

page() {
  local name=$1 path=$2
  shift 2
  curl -s --max-time 30 --unix-socket "$SOCKET" -H 'X-Real-IP: 192.0.2.10' \
    -D "$WORK/$name.headers" -o "$WORK/$name.body" -w '%{http_code}' "$@" "http://$PANEL/webmail$path"
}

header() {
  sed -n "s/^$2: \(.*\)\r$/\1/ip" "$WORK/$1.headers"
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

seed() {
  local folder=$1 from=$2 to=$3
  perl -e '
    my ($dir, $from, $to) = @ARGV;
    for my $number ($from .. $to) {
      open my $file, ">", sprintf("%s/cur/%d.M%d.stand:2,%s", $dir, 1700000000 + $number, $number, $number % 2 ? "S" : "") or die $!;
      print $file "From: Boris <boris\@example.org>\r\nTo: Reader <reader\@example.org>\r\n",
        "Subject: Letter $number\r\nDate: Fri, 01 Jan 2027 10:00:00 +0000\r\n\r\nThe text of $number.\r\n";
    }' "/var/vmail/$READER/Maildir/$folder" "$from" "$to"
  chown -R vmail:vmail "/var/vmail/$READER"
}

letters() {
  local name=$1 folder=$2 before=${3:-}
  ask "$name" "m/$box/letters" "$reader" -G --data-urlencode "folder=$folder" ${before:+--data-urlencode "before=$before"}
}

changes() {
  local name=$1 folder=$2 since=$3 shown=${4:-}
  ask "$name" "m/$box/letters/changes" "$reader" -G --data-urlencode "folder=$folder" \
    --data "uidValidity=$validity&since=$since${shown:+&from=${shown%:*}&to=${shown#*:}}"
}

act() {
  local name=$1 folder=$2 uids=$3 action=$4
  change "$name" "m/$box/letters/act" "$reader" -H 'Content-Type: application/json' --data "$(
    jq -cn --arg folder "$folder" --argjson uidValidity "$validity" --argjson uids "$uids" --argjson action "$action" '$ARGS.named'
  )"
}

held() {
  doveadm search -u "$READER" mailbox "$@" | awk '{ print $2 }' | paste -sd' '
}

deliver() {
  printf 'From: Clara <clara@example.org>\r\nSubject: %s\r\n\r\nfresh\r\n' "$2" | doveadm save -u "$READER" -m "$1"
}

uids() {
  jq -r '.letters[].uid' "$WORK/$1.body"
}

field() {
  jq -r "$2" "$WORK/$1.body"
}

listen() {
  local name=$1 jar=$2
  : >"$WORK/$name.events"
  curl -sN --max-time 200 --unix-socket "$SOCKET" -H 'X-Real-IP: 192.0.2.10' -H "Cookie: $jar" \
    -o "$WORK/$name.events" "http://$PANEL/webmail/api/events" &
  LISTENER=$!
}

heard() {
  local name=$1 event=$2 seconds=$3
  for _ in $(seq $((seconds * 10))); do
    if grep -qF -- "$event" "$WORK/$name.events"; then
      echo heard
      return
    fi
    sleep 0.1
  done
  echo "not heard: $(tail -c 200 "$WORK/$name.events" | tr '\n' ' ')"
}

over_within() {
  local pid=$1 seconds=$2
  for _ in $(seq $((seconds * 10))); do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo over
      return
    fi
    sleep 0.1
  done
  echo open
}

connections() {
  pgrep -c -x imap
}

in_time() {
  awk '{ print ($1 <= 0.3) ? "in time" : "late: " $1 }' "$WORK/$1.time"
}

postbox() {
  for address in "$READER" "$WRITER" "$FRIEND" "$HIDDEN"; do
    echo "$address $address/Maildir/" >>/etc/postfix/mailboxes
    echo "$address $address" >>/etc/postfix/senders
  done
  postfix start 2>/dev/null
  relay
}

relay() {
  socat UNIX-LISTEN:/run/keel-mail/submit.sock,unlink-early,user=keel-webmail,mode=0600,fork \
    UNIX-CONNECT:/var/spool/postfix/private/keel-webmail 2>/dev/null &
  RELAY=$!
}

to_send() {
  local to=$1 extra=${2:-'{}'} number
  number=$(head -c 16 /dev/urandom | base64 | tr '+/' '-_' | tr -d '=')
  jq -cn --arg number "$number" --arg to "$to" --argjson extra "$extra" '{
    number: $number,
    to: [{ name: "Друг, \"близкий\"", address: $to }],
    subject: "Тема на кириллице",
    text: "Первая строка\n.вторая строка"
  } + $extra'
}

send() {
  local name=$1 letter=$2
  change "$name" "m/$own/send" "$writer" -H 'Content-Type: application/json' --data "$letter"
}

settled() {
  local name=$1 letter=$2 state=sending
  for _ in $(seq 10); do
    send "$name" "$letter" >"$WORK/$name.status"
    state=$(field "$name" '.state // .code')
    [ "$state" = sending ] || break
  done
  echo "$state"
}

declare_file() {
  local name=$1 file=$2 kind=$3 size=$4
  change "$name" "m/$own/uploads" "$writer" -H 'Content-Type: application/json' --data "$(
    jq -cn --arg name "$file" --arg type "$kind" --argjson size "$size" '$ARGS.named'
  )"
}

piece() {
  local name=$1 number=$2 from=$3 bytes=$4
  shift 4
  change "$name" "m/$own/uploads/$number?from=$from" "$writer" \
    -H 'Content-Type: application/octet-stream' --data-binary "@$bytes" "$@"
}

upload() {
  local file=$1 path=$2 kind=$3 size received=0 number
  size=$(stat -c %s "$path")
  declare_file upload "$file" "$kind" "$size" >/dev/null
  number=$(field upload .upload)
  while [ "$received" -lt "$size" ]; do
    dd if="$path" of="$WORK/piece" bs="$PIECE" skip=$((received / PIECE)) count=1 status=none
    piece upload "$number" "$received" "$WORK/piece" >/dev/null
    received=$(field upload .received)
  done
  echo "$number"
}

with_files() {
  jq -cn '{ uploads: $ARGS.positional }' --args -- "$@"
}

passed_on() {
  local from=$1
  shift
  jq -cn --argjson page "$(body "$from")" '{ answers: {
    kind: "forward", folder: "INBOX", uidValidity: $page.uidValidity, uid: $page.letters[0].uid, parts: $ARGS.positional
  } }' --args -- "$@"
}

same_file() {
  local page=$1 part=$2 path=$3
  ask file "m/$box/letter/part?folder=INBOX&uidValidity=$(field "$page" .uidValidity)&uid=$(field "$page" '.letters[0].uid')&part=$part" \
    "$reader" >/dev/null
  cmp "$WORK/file.body" "$path" && echo whole
}

peak() {
  awk '/VmHWM/ { print $2 }' "/proc/$PID/status"
}

files_left() {
  {
    find "$STATE/letters" "$STATE/uploads" -type f
    find "/proc/$PID/fd" -lname "$STATE/letters/*" -o -lname "$STATE/uploads/*"
  } | wc -l
}

lose_letters() {
  cat >"$WORK/lose.sh" <<'LOSE'
printf '220 ready\r\n'
is_letter=
while IFS= read -r line; do
  case "$is_letter$line" in
    EHLO*) printf '250 AUTH PLAIN\r\n' ;;
    DATA*) is_letter=1 && printf '354 go on\r\n' ;;
    $'1.\r') exit ;;
    1*) ;;
    *) printf '250 ok\r\n' ;;
  esac
done
LOSE
  kill "$RELAY"
  wait "$RELAY" || true
  socat UNIX-LISTEN:/run/keel-mail/submit.sock,unlink-early,user=keel-webmail,mode=0600,fork \
    "EXEC:bash $WORK/lose.sh" 2>/dev/null &
  RELAY=$!
  while [ ! -S /run/keel-mail/submit.sock ]; do sleep 0.1; done
}

arrived() {
  local address=$1 count=$2 held=
  for _ in $(seq 100); do
    held=$(doveadm search -u "$address" mailbox INBOX all | wc -l)
    [ "$held" -ge "$count" ] && break
    sleep 0.1
  done
  echo "$held"
}

trap 'if [ $? -ne 0 ]; then tail -n 40 "$JOURNAL" /var/log/dovecot.log /var/log/postfix.log; fi' EXIT

install -d -m 0750 -o root -g keel-webmail /run/keel-mail
install -d -m 0750 -o keel-webmail -g keel-webmail /run/keel-webmail
install -d -m 0700 -o keel-webmail -g keel-webmail "$STATE"
: >"$JOURNAL"

cat >"$CONFIG" <<YAML
socket: $SOCKET
imap_socket: /run/keel-mail/imap.sock
smtp_socket: /run/keel-mail/submit.sock
state_dir: $STATE
base_path: /webmail
limits:
  recheck_seconds: 1
log:
  level: debug
YAML

if [ "${1:-}" = open ]; then
  rm -f "${SOCKET%/*}/open"
  mailbox "$READER" "$RIGHT"
  dovecot
  postbox
  deliver INBOX "An older letter"
  printf 'From: Boris <boris@example.org>\r\nTo: Reader <%s>\r\nSubject: %s\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n%s\r\n' \
    "$READER" "A letter of the stand" '<p style="color:#102030">The rich words of <b>the stand</b></p>' |
    doveadm save -u "$READER" -m INBOX
  start
  chmod 0755 "${SOCKET%/*}"
  chmod 0666 "$SOCKET"
  touch "${SOCKET%/*}/open"
  wait "$PID"
  exit
fi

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
same "letters can be cleaned in a process apart" "$(grep -c "no letter can be cleaned" "$JOURNAL")" 0
same "the socket is closed to strangers" "$(stat -c %a "$SOCKET")" 660

same "the page is built in" "$(grep -c "without the page" "$JOURNAL")" 0
same "the path without its slash leads to the page" "$(page bare '') $(header bare location)" "307 /webmail/"
same "the page has the policy of the client" \
  "$(page index /) $(header index content-security-policy)" \
  "200 default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; connect-src https://$PANEL/webmail/; form-action https://$PANEL/webmail/; frame-src https://$PANEL/webmail/; base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'"
same "it may not be framed and is asked for anew" \
  "$(header index x-frame-options) $(header index cache-control)" "DENY no-store"
script=$(grep -oE 'main-[A-Z2-7]{8}\.js' "$WORK/index.body" | head -n 1 || true)
same "the program of the page is kept by the browser" \
  "$(page script "/$script") $(header script cache-control)" "200 public, max-age=31536000, immutable"
same "and comes packed to whoever asks for it" \
  "$(page packed "/$script" --compressed) $(header packed content-encoding) $(cmp "$WORK/packed.body" "$WORK/script.body" && echo whole)" \
  "200 br whole"
same "the words are there and are asked for anew" \
  "$(page words /words/ru.json) $(field words 'length > 0') $(header words cache-control)" "200 true no-store"
same "nothing but the page is shown" \
  "$(page none /none) $(page own /.gitignore) $(page small "/$script.br")" "404 404 404"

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

same "the right password signs in" "$(sign_in one anna@example.org "$RIGHT") $(field one .address)" \
  "200 anna@example.org"
one=$(jar one)
echo "     signed in after: $(cat "$WORK/one.time")"
same "the failures before it do not slow it" "$(awk '{ print ($1 < 2) ? "fast" : "slow" }' "$WORK/one.time")" fast
same "the cookie keeps to the host" \
  "$(grep -ci '^set-cookie: __Host-keel_mail=.*; Path=/; Secure; HttpOnly; SameSite=Strict' "$WORK/one.headers")" 1
same "the session is known" "$(ask me me "$one")" 200
same "a password with quotes and other letters signs in" "$(sign_in odd odd@example.org "$ODD")" 200
same "on a name of its own the domain is added" \
  "$(HOST_NAME=webmail.example.org sign_in own anna "$RIGHT") $(field own .address)" "200 anna@example.org"
same "sign-out ends the session" "$(change out sign-out "$(jar own)") $(ask me me "$(jar own)") $(body me)" \
  "204 401 $SIGNED_OUT"

stop
start
same "the session outlives a restart" "$(ask me me "$one")" 200

same "a second browser signs in" "$(sign_in two anna@example.org "$RIGHT")" 200
two=$(jar two)
same "sign-out everywhere is done" "$(change all sign-out-everywhere "$one")" 204
same "the second browser is signed out by it" "$(ask me me "$two") $(body me)" "401 $SIGNED_OUT"

mailbox "$READER" "$RIGHT"
doveadm mailbox create -u "$READER" Sent Drafts Junk Trash Archive Счета Empty Work.Plans 'R&D "x" \y' Hostile Crowd Novel Deep Damaged Live Desk Big
seed "" 1 120
same "a reader signs in" "$(sign_in reader "$READER" "$RIGHT")" 200
reader=$(jar reader)
box=$(field reader .box)
same "the folders are listed" "$(ask folders "m/$box/folders" "$reader")" 200
same "the folders have their roles" \
  "$(field folders '[.folders[] | select(.role) | "\(.folder)=\(.role)"] | sort | join(" ")')" \
  "Archive=archive Drafts=drafts INBOX=inbox Junk=junk Sent=sent Trash=trash"
same "the letters of a folder are counted" \
  "$(field folders '.folders[] | select(.folder == "INBOX") | "\(.total) \(.unread)"')" "120 60"
same "a folder with Cyrillic letters has its name" \
  "$(field folders '.folders[] | select(.folder == "Счета") | "\(.name) \(.total)"')" "Счета 0"
same "a folder inside another one names it" \
  "$(field folders '.folders[] | select(.name == "Plans") | "\(.folder) \(.parent)"')" "Work.Plans Work"
same "a parent that is no folder cannot be opened" \
  "$(field folders '.folders[] | select(.folder == "Work") | .canOpen')" false
same "a folder with quotes and a backslash opens" \
  "$(letters odd_name 'R&D "x" \y') $(field odd_name .total)" "200 0"
same "an empty folder is an empty page" \
  "$(letters empty Empty) $(field empty '"\(.total) \(.next) \(.letters | length)"')" "200 0 null 0"
same "a folder that is not there is told" "$(letters none Nowhere) $(body none)" '404 {"code":"no_folder"}'

same "the first page is the end of the folder" "$(letters p1 INBOX) $(field p1 '.letters | length')" "200 50"
same "a letter is shown with what its headers say" \
  "$(field p1 '.letters[0] | "\(.subject)|\(.from.name)|\(.from.address)|\(.to[0].address)|\(.start)|\(.flags)"')" \
  "Letter 120|Boris|boris@example.org|$READER|The text of 120.|[]"
printf 'From: Clara <clara@example.org>\r\nSubject: =?koi8-r?Q?=F0=D2=C9=D7=C5=D4?=\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=windows-1251\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<style>p{}</style><p>=CF=F0=E8=E2=E5=F2, <b>Anna</b></p>\r\n' |
  doveadm save -u "$READER" -m INBOX
doveadm expunge -u "$READER" mailbox INBOX uid "$(uids p1 | tail -n 1)"
same "the second page is asked for after a letter came and one went" "$(letters p2 INBOX "$(field p1 .next)")" 200
same "the third page is the beginning" "$(letters p3 INBOX "$(field p2 .next)") $(field p3 .next)" "200 null"
same "the pages have neither a gap nor a repeat" "$(for page in p1 p2 p3; do uids "$page"; done | paste -sd' ')" \
  "$(seq 120 -1 1 | paste -sd' ')"
same "the new letter is on the first page, decoded" \
  "$(letters p1 INBOX) $(field p1 '.letters[0] | "\(.subject)|\(.start)"')" "200 Привет|Привет, Anna"

letter_of() {
  {
    printf 'From: Boris <boris@example.org>\r\nTo: Reader <%s>\r\nCc: Clara <clara@example.org>\r\n' "$READER"
    printf 'Date: Fri, 01 Jan 2027 10:00:00 +0000\r\nSubject: %s\r\nMIME-Version: 1.0\r\n' "$1"
    sed 's/$/\r/'
  } >"$WORK/$1.eml"
  doveadm save -u "$READER" -m Bodies <"$WORK/$1.eml"
}

about_letter() {
  local uid
  uid=$(doveadm search -u "$READER" mailbox Bodies header Subject "$1" | awk '{ print $2 }')
  echo "folder=Bodies&uidValidity=$bodies&uid=$uid"
}

open_letter() {
  local name=$1 about
  about=$(about_letter "$name")
  echo "$(ask "$name" "m/$box/letter?$about" "$reader") $(ask "$name.text" "m/$box/letter/body?$about" "$reader")"
  cp "$WORK/$name.text.headers" "/answered/$name.headers"
  cp "$WORK/$name.text.body" "/answered/$name.html"
}

as_base64() {
  printf 'Content-Type: %s\nContent-Transfer-Encoding: base64\n%s\n\n' "$1" "$2"
  base64 "$3"
}

doveadm mailbox create -u "$READER" Bodies
bodies=$(doveadm mailbox status -u "$READER" uidvalidity Bodies | sed 's/.*uidvalidity=//')
printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==' |
  base64 -d >"$WORK/logo"
head -c 5000000 /dev/urandom >"$WORK/big"

letter_of plain <<'EML'
Content-Type: text/plain; charset=koi8-r
Content-Transfer-Encoding: quoted-printable

=F0=D2=C9=D7=C5=D4 <script>alert('ran')</script>=20
See https://example.org/a?b=3Dc&d.
EML
letter_of html <<'EML'
Content-Type: text/html; charset=utf-8

<html><body><p style="color:red">Only <b>HTML</b></p></body></html>
EML
letter_of attached <<EML
Content-Type: multipart/mixed; boundary=outer

--outer
Content-Type: multipart/alternative; boundary=inner

--inner
Content-Type: text/plain

the plain words
--inner
Content-Type: multipart/related; boundary=near

--near
Content-Type: text/html

<p>the rich words <img src="cid:logo@example.org" alt="Logo"></p>
--near
$(as_base64 image/png 'Content-ID: <logo@example.org>' "$WORK/logo")
--near--
--inner--
--outer
$(as_base64 image/svg+xml "Content-Disposition: attachment; filename*=utf-8''..%2F..%2Fphoto%E2%80%AEgpj.svg" "$WORK/logo")
--outer
$(as_base64 application/pdf 'Content-Disposition: attachment; filename="../../report.pdf"' "$WORK/big")
--outer--
EML
{
  printf 'Content-Type: text/html\n\n'
  perl -e 'print "<div>" x 200_000'
  printf "deep<img src=x onerror=alert('ran')>\n"
} | letter_of deep
letter_of charset <<'EML'
Content-Type: text/html; charset=utf-7

+ADw-script+AD4-alert('ran')+ADw-/script+AD4-Invoice
EML
for hostile in /stand/letters/*.html; do
  { printf 'Content-Type: text/html; charset=utf-8\n\n' && cat "$hostile"; } | letter_of "$(basename "$hostile" .html)"
done

same "a letter of text alone opens" "$(open_letter plain)" "200 200"
same "its text is text, decoded, with a link" \
  "$(grep -c "Привет &lt;script&gt;alert('ran')&lt;/script&gt;" "$WORK/plain.text.body") $(grep -c 'href="https://example.org/a?b=c&amp;d"' "$WORK/plain.text.body")" "1 1"
same "the letter names everyone" \
  "$(field plain '"\(.subject)|\(.from.address)|\(.to[0].address)|\(.cc[0].address)|\(.sent)|\(.attachments | length)|\(.isReduced)"')" \
  "plain|boris@example.org|$READER|clara@example.org|2027-01-01T10:00:00Z|0|false"
same "a letter of HTML alone opens" "$(open_letter html)" "200 200"
same "its look is kept" "$(grep -c '<p style="color:red">Only <b>HTML</b></p>' "$WORK/html.text.body")" 1
same "a letter with attachments opens" "$(open_letter attached)" "200 200"
about=$(about_letter attached)
same "the rich text is shown and not the plain one" \
  "$(grep -c "the rich words" "$WORK/attached.text.body") $(grep -c "the plain words" "$WORK/attached.text.body" || true)" "1 0"
same "its files are listed and the picture in the text is not" \
  "$(field attached '[.attachments[] | "\(.part) \(.name) \(.type)"] | join("|")')" \
  "2 photogpj.svg image/svg+xml|3 report.pdf application/pdf"
same "the size of a file is told" \
  "$(field attached '.attachments[1].size | . > 4900000 and . < 5100000')" true
picture=$(sed -n 's/.*src="part?\([^"]*\)".*/\1/p' "$WORK/attached.text.body" | sed 's/&amp;/\&/g')
same "the picture in the text is shown" \
  "$(ask picture "m/$box/letter/part?$picture" "$reader") $(grep -ci '^content-type: image/png' "$WORK/picture.headers") $(cmp "$WORK/picture.body" "$WORK/logo" && echo whole)" "200 1 whole"
cp "$WORK/picture.headers" /answered/picture.part
cp "$WORK/picture.body" /answered/picture.bytes
same "a large file comes whole" \
  "$(ask big "m/$box/letter/part?$about&part=3" "$reader") $(cmp "$WORK/big.body" "$WORK/big" && echo whole)" "200 whole"
same "a file is always a download" \
  "$(grep -ciE '^(content-type: application/octet-stream|content-disposition: attachment; filename="report.pdf".*|content-security-policy: .*; sandbox|x-content-type-options: nosniff)' "$WORK/big.headers")" 4
same "a letter comes whole as it was sent" \
  "$(ask raw "m/$box/letter/raw?$about" "$reader") $(cmp "$WORK/raw.body" "$WORK/attached.eml" && echo whole)" "200 whole"
same "a part that is not there is told" "$(ask none "m/$box/letter/part?$about&part=9" "$reader") $(body none)" \
  '404 {"code":"not_found"}'
same "a letter that is not there is told" \
  "$(ask none "m/$box/letter?folder=Bodies&uidValidity=$bodies&uid=9999" "$reader") $(body none)" '404 {"code":"not_found"}'
same "a letter of another folder is told" \
  "$(ask none "m/$box/letter?folder=Bodies&uidValidity=1&uid=1" "$reader") $(body none)" '409 {"code":"folder_changed"}'
same "a letter too deep to clean is shown as text" \
  "$(open_letter deep) $(field deep .isReduced) $(grep -c deep "$WORK/deep.text.body") $(grep -c '<img' "$WORK/deep.text.body" || true)" \
  "200 200 true 1 0"
same "a charset that hides markup hides nothing" \
  "$(open_letter charset) $(grep -c "alert" "$WORK/charset.text.body" || true)" "200 200 0"
for hostile in /stand/letters/*.html; do
  name=$(basename "$hostile" .html)
  same "the hostile letter $name opens without what it brought" \
    "$(open_letter "$name") $(grep -ciE "<(script|svg|math|style|link|meta|base|form|input|iframe|object)[^a-z{]" <(sed 's/<style>[^<]*<\/style>//; s/<meta [^>]*>//g' "$WORK/$name.text.body") || true)" \
    "200 200 0"
done
same "pictures of the internet are told about" "$(field pictures .hasRemotePictures) $(field html .hasRemotePictures)" "true false"

{
  printf 'Content-Type: text/html\n\n<math><annotation-xml encoding="text/html"><section>'
  perl -e 'print map { "<font a$_>" } 1 .. 150'
  printf '</section>'
  perl -e 'print "<nav>x</nav>" x 19_000, "\n"'
} | letter_of unfolding
mailbox other@example.org "$RIGHT"
doveadm save -u other@example.org -m INBOX <"$WORK/unfolding.eml"
same "another reader signs in" "$(sign_in other other@example.org "$RIGHT")" 200
theirs="folder=INBOX&uid=1&uidValidity=$(doveadm mailbox status -u other@example.org uidvalidity INBOX | sed 's/.*uidvalidity=//')"
ask unfolding "m/$box/letter/body?$(about_letter unfolding)" "$reader" >"$WORK/unfolding.status" &
one_of_two=$!
ask unfolding_too "m/$(field other .box)/letter/body?$theirs" "$(jar other)" >"$WORK/unfolding_too.status" &
wait "$one_of_two" "$!"
echo "     they took: $(cat "$WORK/unfolding.time") and $(cat "$WORK/unfolding_too.time")"
same "two letters that unfold in two mailboxes at once are shown as text" \
  "$(cat "$WORK/unfolding.status") $(cat "$WORK/unfolding_too.status") $(
    cat "$WORK"/unfolding{,_too}.body | grep -oE '<(nav|font|div class="text")' | sort | uniq -c | xargs)" \
  '200 200 2 <div class=text'
same "the process goes on and nothing is left of theirs" \
  "$(kill -0 "$PID" && echo on) $(pgrep -c -P "$PID" || true)" "on 0"
same "the next letter is cleaned" "$(open_letter html) $(field html .isReduced)" "200 200 false"
same "the other reader signs out" "$(change out sign-out "$(jar other)")" 204

same "opening a letter does not mark it" "$(held Bodies seen)" ""
same "the process did not keep the letters in memory" \
  "$(awk '/VmHWM/ { print ($2 < 150000) ? "small" : "large: " $2 }' "/proc/$PID/status")" small

seed '.&BCEERwQ1BEIEMA-' 1 60
letters before Счета >/dev/null
former=$(field before .next)
sleep 1.1
doveadm mailbox delete -u "$READER" Счета
doveadm mailbox create -u "$READER" Счета
same "a folder made anew is told apart" "$(letters changed Счета "$former") $(body changed)" \
  '409 {"code":"folder_changed"}'

letters renamed Счета >/dev/null
former=$(field renamed .uidValidity)
sleep 1.1
doveadm mailbox rename -u "$READER" Счета Old
doveadm mailbox create -u "$READER" Счета
printf 'Subject: fresh\r\n\r\nfresh\r\n' | doveadm save -u "$READER" -m Счета
same "a folder renamed while it is open gives way to the new one" \
  "$(letters renamed Счета) $(field renamed ".letters[0].subject, .uidValidity != $former" | paste -sd' ')" "200 fresh true"

perl -e '
  my ($home) = @ARGV;
  sub letter {
    my ($folder, $number, $text) = @_;
    open my $file, ">", "$home/Maildir/.$folder/cur/$number.M$number.stand:2," or die $!;
    print $file $text;
  }
  my $deep = "From: d\@example.org\r\nSubject: deep\r\n";
  $deep .= "Content-Type: multipart/mixed; boundary=\"b$_\"\r\n\r\n--b$_\r\n" for 1 .. 300;
  letter("Deep", 1, $deep . "Content-Type: text/plain\r\n\r\nbottom\r\n");
  letter("Deep", 2, "From: \"a\xe9\\\" b\" <c\@\r\nTo: undisclosed-recipients:;\r\nSubject: caf\xe9 \\ \"q\"\r\n" .
    "Content-Type: message/rfc822\r\n\r\nContent-Type: multipart/mixed\r\n\r\n");
  letter("Deep", 3, "");
  my $wide = "From: w\@example.org\r\nSubject: wide\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n";
  $wide .= "--b\r\nContent-Type: image/png; name=\"" . ("n" x 900) . "\"\r\n\r\nx\r\n" for 1 .. 5000;
  letter("Hostile", 1, $wide);
  my $rest = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: image/png\r\n\r\nx\r\n--b--\r\n";
  my $crowd = join(",\r\n ", (join(",", ("a\@b") x 20)) x 1500);
  my $novel = join("\r\n ", (join(" ", ("word") x 20)) x 1000);
  for my $number (1001 .. 1060) {
    my $plain = "From: Boris <boris\@example.org>\r\nSubject: Letter $number\r\n$rest";
    letter("Crowd", $number, $number != 1040 ? $plain :
      "From: Mallory <m\@example.org>,\r\n $crowd\r\nTo: $crowd\r\nCc: $crowd\r\nBcc: $crowd\r\nSubject: crowd\r\n$rest");
    letter("Novel", $number, $number < 1031 || $number > 1055 ? $plain :
      "From: Boris <boris\@example.org>\r\nSubject: $novel\r\n$rest");
  }
' "/var/vmail/$READER"
chown -R vmail:vmail "/var/vmail/$READER"
same "letters nested deeply or broken do not stop a page" \
  "$(letters deep Deep) $(field deep '[.letters[].subject] | join("|")')" '200 |caf� \ "q"|deep'
same "a letter with a structure too long to read is still shown" \
  "$(letters hostile Hostile) $(field hostile '.letters[0] | "\(.subject) \(.hasAttachments)"')" "200 wide false"
echo "     it took: $(cat "$WORK/hostile.time")"
same "a letter with long lists of people is shown among the others" \
  "$(letters crowd Crowd) $(field crowd '[(.letters | length), any(.letters[]; .hasAttachments), .letters[19, 20, 21].subject, .letters[20].from.address, (.letters[20].to | length)] | join("|")')" \
  "200 50|false|Letter 1041|crowd|Letter 1039|m@example.org|20"
same "the page after it opens" \
  "$(letters crowd_next Crowd "$(field crowd .next)") $(field crowd_next '"\(.letters | length) \(.letters[0] | "\(.subject) \(.hasAttachments)")"')" \
  "200 10 Letter 1010 true"
same "a page of long subjects is shown" \
  "$(letters novel Novel) $(field novel '[(.letters | length), any(.letters[]; .hasAttachments), ([.letters[] | select(.subject | length == 1000)] | length), .letters[0].subject] | join("|")')" \
  "200 50|false|25|Letter 1060"
same "the page after them opens" \
  "$(letters novel_next Novel "$(field novel .next)") $(field novel_next '.letters | length')" "200 10"
echo "     they took: $(cat "$WORK/crowd.time") and $(cat "$WORK/novel.time")"

seed .Damaged 1 60
chown root:root "/var/vmail/$READER/Maildir/.Damaged/cur/1700000040.M40.stand:2,"
chmod 0600 "/var/vmail/$READER/Maildir/.Damaged/cur/1700000040.M40.stand:2,"
same "a letter whose file cannot be read is shown among the others" \
  "$(letters damaged Damaged) $(field damaged '[(.letters | length), (.letters[19, 20, 21] | "\(.uid) \(.subject)")] | join("|")')" \
  "200 50|41 Letter 41|40 |39 Letter 39"
same "the page after it opens too" \
  "$(letters damaged_next Damaged "$(field damaged .next)") $(field damaged_next '.letters | length')" "200 10"

seed .Live 1 10
letters live Live >/dev/null
validity=$(field live .uidValidity)
since=$(field live .highestModSeq)
NEWS='[(.changed[] | "\(.uid) \(.flags | sort | join(" "))"), "-", .vanished[], "+", (.added[] | "\(.uid) \(.subject)"), .total, .reload] | join("|")'
same "a folder nothing happened in has no changes" \
  "$(changes calm Live "$since" 1:10) $(field calm "$NEWS")" "200 -|+|10|false"
doveadm flags add -u "$READER" '\Flagged' mailbox Live uid 3
doveadm expunge -u "$READER" mailbox Live uid 5
deliver Live "Letter 11"
same "a flag, a letter that went and one that came are told" \
  "$(changes live Live "$since" 1:10) $(field live "$NEWS")" "200 3 flagged seen|-|5|+|11 Letter 11|10|false"
since=$(field live .highestModSeq)
same "they are told once" "$(changes live Live "$since" 1:11) $(field live "$NEWS")" "200 -|+|10|false"
seed .Live 100 160
same "more than fifty new letters mean reading again" \
  "$(changes live Live "$since" 1:11) $(field live "$NEWS")" "200 -|+|71|true"

seed .Desk 1 8
letters desk Desk >/dev/null
validity=$(field desk .uidValidity)
same "flags are set and removed" \
  "$(act act Desk '[1, 2, 4]' '{"flags": {"add": ["flagged", "answered", "forwarded"], "remove": ["seen"]}}') $(
    held Desk FLAGGED ANSWERED KEYWORD "\$Forwarded" UNSEEN)" "204 1 2 4"
same "letters are moved, and a repeat does no harm" \
  "$(act act Desk '[3, 4]' '{"move": {"to": "Archive"}}') $(act act Desk '[3, 4]' '{"move": {"to": "Archive"}}') $(
    held Desk ALL) $(held Archive ALL)" "204 204 1 2 5 6 7 8 1 2"
same "a folder that is not there takes no letters" \
  "$(act act Desk '[5]' '{"move": {"to": "Nowhere"}}') $(body act) $(held Desk ALL)" '404 {"code":"no_folder"} 1 2 5 6 7 8'
validity=$((validity - 1))
for action in '"delete"' '{"move": {"to": "Archive"}}' '{"flags": {"add": ["seen"]}}'; do
  same "nothing is done by the numbers of a former folder" \
    "$(act act Desk '[1, 2]' "$action") $(body act) $(held Desk ALL) $(held Desk SEEN)" \
    '409 {"code":"folder_changed"} 1 2 5 6 7 8 5 7'
done
letters inbox INBOX >/dev/null
validity=$(field inbox .uidValidity)
same "deleting moves from the inbox to the trash" \
  "$(act act INBOX '[1, 2, 3]' '"delete"') $(held INBOX UID 1:4) $(held Trash ALL)" "204 4 1 2 3"
letters trash Trash >/dev/null
validity=$(field trash .uidValidity)
doveadm flags add -u "$READER" '\Deleted' mailbox Trash uid 2
same "deleting in the trash removes these letters and no others" \
  "$(act act Trash '[1]' '"delete"') $(act act Trash '[1]' '"delete"') $(held Trash ALL)" "204 204 2 3"
doveadm mailbox rename -u "$READER" Trash Bin
validity=$(field inbox .uidValidity)
same "without a trash nothing is deleted" \
  "$(act act INBOX '[4]' '"delete"') $(body act) $(held INBOX UID 1:4)" '409 {"code":"no_trash"} 4'
doveadm mailbox rename -u "$READER" Bin Trash
since=$(field inbox .highestModSeq)
same "what was done is told as a change" "$(changes acted INBOX "$since" 1:121) $(field acted '.vanished | join(" ")')" "200 1 2 3"

seed .Big 1 100000
echo "     100000 letters: $(letters cold Big) after $(cat "$WORK/cold.time")"
validity=$(field cold .uidValidity)
sleep 3
letters warm Big "$validity.50000" >/dev/null
echo "     the first page after a pause: $(cat "$WORK/warm.time")"
same "the last page of 100000 letters" "$(letters end Big) $(in_time end)" "200 in time"
same "a page in the middle of them" \
  "$(letters middle Big "$validity.50000") $(in_time middle) $(uids middle | head -n 1)" "200 in time 49999"
echo "     they took: $(cat "$WORK/end.time") and $(cat "$WORK/middle.time")"
ask folders "m/$box/folders" "$reader" >/dev/null
echo "     the folders beside it: $(cat "$WORK/folders.time")"

same "one connection is kept between requests" "$(connections)" 1
doveadm kick "$READER" >/dev/null
sleep 1
same "the mail server closed the connection" "$(connections)" 0
same "a connection the mail server closed is replaced" "$(letters kicked INBOX)" 200
same "another session does not open this mailbox" \
  "$(ask stranger "m/$box/folders" "$(jar odd)") $(body stranger)" '404 {"code":"not_found"}'
doveadm kick "$READER" >/dev/null
sleep 1
same "a second browser of the reader signs in" "$(sign_in second "$READER" "$RIGHT")" 200
second=$(jar second)
since=$SECONDS
listen first "$reader"
first_listener=$LISTENER
listen second "$second"
second_listener=$LISTENER
sleep 2
same "two sessions of a mailbox hold one watch" \
  "$(connections) $(doveadm who -1 "$READER" 2>/dev/null | grep -c "^$READER")" "1 1"
deliver INBOX "Letter of news"
same "a new letter is told within two seconds" "$(heard first '"folder":"INBOX"}' 2) $(heard second '"folder":"INBOX"}' 1)" \
  "heard heard"
before=$(wc -l <"$WORK/first.events")
doveadm flags add -u "$READER" '\Flagged' mailbox Work.Plans all
sleep 2
same "a folder nothing changed in is not told" "$(tail -n "+$((before + 1))" "$WORK/first.events" | grep -c data)" 0
doveadm flags add -u "$READER" '\Answered' mailbox Live uid 1
same "a flag in another folder is told" "$(heard first '"folder":"Live"}' 2)" heard
deliver Счета "Letter of news"
same "the name of the folder is the one of the list" "$(heard first '"folder":"Счета"}' 2)" heard
deliver 'R&D "x" \y' "Letter of news"
same "whatever letters it has" "$(heard first '"folder":"R&D \"x\" \\y"}' 2)" heard
same "an event names a mailbox and a folder, nothing else" \
  "$(sed -n 's/^data: //p' "$WORK/first.events" | jq -r --arg box "$box" 'select(.box != $box or (keys != ["box", "folder"]))' | wc -l)" 0
while [ $((SECONDS - since)) -lt 35 ]; do sleep 1; done
deliver Archive "Letter of news"
same "the stream outlives the time of a request" "$(heard first '"folder":"Archive"}' 2)" heard
same "and beats" "$([ "$(grep -c '^:' "$WORK/first.events")" -ge 2 ] && echo yes)" yes
same "one of the two signs out" "$(change out sign-out "$second")" 204
same "its stream ends, the other goes on" "$(over_within "$second_listener" 2) $(over_within "$first_listener" 1)" "over open"
same "the reader signs out" "$(change out sign-out "$reader")" 204
same "the last stream ends" "$(over_within "$first_listener" 2)" over
sleep 1
same "no connection is left after it" "$(connections)" 0
for hidden in "Letter 1" Привет "The text" Счета Archive Desk boris@ clara@ report.pdf "the rich words" evil.example; do
  same "nothing of the letters is in the journal" "$(grep -cF -- "$hidden" "$JOURNAL")" 0
done

for address in "$WRITER" "$FRIEND" "$HIDDEN"; do
  mailbox "$address" "$RIGHT"
  doveadm mailbox create -u "$address" Sent
done
postbox
same "a writer signs in and may send" \
  "$(sign_in writer "$WRITER" "$RIGHT") $(field writer .canSend)" "200 true"
writer=$(jar writer)
own=$(field writer .box)
letter=$(to_send "$FRIEND" "{\"bcc\": [{\"address\": \"$HIDDEN\"}]}")
same "a letter is sent" "$(send sent "$letter") $(body sent)" '200 {"state":"sent"}'
echo "     it took: $(cat "$WORK/sent.time")"
same "it reaches the one it names and the one it hides" "$(arrived "$FRIEND" 1) $(arrived "$HIDDEN" 1)" "1 1"
same "the hidden one is named in the copy alone" \
  "$(grep -rilE --exclude="dovecot*" "^bcc:.*$HIDDEN" /var/vmail | xargs -n 1 dirname | xargs -n 1 dirname | sort -u)" \
  "/var/vmail/$WRITER/Maildir/.Sent"
same "the copy is read already" "$(doveadm search -u "$WRITER" mailbox Sent seen | wc -l)" 1
same "the friend signs in" "$(sign_in friend "$FRIEND" "$RIGHT")" 200
reader=$(jar friend)
box=$(field friend .box)
same "the letter is read as it was written" \
  "$(letters came INBOX) $(field came '.letters[0] | "\(.subject)|\(.from.address)|\(.to[0].name)|\(.start)"')" \
  "200 Тема на кириллице|$WRITER|Друг, \"близкий\"|Первая строка .вторая строка"
original="folder=INBOX&uidValidity=$(field came .uidValidity)&uid=$(field came '.letters[0].uid')"
same "its words are there to be quoted" \
  "$(ask quote "m/$box/letter/text?$original" "$reader") $(field quote '.text | split("\n") | join("|")')" \
  "200 Первая строка|.вторая строка"

stop
start
same "a repeat after a restart sends nothing" \
  "$(send again "$letter") $(body again) $(sleep 2; arrived "$FRIEND" 1)" '200 {"state":"sent"} 1'
same "a recipient that is not there is named and nobody gets the letter" \
  "$(send nobody "$(to_send "$FRIEND" '{"cc": [{"address": "nobody@example.org"}]}')") $(body nobody) $(sleep 2; arrived "$FRIEND" 1)" \
  '422 {"code":"recipients_refused","recipients":["nobody@example.org"]} 1'

answers=$(jq -cn --argjson came "$(body came)" \
  '{ answers: { kind: "reply", folder: "INBOX", uidValidity: $came.uidValidity, uid: $came.letters[0].uid } }')
former_writer=$writer
former_own=$own
writer=$reader
own=$box
same "the friend answers" "$(send answer "$(to_send "$WRITER" "$answers")") $(body answer)" '200 {"state":"sent"}'
writer=$former_writer
own=$former_own
same "the answer arrives" "$(arrived "$WRITER" 1)" 1
first=$(grep -rhi --exclude="dovecot*" '^message-id:' "/var/vmail/$WRITER/Maildir/.Sent/" | sed 's/^[^<]*//; s/\r$//')
same "it belongs to the letter it answers" \
  "$(grep -rlF --exclude="dovecot*" "In-Reply-To: $first" "/var/vmail/$WRITER/Maildir" | wc -l)" 1
same "the answered letter is marked" "$(doveadm search -u "$FRIEND" mailbox INBOX answered | wc -l)" 1

postfix stop 2>/dev/null
letter=$(to_send "$FRIEND")
same "a mail server that takes no letters is told apart" "$(send away "$letter") $(body away)" "503 $AWAY"
postfix start 2>/dev/null
same "the same letter goes when it is back" \
  "$(send back "$letter") $(body back) $(arrived "$FRIEND" 2)" '200 {"state":"sent"} 2'

stop
start
head -c 35000000 /dev/urandom >"$WORK/whole"
printf 'a,b\r\n1,2\r\n' >"$WORK/small"
since=$SECONDS
whole=$(upload "Смета за год.bin" "$WORK/whole" application/octet-stream)
small=$(upload ../small.csv "$WORK/small" text/csv)
echo "     the files were taken in: $((SECONDS - since)) s, VmHWM $(peak) kB"
letter=$(to_send "$FRIEND" "$(with_files "$small")")
same "a letter goes with a small file" "$(settled file "$letter") $(arrived "$FRIEND" 3)" "sent 3"
letter=$(to_send "$FRIEND" "$(with_files "$whole")")
since=$SECONDS
same "a letter goes with a file of 35000000 bytes" "$(settled whole "$letter")" sent
echo "     it took: $((SECONDS - since)) s, VmHWM $(peak) kB"
same "it arrives" "$(arrived "$FRIEND" 4)" 4
letters came INBOX >/dev/null
original="folder=INBOX&uidValidity=$(field came .uidValidity)&uid=$(field came '.letters[0].uid')"
same "its file has its name and type" \
  "$(ask big_letter "m/$box/letter?$original" "$reader") $(field big_letter '.attachments[0] | "\(.part) \(.name) \(.type)"')" \
  "200 2 Смета за год.bin application/octet-stream"
same "the file is the same byte for byte" "$(same_file came 2 "$WORK/whole")" whole
same "its copy holds the file too" \
  "$(find "/var/vmail/$WRITER/Maildir/.Sent" -type f -size +45000k | wc -l)" 1

since=$SECONDS
letter=$(to_send "$WRITER" "$(passed_on came 2)")
former_writer=$writer
former_own=$own
writer=$reader
own=$box
same "the friend passes the file on" "$(settled passed "$letter") $(arrived "$WRITER" 2)" "sent 2"
echo "     it took: $((SECONDS - since)) s, VmHWM $(peak) kB"
same "a file that is not in the letter is told" \
  "$(send gone "$(to_send "$WRITER" "$(passed_on came 9)")") $(body gone)" '409 {"code":"original_gone"}'
reader=$former_writer
box=$former_own
letters passed_on INBOX >/dev/null
same "the file that was passed on is the same" "$(same_file passed_on 2 "$WORK/whole")" whole
reader=$writer
box=$own
writer=$former_writer
own=$former_own
same "the letter that was passed on is marked" \
  "$(doveadm search -u "$FRIEND" mailbox INBOX keyword "\$Forwarded" | wc -l)" 1
echo "     after all of it: VmHWM $(peak) kB"
same "the process keeps neither files nor letters in memory" \
  "$([ "$(peak)" -le 98304 ] && echo small || echo "large: $(peak)")" small

head -c 1000000 "$WORK/whole" >"$WORK/part"
declare_file cut cut.bin application/octet-stream 1000000 >/dev/null
number=$(field cut .upload)
head -c "$PIECE" "$WORK/part" >"$WORK/first"
tail -c +$((PIECE + 1)) "$WORK/part" >"$WORK/rest"
piece broken "$number" 0 "$WORK/first" --limit-rate 100k --max-time 1 >/dev/null || true
: >"$WORK/none"
same "a piece that broke off is not counted" "$(piece cut "$number" 0 "$WORK/none") $(field cut .received)" "200 0"
same "the file goes on from there" \
  "$(piece cut "$number" 0 "$WORK/first") $(field cut .received) $(piece cut "$number" "$PIECE" "$WORK/rest") $(field cut .received)" \
  "200 $PIECE 200 1000000"
letter=$(to_send "$FRIEND" "$(with_files "$number")")
same "it arrives whole" \
  "$(settled cut "$letter") $(arrived "$FRIEND" 5) $(letters came INBOX) $(same_file came 2 "$WORK/part")" "sent 5 200 whole"

same "a file over the limit is refused" \
  "$(declare_file large a.bin a/b 35000001) $(body large)" '413 {"code":"letter_too_large"}'
whole=$(upload whole.bin "$WORK/whole" application/octet-stream)
printf x >"$WORK/one"
one_more=$(upload one.bin "$WORK/one" application/octet-stream)
same "and so is one byte more in two files" \
  "$(settled large "$(to_send "$FRIEND" "$(with_files "$whole" "$one_more")")")" letter_too_large
mapfile -t many < <(for _ in $(seq 21); do to_send "$FRIEND" | jq -r .number; done)
same "a letter has twenty files at most" \
  "$(settled many "$(to_send "$FRIEND" "$(with_files "${many[@]}")")")" letter_too_large
same "a mailbox has only so much room" \
  "$(declare_file more a.bin a/b 35000000) $(body more)" '507 {"code":"no_room"}'

letter=$(to_send "$FRIEND" "$(with_files "$one_more")")
same "a letter with a file is sent" "$(settled one "$letter") $(arrived "$FRIEND" 6)" "sent 6"
lose_letters
small=$(upload small.csv "$WORK/small" text/csv)
lost=$(to_send "$FRIEND" "$(with_files "$small")")
same "a letter whose answer is lost is in doubt" "$(settled lost "$lost")" unknown
kill "$RELAY"
wait "$RELAY" || true
relay
same "the writer signs out and in again" \
  "$(change out sign-out "$writer") $(sign_in writer "$WRITER" "$RIGHT")" "204 200"
writer=$(jar writer)
own=$(field writer .box)
same "both are known without their files" \
  "$(settled one "$letter") $(settled lost "$lost") $(sleep 2; arrived "$FRIEND" 6)" "sent unknown 6"
same "a letter not known asks for its files" \
  "$(send gone "$(to_send "$FRIEND" "$(with_files "$small")")") $(body gone)" '410 {"code":"upload_gone"}'
same "the room of the former session is free" \
  "$(declare_file first a.bin a/b 35000000) $(declare_file second a.bin a/b 35000000)" "200 200"

stop
mount -t tmpfs -o "size=100m,uid=$(id -u keel-webmail),gid=$(id -g keel-webmail)" tmpfs "$STATE/uploads"
start
same "a disk without room takes no file" "$(declare_file full a.bin a/b 1) $(body full)" '507 {"code":"no_room"}'
stop
umount "$STATE/uploads"
sed '/^smtp_socket:/d' "$CONFIG" >/etc/keel-webmail-reading.yaml
CONFIG=/etc/keel-webmail-reading.yaml start
same "without a socket for letters the client only reads" \
  "$(ask me me "$writer") $(field me .canSend) $(send refused "$letter") $(body refused)" \
  '200 false 409 {"code":"no_sending"}'
stop
start
small=$(upload small.csv "$WORK/small" text/csv)
upload one.bin "$WORK/one" application/octet-stream >/dev/null
same "two files without a name wait for their letter" "$(files_left)" 2
same "a letter takes its file with it" \
  "$(settled last "$(to_send "$FRIEND" "$(with_files "$small")")") $(files_left)" "sent 1"
same "the writers sign out" "$(change out sign-out "$writer") $(change out sign-out "$reader")" "204 204"
same "no letter and no file is left on the disk" "$(files_left)" 0
for hidden in "$HIDDEN" nobody@ кириллице "вторая строка" Смета small.csv; do
  same "nothing of the letters that were sent is in the journal" "$(grep -cF -- "$hidden" "$JOURNAL")" 0
done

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
listen last "$(jar odd)"
sleep 1
ended=0
since=$SECONDS
stop || ended=$?
same "the program ends when it is told to" "$ended" 0
same "an open stream does not hold it" "$([ $((SECONDS - since)) -le 2 ] && echo yes) $(over_within "$LISTENER" 1)" "yes over"
exit "$broken"
