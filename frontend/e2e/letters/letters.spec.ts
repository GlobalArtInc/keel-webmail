import { expect, Page, test as base } from '@playwright/test';
import { Answered, FRAME, hostile, PICTURE } from './answered';

interface Fixtures {
  answered: Answered;
  strangers: string[];
}

const test = base.extend<Fixtures>({
  answered: async ({ page }, use) => {
    page.setDefaultTimeout(10_000);
    const directory = process.env['LETTERS'];
    if (!directory) {
      throw new Error('LETTERS names no directory with the answers of the stand');
    }
    const answered = new Answered(directory);
    await answered.start();
    await use(answered);
    await answered.stop();
  },
  strangers: async ({ page, context, answered }, use) => {
    const strangers: string[] = [];
    page.on('dialog', (dialog) => {
      strangers.push(`a dialog: ${dialog.message()}`);
      void dialog.dismiss();
    });
    context.on('page', (other) => strangers.push(`a window: ${other.url()}`));
    context.on('request', (request) => {
      if (!request.url().startsWith(`${answered.origin}/`)) {
        strangers.push(`a request: ${request.url()}`);
      }
    });
    await use(strangers);
  },
});

async function open(page: Page, answered: Answered): Promise<void> {
  await page.goto(`${answered.origin}/webmail/`, { waitUntil: 'load' });
  await page.waitForTimeout(500);
  await page.mouse.move(40, 40);
  await page.keyboard.press('Tab');
  await page.waitForTimeout(500);
}

function look<T>(page: Page, what: (letter: Document) => T): Promise<T> {
  return page.evaluate(
    `(${what.toString()})(document.querySelector('iframe').contentDocument)`,
  ) as Promise<T>;
}

test('there are hostile letters to open', () => {
  expect(hostile.length).toBeGreaterThan(5);
});

for (const letter of [...hostile, 'deep', 'charset', 'html', 'plain']) {
  test(`the letter ${letter} runs nothing and asks for nothing`, async ({
    page,
    answered,
    strangers,
  }) => {
    answered.show(letter);
    await open(page, answered);
    expect(await look(page, (opened) => opened.body.innerText.trim().length)).toBeGreaterThan(0);
    expect(strangers).toEqual([]);
    expect(answered.asked).toEqual([FRAME]);
    const height = await look(page, (opened) => opened.documentElement.scrollHeight);
    expect(height).toBeLessThan(5000);
    const links = await look(page, (opened) =>
      [...opened.links].map((link) => `${link.protocol} ${link.target} ${link.rel}`),
    );
    for (const link of links) {
      expect(link).toMatch(/^(https?|mailto): _blank noopener noreferrer nofollow$/);
    }
  });
}

for (const letter of hostile) {
  test(`the frame alone holds the letter ${letter}, were it not cleaned`, async ({
    page,
    answered,
    strangers,
  }) => {
    answered.showUncleaned(letter);
    await open(page, answered);
    expect(strangers).toEqual([]);
    expect(answered.asked[0]).toBe(FRAME);
  });
}

test('a picture that came with the letter is shown', async ({ page, answered, strangers }) => {
  answered.show('attached');
  await open(page, answered);
  expect(strangers).toEqual([]);
  expect(answered.asked).toHaveLength(2);
  expect(answered.asked[1]).toContain(`${PICTURE}?folder=Bodies&`);
  expect(await look(page, (opened) => opened.images[0].naturalWidth)).toBe(1);
});

test('the address a link hides stands next to it', async ({ page, answered }) => {
  answered.show('leaving');
  await open(page, answered);
  const text = await look(page, (opened) => opened.body.innerText);
  expect(text.replace(/\s+/g, ' ')).toContain('https://bank.example/login');
  expect(await look(page, (opened) => opened.querySelector('.real')?.textContent)).toBe(
    'evil.example',
  );
});
