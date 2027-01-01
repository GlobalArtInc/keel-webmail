import { readFileSync } from 'node:fs';
import { LANGUAGES, published } from './words.mjs';

const source = readFileSync(
  new URL('../apps/webmail/src/app/words/keys.ts', import.meta.url),
  'utf8',
);
const keys = [...source.matchAll(/'(webmail\.[a-z0-9_.]+)'/g)].map((found) => found[1]);
if (keys.length === 0) {
  throw new Error('no keys were found in the list of keys');
}

function placeholders(text) {
  return [...text.matchAll(/\{(\w+)\}/g)]
    .map((found) => found[1])
    .sort()
    .join(', ');
}

const { words } = await published();
const problems = [];
for (const key of keys) {
  const missing = LANGUAGES.filter((language) => !(key in words[language]));
  if (missing.length > 0) {
    problems.push(`${key}: no text in ${missing.join(', ')}`);
    continue;
  }
  const named = new Set(LANGUAGES.map((language) => placeholders(words[language][key])));
  if (named.size > 1) {
    problems.push(`${key}: the languages name different placeholders`);
  }
}

if (problems.length > 0) {
  console.error(`${problems.length} of ${keys.length} keys are not ready in the published release`);
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log(`all ${keys.length} keys are published in ${LANGUAGES.join(' and ')}`);
