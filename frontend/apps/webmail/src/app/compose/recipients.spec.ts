import { Contents } from '../api/contracts.generated';
import { hasOthers, labelOf, recipientOf, replyPeople, splitList, tidied } from './recipients';

const ME = 'anna@example.org';

function letter(more: Partial<Contents> = {}): Contents {
  return {
    attachments: [],
    cc: [{ name: 'Clara', address: 'clara@example.org' }],
    from: { name: 'Daniel', address: 'daniel@example.org' },
    hasMorePeople: false,
    hasRemotePictures: false,
    isReduced: false,
    replyTo: [],
    size: 1,
    subject: 'Tiles',
    to: [
      { name: 'Anna', address: 'ANNA@example.org' },
      { name: 'Priya', address: 'priya@example.org' },
    ],
    uid: 1,
    ...more,
  };
}

describe('a list of recipients', () => {
  it('is divided at commas, semicolons and line ends, but not inside quotes or brackets', () => {
    expect(splitList('"Office, Front" <o@example.org>; b@example.org\r\nc@example.org,')).toEqual([
      '"Office, Front" <o@example.org>',
      'b@example.org',
      'c@example.org',
    ]);
    expect(splitList('"an open quote\nb@example.org')).toEqual(['"an open quote', 'b@example.org']);
  });

  it('keeps a lone quote or bracket from joining what follows', () => {
    expect(splitList('6" tile <a@example.org>, "Office, Front" <o@example.org>')).toEqual([
      '6" tile <a@example.org>',
      '"Office, Front" <o@example.org>',
    ]);
    for (const stray of ['6" tile <a@example.org>', '"Ann <a@example.org>', 'Ann <a@example.org']) {
      expect(tidied([stray, 'b@example.org'])).toEqual([stray, 'b@example.org']);
    }
  });

  it('reads a name with an address or an address, and nothing else', () => {
    expect(recipientOf('"Say \\"hi\\"" <a@example.org>')).toEqual({
      name: 'Say "hi"',
      address: 'a@example.org',
    });
    expect(recipientOf(' a@example.org ')).toEqual({ name: '', address: 'a@example.org' });
    for (const broken of ['anna', 'a@', '@b', 'a b@example.org', 'я@example.org', 'x <a> <b@c>']) {
      expect(recipientOf(broken)).toBeNull();
    }
  });

  it('writes a person so that the label reads back', () => {
    const person = { name: 'Harbour Hotel, <Front>\r\n"Office"', address: 'o@example.org' };
    expect(recipientOf(labelOf(person))).toEqual({
      name: 'Harbour Hotel, <Front> "Office"',
      address: 'o@example.org',
    });
    expect(labelOf({ name: '', address: 'o@example.org' })).toBe('o@example.org');
  });

  it('drops repeats in any case and joins a name divided inside its quotes', () => {
    expect(tidied(['a@example.org', 'Ann <A@example.org>', 'b@example.org'])).toEqual([
      'a@example.org',
      'b@example.org',
    ]);
    expect(tidied(['"Doe', 'John" <j@example.org>'])).toEqual(['"Doe, John" <j@example.org>']);
  });
});

describe('an answer', () => {
  it('goes to the address to reply to, else to the sender', () => {
    expect(replyPeople(letter(), ME, false).to).toEqual(['Daniel <daniel@example.org>']);
    const replyTo = [{ name: '', address: 'desk@example.org' }];
    expect(replyPeople(letter({ replyTo }), ME, false).to).toEqual(['desk@example.org']);
  });

  it('to an own letter goes to those it went to', () => {
    const own = letter({
      from: { name: 'Anna', address: ME },
      to: [{ name: '', address: 'ben@example.org' }],
    });
    expect(replyPeople(own, ME, false).to).toEqual(['ben@example.org']);
  });

  it('to all takes the others once, without oneself', () => {
    const cc = [
      { name: '', address: 'priya@example.org' },
      { name: '', address: 'clara@example.org' },
    ];
    expect(replyPeople(letter({ cc }), ME, true)).toEqual({
      to: ['Daniel <daniel@example.org>', 'Priya <priya@example.org>'],
      cc: ['clara@example.org'],
    });
  });

  it('offers to answer all only when there is somebody else', () => {
    const alone = letter({ cc: [], to: [{ name: '', address: ME }] });
    expect(hasOthers(alone, ME)).toBe(false);
    expect(hasOthers({ ...alone, hasMorePeople: true }, ME)).toBe(true);
    expect(hasOthers(letter(), ME)).toBe(true);
  });
});
