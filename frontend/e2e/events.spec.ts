import { expect, Page } from '@playwright/test';
import { inbox, letter } from './data';
import { FakeMail } from './fake-mail';
import { chooseFolder, enter, folder, openLetter, row, rows, test } from './fixtures';

const news = letter({
  uid: 9,
  name: 'Marta Lind',
  address: 'workshop@oakash.example.net',
  subject: 'Shelves for the shop: final drawing',
  start: 'The drawing with the new depth is below.',
  at: '2027-01-15T12:00:00Z',
  flags: [],
});

async function listening(page: Page, mail: FakeMail): Promise<void> {
  await enter(page, mail);
  await expect.poll(() => mail.streams.size).toBe(1);
}

const reads = (mail: FakeMail) =>
  mail.requests.filter((each) => each.path.includes('/letters?')).length;

test('shows a new letter as soon as it is told about', async ({ page, mail }) => {
  await listening(page, mail);
  mail.deliver('INBOX', news);
  mail.tell('INBOX');
  await expect(rows(page).first()).toContainText(news.subject);
  await expect(folder(page, 'INBOX').locator('.badge')).toHaveText('4');
  expect(reads(mail)).toBe(1);
});

test('reads the folder again when it is told to', async ({ page, mail }) => {
  await listening(page, mail);
  mail.deliver('INBOX', news);
  mail.reloadOnce = true;
  mail.tell('INBOX');
  await expect(rows(page).first()).toContainText(news.subject);
  expect(reads(mail)).toBe(2);
});

test('reads a folder that was made anew from its start', async ({ page, mail }) => {
  await listening(page, mail);
  await openLetter(page, 'Glaze samples');
  mail.renew('INBOX', [{ ...news, uid: 7 }]);
  mail.tell('INBOX');
  await expect(rows(page)).toHaveCount(1);
  await expect(row(page, news.subject)).toBeVisible();
  await expect(page.getByTestId('letter')).toHaveCount(0);
});

test('asks who is signed in when the number of its mailbox is unknown', async ({ page, mail }) => {
  await listening(page, mail);
  mail.number = '200';
  await chooseFolder(page, 'Archive');
  await expect
    .poll(() => mail.requests.some((each) => each.path.startsWith('/api/m/200/letters?')))
    .toBe(true);
  await expect(rows(page).first()).toBeVisible();
  expect(mail.requests.filter((each) => each.path === '/api/me')).toHaveLength(2);
});

test('remembers what it was told while a folder was being read', async ({ page, mail }) => {
  await listening(page, mail);
  const release = mail.holdPages();
  await chooseFolder(page, 'Archive');
  const folderReads = () => mail.requests.filter((each) => each.path.endsWith('/folders')).length;
  const before = folderReads();
  mail.tell('Archive');
  await expect.poll(folderReads).toBeGreaterThan(before);
  release();
  await expect
    .poll(() => mail.requests.some((each) => each.path.includes('/changes?folder=Archive')))
    .toBe(true);
});

test('keeps a letter of a later page open when the folder is read again', async ({
  page,
  mail,
}) => {
  const studio = 'Photos from the open studio day';
  mail.pageSize = 2;
  await listening(page, mail);
  await openLetter(page, studio);
  mail.deliver('INBOX', news);
  mail.reloadOnce = true;
  mail.tell('INBOX');
  await expect(row(page, news.subject)).toHaveCount(1);
  await expect(page.getByTestId('letter')).toContainText(studio);
  mail.fill(
    'INBOX',
    mail.letters('INBOX').filter((each) => each.uid !== 4),
  );
  mail.reloadOnce = true;
  mail.tell('INBOX');
  await expect(page.getByTestId('letter')).toHaveCount(0);
});

test('asks by itself once a minute when nobody watches the mailbox', async ({ page, mail }) => {
  await listening(page, mail);
  mail.deliver('Hotel orders', news);
  mail.tell('Hotel orders');
  mail.poll();
  await expect(folder(page, 'Hotel orders').locator('.badge')).toHaveText('1');
  mail.deliver('INBOX', news);
  await expect(rows(page)).toHaveCount(inbox().length);
  await page.clock.fastForward('01:01');
  await expect(rows(page).first()).toContainText(news.subject);
  expect(mail.requests.filter((each) => each.path === '/api/events')).toHaveLength(1);
});
