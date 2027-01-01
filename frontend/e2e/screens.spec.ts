import { expect, Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { ADDRESS } from './data';
import { enter, openLetter, test } from './fixtures';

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
  });
}
