import { Person } from '../api/contracts.generated';

export function nameOf(person: Person): string {
  return person.name.trim() || person.address;
}

export function initialsOf(text: string): string {
  const words = text
    .split('@')[0]
    .split(/[\s._-]+/)
    .filter((word) => /^[\p{L}\p{N}]/u.test(word));
  const letters =
    words.length > 1 ? [words[0], words[1]].map(first) : [...(words[0] ?? '?')].slice(0, 2);
  return letters.join('').toLocaleUpperCase();
}

function first(word: string): string {
  return [...word][0];
}
