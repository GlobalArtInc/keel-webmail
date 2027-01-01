import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import {
  PhxEmptyComponent,
  PhxErrorComponent,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxLoaderComponent,
} from '@globalart/phoenix-ui';
import { Letter } from '../api/contracts.generated';
import { DayGroup, dayGroup, receivedAt, rowTime } from '../format/letter-dates';
import { nameOf } from '../format/people';
import { WordKey } from '../words/keys';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';
import { has } from './listing';
import { MailboxStore } from './mailbox.store';
import { ReachedDirective } from './reached.directive';

const HEADINGS: Readonly<Record<DayGroup, WordKey>> = {
  today: 'webmail.list.today',
  yesterday: 'webmail.list.yesterday',
  earlier: 'webmail.list.earlier',
};

export interface LetterRow {
  letter: Letter;
  heading: WordKey | null;
  sender: string;
  address: string;
  time: string;
  isUnread: boolean;
  isFlagged: boolean;
}

@Component({
  selector: 'mail-letter-list',
  imports: [
    PhxEmptyComponent,
    PhxErrorComponent,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    ReachedDirective,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './letter-list.component.html',
  styleUrl: './letter-list.component.css',
})
export class LetterListComponent {
  protected readonly store = inject(MailboxStore);
  private readonly words = inject(Words);

  protected readonly title = computed(() => {
    const folder = this.store.currentFolder();
    if (!folder) {
      return '';
    }
    return folder.role ? this.words.t(`webmail.folder.${folder.role}`) : folder.name;
  });

  protected readonly rows = computed<LetterRow[]>(() => {
    const now = new Date();
    let previous: DayGroup | null = null;
    return (this.store.listing()?.letters ?? []).map((letter) => {
      const date = receivedAt(letter.received);
      const group = dayGroup(date, now);
      const heading = group === previous ? null : HEADINGS[group];
      previous = group;
      return {
        letter,
        heading,
        sender: letter.from ? nameOf(letter.from) : this.words.t('webmail.letter.no_sender'),
        address: letter.from?.address ?? '',
        time: rowTime(date, now, this.words.locale),
        isUnread: !has(letter, 'seen'),
        isFlagged: has(letter, 'flagged'),
      };
    });
  });

  protected star(row: LetterRow): void {
    void this.store.mark(row.letter, 'flagged', !row.isFlagged);
  }
}
