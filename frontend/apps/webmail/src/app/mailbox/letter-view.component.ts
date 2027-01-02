import { ChangeDetectionStrategy, Component, computed, inject, resource } from '@angular/core';
import {
  PHX_LAYOUT_TABLET_QUERY,
  PhxButtonComponent,
  PhxConfirmService,
  PhxEmptyComponent,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxToolbarButtonComponent,
  PhxToolbarComponent,
} from '@globalart/phoenix-ui';
import { Contents, Letter, Person } from '../api/contracts.generated';
import { LetterAddresses, MailApi } from '../api/mail-api';
import { Answering, ComposeStore } from '../compose/compose.store';
import { hasOthers } from '../compose/recipients';
import { clock, dayGroup, fullDate, receivedAt } from '../format/letter-dates';
import { initialsOf, nameOf } from '../format/people';
import { matches } from '../platform/narrow';
import { Session } from '../session/session';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';
import { AttachmentsComponent } from './attachments.component';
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
  addresses: LetterAddresses;
}

export interface Copies {
  names: string;
  addresses: string;
}

const COPIES_SHOWN = 20;

@Component({
  selector: 'mail-letter-view',
  imports: [
    AttachmentsComponent,
    LetterFrameComponent,
    PhxButtonComponent,
    PhxEmptyComponent,
    PhxIconButtonComponent,
    PhxIconComponent,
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
  private readonly compose = inject(ComposeStore);
  protected readonly canWrite = this.me.canSend !== false;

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
      recipients: this.listed(names),
      recipientAddresses: letter.to.map((person) => person.address).join(', '),
      date: this.dateOf(letter),
      isFlagged: has(letter, 'flagged'),
      addresses: this.api.addresses(this.me.box, listing.folder, listing.uidValidity, letter.uid),
    };
  });

  private readonly asked = computed(() => this.view()?.addresses.contents);

  protected readonly loading = resource({
    params: () => this.asked(),
    loader: ({ params }) => this.api.contents(params),
  });

  protected readonly contents = computed(() =>
    this.loading.hasValue() ? this.loading.value() : null,
  );

  protected readonly isForMany = computed(() => {
    const contents = this.contents();
    return contents !== null && hasOthers(contents, this.me.address);
  });

  protected readonly copies = computed<Copies | null>(() => {
    const people = this.contents()?.cc ?? [];
    if (people.length === 0) {
      return null;
    }
    const names = people.slice(0, COPIES_SHOWN).map((person) => this.recipient(person));
    return {
      names: people.length > COPIES_SHOWN ? `${names.join(', ')}…` : this.listed(names),
      addresses: people.map((person) => person.address).join(', '),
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

  protected answer(answering: Answering, view: OpenLetter, contents: Contents): void {
    const listing = this.store.listing();
    if (!listing) {
      return;
    }
    this.compose.answer(answering, {
      contents,
      quoteAddress: view.addresses.quote,
      folder: listing.folder,
      uidValidity: listing.uidValidity,
      received: view.letter.received,
    });
  }

  private listed(names: string[]): string {
    return new Intl.ListFormat(this.words.locale).format(names);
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
