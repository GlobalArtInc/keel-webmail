import { expect, Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { ADDRESS } from './data';
import {
  address,
  attach,
  enter,
  field,
  isNarrow,
  letterText,
  openLetter,
  test,
  write,
} from './fixtures';

const GLAZE = 'Glaze samples for the hotel order';

async function smallest(page: Page): Promise<number> {
  return page.evaluate(() =>
    Math.min(
      ...[...document.querySelectorAll('body *')]
        .filter((element) =>
          [...element.childNodes].some((node) => node.nodeType === 3 && node.textContent?.trim()),
        )
        .filter((element) => element.checkVisibility())
        .map((element) => parseFloat(getComputedStyle(element).fontSize)),
    ),
  );
}

async function picture(page: Page, info: TestInfo, name: string): Promise<void> {
  await page.evaluate(() => document.fonts.ready);
  await page.screenshot({
    path: join(__dirname, 'screens', `${name}-${info.project.name}.png`),
    animations: 'disabled',
  });
}

for (const scheme of ['dark', 'light'] as const) {
  test.describe(`screens, ${scheme}`, () => {
    test.use({ locale: 'ru-RU', colorScheme: scheme });

    test('the sign-in page and its error', async ({ page, mail }, info) => {
      mail.dictionary = 'built';
      await page.goto(`${mail.origin}/#${encodeURIComponent(ADDRESS)}`);
      await expect(page.getByTestId('submit')).toBeVisible();
      await picture(page, info, `sign-in-${scheme}`);
      await page.getByTestId('password').locator('input').fill('not the password');
      await page.getByTestId('submit').click();
      await expect(page.getByTestId('sign-in-problem')).toBeVisible();
      await picture(page, info, `sign-in-error-${scheme}`);
    });

    test('the list and a letter', async ({ page, mail }, info) => {
      mail.dictionary = 'built';
      await enter(page, mail);
      await picture(page, info, `list-${scheme}`);
      await openLetter(page, GLAZE);
      expect(await smallest(page)).toBeGreaterThanOrEqual(14);
      await expect(
        page.frameLocator('[data-testid="letter-body"]').getByText('Hi Anna,'),
      ).toBeVisible();
      await picture(page, info, `letter-${scheme}`);
    });

    test('a letter with notes, a copy and a long name of a file', async ({ page, mail }, info) => {
      mail.dictionary = 'built';
      mail.contents = {
        cc: [{ name: 'Clara Ortiz', address: 'clara@example.net' }],
        hasRemotePictures: true,
        isReduced: true,
        attachments: [
          {
            part: '2',
            name: `${'a long name '.repeat(12)}.pdf`,
            type: 'application/pdf',
            size: 900,
          },
        ],
      };
      await enter(page, mail);
      await openLetter(page, GLAZE);
      await expect(page.getByTestId('attachment')).toBeVisible();
      expect(await smallest(page)).toBeGreaterThanOrEqual(14);
      const view = await page.getByTestId('letter').boundingBox();
      const file = await page.getByTestId('attachment').boundingBox();
      expect(file!.x + file!.width).toBeLessThanOrEqual(view!.x + view!.width);
      await picture(page, info, `letter-notes-${scheme}`);
    });

    test('the window of a letter, empty, filled and refused', async ({ page, mail }, info) => {
      mail.dictionary = 'built';
      mail.holdLaterPieces();
      await enter(page, mail);
      if (!isNarrow(page)) {
        await openLetter(page, GLAZE);
      }
      await write(page);
      await picture(page, info, `compose-empty-${scheme}`);

      await address(page, 'to', 'Daniel Okafor <daniel@okafor.example.net>');
      await address(page, 'cc', 'Priya Raman <priya@example.net>');
      await field(page, 'subject').fill('Hotel order: glaze no. 2 is approved');
      await letterText(page).fill(
        'Hi Daniel,\n\nYes to no. 2, and yes to 120 plates by March 6.\nPlease leave no. 3 out.',
      );
      await attach(
        page,
        {
          name: 'Order 118 with stamp.pdf',
          mimeType: 'application/pdf',
          buffer: Buffer.alloc(320_000),
        },
        {
          name: 'Hotel tables, from the window side.jpg',
          mimeType: 'image/jpeg',
          buffer: Buffer.alloc(900_000),
        },
      );
      await expect(page.getByTestId('compose-uploading')).toBeVisible();
      await expect.poll(() => mail.pieces).toEqual([0, 0, 524_288]);
      expect(await smallest(page)).toBeGreaterThanOrEqual(14);
      await picture(page, info, `compose-uploading-${scheme}`);

      await address(page, 'to', 'daniel at okafor');
      await expect(page.getByTestId('compose-to').locator('phx-chip')).toHaveCount(2);
      await picture(page, info, `compose-recipient-error-${scheme}`);
    });

    test('a letter of unknown outcome', async ({ page, mail }, info) => {
      mail.dictionary = 'built';
      mail.sendAnswers.push('unknown');
      await enter(page, mail);
      await openLetter(page, GLAZE);
      await page.getByTestId('reply').click();
      await expect(letterText(page)).toHaveValue(/test tiles/);
      await page.getByTestId('compose-send').click();
      await expect(page.getByTestId('compose-unknown')).toBeVisible();
      expect(await smallest(page)).toBeGreaterThanOrEqual(14);
      await picture(page, info, `compose-unknown-${scheme}`);
    });
  });
}
