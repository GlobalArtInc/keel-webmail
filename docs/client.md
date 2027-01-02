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

The dictionaries are `frontend/words/en.json` and `ru.json`, and they are in git. A build, the tests,
the stand and a release take them from there and ask no translation service. The browser chooses the
language: Russian, or else English. A key without a text is shown as it is.

The keys the client uses are listed in `frontend/apps/webmail/src/app/words/keys.ts`.
`pnpm words-check` needs no network: it fails and names the keys that have no text in one of the two
files, or whose texts name different placeholders.

The texts are written in the OwnLate project named in `frontend/words.json`. `pnpm words` takes its
published release and writes the keys that start with `webmail.` over the two files; commit what it
changed. It is the only command that fails without the translation service, and it tries again
for some minutes before it gives up. CI runs `pnpm words-drift`, which only warns when the files differ
from the published release or the service cannot be reached.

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
