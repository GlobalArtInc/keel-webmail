import { Changes, Flag, Letter, Letters, Mark } from '../api/contracts.generated';

export interface Listing {
  folder: string;
  uidValidity: number;
  highestModSeq: string | null;
  next: string | null;
  total: number;
  letters: Letter[];
}

export interface ShownRange {
  from: number | null;
  to: number | null;
}

export function listingOf(folder: string, page: Letters): Listing {
  return {
    folder,
    uidValidity: page.uidValidity,
    highestModSeq: page.highestModSeq ?? null,
    next: page.next ?? null,
    total: page.total,
    letters: newestFirst(page.letters),
  };
}

export function appended(listing: Listing, page: Letters): Listing | null {
  if (page.uidValidity !== listing.uidValidity) {
    return null;
  }
  return {
    ...listing,
    next: page.next ?? null,
    total: page.total,
    letters: merged(listing.letters, page.letters),
  };
}

export function changed(listing: Listing, changes: Changes): Listing | null {
  if (changes.reload || changes.uidValidity !== listing.uidValidity) {
    return null;
  }
  const gone = new Set(changes.vanished);
  const flags = new Map(changes.changed.map((letter) => [letter.uid, letter.flags]));
  const kept = listing.letters
    .filter((letter) => !gone.has(letter.uid))
    .map((letter) => {
      const now = flags.get(letter.uid);
      return now === undefined ? letter : { ...letter, flags: now };
    });
  return {
    ...listing,
    highestModSeq: changes.highestModSeq ?? null,
    total: changes.total,
    letters: merged(kept, changes.added),
  };
}

export function shownRange(listing: Listing): ShownRange {
  const uids = listing.letters.map((letter) => letter.uid);
  if (uids.length === 0) {
    return { from: null, to: null };
  }
  return { from: Math.min(...uids), to: Math.max(...uids) };
}

export function marked(listing: Listing, uid: number, mark: Mark, on: boolean): Listing {
  return {
    ...listing,
    letters: listing.letters.map((letter) =>
      letter.uid === uid ? { ...letter, flags: withFlag(letter.flags, mark, on) } : letter,
    ),
  };
}

export function without(listing: Listing, uids: ReadonlySet<number>): Listing {
  return { ...listing, letters: listing.letters.filter((letter) => !uids.has(letter.uid)) };
}

export function restored(listing: Listing, letter: Letter): Listing {
  return { ...listing, letters: merged(listing.letters, [letter]) };
}

export function has(letter: Letter, flag: Flag): boolean {
  return letter.flags.includes(flag);
}

function withFlag(flags: Flag[], mark: Mark, on: boolean): Flag[] {
  const others = flags.filter((flag) => flag !== mark);
  return on ? [...others, mark] : others;
}

function merged(held: Letter[], more: Letter[]): Letter[] {
  const letters = new Map(held.map((letter) => [letter.uid, letter]));
  for (const letter of more) {
    letters.set(letter.uid, letter);
  }
  return newestFirst([...letters.values()]);
}

function newestFirst(letters: Letter[]): Letter[] {
  return [...letters].sort((left, right) => right.uid - left.uid);
}
