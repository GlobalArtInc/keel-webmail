import { expect } from '@playwright/test';
import { openLetter, rows, test as base } from '../fixtures';
import { Front } from './front';

const READER = 'reader@example.org';
const PASSWORD = 'correct horse battery';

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
