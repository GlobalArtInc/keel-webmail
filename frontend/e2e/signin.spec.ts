import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, Page } from '@playwright/test';
import { ADDRESS, PASSWORD } from './data';
import { FakeMail } from './fake-mail';
import { chooseFolder, enter, isNarrow, rows, test } from './fixtures';

const login = (page: Page) => page.getByTestId('login').locator('input');
const password = (page: Page) => page.getByTestId('password').locator('input');
const problem = (page: Page) => page.getByTestId('sign-in-problem');

async function submit(page: Page, secret: string): Promise<void> {
  await login(page).fill(ADDRESS);
  await password(page).fill(secret);
  await page.getByTestId('submit').click();
}

const signIns = (mail: FakeMail) => mail.requests.filter((each) => each.path.endsWith('sign-in'));

test('says why a sign-in failed and then lets the person in', async ({ page, mail }) => {
  await page.goto(mail.origin);
  await submit(page, 'wrong');
  await expect(problem(page)).toHaveAttribute('data-code', 'sign_in_failed');

  mail.refuseSignIn = { code: 'too_many_attempts', retryAfter: 120 };
  await submit(page, PASSWORD);
  await expect(problem(page)).toHaveAttribute('data-code', 'too_many_attempts');

  mail.refuseSignIn = { code: 'mail_unavailable' };
  await submit(page, PASSWORD);
  await expect(problem(page)).toHaveAttribute('data-code', 'mail_unavailable');

  mail.refuseSignIn = null;
  await submit(page, PASSWORD);
  await expect(rows(page).first()).toBeVisible();
  expect(signIns(mail).at(-1)?.body).toEqual({
    login: ADDRESS,
    password: PASSWORD,
    remember: true,
  });
});

test('takes the address from the hash and drops it after signing in', async ({ page, mail }) => {
  await page.goto(`${mail.origin}/#${encodeURIComponent(ADDRESS)}`);
  await expect(login(page)).toHaveValue(ADDRESS);
  await password(page).fill(PASSWORD);
  await page.getByTestId('remember').locator('label').click();
  await password(page).press('Enter');
  await expect(rows(page).first()).toBeVisible();
  expect(page.url()).toBe(`${mail.origin}/`);
  expect(signIns(mail).at(-1)?.body).toMatchObject({ remember: false });
});

test('lives under /webmail/ as well', async ({ page, mail }) => {
  await page.goto(`${mail.origin}/webmail/`);
  await submit(page, PASSWORD);
  await expect(rows(page).first()).toBeVisible();
  await rows(page).first().locator('.hit').click();
  await expect(
    page.frameLocator('[data-testid="letter-body"]').getByText('Hi Anna,'),
  ).toBeVisible();
  const outside = mail.requests.filter((each) => !each.path.startsWith('/webmail/'));
  expect(outside).toEqual([]);
});

test('goes back to the sign-in page when the session is over', async ({ page, mail }) => {
  await enter(page, mail);
  mail.signedIn = false;
  await chooseFolder(page, 'Archive');
  await expect(page.getByTestId('session-ended')).toBeVisible();
  await expect(login(page)).toBeVisible();
});

test('signs out from the menu of the mailbox', async ({ page, mail }) => {
  await enter(page, mail);
  await page.getByTestId('account').click();
  await page.getByTestId('sign-out').click();
  await expect(login(page)).toBeVisible();
  await expect(page.getByTestId('session-ended')).toHaveCount(0);
  expect(mail.signedIn).toBe(false);
});

test.describe('in a Russian browser', () => {
  test.use({ locale: 'ru-RU' });

  test('shows the Russian words, and the key where a word is missing', async ({ page, mail }) => {
    const key = 'webmail.signin.forgot_help';
    const published = join(__dirname, '..', 'words', 'ru.json');
    const help = (JSON.parse(readFileSync(published, 'utf8')) as Record<string, string>)[key];
    mail.dictionary = { [key]: help };
    await page.goto(`${mail.origin}/#${encodeURIComponent(ADDRESS)}`);
    await expect(page.getByText(help.replace('{domain}', 'example.org'))).toBeVisible();
    await expect(page.getByTestId('submit')).toHaveText('webmail.signin.submit');
    await expect(page.locator('html')).toHaveAttribute('lang', 'ru');
    expect(mail.requests.map((each) => each.path)).toContain('/words/ru.json');
    expect(isNarrow(page) ? 'narrow' : 'wide').toBe(test.info().project.name);
  });
});
