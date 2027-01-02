import { expect, Page } from '@playwright/test';
import { ADDRESS } from './data';
import {
  address,
  attach,
  composeWindow,
  enter,
  isNarrow,
  openLetter,
  test,
  write,
} from './fixtures';

interface Finding {
  id: string;
  nodes: string[];
}

interface Axe {
  run(context: Document, options: object): Promise<AxeResults>;
}

interface AxeResults {
  violations: AxeViolation[];
}

interface AxeViolation {
  id: string;
  nodes: AxeNode[];
}

interface AxeNode {
  target: string[];
}

interface WithAxe {
  axe: Axe;
}

async function findings(page: Page): Promise<Finding[]> {
  await page.addScriptTag({ path: require.resolve('axe-core/axe.min.js') });
  await page.evaluate(() => document.fonts.ready);
  return page.evaluate(async () => {
    const results = await (window as unknown as WithAxe).axe.run(document, {
      iframes: false,
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
    });
    return results.violations.map((violation) => ({
      id: violation.id,
      nodes: violation.nodes.map((node) => node.target.join(' ')),
    }));
  });
}

for (const scheme of ['dark', 'light'] as const) {
  test.describe(`accessibility, ${scheme}`, () => {
    test.use({ bypassCSP: true, colorScheme: scheme });

    test('the sign-in page', async ({ page, mail }) => {
      mail.dictionary = 'built';
      await page.goto(`${mail.origin}/#${encodeURIComponent(ADDRESS)}`);
      await page.getByTestId('password').locator('input').fill('not the password');
      await page.getByTestId('submit').click();
      await expect(page.getByTestId('sign-in-problem')).toBeVisible();
      expect(await findings(page)).toEqual([]);
    });

    test('the mailbox, a letter and the folders', async ({ page, mail }) => {
      mail.dictionary = 'built';
      await enter(page, mail);
      expect(await findings(page)).toEqual([]);
      await openLetter(page, 'Glaze samples');
      expect(await findings(page)).toEqual([]);
      if (isNarrow(page)) {
        await page.getByTestId('back').click();
        await page.locator('phx-topbar button').first().click();
        await expect(page.getByTestId('folder').first()).toBeVisible();
        expect(await findings(page)).toEqual([]);
      }
    });

    test('the window of a letter, with a file and an error', async ({ page, mail }) => {
      mail.dictionary = 'built';
      await enter(page, mail);
      await write(page);
      await address(page, 'to', 'not an address');
      await attach(page, { name: 'one.txt', mimeType: 'text/plain', buffer: Buffer.from('one') });
      await expect(page.getByTestId('compose-send')).toBeEnabled();
      await expect(composeWindow(page)).toBeVisible();
      expect(await findings(page)).toEqual([]);
    });
  });
}
