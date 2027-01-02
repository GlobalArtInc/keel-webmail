import { Contents, Person, Recipient } from '../api/contracts.generated';

export const MOST_PEOPLE = 100;

const ADDRESS = /^[A-Za-z0-9!#$%&'*+/=?^_`{|}~.-]+@[^\s@<>()[\]\\,;:"]+$/;
const NAMED = /^(.*)<([^<>]*)>$/;

export interface Answered {
  to: string[];
  cc: string[];
}

export function splitList(text: string): string[] {
  const parts: string[] = [];
  let held = '';
  let isQuoted = false;
  let isAngled = false;
  for (let index = 0; index < text.length; index += 1) {
    const sign = text[index];
    const isLineEnd = sign === '\n' || sign === '\r';
    const isSeparator = !isQuoted && !isAngled && (sign === ',' || sign === ';');
    if (isLineEnd || isSeparator) {
      parts.push(held);
      held = '';
      isQuoted = false;
      isAngled = false;
      continue;
    }
    if (isQuoted && sign === '\\') {
      held += sign + (text[index + 1] ?? '');
      index += 1;
      continue;
    }
    if (sign === '"') {
      isQuoted = !isQuoted;
    } else if (!isQuoted && (sign === '<' || sign === '>')) {
      isAngled = sign === '<';
    }
    held += sign;
  }
  parts.push(held);
  return parts.map((part) => part.trim()).filter((part) => part !== '');
}

export function recipientOf(label: string): Recipient | null {
  const text = label.trim();
  const named = NAMED.exec(text);
  const address = (named ? named[2] : text).trim();
  const name = named ? nameIn(named[1].trim()) : '';
  return name !== null && ADDRESS.test(address) ? { name, address } : null;
}

export function labelOf(person: Person): string {
  const name = person.name.replace(/[\p{Cc}\s]+/gu, ' ').trim();
  if (name === '' || name.toLowerCase() === person.address.toLowerCase()) {
    return person.address;
  }
  const shown = /[,;<>"\\]/.test(name) ? `"${name.replace(/["\\]/g, '\\$&')}"` : name;
  return `${shown} <${person.address}>`;
}

export function keyOf(label: string): string {
  return (recipientOf(label)?.address ?? label).toLowerCase();
}

export function unique(labels: string[]): string[] {
  const seen = new Set<string>();
  return labels.filter((label) => {
    const key = keyOf(label);
    const isNew = !seen.has(key);
    seen.add(key);
    return isNew;
  });
}

export function tidied(labels: string[]): string[] {
  return unique(rejoined(labels).flatMap(splitList));
}

export function replyPeople(original: Contents, me: string, isForAll: boolean): Answered {
  const mine = me.toLowerCase();
  const isMine = (person: Person) => person.address.toLowerCase() === mine;
  const others = (people: Person[]) => people.filter((person) => !isMine(person)).map(labelOf);
  const from = original.from ? [original.from] : [];
  const asked = original.replyTo.length > 0 ? original.replyTo : from;
  const first = from.some(isMine) ? original.to : asked;
  const one = { to: unique(first.map(labelOf)), cc: [] };
  if (!isForAll) {
    return one;
  }
  const to = unique([...others(first), ...others(original.to)]);
  const taken = new Set(to.map(keyOf));
  const cc = unique(others(original.cc)).filter((label) => !taken.has(keyOf(label)));
  return to.length + cc.length > 0 ? { to, cc } : one;
}

export function hasOthers(original: Contents, me: string): boolean {
  const one = new Set(replyPeople(original, me, false).to.map(keyOf));
  const all = replyPeople(original, me, true);
  return original.hasMorePeople || [...all.to, ...all.cc].some((label) => !one.has(keyOf(label)));
}

export function refusedIn(labels: string[], refused: string[]): string[] {
  const addresses = new Set(refused.map((address) => address.toLowerCase()));
  return labels.filter((label) => addresses.has(keyOf(label)));
}

function nameIn(text: string): string | null {
  if (text.length > 1 && text.startsWith('"') && text.endsWith('"')) {
    return text.slice(1, -1).replace(/\\(.)/g, '$1');
  }
  return /[<>"]/.test(text) ? null : text;
}

function rejoined(labels: string[]): string[] {
  const joined: string[] = [];
  let open: string | null = null;
  for (const label of labels) {
    const held: string = open === null ? label : `${open}, ${label}`;
    const quotes = held.replace(/\\./g, '').split('"').length - 1;
    if (quotes % 2 === 1) {
      open = held;
    } else {
      joined.push(held);
      open = null;
    }
  }
  return open === null ? joined : [...joined, open];
}
