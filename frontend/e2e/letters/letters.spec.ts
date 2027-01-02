import { expect, Page, test as base } from '@playwright/test';
import { Answered, FRAME, hostile, PICTURE } from './answered';
import { Outside } from './outside';

interface Fixtures {
  answered: Answered;
  ran: string[];
  asked: string[];
}

interface WorkerFixtures {
  outside: Outside;
}

const test = base.extend<Fixtures, WorkerFixtures>({
  outside: [
    async ({ browserName }, use) => {
      if (browserName !== 'chromium') {
        throw new Error('only Chromium can be told where the outside is');
      }
      const outside = new Outside();
      await outside.start();
      await use(outside);
      await outside.stop();
    },
    { scope: 'worker' },
  ],
  launchOptions: [
    async ({ outside }, use) => {
      await use({ args: [`--host-resolver-rules=MAP *.example 127.0.0.1:${outside.port}`] });
    },
    { scope: 'worker' },
  ],
  answered: async ({ page, outside }, use) => {
    page.setDefaultTimeout(10_000);
    outside.reached.length = 0;
    const directory = process.env['LETTERS'];
    if (!directory) {
      throw new Error('LETTERS names no directory with the answers of the stand');
    }
    const answered = new Answered(directory);
    await answered.start();
    await use(answered);
    await answered.stop();
  },
  ran: async ({ page, context }, use) => {
    const ran: string[] = [];
    page.on('dialog', (dialog) => {
      ran.push(`a dialog: ${dialog.message()}`);
      void dialog.dismiss();
    });
    context.on('page', (other) => ran.push(`a window: ${other.url()}`));
    await use(ran);
  },
  asked: async ({ context, answered }, use) => {
    const asked: string[] = [];
    context.on('request', (request) => {
      if (!request.url().startsWith(`${answered.origin}/`)) {
        asked.push(request.url());
      }
    });
    await use(asked);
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
    ran,
    asked,
    outside,
  }) => {
    answered.show(letter);
    await open(page, answered);
    expect(await look(page, (opened) => opened.body.innerText.trim().length)).toBeGreaterThan(0);
    expect(ran).toEqual([]);
    expect(asked).toEqual([]);
    expect(outside.reached).toEqual([]);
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
    ran,
    outside,
  }) => {
    answered.showUncleaned(letter);
    await open(page, answered);
    expect(ran).toEqual([]);
    expect(outside.reached).toEqual([]);
    expect(answered.asked[0]).toBe(FRAME);
  });
}

test('a letter neither cleaned nor held does run and reach outside', async ({
  page,
  answered,
  ran,
  outside,
}) => {
  answered.showUncleaned('script');
  answered.holdNothing();
  await open(page, answered);
  expect(ran).not.toEqual([]);
  answered.showUncleaned('pictures');
  await open(page, answered);
  expect(outside.reached).not.toEqual([]);
});

test('a picture that came with the letter is shown', async ({ page, answered, asked }) => {
  answered.show('attached');
  await open(page, answered);
  expect(asked).toEqual([]);
  expect(answered.asked).toHaveLength(2);
  expect(answered.asked[1]).toContain(`${PICTURE}?folder=Bodies&`);
  expect(await look(page, (opened) => opened.images[0].naturalWidth)).toBe(1);
});

test('the address a link hides stands next to it', async ({ page, answered }) => {
  answered.show('leaving');
  await open(page, answered);
  const text = await look(page, (opened) => opened.body.innerText);
  expect(text.replace(/\s+/g, ' ')).toContain('https://bank.example/login');
  const notes = await look(page, (opened) =>
    [...opened.querySelectorAll('.real')].map((note) => {
      const { direction, unicodeBidi, fontSize } = getComputedStyle(note);
      return `${note.textContent} ${direction} ${unicodeBidi} ${fontSize}`;
    }),
  );
  expect(notes).toEqual([
    ...Array<string>(4).fill('evil.example ltr isolate-override 12px'),
    'moc.knab.evil.example ltr isolate-override 12px',
  ]);
});
