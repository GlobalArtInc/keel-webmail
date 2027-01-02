import { expect, Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import {
  address,
  attach,
  Attached,
  chooseFolder,
  composeWindow,
  field,
  letterText,
  openLetter,
  row,
  rows,
  test as base,
  write,
} from '../fixtures';
import { Front } from './front';

const CONTAINER = 'keel-webmail-open';
const READER = 'reader@example.org';
const PASSWORD = 'correct horse battery';
const PIECE = 524_288;
const SHEET: Attached = {
  name: 'sheet.bin',
  mimeType: 'application/octet-stream',
  buffer: Buffer.from(Uint8Array.from({ length: PIECE + 1000 }, (_, index) => index % 251)),
};

function mailboxes(...asked: string[]): string {
  return execFileSync('docker', ['exec', CONTAINER, 'doveadm', 'mailbox', ...asked]).toString();
}

async function enterPassword(page: Page): Promise<void> {
  await page.getByTestId('login').locator('input').fill(READER);
  await page.getByTestId('password').locator('input').fill(PASSWORD);
  await page.getByTestId('submit').click();
  await expect(rows(page).first()).toBeVisible();
}

async function signIn(page: Page, front: Front): Promise<void> {
  await page.goto(`${front.origin}/webmail/`);
  await enterPassword(page);
}

async function typed(page: Page, subject: string): Promise<void> {
  await write(page);
  await address(page, 'to', READER);
  await field(page, 'subject').fill(subject);
  await letterText(page).fill('The sheet is attached.');
}

async function send(page: Page): Promise<void> {
  await page.getByTestId('compose-send').click();
  await expect(composeWindow(page)).toHaveCount(0);
}

async function expectTheSheet(page: Page, subject: string): Promise<void> {
  await openLetter(page, subject);
  await expect(page.getByTestId('attachment')).toHaveCount(1);
  const href = await page.getByTestId('attachment').getAttribute('href');
  const file = await page.request.get(new URL(href!, page.url()).href);
  expect((await file.body()).equals(SHEET.buffer)).toBe(true);
}

async function expectOneWithTheSheet(page: Page, subject: string): Promise<void> {
  await expect(row(page, subject)).toHaveCount(1);
  await expectTheSheet(page, subject);
  await chooseFolder(page, 'Sent');
  await expect(row(page, subject)).toHaveCount(1);
}

const test = base.extend<{ front: Front }>({
  front: async ({ page }, use) => {
    page.setDefaultTimeout(15_000);
    const socket = process.env['SOCKET'];
    if (!socket) {
      throw new Error('SOCKET names no socket of the stand');
    }
    const front = new Front(socket);
    await front.start();
    await use(front);
    await front.stop();
    expect(front.missing, 'what the page asked for in vain').toEqual([]);
  },
});

test.beforeAll(() => {
  if (!mailboxes('list', '-u', READER).split('\n').includes('Sent')) {
    mailboxes('create', '-u', READER, 'Sent');
  }
});

test('a person signs in and reads a letter on the real server', async ({ page, front }) => {
  const answer = await page.goto(`${front.origin}/webmail`);
  expect(page.url()).toBe(`${front.origin}/webmail/`);
  expect(answer?.headers()['content-security-policy']).toContain(
    `connect-src ${front.origin}/webmail/;`,
  );

  await page.getByTestId('login').locator('input').fill(READER);
  await page.getByTestId('password').locator('input').fill(PASSWORD);
  await page.getByTestId('submit').click();
  await expect(rows(page)).toHaveCount(2);

  await openLetter(page, 'A letter of the stand');
  const letter = page.frameLocator('[data-testid="letter-body"]');
  await expect(letter.getByText('The rich words of the stand')).toBeVisible();
  expect(await page.evaluate(() => document.fonts.ready.then((fonts) => fonts.size))).not.toBe(0);
});

test('a letter with a file is sent, forwarded and answered on the real server', async ({
  page,
  front,
}) => {
  const subject = 'Tile order from the stand';
  await signIn(page, front);
  await typed(page, subject);
  await attach(page, SHEET);
  await send(page);
  test.setTimeout(120_000);
  const within = (ms: number) =>
    row(page, subject)
      .waitFor({ timeout: ms })
      .then(
        () => true,
        () => false,
      );
  const inside = (...asked: string[]) =>
    execFileSync('docker', ['exec', CONTAINER, ...asked]).toString();
  console.log('DIAG listed by itself within 45 s:', await within(45_000));
  console.log('DIAG postfix:', inside('tail', '-n', '20', '/var/log/postfix.log'));
  console.log('DIAG files:', inside('find', `/var/vmail/${READER}/Maildir/new`, `/var/vmail/${READER}/Maildir/cur`));
  console.log('DIAG search:', inside('doveadm', 'search', '-u', READER, 'mailbox', 'INBOX', 'header', 'Subject', subject));
  console.log('DIAG listed after doveadm looked:', await within(10_000));
  await expect(row(page, subject)).toHaveCount(1);
  await expectTheSheet(page, subject);

  await page.getByTestId('forward').click();
  await expect(page.getByTestId('compose-parts').locator('phx-chip')).toHaveCount(1);
  await expect(letterText(page)).toHaveValue(/The sheet is attached\./);
  await address(page, 'to', READER);
  await send(page);

  await page.getByTestId('reply').click();
  await expect(page.getByTestId('compose-to').locator('phx-chip')).toHaveText([READER]);
  await expect(letterText(page)).toHaveValue(/> The sheet is attached\./);
  await letterText(page).press('Control+Home');
  await letterText(page).pressSequentially('Agreed.');
  await send(page);

  await expect(row(page, `Fwd: ${subject}`)).toHaveCount(1);
  await expect(row(page, `Re: ${subject}`)).toHaveCount(1);
  await chooseFolder(page, 'Sent');
  await expect(row(page, subject)).toHaveCount(3);
  await chooseFolder(page, 'INBOX');
  await expectTheSheet(page, `Fwd: ${subject}`);
});

test('a typed letter outlives its session and leaves once with its file', async ({
  page,
  front,
}) => {
  const subject = 'Typed before the session ended';
  await signIn(page, front);
  await typed(page, subject);
  await attach(page, SHEET);
  await expect(page.getByTestId('compose-send')).toBeEnabled();

  await page.context().clearCookies();
  await chooseFolder(page, 'Sent');
  await expect(page.getByTestId('session-ended')).toBeVisible();
  await enterPassword(page);
  await expect(field(page, 'subject')).toHaveValue(subject);
  await expect(letterText(page)).toHaveValue('The sheet is attached.');
  await send(page);
  await expectOneWithTheSheet(page, subject);
});

test('a typed letter stays while another tab signs in to the mailbox anew', async ({
  page,
  front,
}) => {
  const subject = 'Typed while another tab signed in';
  await signIn(page, front);
  await typed(page, subject);

  await page.context().clearCookies();
  const other = await page.context().newPage();
  await signIn(other, front);
  await other.close();
  await attach(page, SHEET);
  await expect.poll(() => front.missing.length).toBeGreaterThan(0);
  await expect(page.getByTestId('compose-send')).toBeEnabled();
  await expect(field(page, 'subject')).toHaveValue(subject);
  await expect(letterText(page)).toHaveValue('The sheet is attached.');
  await send(page);
  await expectOneWithTheSheet(page, subject);
  for (const asked of front.missing.splice(0)) {
    expect(asked, 'only the former number of the mailbox is unknown').toMatch(/\/api\/m\/[^/]+\//);
  }
});
