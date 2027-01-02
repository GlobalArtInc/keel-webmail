# The process `webmail`

`keel-webmail serve --config <file>` answers HTTP on a unix socket and reaches the mail server over
two others, one to read and one to send. It needs no network: every socket is a file, and the process is meant to run without
any other address family. It starts itself once more for each letter of HTML, see
[Cleaning in a process apart](#cleaning-in-a-process-apart); whoever builds the crate `keel-webmail` in
has to offer that command too.

## Settings

A YAML file, `/etc/keel-webmail/config.yaml` by default. An unknown, missing or wrong setting stops
the start, and the message names it.

| Setting | Default | Meaning |
|---|---|---|
| `socket` | required | The HTTP socket the client listens on, mode `0660`. Its directory must exist. |
| `imap_socket` | required | The unix socket of the IMAP server. |
| `smtp_socket` | none | The unix socket of the mail server that takes letters, see [Sending](#sending). Without it the client only reads. |
| `state_dir` | required | Sessions, known browsers, the numbers of sent letters, and the files and letters on their way, `0700`. One process at a time works with it. Files need room, see [Files of a letter](#files-of-a-letter). |
| `base_path` | `/` | The path the client lives under, such as `/webmail`. |
| `limits.failures_per_address` | `20` | Failed sign-ins in ten minutes from one address before it has to wait. |
| `limits.failures_per_mailbox` | `10` | The same for one mailbox. |
| `limits.mail_connections` | `60` | Connections to the mail server at one time, at least 2. A quarter is for sign-ins, the rest for sessions. |
| `limits.http_connections` | `512` | Connections to the socket at one time. Further ones wait. |
| `limits.recheck_seconds` | `30` | How long a password that fitted is not asked about again. |
| `log.level` | `info` | `error`, `warn`, `info` or `debug`. |
| `log.format` | `json` | `json` or `text`, to standard error. |

## The server in front

Whoever passes the requests to the socket ends TLS, and is trusted for two headers. It must set them
itself and never pass on what the browser sent in their place:

- `X-Real-IP` is the address of the person. Failed sign-ins are counted by it.
- `Host` is the name of the page, with the port when it is not 443.

A request without exactly one of each is refused. Access to the socket is access to these headers, so
only the group of the server in front may open it. With `base_path` the path is passed on unchanged.

The headers of a request have 15 seconds to arrive. A connection that is kept open without a request
is closed after the same time. The answer to a request begins within 30 seconds, or it is `too_slow`.
A connection that takes nothing of its answer for a minute is closed, so a reader that stopped does not
keep one of the places of `http_connections`.

## The page

The program shows the client itself; the server in front only passes the bytes. Like every other request,
these need one `Host` and one `X-Real-IP`.

| `GET` or `HEAD` | Answer |
|---|---|
| `<base_path>` | `307` to `<base_path>/`; not there when `base_path` is `/` |
| `<base_path>/` | `index.html` |
| `<base_path>/<file>` | a file of the built client |
| anything else | `404 not_found`: the client has no addresses of its own |

- A file comes packed with brotli when the browser takes `br` and the file has a packed twin. The twins
  have no address themselves.
- `Cache-Control` is `public, max-age=31536000, immutable` for a file with the hash of the build in its
  name, such as `main-4GOZ7ABC.js`, and `no-store` for everything else.
- The policy is that of the API. The page cannot be framed, only `letter/body` can.

The files lie in `crates/webmail/page` and are built into the program. In `main` that directory is empty:
the crate builds without the page, `has_page()` is `false`, an `error` in the journal says so at the
start, and only the API answers. A commit with a release tag holds the page.

**With a page of your own.** `pnpm build` and `pnpm page` in `frontend/` put the built client there, with
the licence of its fonts and the packed twins, and the next `cargo build` takes it in.
`hack/smoke.sh <binary>` checks that a program shows it.

**Release.** Before it, run `pnpm words` in `frontend/` and merge what changed into `main`, see "Words" in
[client.md](client.md). The version is the same in `Cargo.toml` and in `frontend/package.json`. The workflow
`release` is started by hand on `main` and refuses when the tag `v<version>` exists or the CI of the commit
is not green. It builds the page with the words of that commit, checks a program built with it, puts
the page into a commit on top of `main` and pushes the tag `v<version>` on that commit. Nothing is pushed
to `main`.

## The mail server

It has to accept `LOGIN` over the unix socket without TLS. Dovecot does, since it holds a connection
without an address for a safe one.

Dovecot also slows down an address that failed before, by up to 15 seconds. Everyone behind the unix
socket is one address to it, so one person who guesses would slow down the sign-in of all. The client
counts the failures of each person itself, and Dovecot has to leave it at that:

```
service anvil {
  unix_listener anvil-auth-penalty {
    mode = 0
  }
}
```

This holds for every other port of that Dovecot too. What is left there is its fixed delay of 2
seconds for each failure.

Dovecot allows 10 connections of one mailbox from one address by default, and everyone behind the unix
socket is one address. Set `mail_max_userip_connections` of the protocol `imap` to 50.

When Dovecot cannot read the file of one letter it ends the connection, and a page with that letter
would never open. Set `imap_fetch_failure = no-after` of the protocol `imap`: it then sends the other
letters and says that one failed.

Dovecot should ask only about its mailboxes. Debian includes `auth-system.conf.ext`, so PAM is asked
first about every address. That slows each sign-in by one to two seconds and takes a refused one past
the 3 seconds that hide its reason.

## API

Everything is under `<base_path>/api/`. The types are in [`contracts/`](../contracts).

| Request | Body | Answer |
|---|---|---|
| `POST sign-in` | `SignIn` | `200` with `Me`, and the cookies |
| `POST sign-out` | none | `204` |
| `POST sign-out-everywhere` | none | `204`; asks the mail server about the password first, then every session of the mailbox is over and only this browser stays known |
| `GET me` | none | `200` with `Me`; asks the mail server whether the password still fits, at most once in `recheck_seconds` |
| `GET m/{box}/folders` | none | `200` with `Folders` |
| `GET m/{box}/letters?folder=&before=` | none | `200` with `Letters`, 50 at most |
| `GET m/{box}/letters/changes?folder=&uidValidity=&since=&from=&to=` | none | `200` with `Changes` |
| `POST m/{box}/letters/act` | `Act` | `204` |
| `GET m/{box}/letter?folder=&uidValidity=&uid=` | none | `200` with `Contents` |
| `GET m/{box}/letter/body?folder=&uidValidity=&uid=` | none | `200` with a page of HTML for a frame |
| `GET m/{box}/letter/part?folder=&uidValidity=&uid=&part=` | none | `200` with the bytes of one part |
| `GET m/{box}/letter/raw?folder=&uidValidity=&uid=` | none | `200` with the whole letter as it was sent |
| `GET m/{box}/letter/text?folder=&uidValidity=&uid=` | none | `200` with `Quote`: the text to quote, of HTML only the words, at most 64 KiB; `isCut` says that there was more |
| `POST m/{box}/send` | `Send`, up to 512 KiB | `200` with `Sent`, see [Sending](#sending) |
| `POST m/{box}/uploads` | `NewUpload` | `200` with `Upload`, see [Files of a letter](#files-of-a-letter) |
| `POST m/{box}/uploads/{upload}?from=` | bytes, up to 512 KiB | `200` with `Upload`: `received` bytes are there |
| `POST m/{box}/uploads/{upload}/remove` | none | `204`, also when it is gone already |
| `GET events` | none | `200` with a stream of `Event` |

Every failure is a `Failure` with a `code`.

- `sign_in_failed`: one answer to a wrong password, an unknown or suspended mailbox and a malformed
  login alike, and never sooner than 3 seconds after the attempt began.
- `too_many_attempts`: comes with `retryAfter` in seconds.
- `mail_unavailable`: the mail server did not answer, or answered with something other than a verdict
  on the password. It counts as no failed attempt and ends no session.
- `too_slow`: the request took longer than 30 seconds.
- `no_folder`: there is no such folder, or it cannot be opened.
- `no_trash`: there is no folder for deleted letters, so nothing was deleted.
- `folder_changed`: `before` or `uidValidity` belongs to a folder that was made anew since. Start from
  its end again.
- `too_many_streams`: the session listens to 5 streams already, or the program serves as many as it may:
  256, or half of `http_connections` when that is less. For `letter/part` and `letter/raw`: 16 downloads
  of the session or 48 of the mailbox are open, and none of them ended within 20 seconds. For a piece of
  an upload: 2 of the session or 16 of the program are being read, and none of them ended within 5 seconds.
- `no_sending`: there is no `smtp_socket`. `canSend` of `Me` says so beforehand.
- `recipients_refused`: `recipients` names the addresses that are none or that the mail server refused
  for good, at most 10 of the latter. Nobody got the letter.
- `letter_refused`: the mail server refused the letter or its sender for good.
- `letter_too_large`: the letter is larger than the mail server takes, or the request than 512 KiB, or
  its files are more than 20 or more than 35 000 000 bytes.
- `try_later`: the mail server refused for now, a limit of letters in an hour for example, or too many
  letters wait already or are being read from browsers.
- `upload_gone`: there is no such upload in this session, or there is no more. Send the file again.
- `no_room`: there is no room for another file or for the letter.
- `original_gone`: the letter whose files are passed on, or one of them, is not there.
- `signed_out`: there is no session, or there is no more. The cookie is removed only when the browser
  brought exactly one and its session is dead.

A request that changes something needs `Origin` equal to `https://<Host>` and the header
`X-Keel-Mail: 1`.

A login without `@` is completed when the name of the page is `webmail.<domain>`. On any other name
the whole address is needed.

## Folders and letters

`{box}` is the random number of the mailbox in this session, as `Me` gives it in `box`. Any other number
is `not_found`.

`folder` in `Folders` is the whole name, and the one to ask for letters with. `name` is its last part
and `parent` the whole name of the folder above. A folder with `canOpen: false` only holds others, and
has no counts. A name is up to 1000 bytes of UTF-8 without NUL, CR and LF.

A page of letters goes from the newest to the oldest. `next` is passed back as `before` to get the page
after it, and is `null` on the last one. It names a letter, not a position, so letters that arrive or
go in between neither repeat nor hide another one. `highestModSeq` is a string, since it may not fit
the numbers of a browser. It is never ahead of the letters beside it.

`changes` tells what happened to a page since it was read. `since` is the `highestModSeq` of the last
answer, `from` and `to` the smallest and the largest `uid` the browser shows; an empty folder is asked
about without them. `changed` and `vanished` are about the letters between them, `added` are the whole
letters after `to`, the newest first. `reload: true` comes with empty lists and means that the folder
has to be read again: the mail server keeps no numbers of changes, over 50 letters are new, or over
1000 changed or went. An answer may tell something the browser knows already, and never leaves out a
change.

`act` does one thing to up to 500 letters of a folder: sets and removes flags, moves them, or deletes
them. Deleting moves to the folder with the role `trash`, and in that folder it removes the letters for
good. Nothing is done when `uidValidity` is not that of the folder, and letters that are gone already
are passed over, so the same request may be sent again. When it breaks off in the middle, a part of the
letters may be done: ask for the changes and repeat.

`subject`, `name` and `address` are text of up to 1000 characters. `subject` and `name` are decoded
from RFC 2047, and what cannot be decoded is shown as U+FFFD. `address` is never decoded: an encoded
word in it is shown as it came. Marks that turn the direction of text are left out everywhere, and
invisible ones out of `address` too. `to` names 20 people at most. `start` is up to 200 characters of the
first 1024 bytes of the text, and of HTML only the words. All of them are words of a stranger: text,
never markup.

An answer of the mail server over 512 KiB, or 2 MiB for the list of folders and for the news of the
open one, and one that is not understood break the connection. A page is then read once more by parts whose length is bounded in
advance: of `From`, `To` and `Subject` only the first 8 KiB of each. The same happens when the mail
server could not read one of the letters. On that page `start` is empty and `hasAttachments` is `false`, a cut field is
shown as far as it goes, and an address that the cut may have shortened is left out. A letter without
readable headers stays in the list with an empty name and subject, so a hostile letter hides neither
the others nor the next page.

## An open letter

`uidValidity` is that of the page the letter was listed on. When it is no longer that of the folder the
answer is `folder_changed`; a letter or a part that is not there is `not_found`. Opening a letter does
not mark it as read.

`Contents` names up to 500 people in each of `to`, `cc` and `replyTo`, from the first 32 KiB of each
field; `hasMorePeople` says that there were more. `attachments` are the parts that are not on the page of
the letter: neither its text, nor another form of that text, nor a picture the text shows. At most 1000
are listed. `part` is the number to ask `letter/part` with, and `size` is counted from the encoded size.
`name` is the last part of the path that was sent, at most 150 characters and an ending, without control
marks, the marks that turn the direction of text and the invisible ones.

### The page of the letter

The HTML of a stranger is cleaned on the server and shown in a frame that runs nothing. A script would
have to pass three refusals that do not lean on each other: the cleaning, `default-src 'none'` of the
policy of the page, and its `sandbox` without `allow-scripts`.

- **Cleaning** keeps a list of tags and attributes and drops everything else. There are no scripts,
  styles of a page, forms, frames, drawings, media, `id` and `class`. In `style` only color, font,
  alignment, margins, borders and width are kept, as plain words, numbers and colors: no function but
  a color, no negative length, no unit of the window. A background is a color and never a picture, in
  `bgcolor` as well. The height of `html` and `body` cannot be set, since the client measures the page.
- **Links** lead to `http`, `https` and `mailto` only, and open apart without a referrer. When the text
  of a link looks like an address and the link leads to another host, the real one stands next to it,
  its end when it is long. The text is what a person sees, together with what touches it on the same
  line, so an address split into two links is one address. Words that stand instead of a picture count;
  marks without a width do not, and neither does text that is smaller than the text around it. A name
  of a host with letters outside of ASCII is always told, as `xn--`, since it may look like another.
  Of `mailto` every recipient is compared: the ones before the `?` are shown first, and a long list
  ends with the number of the rest. This is a help and no guarantee: text in the color of its
  background is read as if it were seen, and an address drawn by the place of its parts is not.
- **Pictures** come only from the letter itself (`cid:`), through `letter/part`. Those from the internet
  are left out, and `hasRemotePictures` says so. A part of another type than the pictures below stays
  among the attachments, though the text refers to it.
- **Limits**: 3 MiB of the encoded part and 1 MiB of text. What a letter of that size unfolds into is
  bounded by the process it is cleaned in, see below.
- A letter that was not cleaned is shown as its text without markup, and `isReduced` says so. It is
  also `true`, with an empty page, when the structure of the letter cannot be read.
- The cleaning ends with the cleaner: the addresses next to links are added before its last pass, so
  nothing is added to what it let through.

A text without HTML is shown as it is, with its `http` and `https` addresses as links.

This is the only answer that may be framed, by the same origin. Every other one, a failure of this
address included, says `frame-ancestors 'none'` and `X-Frame-Options: DENY`.

### Cleaning in a process apart

A short text can unfold into millions of nodes, and only the parser itself knows which one does. So the
letter is not judged before it is cleaned: the service starts a child for it, and the limits are those
of the system. The child sets them on itself before it reads anything, and ends without an answer when
it cannot:

| Limit | Value | Beyond it |
|---|---|---|
| Memory (`RLIMIT_DATA`, Linux) | 64 MiB | the child ends itself |
| Time of the processor (`RLIMIT_CPU`) | 1 second | the kernel ends it |
| Dumps (`RLIMIT_CORE`, `PR_SET_DUMPABLE`) | none | a letter never gets to the disk that way |
| Time by the clock | 2 seconds | the service ends it |
| The answer | 4 MiB | the service ends it |

On Linux it also names itself to the kernel as the first to end when memory runs out
(`oom_score_adj` 1000). Elsewhere the client works without the limit of memory and is meant for
development only.

The child has an empty environment and `/` as its directory, and inherits the rest: the namespaces, the
filters of system calls and the lack of a network. It reads one line of JSON, the pictures of the letter
by their `Content-ID`, and then the HTML; it answers with one line of JSON, `has_remote_pictures` and
`pictures`, and then the clean HTML. The answer counts only when it is whole and the child ended with
the code 0. Anything else is the text of the letter, and a line in the journal with the way the child
ended and nothing of the letter.

**Turns.** Two children run at one time and one for each mailbox, so a mailbox full of hostile letters
does not hold up the others. A letter waits 2 seconds for its turn and is shown as text after that. A
turn is over when the child is dead and not when the request is: whoever breaks requests off starts no
third one.

When the service starts it cleans a letter of its own. If that fails, an `error` in the journal says so,
the service runs, and every letter is shown as text.

**In another program.** `run(Config, Cleaner)` takes the program to start and its arguments. The program
has to call `clean_letter()` for them before it does anything else, above all before it starts a
runtime, a log or threads, and end with the code it returns:

```rust
let cleaner = Cleaner {
    program: "/proc/self/exe".into(),
    args: vec!["clean-letter".into()],
};
```

`/proc/self/exe` is the program that runs, also after its file was replaced by a newer one. The path has
to be absolute.

**In a unit of systemd.** Two children take up to 128 MiB besides the service, and `TasksMax` needs room
for them. With `MemoryMax` the unit needs `OOMPolicy=continue`: by default systemd stops the whole
service when the kernel ends any process of it, and a hostile letter would do just that.

### Files

`letter/part` and `letter/raw` are always downloads: `Content-Disposition: attachment`,
`application/octet-stream`, `nosniff` and a policy with `sandbox`, so no bytes of a stranger open as a
page of this origin. With `picture=true` a part is answered with the type of a picture, when its first
bytes are those of PNG, JPEG, GIF, WebP or AVIF, and is `not_found` otherwise. SVG is none of them.

A part is read from the mail server and passed on in pieces of 256 KiB, and the next piece is asked for
when the browser took the last one. A download therefore holds well under 1 MiB of memory and its length
needs no limit: it is never longer than the letter the mail server took in. Their number has one, see
`too_many_streams`. Between pieces a download holds no connection to the mail server, and it ends with
the session. When it breaks off, so does the
connection: a cut file is never told to be whole. The 30 seconds for an answer are counted until its
first bytes, then for each piece anew.

## Sending

`send` hands a letter to the mail server and puts a copy into the folder with the role `sent`. Whoever
writes it picks a `number` for it, 16 random bytes in base64url, and repeats the same request with the
same number until the outcome is known. A letter is never sent twice for one number.

| `state` | Meaning |
|---|---|
| `sending` | It is not over after 20 seconds. Ask again with the same request. |
| `sent` | The mail server took the letter and the copy is in its folder. |
| `sent_without_copy` | It took the letter, and there is no copy: no folder, no room, or no answer in a minute. |
| `unknown` | The connection or the program broke off after the end of the letter and before the answer. |

`recipients_refused`, `letter_refused`, `letter_too_large`, `upload_gone`, `original_gone`, `no_room` and
`mail_unavailable` mean that the letter did not go, and so does `try_later`, unless an earlier request with the same number is still
without an outcome, see the limits below. Such a failure is not remembered, so the letter may be corrected
and sent with the same number. Any other failure says nothing about it: after `signed_out`, for example,
sign in again and repeat the request. `unknown` stays `unknown`:
the client never sends such a letter again by itself, and a person who decides to do so needs a new
number. A request that is broken off does not stop the letter.

- **On the disk.** `sent/<SHA-256 of the mailbox and the number>` holds for 24 hours what became of a
  letter: the SHA-256 of the address and one word, no recipients and no text. The word is written before
  the end of the letter is told to the mail server; when it cannot be written, the letter does not go.
  A word that cannot be read back counts as `unknown` for as long.
  The letter itself is a file without a name in `letters/`, gone with the process.
- **The sender** is always the address of the mailbox, in the envelope and in `From`, without a name. The
  mail server has the last word: it signs the mailbox in with its password and has to refuse the
  addresses that are not its own.
- **Recipients**: at most 100 in `to`, `cc` and `bcc` together, each named to the mail server once. When
  it refuses one of them, nobody gets the letter. The domain may have letters outside of ASCII, the part
  before the `@` may not. `bcc` is not in the letter, only in the copy.
- **An answer** (`answers` with `reply`) gets `In-Reply-To` and `References` from the letter it names, and
  goes without them when that letter is gone. When the mail server says nothing about it for 30 seconds, the
  letter does not go and the answer is `mail_unavailable`. After the copy the letter is flagged as answered, or as
  forwarded, if that can be done.
- **Limits**: 1000 characters of the subject and of a name. 4 letters are handed over at one time and one
  of each mailbox; with those that wait there are up to 32, and 8 of a mailbox. 16 requests are read at
  one time and 2 of each session; a further one waits for 5 seconds and is `try_later`. That answer is
  given before its number is known, so it says nothing about an earlier request with the same number.

### Files of a letter

A file is uploaded before the letter is sent. `uploads` with its name, type and size gives it a number, and
its bytes follow in pieces of up to 512 KiB, each with the place it starts at in `from`.

- A piece counts when `from` is the number of bytes that are there. Any other one is passed over, and
  `received` tells where to go on; so does a piece without bytes. A piece that broke off did not count. One
  that goes beyond the size is `bad_request`.
- `uploads` of `Send` names up to 20 whole files; one that is not whole is `bad_request`. A letter that
  went takes them with it. After any failure, and after `unknown`, they stay for the next try.
- A number is good only in the session it was given to. An upload is gone 6 hours after it was last asked
  for, when its session ends, and when the program does. The room of one whose time or session ran out
  by itself is free within 10 minutes.
- The bytes lie in `uploads/` in files without a name, so nothing is left of them after the program. The
  name is kept in memory, cleaned as the names of downloads are. A type that is not two plain words, and
  `message/*` and `multipart/*`, become `application/octet-stream`.
- **Passing on** (`answers` with `forward`): `parts` names files of that letter as `Contents` does. They
  are read from the mail server when the letter is sent, and count together with the uploads, by their
  real bytes. A text keeps the charset it came with, if that is one word of letters, digits, `-` and `_`;
  `us-ascii` is left out, since it is the default.
- **Limits**: 20 files and 35 000 000 bytes in a letter, which grow to 47.9 MB in it, so the mail server has
  to take letters of 50 MB. 40 files and 70 000 000 bytes of a mailbox, 1 000 000 000 of the program, and
  500 000 000 have to stay free on the disk after them; the size that was told counts from the beginning.
  What stays free is for the letters themselves: 4 at a time, with the files they pass on.
  The program holds 1024 uploads at most, empty ones too, and a further one is `no_room`. Each of them is an
  open file, so the service needs a limit of open files well above that (`LimitNOFILE` of systemd).
- **Memory**: neither a file nor a letter is held in memory. What is read from browsers at one time is 16
  letters and 16 pieces of 512 KiB, and a letter on its way takes buffers of up to 256 KiB.

When the program is told to stop, it waits up to 15 seconds for the letters on their way, after the up to
10 seconds for the requests.

The mail server has to offer a service of its own on `smtp_socket`, which

- takes `AUTH PLAIN` without TLS, since nothing but the client may open the socket, and refuses whoever
  did not sign in;
- names `SIZE`, and refuses an unknown recipient of its own domains with `5xx` at once;
- holds an address to its mailbox (`reject_authenticated_sender_login_mismatch` of Postfix), with the code
  `5.7.1`.

For Postfix it is a service `smtpd` of the type `unix`; see `hack/stand/Dockerfile`. When the mail server
refuses a password there, it is asked about once more over IMAP: every session of the mailbox ends when
it is refused there too, and otherwise the answer is `mail_unavailable` with an `error` in the journal.

## Events

`events` is a stream of server-sent events without names and ids. An event with a `folder` says that
something happened in it, and nothing about what: ask `changes` for the folder that is open, and
`folders` for the counts. Events of one folder are put together, at most one in a second.

`poll: true` says that nobody watches the mailbox for now. Ask by yourself, once a minute for example,
until an event with a `folder` comes: it is sent as soon as the mailbox is watched again. Then ask once
more, since what happened in between was not told.

Open the stream first and read the folders after that, so nothing falls in between. When it ends, open
it again, and do the same. An answer `signed_out` means the session is over.

The password of the session that listens is asked about as `GET me` does it, before the stream begins
and every 5 minutes while it is open. When it no longer fits, every session of the mailbox ends and the
stream with them; when the mail server is away, the answer is `mail_unavailable` and an open stream ends.

Listening does not prolong a session. The stream ends when the session is signed out or ended, and
within 25 seconds after its time is over. Every 25 seconds a comment is sent, so the server in front
must not close a silent answer sooner than that, and must not hold back or compress the stream; for
nginx the header `X-Accel-Buffering: no` is set.

## Connections

A connection keeps the folder it read last open, so the next page of it costs a few milliseconds even
among 100 000 letters. Opening a folder anew is slower in a Maildir: to read the first text Dovecot
looks through the whole directory, which took 0.5 to 1 second for 100 000 letters in CI. The same
happens once after the directory changed.

A session has up to two connections to the mail server, and all sessions of a mailbox together up to
eight; a check of the password is not counted among them. They are used again. One is closed after a
minute of rest, when its session is signed out, when every session of the mailbox ends, and when the
mail server refuses the password. When `mail_connections` are taken, the one that rests longest is
closed for the newcomer; without one, the request waits for 5 seconds and is `mail_unavailable`. The
same goes for the eight of a mailbox, among its own connections.

While somebody listens to `events`, one more connection watches the mailbox, however many sessions and
pages there are. It goes a minute after the last of them, or at once when the last one signs out. Dovecot
tells it about all personal folders (`NOTIFY`); a mail server without that is watched in the inbox only.
It is renewed every 5 minutes, and what happened meanwhile is told after it. When the mail server is
away, it is tried again after a second, then ever less often, up to once a minute. Watches take the
connections that requests leave: when `mail_connections` are taken, the connections at rest are closed
first, then the oldest watch, and its listeners are told to ask by themselves.

Dovecot does not close the connections of a mailbox when its password changes or it is suspended. `GET
me` is content with a connection that still answers, so no connection is used for longer than 5
minutes: after that the password is asked about again, however busy the session is. Whoever needs it at
once runs `doveadm kick` for the mailbox.

## Sessions

Signing in is `LOGIN` on the mail server. The password is needed again for every connection, so the
session keeps it, sealed with ChaCha20-Poly1305 in `sessions/<SHA-256 of the id>`. The key is derived
from 32 random bytes that exist only in the cookie. A copy of the disk without the cookie opens
nothing, and neither does the cookie without the file. Open beside the sealed part are the SHA-256 of
the address, to end all sessions of a mailbox, and the time the session is over.

- The cookie is `__Host-keel_mail` with `Path=/`, under a `base_path` too: a site on a neighbouring
  name cannot plant a cookie with that prefix. Whoever serves the rest of the host receives it as well
  and must neither read nor log it.
- A session is over after 12 idle hours. With `remember` it is over after 30 idle days and lives no
  longer than 90 days.
- When the mail server refuses the password of a session, every session of that mailbox ends. A wrong
  password at the sign-in page ends none.
- A mailbox has at most 50 sessions. One more ends the one closest to its end.

## Guessing

Failed sign-ins are counted in memory by address (a /64 for IPv6) and by mailbox. At the limit the
next attempt has to wait a minute, then 2, 4, 8 and 15. A quiet hour forgets the pauses. An attempt
counts from its beginning, so parallel requests gain nothing, and breaking the connection does not
take it back.

A browser that has signed in to a mailbox before is known by the cookie `keel_mail_known` and counted
by itself, so strangers who guess cannot shut the owner out. The server keeps a fingerprint of the
cookie and the mailbox in `devices/` for 180 days. Signing out everywhere forgets all of them but the
browser that asked.

## Journal

It never holds passwords, cookies or what was typed as a login that failed, and nothing of a letter: no
subjects, no addresses of senders and recipients, no names of folders. A letter that was sent is a line
with the mailbox, the number of its recipients and its size; a refused one is a line with the code and
the extended code of the mail server. Of an error of the mail server only its code is
written. Of a fault in the program only its place in the code is written, since the words of a fault may
quote what was being read.

The IMAP library writes every command, the password included, to the crate `log` at the level `trace`,
so the crate `keel-webmail` compiles that level out, which silences `trace` of everyone in the same
program who writes through `log`, and does not build when it is on.

## Stand

`cargo fuzz run folder_name` checks that the name of a folder is always one argument of a command,
`letter_html` that cleaned HTML holds nothing but what is allowed, without a child and its limits, and
`letter_parts` that a part is unpacked by pieces as at once, and that the name of a file is only a name.

`hack/stand/run.sh <binary>` runs the client without a network against Dovecot and Postfix of Debian 13 in a
container with 256 MiB for everything, where two letters that unfold are opened at once. CI does it on
every pull request. With a second argument, a directory, it leaves there the pages of its letters as
they were answered, the hostile ones of `hack/stand/letters` among them, and `LETTERS=<directory> pnpm
e2e:letters` opens them in Chromium: nothing may run, and nothing may be asked for outside of the
letter. The same is checked with the letters as they were sent, so the frame is known to hold without
the cleaning.

`hack/stand/open.sh <binary> <directory>` leaves the same mail server and the client running in the
container `keel-webmail-open`, with the socket `http.sock` in that directory. `pnpm e2e:stand`, with the
path of that socket in `SOCKET`, signs in there with Chromium and reads a letter, through a proxy that
ends TLS.
