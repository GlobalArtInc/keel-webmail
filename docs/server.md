# The process `webmail`

`keel-webmail serve --config <file>` answers HTTP on a unix socket and reaches the mail server over
another one. It needs no network: both sockets are files, and the process is meant to run without
any other address family. The crate `keel-webmail` offers the same as `run(Config)`.

## Settings

A YAML file, `/etc/keel-webmail/config.yaml` by default. An unknown, missing or wrong setting stops
the start, and the message names it.

| Setting | Default | Meaning |
|---|---|---|
| `socket` | required | The HTTP socket the client listens on, mode `0660`. Its directory must exist. |
| `imap_socket` | required | The unix socket of the IMAP server. |
| `state_dir` | required | Sessions and known browsers, `0700`. One process at a time works with it. |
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

Every failure is a `Failure` with a `code`.

- `sign_in_failed`: one answer to a wrong password, an unknown or suspended mailbox and a malformed
  login alike, and never sooner than 3 seconds after the attempt began.
- `too_many_attempts`: comes with `retryAfter` in seconds.
- `mail_unavailable`: the mail server did not answer, or answered with something other than a verdict
  on the password. It counts as no failed attempt and ends no session.
- `too_slow`: the request took longer than 30 seconds.
- `signed_out`: there is no session, or there is no more. The cookie is removed only when the browser
  brought exactly one and its session is dead.

A request that changes something needs `Origin` equal to `https://<Host>` and the header
`X-Keel-Mail: 1`.

A login without `@` is completed when the name of the page is `webmail.<domain>`. On any other name
the whole address is needed.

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

It never holds passwords, cookies or what was typed as a login that failed.

The IMAP library writes every command, the password included, to the crate `log` at the level `trace`,
so the crate `keel-webmail` compiles that level out, which silences `trace` of everyone in the same
program who writes through `log`, and does not build when it is on.

## Stand

`hack/stand/run.sh <binary>` runs the client without a network against Dovecot of Debian 13 in a
container. CI does it on every pull request.
