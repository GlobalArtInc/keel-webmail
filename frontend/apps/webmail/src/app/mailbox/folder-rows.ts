import { Folder, Role } from '../api/contracts.generated';

export const ROLE_ORDER: readonly Role[] = ['inbox', 'drafts', 'sent', 'archive', 'junk', 'trash'];

export interface FolderRow {
  folder: Folder;
  depth: number;
}

export interface FolderRows {
  roles: FolderRow[];
  own: FolderRow[];
}

export function folderRows(folders: readonly Folder[]): FolderRows {
  const known = new Set(folders.map((folder) => folder.folder));
  const children = new Map<string, Folder[]>();
  const tops: Folder[] = [];
  for (const folder of folders.filter((each) => !each.role)) {
    if (folder.parent && known.has(folder.parent)) {
      children.set(folder.parent, [...(children.get(folder.parent) ?? []), folder]);
    } else {
      tops.push(folder);
    }
  }

  const under = (folder: Folder, depth: number): FolderRow[] =>
    byName(children.get(folder.folder) ?? []).flatMap((child) => [
      { folder: child, depth },
      ...under(child, depth + 1),
    ]);

  const roles = ROLE_ORDER.flatMap((role) =>
    folders
      .filter((folder) => folder.role === role)
      .flatMap((folder) => [{ folder, depth: 0 }, ...under(folder, 1)]),
  );
  const own = byName(tops).flatMap((folder) => [{ folder, depth: 0 }, ...under(folder, 1)]);
  return { roles, own };
}

function byName(folders: Folder[]): Folder[] {
  return [...folders].sort((left, right) => left.name.localeCompare(right.name));
}
