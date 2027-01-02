import {
  afterRenderEffect,
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  effect,
  ElementRef,
  inject,
  untracked,
  viewChild,
} from '@angular/core';
import { FormsModule } from '@angular/forms';
import {
  PHX_LAYOUT_MOBILE_QUERY,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxChipComponent,
  PhxFilePickerComponent,
  PhxIconButtonComponent,
  PhxInputComponent,
  PhxLoaderComponent,
  PhxTagsFieldComponent,
  PhxTextButtonComponent,
} from '@globalart/phoenix-ui';
import { sizeOf } from '../format/sizes';
import { PlaceState } from '../mailbox/mailbox.store';
import { matches } from '../platform/narrow';
import { WordKey } from '../words/keys';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';
import { Composing, ComposeStore, PeopleField } from './compose.store';
import { MOST_PEOPLE, recipientOf, refusedIn, splitList } from './recipients';
import { MOST_BYTES, MOST_FILES, UploadItem, UploadProblem } from './uploads';

export interface PeopleErrors {
  to: string | null;
  cc: string | null;
  bcc: string | null;
}

export interface ForwardedFile {
  part: string;
  label: string;
  remove: string;
}

const PROBLEMS: Readonly<Record<UploadProblem, WordKey>> = {
  no_room: 'webmail.compose.error.no_room',
  file_changed: 'webmail.compose.error.file_changed',
  upload: 'webmail.compose.error.upload',
};

@Component({
  selector: 'mail-compose',
  imports: [
    FormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxChipComponent,
    PhxFilePickerComponent,
    PhxIconButtonComponent,
    PhxInputComponent,
    PhxLoaderComponent,
    PhxTagsFieldComponent,
    PhxTextButtonComponent,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './compose.component.html',
  styleUrl: './compose.component.css',
})
export class ComposeComponent {
  protected readonly compose = inject(ComposeStore);
  private readonly words = inject(Words);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  private readonly toField = viewChild<PhxTagsFieldComponent>('toField');
  private readonly ccField = viewChild<PhxTagsFieldComponent>('ccField');
  private readonly bccField = viewChild<PhxTagsFieldComponent>('bccField');
  private readonly textField = viewChild<PhxInputComponent>('textField');

  protected readonly narrow = matches(PHX_LAYOUT_MOBILE_QUERY);
  protected readonly isFolded = computed(() => !this.narrow() && this.compose.isMinimised());
  protected readonly isLocked = computed(() => this.compose.letter()?.phase !== 'editing');

  private isPushed = false;

  protected readonly errors = computed<PeopleErrors>(() => {
    const letter = this.compose.letter();
    return {
      to: letter ? this.errorOf(letter, 'to') : null,
      cc: letter ? this.errorOf(letter, 'cc') : null,
      bcc: letter ? this.errorOf(letter, 'bcc') : null,
    };
  });

  protected readonly refusedElsewhere = computed(() => {
    const letter = this.compose.letter();
    if (!letter || letter.refused.length === 0) {
      return null;
    }
    const shown = refusedIn([...letter.to, ...letter.cc, ...letter.bcc], letter.refused);
    return shown.length > 0 ? null : letter.refused.join(', ');
  });

  protected readonly files = computed(() => this.compose.uploads().map((item) => item.file));

  protected readonly progress = computed(
    () =>
      new Map(
        this.compose
          .uploads()
          .filter((item) => item.status === 'queued' || item.status === 'uploading')
          .map((item) => [item.file, percent(item)]),
      ),
  );

  protected readonly fileErrors = computed(() => {
    const errors = new Map<File, string>();
    for (const item of this.compose.uploads()) {
      if (item.problem) {
        errors.set(item.file, this.words.t(PROBLEMS[item.problem]));
      }
    }
    return errors;
  });

  protected readonly hasFailed = computed(() =>
    this.compose.uploads().some((item) => item.status === 'failed'),
  );

  protected readonly uploading = computed(() => {
    const items = this.compose.uploads().filter((item) => item.status !== 'failed');
    if (items.every((item) => item.status === 'done')) {
      return null;
    }
    const done = items.reduce((sum, item) => sum + item.received, 0);
    const size = items.reduce((sum, item) => sum + item.file.size, 0);
    return this.words.t('webmail.compose.uploading', {
      done: sizeOf(done, this.words.locale),
      size: sizeOf(size, this.words.locale),
    });
  });

  protected readonly excess = computed(() => {
    const excess = this.compose.excess();
    if (excess === null) {
      return null;
    }
    return excess === 'too_many'
      ? this.words.t('webmail.compose.error.too_many_files', { count: MOST_FILES })
      : this.words.t('webmail.compose.error.too_large', {
          size: sizeOf(MOST_BYTES, this.words.locale),
        });
  });

  protected readonly forwarded = computed<ForwardedFile[]>(() =>
    (this.compose.letter()?.parts ?? []).map((file) => ({
      part: file.part,
      label: `${file.name}, ${sizeOf(file.size, this.words.locale)}`,
      remove: this.words.t('webmail.compose.remove_file', { name: file.name }),
    })),
  );

  constructor() {
    const caretsBefore = this.compose.caretRequests();
    const back = (event: PopStateEvent) => this.went(event.state as PlaceState | null);
    addEventListener('popstate', back);
    effect(() => {
      const isNarrow = this.narrow();
      untracked(() => (isNarrow ? this.cover() : this.uncover()));
    });
    effect(() => {
      const fields = [this.toField(), this.ccField(), this.bccField()];
      const isTyped = fields.some((field) => field !== undefined && field.draft().trim() !== '');
      untracked(() => this.compose.isAddressTyped.set(isTyped));
    });
    afterRenderEffect(() => {
      this.compose.focusRequests();
      untracked(() => setTimeout(() => this.focusInside()));
    });
    afterRenderEffect(() => {
      if (this.compose.caretRequests() > caretsBefore) {
        untracked(() => setTimeout(() => this.caretToStart()));
      }
    });
    inject(DestroyRef).onDestroy(() => {
      removeEventListener('popstate', back);
      this.uncover();
      this.compose.isAddressTyped.set(false);
      if (!this.compose.isOpen()) {
        const opener = this.compose.opener;
        setTimeout(() => focusBack(opener));
      }
    });
  }

  protected paste(field: PeopleField, event: ClipboardEvent, tags: PhxTagsFieldComponent): void {
    const pasted = event.clipboardData?.getData('text/plain') ?? '';
    if (this.isLocked() || !/[,;\r\n]/.test(pasted)) {
      return;
    }
    event.preventDefault();
    const held = this.compose.letter()?.[field] ?? [];
    this.compose.setPeople(field, [...held, ...splitList(`${tags.draft()}${pasted}`)]);
    tags.draft.set('');
  }

  protected send(): void {
    this.commitDrafts();
    void this.compose.send();
  }

  protected async close(): Promise<boolean> {
    this.commitDrafts();
    return this.compose.close();
  }

  private errorOf(letter: Composing, field: PeopleField): string | null {
    const labels = letter[field];
    const broken = labels.filter((label) => recipientOf(label) === null);
    if (broken.length > 0) {
      return this.words.t('webmail.compose.error.address', { addresses: broken.join(', ') });
    }
    const refused = refusedIn(labels, letter.refused);
    if (refused.length > 0) {
      return this.words.t('webmail.compose.error.refused', { addresses: refused.join(', ') });
    }
    if (field !== 'to') {
      return null;
    }
    if (letter.isPeopleMissing) {
      return this.words.t('webmail.compose.error.no_recipients');
    }
    const people = letter.to.length + letter.cc.length + letter.bcc.length;
    return people > MOST_PEOPLE
      ? this.words.t('webmail.compose.error.too_many_people', { count: MOST_PEOPLE })
      : null;
  }

  private commitDrafts(): void {
    for (const field of [this.toField(), this.ccField(), this.bccField()]) {
      if (field?.draft().trim()) {
        field.add(field.draft());
      }
    }
  }

  private focusInside(): void {
    if (this.isFolded()) {
      this.host.nativeElement.querySelector<HTMLElement>('[data-testid="compose-fold"]')?.focus();
    } else if (this.isLocked()) {
      this.host.nativeElement.querySelector<HTMLElement>('.window')?.focus();
    } else if (this.compose.letter()?.to.length === 0) {
      this.toField()?.focus();
    } else {
      this.textField()?.focus();
    }
  }

  private caretToStart(): void {
    const area = this.host.nativeElement.querySelector('textarea');
    if (!area) {
      return;
    }
    area.value = this.compose.letter()?.text ?? '';
    area.setSelectionRange(0, 0);
    area.scrollTop = 0;
  }

  private cover(): void {
    if (!this.isPushed) {
      history.pushState({ ...(history.state as PlaceState | null), compose: true }, '');
      this.isPushed = true;
    }
  }

  private uncover(): void {
    const isOnTop = (history.state as PlaceState | null)?.compose === true;
    const wasPushed = this.isPushed;
    this.isPushed = false;
    if (wasPushed && isOnTop) {
      history.back();
    }
  }

  private went(state: PlaceState | null): void {
    if (!this.isPushed || state?.compose) {
      return;
    }
    this.isPushed = false;
    setTimeout(() => void this.backed());
  }

  private async backed(): Promise<void> {
    const isClosed = await this.close();
    if (!isClosed && this.compose.isOpen() && this.narrow()) {
      this.cover();
    }
  }
}

function percent(item: UploadItem<File>): number {
  return item.file.size > 0 ? (item.received / item.file.size) * 100 : 0;
}

function focusBack(opener: HTMLElement | null): void {
  const others = document.querySelectorAll<HTMLElement>(
    '[data-testid="compose"], phx-topbar button',
  );
  [opener, ...others]
    .find((each) => each?.isConnected && each.checkVisibility({ visibilityProperty: true }))
    ?.focus();
}
