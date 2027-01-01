import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const ALLOWED = new Set(['MIT', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', '0BSD', 'ISC']);
const FONTS = '@fontsource/';

const named = JSON.parse(readFileSync(new URL('licences.json', import.meta.url)));

function passes(expression) {
  return expression
    .replace(/[()]/g, '')
    .split(' OR ')
    .some((alternative) => alternative.split(' AND ').every((licence) => ALLOWED.has(licence)));
}

function listed(...more) {
  const report = execFileSync('pnpm', ['licenses', 'list', '--json', ...more], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  return Object.entries(JSON.parse(report)).flatMap(([licence, packages]) =>
    packages.map(({ name }) => ({ name, licence })),
  );
}

function refused(packages, exceptions) {
  return packages
    .filter(({ name, licence }) => !passes(licence))
    .filter(({ name, licence }) => !(name.startsWith(FONTS) && licence === 'OFL-1.1'))
    .filter(({ name, licence }) => !exceptions[name]?.includes(licence))
    .map(({ name, licence }) => `${name}: ${licence}`);
}

const problems = [
  ...refused(listed('--prod'), {}).map((line) => `shipped to the browser, ${line}`),
  ...refused(listed(), named),
];

if (problems.length > 0) {
  console.error('dependencies under a licence that nobody decided on:');
  console.error(problems.sort().join('\n'));
  process.exit(1);
}
console.log('every dependency is under a licence that is allowed');
