import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import {
  PHX_LAYOUT_TABLET_QUERY,
  PhxConfirmService,
  PhxEmptyComponent,
  PhxIconButtonComponent,
  PhxToolbarButtonComponent,
  PhxToolbarComponent,
} from '@globalart/phoenix-ui';
import { Letter, Person } from '../api/contracts.generated';
import { MailApi } from '../api/mail-api';
import { clock, dayGroup, fullDate, receivedAt } from '../format/letter-dates';
import { initialsOf, nameOf } from '../format/people';
import { matches } from '../platform/narrow';
import { Session } from '../session/session';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';
import { LetterFrameComponent } from './letter-frame.component';
import { has } from './listing';
import { MailboxStore } from './mailbox.store';

export interface OpenLetter {
  letter: Letter;
  name: string;
  address: string;
  initials: string;
  recipients: string;
  recipientAddresses: string;
  date: string;
  isFlagged: boolean;
  body: string;
}

@Component({
  selector: 'mail-letter-view',
  imports: [
    LetterFrameComponent,
    PhxEmptyComponent,
    PhxIconButtonComponent,
    PhxToolbarButtonComponent,
    PhxToolbarComponent,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './letter-view.component.html',
  styleUrl: './letter-view.component.css',
})
export class LetterViewComponent {
  protected readonly store = inject(MailboxStore);
  private readonly api = inject(MailApi);
  private readonly words = inject(Words);
  private readonly confirms = inject(PhxConfirmService);
  private readonly me = inject(Session).me()!;

  protected readonly narrow = matches(PHX_LAYOUT_TABLET_QUERY);

  protected readonly view = computed<OpenLetter | null>(() => {
    const letter = this.store.openLetter();
    const listing = this.store.listing();
    if (!letter || !listing) {
      return null;
    }
    const name = letter.from ? nameOf(letter.from) : this.words.t('webmail.letter.no_sender');
    const names = letter.to.map((person) => this.recipient(person));
    return {
      letter,
      name,
      address: letter.from?.address ?? '',
      initials: initialsOf(name),
      recipients: new Intl.ListFormat(this.words.locale).format(names),
      recipientAddresses: letter.to.map((person) => person.address).join(', '),
      date: this.dateOf(letter),
      isFlagged: has(letter, 'flagged'),
      body: this.api.bodyUrl(this.me.box, listing.folder, listing.uidValidity, letter.uid),
    };
  });

  protected readonly archive = computed(() => {
    const folder = this.store.archiveFolder()?.folder;
    return folder === this.store.current() ? undefined : folder;
  });

  protected readonly junk = computed(() => {
    const folder = this.store.junkFolder()?.folder;
    return folder === this.store.current() ? undefined : folder;
  });

  protected async delete(letter: Letter): Promise<void> {
    if (this.store.currentFolder()?.role !== 'trash') {
      await this.store.delete(letter);
      return;
    }
    const asked = this.store.listing();
    const isAgreed = await this.confirms.confirm({
      title: this.words.t('webmail.letter.delete_title'),
      text: this.words.t('webmail.letter.delete_text'),
      confirmLabel: this.words.t('webmail.letter.delete'),
      cancelLabel: this.words.t('webmail.common.cancel'),
      destructive: true,
    });
    const still = this.store.stillShown(asked, letter.uid);
    if (isAgreed && still) {
      await this.store.delete(still);
    }
  }

  private recipient(person: Person): string {
    return person.address.toLowerCase() === this.me.address.toLowerCase()
      ? this.words.t('webmail.letter.me')
      : nameOf(person);
  }

  private dateOf(letter: Letter): string {
    const date = receivedAt(letter.received);
    if (!date) {
      return '';
    }
    const group = dayGroup(date, new Date());
    if (group === 'earlier') {
      return fullDate(date, this.words.locale);
    }
    return `${this.words.t(`webmail.list.${group}`)}, ${clock(date, this.words.locale)}`;
  }
}
