# The client

`frontend/` is the interface in the browser: Angular and phoenix-ui, one application in
`frontend/apps/webmail`. It lives at `/` or under any path such as `/webmail/`: everything it asks
for is relative to the page.

```
pnpm install
pnpm generate
pnpm build
pnpm page
pnpm e2e
```

`pnpm page` puts what `pnpm build` made into the crate `keel-webmail`, which shows it, see "The page" in
[server.md](server.md).

## What the server of the page has to do

The program does all of this. It matters to whoever serves the page with something else.

- Serve the page with the `Content-Security-Policy` of the API, see
  [server.md](server.md). The page has no `<base>`, no inline scripts and no inline styles: the
  styles of the components are adopted as constructed style sheets.
- Send whoever asks for the path without its closing slash on to the path with it.
- Let the client frame `letter/body`, and nothing else: see "An open letter" there. The frame has no
  scripts. The client reads its height, so it needs `allow-same-origin`.

## Words

There are no dictionaries in git. `pnpm words` takes the published release of the OwnLate project
named in `frontend/words.json` and keeps the keys that start with `webmail.` in `frontend/words/`.
`pnpm build` does it first. The browser chooses the language: Russian, or else English. A key without
a published text is shown as it is. A release keeps the words that were published when it was built.

The keys the client uses are listed in `frontend/apps/webmail/src/app/words/keys.ts`.
`pnpm words-check` fails and names the ones the release does not have.

## Types

`pnpm generate` writes `api/contracts.generated.ts` from [`contracts/`](../contracts). CI writes it
again and fails when it differs from what is committed.

## Licences

`pnpm licences` allows MIT, Apache-2.0, BSD and ISC, and OFL for the fonts. What else the tools of
the build bring is listed by name in `frontend/tools/licences.json`; nothing of that is shipped to
the browser. These exceptions for the tools of the build and the tests were decided in review.

## Tests

`pnpm test` checks the rules that need no browser. `pnpm e2e` runs the built client in Chromium at
1440 and 390 pixels against a stand-in for the server that answers by the contracts and sends the
same policy. It leaves pictures of the screens in `frontend/e2e/screens/`.
`pnpm e2e:stand` does one pass on the real server, see "Stand" in [server.md](server.md).
