import { Folder } from '../api/contracts.generated';
import { folderRows } from './folder-rows';

function folder(name: string, more: Partial<Folder> = {}): Folder {
  return { folder: name, name: name.split('/').at(-1) ?? name, canOpen: true, ...more };
}

describe('the list of folders', () => {
  it('puts the roles first and nests the folders of the person under their parents', () => {
    const rows = folderRows([
      folder('Work/Invoices', { parent: 'Work' }),
      folder('Trash', { role: 'trash' }),
      folder('Work', { canOpen: false }),
      folder('Archive/2026', { parent: 'Archive' }),
      folder('Family'),
      folder('Archive', { role: 'archive' }),
      folder('INBOX', { role: 'inbox' }),
      folder('Lost/Here', { parent: 'Lost' }),
    ]);
    const seen = (list: typeof rows.own) => list.map((row) => [row.folder.folder, row.depth]);
    expect(seen(rows.roles)).toEqual([
      ['INBOX', 0],
      ['Archive', 0],
      ['Archive/2026', 1],
      ['Trash', 0],
    ]);
    expect(seen(rows.own)).toEqual([
      ['Family', 0],
      ['Lost/Here', 0],
      ['Work', 0],
      ['Work/Invoices', 1],
    ]);
  });
});
