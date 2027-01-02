import { expect, Page } from '@playwright/test';
import { letter } from './data';
import { FakeMail } from './fake-mail';
import {
  act,
  chooseFolder,
  enter,
  folder,
  isNarrow,
  openLetter,
  row,
  rows,
  test,
} from './fixtures';

const GLAZE = 'Glaze samples for the hotel order';
const THURSDAY = 'Can we move Thursday to 15:00?';

const deeds = (mail: FakeMail) => mail.acts().map((act) => [act.uids, act.action]);
const badge = (page: Page, name: string) => folder(page, name).locator('.badge');

test('lists the folders with the roles first and the unread letters counted', async ({
  page,
  mail,
}) => {
  await enter(page, mail);
  if (isNarrow(page)) {
    await page.locator('phx-topbar button').first().click();
  }
  const names = await page
    .getByTestId('folder')
    .evaluateAll((items) => items.map((item) => item.getAttribute('data-folder')));
  expect(names).toEqual([
    'INBOX',
    'Drafts',
    'Sent',
    'Archive',
    'Junk',
    'Trash',
    'Hotel orders',
    'Suppliers',
    'Suppliers/Invoices',
  ]);
  await expect(badge(page, 'INBOX')).toHaveText('3');
  await expect(badge(page, 'Archive')).toHaveCount(0);
  await expect(folder(page, 'Suppliers').getByRole('button')).toHaveAttribute(
    'aria-disabled',
    'true',
  );
});

test('shows who wrote, with the address at hand, and an empty folder', async ({ page, mail }) => {
  await enter(page, mail);
  const glaze = row(page, GLAZE);
  await expect(glaze.getByTitle('daniel@okafor.example.net')).toHaveText('Daniel Okafor');
  await expect(glaze.locator('.hit')).toContainText('daniel@okafor.example.net');
  await expect(glaze.getByTestId('row-star')).toHaveAttribute('aria-pressed', 'true');
  await expect(glaze.locator('.clip')).toBeVisible();
  await expect(row(page, THURSDAY)).toHaveClass(/unread/);
  await expect(row(page, 'no-reply@library.example.net')).toContainText(
    'webmail.letter.no_subject',
  );

  await chooseFolder(page, 'Hotel orders');
  await expect(page.getByTestId('empty-folder')).toBeVisible();
});

test('reads the next pages as the list is scrolled', async ({ page, mail }) => {
  mail.pageSize = 20;
  mail.fill(
    'Archive',
    Array.from({ length: 45 }, (_, index) =>
      letter({
        uid: index + 1,
        name: 'Riverside Library',
        address: 'desk@library.example.net',
        subject: `Notice number ${index + 1}`,
        start: 'The small hall is yours.',
        at: '2026-12-01T10:00:00Z',
      }),
    ),
  );
  await enter(page, mail);
  await chooseFolder(page, 'Archive');
  await expect(rows(page)).toHaveCount(20);
  await rows(page).last().scrollIntoViewIfNeeded();
  await expect(rows(page)).toHaveCount(40);
  await rows(page).last().scrollIntoViewIfNeeded();
  await expect(rows(page)).toHaveCount(45);
  await expect(rows(page).last()).toContainText('Notice number 1');
});

test('opens a letter in a frame without scripts and marks it read', async ({ page, mail }) => {
  await enter(page, mail);
  await openLetter(page, THURSDAY);
  await expect(page.getByTestId('letter-from')).toContainText('Priya Raman');
  await expect(page.getByTestId('letter-from')).toContainText('priya@example.net');
  await expect(page.getByTestId('letter-to')).toContainText('priya@example.net');

  const body = page.getByTestId('letter-body');
  await expect(body).toHaveAttribute(
    'sandbox',
    'allow-same-origin allow-popups allow-popups-to-escape-sandbox',
  );
  await expect(body).toHaveAttribute(
    'src',
    'api/m/184467/letter/body?folder=INBOX&uidValidity=100&uid=8',
  );
  await expect(
    page.frameLocator('[data-testid="letter-body"]').getByText('My train gets in later'),
  ).toBeVisible();
  await expect.poll(async () => (await body.boundingBox())?.height ?? 0).toBeGreaterThan(150);
  await expect.poll(() => deeds(mail)).toEqual([[[8], { flags: { add: ['seen'] } }]]);
  await expect(badge(page, 'INBOX')).toHaveText('2');
});

test('lists the files of a letter and downloads them one by one', async ({ page, mail }) => {
  mail.contents = {
    cc: [{ name: 'Clara Ortiz', address: 'clara@example.net' }],
    hasRemotePictures: true,
  };
  await enter(page, mail);
  await openLetter(page, 'Glaze samples');
  const files = page.getByTestId('attachment');
  await expect(files).toHaveCount(2);
  await expect(files.first()).toContainText('Test sheet.pdf');
  await expect(files.first()).toContainText('1.5 MB');
  await expect(page.getByTestId('letter-cc')).toContainText('clara@example.net');
  await expect(page.getByTestId('letter-remote-pictures')).toBeVisible();
  await expect(page.getByTestId('letter-reduced')).toHaveCount(0);
  const started = page.waitForEvent('download');
  await files.first().click();
  const download = await started;
  expect(download.suggestedFilename()).toBe('sheet.pdf');
  expect(download.url()).toBe(
    `${mail.origin}/api/m/184467/letter/part?folder=INBOX&uidValidity=100&uid=7&part=2`,
  );
});

test('tells that a letter is shown as text and offers the whole of it', async ({ page, mail }) => {
  mail.contents = { isReduced: true, attachments: [] };
  await enter(page, mail);
  await openLetter(page, 'Glaze samples');
  await expect(page.getByTestId('letter-reduced').getByRole('link')).toHaveAttribute(
    'href',
    'api/m/184467/letter/raw?folder=INBOX&uidValidity=100&uid=7',
  );
  await expect(page.getByTestId('attachment')).toHaveCount(0);
});

test('keeps the mailbox when the files of a letter cannot be told', async ({ page, mail }) => {
  mail.refuseContents = { code: 'not_found' };
  await enter(page, mail);
  await openLetter(page, 'Glaze samples');
  const failed = page.getByTestId('letter-failed');
  await expect(failed).toBeVisible();
  await expect(page.getByTestId('letter-body')).toBeVisible();
  mail.refuseContents = null;
  await failed.getByRole('button').click();
  await expect(page.getByTestId('attachment')).toHaveCount(2);
  await expect(failed).toHaveCount(0);
});

for (const style of ['html,body{height:100%}', 'body{min-height:100vh;margin:16px}']) {
  test(`fits the frame once to a letter styled ${style}`, async ({ page, mail }) => {
    mail.letterStyle = style;
    await enter(page, mail);
    await openLetter(page, THURSDAY);
    const measured = () =>
      page.getByTestId('letter-body').evaluate((frame: HTMLIFrameElement) => ({
        height: frame.getBoundingClientRect().height,
        textEnd:
          frame.contentDocument?.querySelector('p:last-of-type')?.getBoundingClientRect().bottom ??
          Number.MAX_SAFE_INTEGER,
      }));
    await expect
      .poll(async () => {
        const { height, textEnd } = await measured();
        return height >= textEnd;
      })
      .toBe(true);
    const first = await measured();
    await page.waitForTimeout(500);
    expect((await measured()).height).toBe(first.height);
    expect(first.height).toBeLessThan(600);
  });
}

test('archives, deletes, reports spam and stars', async ({ page, mail }) => {
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await page.getByTestId('letter-star').click();
  await expect(page.getByTestId('letter-star')).toHaveAttribute('aria-pressed', 'false');
  await act(page, 'archive');
  await expect(row(page, GLAZE)).toHaveCount(0);

  await openLetter(page, 'Photos from the open studio day');
  await act(page, 'delete');
  await expect(row(page, 'Photos from the open studio day')).toHaveCount(0);

  await openLetter(page, 'Invoice 2027-0113');
  await act(page, 'spam');
  await expect(row(page, 'Invoice 2027-0113')).toHaveCount(0);

  await row(page, THURSDAY).getByTestId('row-star').click();
  await expect
    .poll(() => deeds(mail))
    .toEqual([
      [[7], { flags: { remove: ['flagged'] } }],
      [[7], { move: { to: 'Archive' } }],
      [[4], 'delete'],
      [[6], { flags: { add: ['seen'] } }],
      [[6], { move: { to: 'Junk' } }],
      [[8], { flags: { add: ['flagged'] } }],
    ]);
});

test('marks a letter unread and returns to the list', async ({ page, mail }) => {
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await act(page, 'mark-unread');
  await expect(page.getByTestId('letter')).toHaveCount(0);
  await expect(row(page, GLAZE)).toHaveClass(/unread/);
  await expect(badge(page, 'INBOX')).toHaveText('4');
});

test('asks before deleting from the trash, and offers no spam or archive without them', async ({
  page,
  mail,
}) => {
  mail.folders = mail.folders.filter((each) => each.role !== 'archive' && each.role !== 'junk');
  mail.fill('Trash', [
    letter({
      uid: 2,
      name: 'Mum',
      address: 'mum@example.net',
      subject: 'Sunday lunch',
      start: 'Your aunt is coming too.',
      at: '2027-01-10T13:07:00Z',
    }),
  ]);
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await expect(page.getByTestId('delete')).toBeAttached();
  await expect(page.getByTestId('archive')).toHaveCount(0);
  await expect(page.getByTestId('spam')).toHaveCount(0);
  if (isNarrow(page)) {
    await page.getByTestId('back').click();
  }

  await chooseFolder(page, 'Trash');
  await openLetter(page, 'Sunday lunch');
  await act(page, 'delete');
  const question = page.locator('phx-confirm');
  await expect(question).toBeVisible();
  expect(deeds(mail)).toEqual([]);
  await question.getByRole('button', { name: 'webmail.letter.delete', exact: true }).click();
  await expect(page.getByTestId('empty-folder')).toBeVisible();
  expect(deeds(mail)).toEqual([[[2], 'delete']]);
});

test('deletes nothing when the trash went away while it was asking', async ({ page, mail }) => {
  mail.fill('Trash', [
    letter({
      uid: 7,
      name: 'Mum',
      address: 'mum@example.net',
      subject: 'Sunday lunch',
      start: 'Your aunt is coming too.',
      at: '2027-01-10T13:07:00Z',
    }),
  ]);
  await enter(page, mail);
  await expect.poll(() => mail.streams.size).toBe(1);
  await chooseFolder(page, 'Trash');
  await openLetter(page, 'Sunday lunch');
  await act(page, 'delete');
  const question = page.locator('phx-confirm');
  await expect(question).toBeVisible();
  mail.drop('Trash');
  mail.tell('Trash');
  await expect(row(page, GLAZE)).toBeVisible();
  await question.getByRole('button', { name: 'webmail.letter.delete', exact: true }).click();
  await expect(question).toHaveCount(0);
  await expect(row(page, GLAZE)).toBeVisible();
  expect(deeds(mail)).toEqual([]);
});

test('brings a letter back when it could not be deleted', async ({ page, mail }) => {
  await enter(page, mail);
  mail.refuseAct = { code: 'no_trash' };
  await openLetter(page, GLAZE);
  await act(page, 'delete');
  await expect(page.getByText('webmail.error.no_trash')).toBeVisible();
  await expect(row(page, GLAZE)).toBeVisible();
});

test('keeps a letter on its way out to its own folder, and brings it back', async ({
  page,
  mail,
}) => {
  mail.fill('Archive', [
    letter({
      uid: 7,
      name: 'Riverside Library',
      address: 'desk@library.example.net',
      subject: 'An old order',
      start: 'The small hall is yours.',
      at: '2026-12-01T10:00:00Z',
    }),
  ]);
  await enter(page, mail);
  mail.refuseAct = { code: 'mail_unavailable' };
  const release = mail.holdActs();
  await openLetter(page, GLAZE);
  await act(page, 'delete');

  await chooseFolder(page, 'Archive');
  await expect(row(page, 'An old order')).toBeVisible();
  await chooseFolder(page, 'INBOX');
  await expect(row(page, THURSDAY)).toBeVisible();
  await expect(row(page, GLAZE)).toHaveCount(0);

  release();
  await expect(row(page, GLAZE)).toBeVisible();
});

test('shows the list or the letter on a narrow screen, and back returns', async ({
  page,
  mail,
}) => {
  test.skip(!isNarrow(page), 'a wide screen shows both');
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await expect(page.getByTestId('list')).toBeHidden();
  await page.goBack();
  await expect(page.getByTestId('list')).toBeVisible();
  await expect(page.getByTestId('letter')).toHaveCount(0);

  await openLetter(page, GLAZE);
  await page.getByTestId('back').click();
  await expect(page.getByTestId('list')).toBeVisible();
  expect(page.url()).toBe(`${mail.origin}/`);
});
