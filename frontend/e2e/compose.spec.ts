import { expect, Locator, Page } from '@playwright/test';
import { ADDRESS, PASSWORD } from './data';
import {
  address,
  attach,
  composeWindow,
  enter,
  field,
  isNarrow,
  letterText,
  openLetter,
  rows,
  test,
  write,
} from './fixtures';
import { FakeMail } from './fake-mail';

const GLAZE = 'Glaze samples for the hotel order';
const PIECE = 524_288;

const sendButton = (page: Page) => page.getByTestId('compose-send');
const chips = (page: Page, name: string) => page.getByTestId(`compose-${name}`).locator('phx-chip');
const question = (page: Page) => page.getByRole('alertdialog');
const answer = (page: Page, key: string) =>
  question(page).getByRole('button', { name: key, exact: true });
const told = (page: Page, key: string) => page.getByText(key, { exact: true });
const oneFile = { name: 'one.txt', mimeType: 'text/plain', buffer: Buffer.from('one') };

const sentTo = (mail: FakeMail) =>
  mail.requests.filter((each) => each.path.endsWith('/send')).map((each) => each.path);

const caretOf = (page: Page) =>
  letterText(page).evaluate((area: HTMLTextAreaElement) => area.selectionStart);

async function paste(target: Locator, text: string): Promise<void> {
  await target.evaluate((element, pasted) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData('text/plain', pasted);
    const event = new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true });
    element.dispatchEvent(event);
  }, text);
}

async function started(page: Page, mail: FakeMail): Promise<void> {
  await enter(page, mail);
  await write(page);
  await address(page, 'to', 'ben@example.org');
  await field(page, 'subject').fill('Plates');
  await letterText(page).fill('Yes to 120 plates.');
}

async function signInAgain(page: Page, login = ADDRESS): Promise<void> {
  await page.getByTestId('login').locator('input').fill(login);
  await page.getByTestId('password').locator('input').fill(PASSWORD);
  await page.getByTestId('submit').click();
  await expect(page.getByTestId('letter-row').first()).toBeVisible();
}

async function endSession(page: Page, mail: FakeMail): Promise<void> {
  mail.signedIn = false;
  await expect(async () => {
    mail.tell('INBOX');
    await expect(page.getByTestId('session-ended')).toBeVisible({ timeout: 500 });
  }).toPass();
}

async function elapseUntil(page: Page, shown: Locator): Promise<void> {
  await expect(async () => {
    await page.clock.runFor(16_000);
    await expect(shown).toBeVisible({ timeout: 500 });
  }).toPass();
}

test('writes a new letter and sends it once', async ({ page, mail }) => {
  await enter(page, mail);
  await write(page);
  await expect(page.getByRole('dialog', { name: 'webmail.compose.title' })).toBeVisible();
  await expect(field(page, 'to')).toBeFocused();
  await address(page, 'to', 'Daniel Okafor <daniel@okafor.example.net>');
  await paste(
    field(page, 'cc'),
    '"Harbour Hotel, Front Office" <office@harbour.example.net>; priya@example.net\n' +
      'PRIYA@example.net',
  );
  await expect(chips(page, 'cc')).toHaveCount(2);
  await page.getByTestId('compose-show-bcc').click();
  await field(page, 'bcc').fill('clara@example.net');
  await field(page, 'subject').fill('Glaze no. 2');
  await letterText(page).fill('Yes to no. 2.');
  await sendButton(page).click();

  await expect(told(page, 'webmail.compose.sent')).toBeVisible();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()).toEqual([
    {
      number: expect.stringMatching(/^[A-Za-z0-9_-]{22}$/),
      to: [{ name: 'Daniel Okafor', address: 'daniel@okafor.example.net' }],
      cc: [
        { name: 'Harbour Hotel, Front Office', address: 'office@harbour.example.net' },
        { name: '', address: 'priya@example.net' },
      ],
      bcc: [{ name: '', address: 'clara@example.net' }],
      subject: 'Glaze no. 2',
      text: 'Yes to no. 2.',
      uploads: [],
    },
  ]);
  if (!isNarrow(page)) {
    await expect(page.getByTestId('compose')).toBeFocused();
  }
});

test('asks for a recipient, a readable address and a subject', async ({ page, mail }) => {
  await enter(page, mail);
  await write(page);
  await sendButton(page).click();
  await expect(page.getByTestId('compose-to')).toContainText('webmail.compose.error.no_recipients');

  await address(page, 'to', 'not an address');
  await sendButton(page).click();
  await expect(page.getByTestId('compose-to')).toContainText('webmail.compose.error.address');
  await chips(page, 'to').getByRole('button').click();
  await address(page, 'to', 'ben@example.org');

  await sendButton(page).click();
  await answer(page, 'webmail.common.cancel').click();
  expect(mail.sends()).toEqual([]);
  await sendButton(page).click();
  await answer(page, 'webmail.compose.send').click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()).toHaveLength(1);
});

test('answers all without oneself, with the quote below the cursor', async ({ page, mail }) => {
  mail.contents = {
    cc: [
      { name: 'Clara Ortiz', address: 'clara@example.net' },
      { name: 'Anna', address: ADDRESS.toUpperCase() },
    ],
  };
  mail.quoteText = 'Hi Anna,\n\nthe tiles are ready.';
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await page.getByTestId('reply-all').click();

  await expect(letterText(page)).toHaveValue(
    '\n\nwebmail.compose.quote_reply\n> Hi Anna,\n>\n> the tiles are ready.',
  );
  await expect(letterText(page)).toBeFocused();
  await expect.poll(() => caretOf(page)).toBe(0);
  await expect(chips(page, 'to')).toHaveText([
    'Daniel Okafor <daniel@okafor.example.net>',
    'Priya Raman <priya@example.net>',
  ]);
  await expect(chips(page, 'cc')).toHaveText(['Clara Ortiz <clara@example.net>']);
  await expect(field(page, 'subject')).toHaveValue(`Re: ${GLAZE}`);
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()[0].answers).toEqual({
    kind: 'reply',
    folder: 'INBOX',
    uidValidity: 100,
    uid: 7,
    parts: [],
  });
});

test('forwards without a removed attachment, after the quote is asked again', async ({
  page,
  mail,
}) => {
  mail.refuseQuote = { code: 'mail_unavailable' };
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await page.getByTestId('forward').click();
  const failed = page.getByTestId('compose-quote-failed');
  await expect(failed).toBeVisible();
  mail.refuseQuote = null;
  mail.isQuoteCut = true;
  await failed.getByRole('button').click();
  await expect(letterText(page)).toHaveValue(/webmail\.compose\.quote_forward[\s\S]*test tiles/);
  await expect(page.getByTestId('compose-quote-cut')).toBeVisible();

  const parts = page.getByTestId('compose-parts').locator('phx-chip');
  await expect(parts).toHaveCount(2);
  await parts.filter({ hasText: 'Test sheet.pdf' }).getByRole('button').click();
  await expect(parts).toHaveCount(1);
  await address(page, 'to', 'ben@example.org');
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()[0].subject).toBe(`Fwd: ${GLAZE}`);
  expect(mail.sends()[0].answers).toMatchObject({ kind: 'forward', uid: 7, parts: ['3'] });
});

test('uploads by pieces from where the server is, over a cut connection', async ({
  page,
  mail,
}) => {
  const buffer = Buffer.from(Uint8Array.from({ length: PIECE + 5000 }, (_, index) => index % 251));
  mail.pieceAnswers.push({ keep: 1000 }, 'cut');
  await started(page, mail);
  await attach(page, { name: 'tiles.bin', mimeType: '', buffer });
  await elapseUntil(page, page.getByTestId('compose-send').and(page.locator(':enabled')));

  expect(mail.pieces).toEqual([0, 1000, 1000, PIECE + 1000]);
  const [name, upload] = [...mail.uploads][0];
  expect(upload.asked).toEqual({
    name: 'tiles.bin',
    type: 'application/octet-stream',
    size: buffer.length,
  });
  expect(upload.bytes.equals(buffer)).toBe(true);
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()[0].uploads).toEqual([name]);
});

test('removes a file on the server and loads a lost one again', async ({ page, mail }) => {
  mail.sendAnswers.push({ code: 'upload_gone' });
  await started(page, mail);
  await attach(
    page,
    { name: 'one.txt', mimeType: 'text/plain', buffer: Buffer.from('one') },
    { name: 'two.txt', mimeType: 'text/plain', buffer: Buffer.from('two') },
  );
  await expect(sendButton(page)).toBeEnabled();
  await page
    .getByTestId('compose-files')
    .getByRole('button', { name: /one\.txt/ })
    .click();
  await expect.poll(() => mail.removed).toEqual(['upload-1']);
  await sendButton(page).click();

  await expect(composeWindow(page)).toHaveCount(0);
  const [first, second] = mail.sends();
  expect(first.uploads).toEqual(['upload-2']);
  expect(second).toEqual({ ...first, uploads: ['upload-3'] });
});

test('takes twenty files at most, and sends those it took', async ({ page, mail }) => {
  await started(page, mail);
  const files = Array.from({ length: 21 }, (_, index) => ({
    name: `${index}.txt`,
    mimeType: 'text/plain',
    buffer: Buffer.from('a'),
  }));
  await attach(page, ...files);
  await expect(page.getByTestId('compose-excess')).toHaveText(
    'webmail.compose.error.too_many_files',
  );
  await expect(sendButton(page)).toBeEnabled();
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()[0].uploads).toHaveLength(20);
});

test('asks again with the same number while the letter is on its way', async ({ page, mail }) => {
  mail.sendAnswers.push('sending', 'sending', 'sent');
  await started(page, mail);
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  const [first, ...rest] = mail.sends();
  expect(rest).toEqual([first, first]);
});

test('asks about the same letter after a cut, until it learns the outcome', async ({
  page,
  mail,
}) => {
  mail.sendAnswers.push('cut', 'cut', 'cut', 'cut', 'cut', 'cut', 'sent_without_copy');
  await started(page, mail);
  await sendButton(page).click();
  await expect(field(page, 'subject')).toBeDisabled();
  await expect(letterText(page)).toBeDisabled();
  await elapseUntil(page, page.getByTestId('compose-unresolved'));
  expect(mail.sends()).toHaveLength(6);
  await expect(letterText(page)).toBeDisabled();

  await page.getByTestId('compose-check').click();
  await expect(told(page, 'webmail.compose.sent_without_copy')).toBeVisible();
  const [first, ...rest] = mail.sends();
  expect(rest).toEqual(Array.from({ length: 6 }, () => first));
});

test('keeps the fields closed when a lost answer is followed by try_later', async ({
  page,
  mail,
}) => {
  mail.sendAnswers.push('cut', { code: 'try_later' }, 'sent');
  await started(page, mail);
  await sendButton(page).click();
  await expect.poll(() => mail.sends().length).toBe(2);
  await expect(letterText(page)).toBeDisabled();
  await expect(page.getByTestId('compose-problem')).toHaveCount(0);
  await expect(composeWindow(page)).toHaveCount(0);
  const [first, ...rest] = mail.sends();
  expect(rest).toEqual([first, first]);
});

test('sends a letter of unknown outcome anew only after the question', async ({ page, mail }) => {
  mail.sendAnswers.push('unknown');
  await started(page, mail);
  await sendButton(page).click();
  await expect(page.getByTestId('compose-unknown')).toBeVisible();
  await expect(field(page, 'subject')).toBeDisabled();

  await page.getByTestId('compose-send-again').click();
  await answer(page, 'webmail.common.cancel').click();
  expect(mail.sends()).toHaveLength(1);
  await page.getByTestId('compose-send-again').click();
  await answer(page, 'webmail.compose.send_again').click();
  await expect(composeWindow(page)).toHaveCount(0);
  const [first, second] = mail.sends();
  expect(second.number).not.toBe(first.number);
  expect(second).toEqual({ ...first, number: second.number });
});

test('shows a refusal, keeps the fields open and the number', async ({ page, mail }) => {
  mail.sendAnswers.push(
    { code: 'try_later' },
    { code: 'recipients_refused', recipients: ['nobody@example.org'] },
  );
  await started(page, mail);
  await address(page, 'cc', 'nobody@example.org');
  await sendButton(page).click();
  await expect(page.getByTestId('compose-problem')).toContainText(
    'webmail.compose.error.try_later',
  );
  await sendButton(page).click();
  await expect(page.getByTestId('compose-cc')).toContainText('webmail.compose.error.refused');
  await expect(page.getByTestId('compose-problem')).toHaveCount(0);

  await chips(page, 'cc').getByRole('button').click();
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  const numbers = mail.sends().map((letter) => letter.number);
  expect(numbers).toEqual([numbers[0], numbers[0], numbers[0]]);
});

test('keeps the letter over the end of a session and repeats it after', async ({ page, mail }) => {
  await started(page, mail);
  await attach(page, oneFile);
  await expect(sendButton(page)).toBeEnabled();
  mail.signedIn = false;
  await sendButton(page).click();
  await expect(page.getByTestId('session-ended')).toBeVisible();
  await expect(composeWindow(page)).toHaveCount(0);

  await signInAgain(page);
  await expect(told(page, 'webmail.compose.sent')).toBeVisible();
  const [first, second, third] = mail.sends();
  expect(second).toEqual(first);
  expect(third).toEqual({ ...first, uploads: ['upload-2'] });
  expect(sentTo(mail)).toEqual(['/api/m/184467/send', '/api/m/184468/send', '/api/m/184468/send']);
});

test('gives the letter back to the same mailbox and to no other', async ({ page, mail }) => {
  await started(page, mail);
  await attach(page, oneFile);
  await expect(sendButton(page)).toBeEnabled();
  await endSession(page, mail);
  await signInAgain(page);
  await expect(field(page, 'subject')).toHaveValue('Plates');
  await expect(letterText(page)).toHaveValue('Yes to 120 plates.');
  await expect.poll(() => [...mail.uploads.keys()]).toEqual(['upload-2']);
  await expect(sendButton(page)).toBeEnabled();

  await endSession(page, mail);
  mail.address = 'ben@example.org';
  await signInAgain(page, mail.address);
  await expect(composeWindow(page)).toHaveCount(0);
});

test('keeps the letter and loads its file again after a sign-in elsewhere', async ({
  page,
  mail,
}) => {
  await started(page, mail);
  mail.number = '200';
  await attach(page, oneFile);
  await expect.poll(() => [...mail.uploads.keys()]).toEqual(['upload-1']);
  await expect(field(page, 'subject')).toHaveValue('Plates');
  await expect(letterText(page)).toHaveValue('Yes to 120 plates.');
  await sendButton(page).click();
  await expect(composeWindow(page)).toHaveCount(0);
  expect(mail.sends()[0].uploads).toEqual(['upload-1']);
  expect(sentTo(mail)).toEqual(['/api/m/200/send']);
});

test('sends the same letter again when its mailbox got a new number', async ({ page, mail }) => {
  await started(page, mail);
  mail.number = '200';
  await sendButton(page).click();
  await expect(told(page, 'webmail.compose.sent')).toBeVisible();
  const [first, second] = mail.sends();
  expect(second).toEqual(first);
  expect(sentTo(mail)).toEqual(['/api/m/184467/send', '/api/m/200/send']);
});

test('asks again after too_slow, until a refusal that says the letter did not go', async ({
  page,
  mail,
}) => {
  mail.sendAnswers.push({ code: 'too_slow' }, { code: 'try_later' }, { code: 'no_room' });
  await started(page, mail);
  await sendButton(page).click();
  await expect.poll(() => mail.sends().length).toBe(2);
  await expect(letterText(page)).toBeDisabled();
  await elapseUntil(page, page.getByTestId('compose-problem'));
  await expect(page.getByTestId('compose-problem')).toContainText(
    'webmail.compose.error.letter_no_room',
  );
  await expect(letterText(page)).toBeEnabled();
  const [first, ...rest] = mail.sends();
  expect(rest).toEqual([first, first]);
});

test('holds an address that is typed and not yet a chip', async ({ page, mail }) => {
  const isAskedToStay = () =>
    page.evaluate(() => {
      const leaving = new Event('beforeunload', { cancelable: true });
      dispatchEvent(leaving);
      return leaving.defaultPrevented;
    });
  await enter(page, mail);
  await write(page);
  await field(page, 'to').fill('ben@');
  await expect.poll(isAskedToStay).toBe(true);
  await field(page, 'to').fill('');
  await expect.poll(isAskedToStay).toBe(false);
});

test('forgets the covering letter of the history after a reload', async ({ page, mail }) => {
  test.skip(!isNarrow(page), 'only a narrow window is covered by the letter');
  const isMarked = () => page.evaluate(() => history.state?.compose === true);
  await enter(page, mail);
  await write(page);
  await expect.poll(isMarked).toBe(true);
  await page.reload();
  await expect(rows(page).first()).toBeVisible();
  await expect.poll(isMarked).toBe(false);
});

test('asks before a letter is lost, and closes an empty one at once', async ({ page, mail }) => {
  await enter(page, mail);
  await write(page);
  await page.getByTestId('compose-close').click();
  await expect(composeWindow(page)).toHaveCount(0);

  await write(page);
  await field(page, 'subject').fill('Plates');
  await page.getByTestId('compose-close').click();
  await answer(page, 'webmail.common.cancel').click();
  await expect(composeWindow(page)).toBeVisible();
  await page.getByTestId('compose-close').click();
  await answer(page, 'webmail.compose.close_confirm').click();
  await expect(composeWindow(page)).toHaveCount(0);
});

test('closes by the back button of a phone, with the same question', async ({ page, mail }) => {
  test.skip(!isNarrow(page), 'only a narrow window is covered by the letter');
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await page.getByTestId('reply').click();
  await expect(letterText(page)).toHaveValue(/test tiles/);

  await page.evaluate(() => history.back());
  await answer(page, 'webmail.common.cancel').click();
  await expect(composeWindow(page)).toBeVisible();
  await page.evaluate(() => history.back());
  await answer(page, 'webmail.compose.close_confirm').click();
  await expect(composeWindow(page)).toHaveCount(0);
  await expect(page.getByTestId('letter')).toBeVisible();

  await page.getByTestId('back').click();
  await expect(page.getByTestId('letter-row').first()).toBeVisible();
});

test('floats over the mail, folds and keeps one letter', async ({ page, mail }) => {
  test.skip(isNarrow(page), 'a narrow window is covered by the letter');
  await started(page, mail);
  await letterText(page).evaluate((area: HTMLTextAreaElement) => area.setSelectionRange(5, 5));
  await page.getByTestId('compose-fold').click();
  await expect(letterText(page)).toBeHidden();
  await openLetter(page, GLAZE);
  await page.getByTestId('reply').click();
  await expect(letterText(page)).toBeFocused();
  await expect.poll(() => caretOf(page)).toBe(5);
  await expect(letterText(page)).toHaveValue('Yes to 120 plates.');
  await expect(field(page, 'subject')).toHaveValue('Plates');
});

test('asks before signing out with a letter, and forgets it after', async ({ page, mail }) => {
  test.skip(isNarrow(page), 'a narrow window is covered by the letter');
  await started(page, mail);
  await page.getByTestId('account').click();
  await page.getByTestId('sign-out').click();
  await answer(page, 'webmail.common.cancel').click();
  await expect(composeWindow(page)).toBeVisible();

  await page.getByTestId('account').click();
  await page.getByTestId('sign-out').click();
  await answer(page, 'webmail.compose.close_confirm').click();
  await signInAgain(page);
  await expect(composeWindow(page)).toHaveCount(0);
});

test('offers nothing to write with when the server cannot send', async ({ page, mail }) => {
  mail.canSend = false;
  await enter(page, mail);
  await openLetter(page, GLAZE);
  await expect(page.getByTestId('attachment').first()).toBeVisible();
  await expect(page.getByTestId('reply')).toHaveCount(0);
  await expect(page.getByTestId('forward')).toHaveCount(0);
  await expect(page.getByTestId('compose')).toHaveCount(0);
});
