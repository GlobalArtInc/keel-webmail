import { Folder, Letter } from '../apps/webmail/src/app/api/contracts.generated';

export const NOW = new Date('2027-01-15T12:00:00Z');
export const ADDRESS = 'anna@example.org';
export const PASSWORD = 'a password of a test';

export function folders(): Folder[] {
  const folder = (name: string, more: Partial<Folder> = {}): Folder => ({
    folder: name,
    name: name.split('/').at(-1) ?? name,
    parent: name.includes('/') ? name.slice(0, name.lastIndexOf('/')) : null,
    role: null,
    canOpen: true,
    ...more,
  });
  return [
    folder('INBOX', { role: 'inbox' }),
    folder('Drafts', { role: 'drafts' }),
    folder('Sent', { role: 'sent' }),
    folder('Archive', { role: 'archive' }),
    folder('Junk', { role: 'junk' }),
    folder('Trash', { role: 'trash' }),
    folder('Hotel orders'),
    folder('Suppliers', { canOpen: false }),
    folder('Suppliers/Invoices'),
  ];
}

export interface Sample {
  uid: number;
  name: string;
  address: string;
  subject: string;
  start: string;
  at: string;
  flags?: Letter['flags'];
  attached?: boolean;
}

export function letter(sample: Sample): Letter {
  return {
    uid: sample.uid,
    flags: sample.flags ?? ['seen'],
    from: { name: sample.name, address: sample.address },
    to: [
      { name: 'Anna Keller', address: ADDRESS },
      { name: 'Priya Raman', address: 'priya@example.net' },
    ],
    subject: sample.subject,
    received: sample.at,
    hasAttachments: sample.attached ?? false,
    size: 4096,
    start: sample.start,
  };
}

export function inbox(): Letter[] {
  return [
    letter({
      uid: 8,
      name: 'Priya Raman',
      address: 'priya@example.net',
      subject: 'Can we move Thursday to 15:00?',
      start: 'My train gets in later than I planned. Would three o’clock still work for you?',
      at: '2027-01-15T11:58:00Z',
      flags: [],
    }),
    letter({
      uid: 7,
      name: 'Daniel Okafor',
      address: 'daniel@okafor.example.net',
      subject: 'Glaze samples for the hotel order',
      start: 'The three test tiles came out of the kiln this morning.',
      at: '2027-01-15T11:42:00Z',
      flags: ['seen', 'flagged'],
      attached: true,
    }),
    letter({
      uid: 6,
      name: 'Northwind Packaging',
      address: 'billing@northwind.example.net',
      subject: 'Invoice 2027-0113 for 240 boxes',
      start: 'Your invoice is attached. Please pay it by January 27.',
      at: '2027-01-15T09:03:00Z',
      flags: [],
      attached: true,
    }),
    letter({
      uid: 5,
      name: 'Harbour Hotel, Front Office',
      address: 'office@harbour.example.net',
      subject: 'Re: Breakfast plates, 120 pieces, delivery before the season opens',
      start: 'Thank you for the quick answer. One more question about the rim.',
      at: '2027-01-15T08:20:00Z',
      flags: [],
    }),
    letter({
      uid: 4,
      name: 'Tomás Vidal',
      address: 'tomas@example.net',
      subject: 'Photos from the open studio day',
      start: 'I picked the best forty. The ones by the window are the sharpest.',
      at: '2027-01-14T18:31:00Z',
      flags: ['seen', 'flagged'],
      attached: true,
    }),
    letter({
      uid: 3,
      name: '',
      address: 'no-reply@library.example.net',
      subject: '',
      start: 'Your talk is confirmed for February 4.',
      at: '2026-12-09T09:12:00Z',
    }),
  ];
}
