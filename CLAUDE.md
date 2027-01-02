# Keel Webmail

A mail client in the browser over IMAP and SMTP. Keel builds it in and installs it together with its
mail; the client itself knows nothing about the panel. Read `README.md` first.

## Rules

- English everywhere that lands in git: code, docs, tests, CI, commit messages.
- No comments in code. Explain in the commit message or in `docs/`. The only exception is a link
  to an RFC next to the code that implements it.
- The project's own vocabulary only. Do not name other control-panel products in code, docs, or
  commit messages, and do not borrow their identifiers.
- Commit messages follow Conventional Commits.
- One task is one branch from `main` and one pull request into `main`; a green one is squashed.
  Keel takes the client by a tag.
- A release tag stands on a commit that holds the built page, and the parent of that commit is `main`.
  Only the workflow `release` makes such tags. The built page never goes into `main`.
- Dependencies are MIT, Apache-2.0, BSD or ISC. Anything else is decided in review and listed by name.
- New common parts of the interface go into phoenix-ui, not here.

## Boundaries

- A message is hostile input. Its HTML never reaches the document of the client: the server cleans it
  and a frame without scripts shows it.
- The process that reads messages has no network. Whatever needs the network goes through the second
  process, which does not read messages.
- The text of a message, its subject and passwords never reach a log or an error.
- The interface does not know about IMAP. Mail is reached through one boundary on the server, so that
  another source of mail can stand behind it.
- Nothing here depends on the crates of Keel.
