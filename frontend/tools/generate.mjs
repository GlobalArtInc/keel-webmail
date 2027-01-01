import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { compile } from 'json-schema-to-typescript';

const contracts = new URL('../../contracts/', import.meta.url);
const target = new URL('../apps/webmail/src/app/api/contracts.generated.ts', import.meta.url);
const renamed = { Event: 'MailEvent' };
const dropped = new Set(['$schema', 'default', 'minItems', 'maxItems']);
const definitions = {};

function add(name, schema) {
  const held = definitions[name];
  const definition = { ...schema, title: name };
  if (held !== undefined && JSON.stringify(held) !== JSON.stringify(definition)) {
    throw new Error(`two different types are called ${name}`);
  }
  definitions[name] = definition;
}

const files = readdirSync(contracts)
  .filter((file) => file.endsWith('.json'))
  .sort();
for (const file of files) {
  const text = readFileSync(new URL(file, contracts), 'utf8');
  const schema = JSON.parse(text, (key, value) => (dropped.has(key) ? undefined : value));
  const { $defs = {}, title, ...root } = schema;
  for (const [name, definition] of Object.entries($defs)) {
    add(name, definition);
  }
  add(renamed[title] ?? title, root);
}

const whole = { title: 'Contracts', type: 'object', $defs: definitions };
const types = await compile(whole, 'Contracts', {
  unreachableDefinitions: true,
  additionalProperties: false,
  bannerComment: '',
  style: { singleQuote: true, printWidth: 100 },
});
const clean = types
  .replace(/\/\*[\s\S]*?\*\/\n?/g, '')
  .replace(/export interface Contracts \{\}\n/, '')
  .trim();
writeFileSync(target, `${clean}\n`);
