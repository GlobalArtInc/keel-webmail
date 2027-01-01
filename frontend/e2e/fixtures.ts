import { expect, Locator, Page, test as base } from '@playwright/test';
import { NOW } from './data';
import { FakeMail } from './fake-mail';

export interface Fixtures {
  mail: FakeMail;
  violations: string[];
}

export const test = base.extend<Fixtures>({
  mail: async ({ page }, use) => {
    const mail = new FakeMail();
    await mail.start();
    await page.clock.install({ time: NOW });
    await use(mail);
    await mail.stop();
    expect(mail.problems, 'what broke the contracts').toEqual([]);
  },
  violations: [
    async ({ page }, use) => {
      const violations: string[] = [];
      await page.exposeFunction('reportViolation', (violation: string) =>
        violations.push(violation),
      );
      await page.addInitScript(() => {
        document.addEventListener('securitypolicyviolation', (event) => {
          const report = (window as unknown as Reporting).reportViolation;
          report(`${event.violatedDirective} ${event.blockedURI}`);
        });
      });
      page.on('pageerror', (error) => violations.push(error.message));
      await use(violations);
      expect(violations, 'what the policy of the page refused, and errors').toEqual([]);
    },
    { auto: true },
  ],
});

export interface Reporting {
  reportViolation(violation: string): void;
}

export function isNarrow(page: Page): boolean {
  return (page.viewportSize()?.width ?? 0) <= 640;
}

export async function enter(page: Page, mail: FakeMail, prefix = '/'): Promise<void> {
  mail.signedIn = true;
  await page.goto(`${mail.origin}${prefix}`);
  await expect(rows(page).first()).toBeVisible();
}

export function rows(page: Page): Locator {
  return page.getByTestId('letter-row');
}

export function row(page: Page, text: string): Locator {
  return rows(page).filter({ hasText: text });
}

export function folder(page: Page, name: string): Locator {
  return page.locator(`[data-testid="folder"][data-folder="${name}"]`);
}

export async function chooseFolder(page: Page, name: string): Promise<void> {
  if (isNarrow(page)) {
    await page.locator('phx-topbar button').first().click();
  }
  await folder(page, name).getByRole('button').click();
}

export async function openLetter(page: Page, subject: string): Promise<void> {
  await row(page, subject).locator('.hit').click();
  await expect(page.getByTestId('letter')).toBeVisible();
}

export type Doing = 'archive' | 'delete' | 'spam' | 'mark-unread';

export async function act(page: Page, doing: Doing): Promise<void> {
  const button = page.getByTestId(doing);
  if (await button.isVisible()) {
    await button.click();
    return;
  }
  await page.locator('phx-toolbar .more').click();
  const key = `webmail.letter.${doing.replace('-', '_')}`;
  await page.getByRole('menuitem', { name: key, exact: true }).click();
}
