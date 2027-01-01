import { ChangeDetectionStrategy, Component, computed, inject, output } from '@angular/core';
import { PhxErrorComponent, PhxIconName, PhxSidebarItemComponent } from '@globalart/phoenix-ui';
import { Folder, Role } from '../api/contracts.generated';
import { WordKey } from '../words/keys';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';
import { FolderRow, folderRows } from './folder-rows';
import { MailboxStore } from './mailbox.store';

const ICONS: Readonly<Record<Role, PhxIconName>> = {
  inbox: 'inbox',
  drafts: 'pencil',
  sent: 'send',
  archive: 'archive',
  junk: 'triangle-alert',
  trash: 'trash-2',
};

const NAMES: Readonly<Record<Role, WordKey>> = {
  inbox: 'webmail.folder.inbox',
  drafts: 'webmail.folder.drafts',
  sent: 'webmail.folder.sent',
  archive: 'webmail.folder.archive',
  junk: 'webmail.folder.junk',
  trash: 'webmail.folder.trash',
};

@Component({
  selector: 'mail-folders',
  imports: [PhxErrorComponent, PhxSidebarItemComponent, WordPipe],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (store.foldersFailed()) {
      <phx-error
        plain
        [title]="'webmail.folders.failed' | word"
        [retryLabel]="'webmail.common.retry' | word"
        (retry)="store.retryFolders()"
      />
    }
    @for (row of rows().roles; track row.folder.folder) {
      <phx-sidebar-item
        data-testid="folder"
        [attr.data-folder]="row.folder.folder"
        [style.--phx-sidebar-item-depth]="row.depth"
        [label]="label(row.folder)"
        [icon]="icon(row.folder)"
        [badge]="badge(row.folder)"
        [active]="row.folder.folder === store.current()"
        [disabled]="!row.folder.canOpen"
        (select)="choose(row)"
      />
    }
    @if (rows().own.length) {
      <h2>{{ 'webmail.folders.title' | word }}</h2>
    }
    @for (row of rows().own; track row.folder.folder) {
      <phx-sidebar-item
        data-testid="folder"
        icon="folder"
        [attr.data-folder]="row.folder.folder"
        [style.--phx-sidebar-item-depth]="row.depth"
        [label]="row.folder.name"
        [badge]="badge(row.folder)"
        [active]="row.folder.folder === store.current()"
        [disabled]="!row.folder.canOpen"
        (select)="choose(row)"
      />
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
    }

    h2 {
      margin: 12px 0 4px;
      padding: 0 10px;
      color: var(--phx-ink-muted);
      font: var(--phx-heading-14);
      white-space: nowrap;
    }
  `,
})
export class FoldersComponent {
  readonly chosen = output<string>();

  protected readonly store = inject(MailboxStore);
  private readonly words = inject(Words);

  protected readonly rows = computed(() => folderRows(this.store.folders() ?? []));

  protected label(folder: Folder): string {
    return folder.role ? this.words.t(NAMES[folder.role]) : folder.name;
  }

  protected icon(folder: Folder): PhxIconName {
    return folder.role ? ICONS[folder.role] : 'folder';
  }

  protected badge(folder: Folder): number | null {
    return folder.unread || null;
  }

  protected choose(row: FolderRow): void {
    this.chosen.emit(row.folder.folder);
  }
}
