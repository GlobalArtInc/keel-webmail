import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const LANGUAGES = ['en', 'ru'];
const ROOT = new URL('../', import.meta.url);
const PAUSES = [2000, 5000, 15_000, 30_000, 60_000, 60_000];

export function flatten(messages, prefix = '') {
  const keys = {};
  for (const [name, value] of Object.entries(messages)) {
    if (typeof value === 'string') {
      keys[prefix + name] = value;
    } else {
      Object.assign(keys, flatten(value, `${prefix}${name}.`));
    }
  }
  return keys;
}

function pause(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

async function ask(url, pauses) {
  for (let attempt = 0; ; attempt += 1) {
    let failure;
    try {
      const response = await fetch(url, {
        headers: { Accept: 'application/json', 'User-Agent': 'keel-webmail-words' },
        signal: AbortSignal.timeout(20_000),
      });
      if (response.ok) {
        return await response.json();
      }
      if (response.status === 404) {
        return null;
      }
      failure = `the answer was ${response.status}`;
      if (response.status !== 429 && response.status < 500) {
        throw new Error(`GET ${url} failed: ${failure}`);
      }
    } catch (error) {
      if (failure !== undefined) {
        throw error;
      }
      failure = error.cause?.code ? `${error.message}: ${error.cause.code}` : error.message;
    }
    if (attempt === pauses.length) {
      throw new Error(`GET ${url} failed: ${failure}`);
    }
    await pause(pauses[attempt]);
  }
}

export function committed(language) {
  return JSON.parse(readFileSync(new URL(`words/${language}.json`, ROOT)));
}

export async function published(pauses = PAUSES) {
  const { url, distribution, prefix } = JSON.parse(readFileSync(new URL('words.json', ROOT)));
  const release = await ask(`${url}/public/v1/ota/${distribution}/bundles`, pauses);
  const words = {};
  for (const language of LANGUAGES) {
    const messages = release === null ? {} : release.translations?.[language];
    if (typeof messages !== 'object' || messages === null) {
      throw new Error(`the release has no language ${language}`);
    }
    words[language] = Object.fromEntries(
      Object.entries(flatten(messages))
        .filter(([key, text]) => key.startsWith(`${prefix}.`) && text !== '')
        .sort(([left], [right]) => left.localeCompare(right)),
    );
  }
  return { version: release === null ? null : release.version, words };
}

async function main() {
  const { version, words } = await published();
  if (LANGUAGES.some((language) => Object.keys(words[language]).length === 0)) {
    throw new Error('the release has no words, the files are left as they are');
  }
  const directory = new URL('words/', ROOT);
  mkdirSync(directory, { recursive: true });
  for (const language of LANGUAGES) {
    const file = new URL(`${language}.json`, directory);
    writeFileSync(file, `${JSON.stringify(words[language], null, 2)}\n`);
    const count = Object.keys(words[language]).length;
    console.log(`${fileURLToPath(file)}: ${count} keys`);
  }
  console.log(`release ${version}`);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}
