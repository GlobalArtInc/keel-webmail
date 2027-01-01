import { Changes, Letter } from '../api/contracts.generated';
import { appended, changed, listingOf, shownRange, without } from './listing';

function letter(uid: number): Letter {
  return { uid, flags: [], to: [], subject: '', hasAttachments: false, size: 1, start: '' };
}

const listing = listingOf('INBOX', {
  uidValidity: 7,
  highestModSeq: '10',
  next: '7.3',
  total: 4,
  letters: [letter(3), letter(5)],
});

const quiet: Changes = {
  uidValidity: 7,
  highestModSeq: '11',
  total: 4,
  changed: [],
  vanished: [],
  added: [],
  reload: false,
};

const uids = (letters: Letter[] | undefined) => letters?.map((each) => each.uid);

describe('a page of letters', () => {
  it('goes from the newest to the oldest and names the range it shows', () => {
    expect(uids(listing.letters)).toEqual([5, 3]);
    expect(shownRange(listing)).toEqual({ from: 3, to: 5 });
    expect(shownRange({ ...listing, letters: [] })).toEqual({ from: null, to: null });
  });

  it('takes the next page without repeating a letter', () => {
    const page = { uidValidity: 7, total: 4, letters: [letter(3), letter(2)] };
    expect(uids(appended(listing, page)?.letters)).toEqual([5, 3, 2]);
  });

  it('is given up when the folder was made anew', () => {
    expect(appended(listing, { uidValidity: 8, total: 0, letters: [] })).toBeNull();
    expect(changed(listing, { ...quiet, uidValidity: 8 })).toBeNull();
    expect(changed(listing, { ...quiet, reload: true })).toBeNull();
  });

  it('catches up with what came, changed and went', () => {
    const now = changed(listing, {
      ...quiet,
      vanished: [3],
      changed: [{ uid: 5, flags: ['seen'] }],
      added: [letter(6)],
    });
    expect(uids(now?.letters)).toEqual([6, 5]);
    expect(now?.letters[1].flags).toEqual(['seen']);
    expect(now?.highestModSeq).toBe('11');
  });

  it('hides a letter that is on its way out', () => {
    expect(uids(without(listing, new Set([5])).letters)).toEqual([3]);
  });
});
