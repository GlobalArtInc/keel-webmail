# Keel Webmail

A mail client in the browser for your own mail server: read, search and write mail, with several
mailboxes of one person in one window.

![In development](https://img.shields.io/badge/status-in%20development-d97706)
[![MIT license](https://img.shields.io/badge/license-MIT-3a69e4)](LICENSE)

> [!WARNING]
> The work has just begun. There is nothing to install yet, and everything below is a plan.

## What it will be

- **Comes with the mail of [Keel](https://github.com/GlobalArtInc/keel)**, and can also run next to
  another mail server that speaks IMAP and SMTP.
- **No copy of your mail.** Messages stay in the mailbox. The client has no database.
- **Several mailboxes.** Sign in to one, add the others once, and they open together on every device,
  each on its own or as one list of all inboxes.
- **A stranger's message stays harmless.** The process that reads messages has no network. HTML is
  cleaned on the server and shown in a frame where scripts cannot run. Pictures from the internet are
  not loaded until you ask.
- **Works on a phone** as well as on a wide screen.

Not planned for the first version: contacts, calendar, rules and encryption in the browser.

## How it is built

The server part is written in Rust, the interface in Angular with
[phoenix-ui](https://www.npmjs.com/package/@globalart/phoenix-ui).

| Process | Does | Has no access to |
|---|---|---|
| `webmail` | signs in over IMAP, reads and cleans messages, hands outgoing mail to the mail server over a unix socket, serves the interface | the network, the files of the mailboxes |
| `webmail-out` | fetches pictures on request | the contents of the mailboxes |

[docs/server.md](docs/server.md) describes the boundary of the `webmail` process: its settings, its
sockets, its API and what it keeps on disk.
[docs/client.md](docs/client.md) describes the interface and what the server of its page has to do.

## Security

Please report a vulnerability in private, through
[Security advisories](https://github.com/GlobalArtInc/keel-webmail/security/advisories/new), not in
an issue.

## License

[MIT](LICENSE)
