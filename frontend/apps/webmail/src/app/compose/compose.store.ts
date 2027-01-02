import { computed, effect, inject, Injectable, signal, untracked } from '@angular/core';
import { PhxConfirmOptions, PhxConfirmService, PhxToastService } from '@globalart/phoenix-ui';
import { ApiError, codeOf, ErrorCode } from '../api/api-error';
import {
  AnswerKind,
  Answers,
  Attachment,
  Contents,
  Me,
  Person,
  Recipient,
  Send,
} from '../api/contracts.generated';
import { MailApi } from '../api/mail-api';
import { fullDate, receivedAt } from '../format/letter-dates';
import { nameOf } from '../format/people';
import { Session } from '../session/session';
import { WordKey } from '../words/keys';
import { Words } from '../words/words';
import { forwardQuote, forwardSubject, replyQuote, replySubject } from './quoting';
import { labelOf, MOST_PEOPLE, recipientOf, replyPeople, tidied } from './recipients';
import { Excess, excessOf, fitted, PAUSES, pauseFor, Uploads, UploadTransport } from './uploads';

export type PeopleField = 'to' | 'cc' | 'bcc';
export type Phase = 'editing' | 'sending' | 'unresolved' | 'unknown';
export type QuoteState = 'none' | 'loading' | 'ready' | 'failed';
export type Answering = 'reply' | 'reply_all' | 'forward';

export interface Composing {
  to: string[];
  cc: string[];
  bcc: string[];
  isBccShown: boolean;
  subject: string;
  text: string;
  answers: Answers | null;
  parts: Attachment[];
  quote: QuoteState;
  isQuoteCut: boolean;
  hasMorePeople: boolean;
  phase: Phase;
  problem: WordKey | null;
  refused: string[];
  isPeopleMissing: boolean;
  excess: Excess | null;
}

export interface Original {
  contents: Contents;
  folder: string;
  uidValidity: number;
  received: string | null | undefined;
}

interface QuoteSource {
  quoted: (text: string) => string;
}

interface Held {
  box: string;
  address: string;
  uploads: Uploads<File>;
  number: string | null;
  pending: Send | null;
  isAwaitingSignIn: boolean;
  isOutcomeOpen: boolean;
  source: QuoteSource | null;
}

const REFUSALS: Partial<Record<ErrorCode, WordKey>> = {
  letter_refused: 'webmail.compose.error.letter_refused',
  letter_too_large: 'webmail.compose.error.letter_too_large',
  try_later: 'webmail.compose.error.try_later',
  no_room: 'webmail.compose.error.letter_no_room',
  no_sending: 'webmail.compose.error.no_sending',
  original_gone: 'webmail.compose.error.original_gone',
  mail_unavailable: 'webmail.compose.error.unavailable',
};

const CLOSING: ReadonlySet<ErrorCode> = new Set([
  'recipients_refused',
  'letter_refused',
  'letter_too_large',
  'upload_gone',
  'original_gone',
  'no_room',
  'mail_unavailable',
]);

const BLANK: Composing = {
  to: [],
  cc: [],
  bcc: [],
  isBccShown: false,
  subject: '',
  text: '',
  answers: null,
  parts: [],
  quote: 'none',
  isQuoteCut: false,
  hasMorePeople: false,
  phase: 'editing',
  problem: null,
  refused: [],
  isPeopleMissing: false,
  excess: null,
};

export function newNumber(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return btoa(String.fromCharCode(...bytes))
    .replaceAll('+', '-')
    .replaceAll('/', '_')
    .replace(/=+$/, '');
}

@Injectable({ providedIn: 'root' })
export class ComposeStore {
  private readonly api = inject(MailApi);
  private readonly words = inject(Words);
  private readonly toasts = inject(PhxToastService);
  private readonly confirms = inject(PhxConfirmService);
  private readonly session = inject(Session);

  private readonly held = signal<Held | null>(null);
  private readonly composing = signal<Composing | null>(null);
  private isAsking = false;

  readonly letter = this.composing.asReadonly();
  readonly isOpen = computed(() => this.composing() !== null);
  readonly isMinimised = signal(false);
  readonly isAddressTyped = signal(false);
  readonly focusRequests = signal(0);
  readonly caretRequests = signal(0);
  readonly uploads = computed(() => this.held()?.uploads.items() ?? []);
  readonly excess = computed(() => {
    const letter = this.composing();
    const files = this.uploads().map((item) => item.file);
    return letter ? (letter.excess ?? excessOf([...letter.parts, ...files])) : null;
  });
  readonly canSend = computed(() => {
    const letter = this.composing();
    return (
      letter !== null &&
      letter.phase === 'editing' &&
      letter.quote !== 'loading' &&
      this.uploads().every((item) => item.status === 'done')
    );
  });
  readonly holdsSomething = computed(() => {
    const letter = this.composing();
    if (!letter) {
      return false;
    }
    const held = [letter.to, letter.cc, letter.bcc, letter.parts, this.uploads()];
    return (
      letter.phase !== 'editing' ||
      this.isAddressTyped() ||
      held.some((list) => list.length > 0) ||
      letter.subject.trim() !== '' ||
      letter.text.trim() !== ''
    );
  });

  opener: HTMLElement | null = null;

  constructor() {
    effect(() => {
      const me = this.session.me();
      if (me) {
        untracked(() => this.entered(me));
      }
    });
    addEventListener('beforeunload', (event) => {
      if (this.holdsSomething()) {
        event.preventDefault();
        event.returnValue = '';
      }
    });
  }

  start(): void {
    this.open({ ...BLANK });
  }

  answer(answering: Answering, original: Original): void {
    const me = this.session.me();
    if (!me) {
      return;
    }
    const { contents, folder, uidValidity } = original;
    const kind: AnswerKind = answering === 'forward' ? 'forward' : 'reply';
    const isForward = kind === 'forward';
    const people = isForward
      ? { to: [], cc: [] }
      : replyPeople(contents, me.address, answering === 'reply_all');
    const isOwn = contents.from?.address.toLowerCase() === me.address.toLowerCase();
    const isWhole = isForward || (answering === 'reply' && !isOwn) || !contents.hasMorePeople;
    const held = this.open({
      ...BLANK,
      ...people,
      subject: isForward ? forwardSubject(contents.subject) : replySubject(contents.subject),
      answers: { kind, folder, uidValidity, uid: contents.uid, parts: [] },
      parts: isForward ? contents.attachments : [],
      hasMorePeople: !isWhole,
    });
    if (held) {
      held.source = this.sourceOf(kind, original);
      void this.quote();
    }
  }

  async quote(): Promise<void> {
    const held = this.held();
    const source = held?.source;
    const answers = this.composing()?.answers;
    if (!held || !source || !answers) {
      return;
    }
    const { folder, uidValidity, uid } = answers;
    this.patch({ quote: 'loading' });
    try {
      const { quote } = this.api.addresses(held.box, folder, uidValidity, uid);
      const { text, isCut } = await this.api.quote(quote);
      const letter = this.composing();
      if (held !== this.held() || !letter) {
        return;
      }
      this.patch({ text: letter.text + source.quoted(text), quote: 'ready', isQuoteCut: isCut });
      if (letter.text === '') {
        this.caretRequests.update((times) => times + 1);
      }
    } catch (error) {
      if (held === this.held()) {
        console.warn('the quoted text could not be read', codeOf(error));
        this.patch({ quote: 'failed' });
      }
    }
  }

  restore(): void {
    this.isMinimised.set(false);
    this.focusRequests.update((times) => times + 1);
  }

  setPeople(field: PeopleField, labels: string[]): void {
    if (this.composing()?.phase !== 'editing') {
      return;
    }
    const change: Partial<Composing> = { refused: [], isPeopleMissing: false };
    change[field] = tidied(labels);
    this.patch(change);
  }

  showBcc(): void {
    this.patch({ isBccShown: true });
  }

  setSubject(subject: string): void {
    this.patch({ subject });
  }

  setText(text: string): void {
    this.patch({ text });
  }

  removePart(part: string): void {
    const parts = this.composing()?.parts.filter((each) => each.part !== part) ?? [];
    this.patch({ parts, excess: null });
  }

  changeFiles(files: File[]): void {
    const held = this.held();
    const letter = this.composing();
    if (!held || letter?.phase !== 'editing') {
      return;
    }
    for (const item of held.uploads.items()) {
      if (!files.includes(item.file)) {
        held.uploads.remove(item.file);
      }
    }
    const kept = held.uploads.items().map((item) => item.file);
    const added = files.filter((file) => !kept.includes(file));
    const { accepted, excess } = fitted([...letter.parts, ...kept], added);
    this.patch({ excess });
    void held.uploads.add(accepted);
  }

  retryUploads(): void {
    void this.held()?.uploads.retry();
  }

  async send(): Promise<void> {
    const held = this.held();
    const letter = this.composing();
    if (!held || !letter || !this.canSend() || this.isAsking) {
      return;
    }
    const people = [...letter.to, ...letter.cc, ...letter.bcc];
    if (people.length === 0) {
      this.patch({ isPeopleMissing: true });
      return;
    }
    const isBroken = people.some((label) => recipientOf(label) === null);
    const files = this.uploads().map((item) => item.file);
    if (isBroken || people.length > MOST_PEOPLE || excessOf([...letter.parts, ...files])) {
      return;
    }
    if (letter.subject.trim() === '') {
      const isAgreed = await this.ask({
        title: this.words.t('webmail.compose.no_subject_title'),
        text: '',
        confirmLabel: this.words.t('webmail.compose.send'),
      });
      if (!isAgreed || held !== this.held() || !this.canSend()) {
        return;
      }
    }
    held.number ??= newNumber();
    await this.deliver(held, this.requestOf(held, held.number));
  }

  async checkAgain(): Promise<void> {
    const held = this.held();
    if (held?.pending && this.composing()?.phase === 'unresolved') {
      await this.deliver(held, held.pending);
    }
  }

  async sendAgain(): Promise<void> {
    const held = this.held();
    if (!held?.pending || this.composing()?.phase !== 'unknown') {
      return;
    }
    const isAgreed = await this.ask({
      title: this.words.t('webmail.compose.send_again_title'),
      text: this.words.t('webmail.compose.send_again_text'),
      confirmLabel: this.words.t('webmail.compose.send_again'),
    });
    if (isAgreed && held === this.held() && this.composing()?.phase === 'unknown') {
      held.number = newNumber();
      held.isOutcomeOpen = false;
      await this.deliver(held, { ...held.pending, number: held.number });
    }
  }

  async close(): Promise<boolean> {
    const held = this.held();
    if (!held || this.isAsking || this.composing()?.phase === 'sending') {
      return false;
    }
    if (this.holdsSomething()) {
      const isAgreed = await this.agreesToLose();
      if (!isAgreed || held !== this.held() || this.composing()?.phase === 'sending') {
        return false;
      }
    }
    this.discard(true);
    return true;
  }

  agreesToLose(): Promise<boolean> {
    const isOpenOutcome = this.composing()?.phase !== 'editing';
    return this.ask({
      title: this.words.t(
        isOpenOutcome ? 'webmail.compose.unresolved' : 'webmail.compose.close_title',
      ),
      text: this.words.t('webmail.compose.close_text'),
      confirmLabel: this.words.t('webmail.compose.close_confirm'),
      destructive: true,
    });
  }

  discard(isServerTold: boolean): void {
    this.held()?.uploads.discard(isServerTold && this.session.state() === 'in');
    this.held.set(null);
    this.composing.set(null);
    this.isMinimised.set(false);
  }

  private open(letter: Composing): Held | null {
    if (this.holdsSomething()) {
      this.restore();
      return null;
    }
    this.discard(true);
    const me = this.session.me();
    if (!me) {
      return null;
    }
    const held: Held = {
      box: me.box,
      address: me.address,
      uploads: new Uploads<File>(this.transportOf(() => held.box)),
      number: null,
      pending: null,
      isAwaitingSignIn: false,
      isOutcomeOpen: false,
      source: null,
    };
    this.opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    this.held.set(held);
    this.composing.set(letter);
    this.restore();
    return held;
  }

  private entered(me: Me): void {
    const held = this.held();
    if (!held) {
      return;
    }
    if (held.address !== me.address) {
      this.discard(false);
      return;
    }
    const isRenumbered = held.box !== me.box;
    held.box = me.box;
    if (isRenumbered && this.composing()?.phase === 'editing') {
      void held.uploads.restart();
    } else {
      void held.uploads.resume();
    }
    if (held.isAwaitingSignIn && held.pending) {
      void this.deliver(held, held.pending);
    }
  }

  private async deliver(held: Held, request: Send): Promise<void> {
    held.pending = request;
    held.isAwaitingSignIn = false;
    this.patch({ phase: 'sending', problem: null, refused: [], isPeopleMissing: false });
    let waits = 0;
    let isUploadedAgain = false;
    while (held === this.held()) {
      if (this.session.state() === 'out') {
        this.awaitSignIn(held);
        return;
      }
      const box = held.box;
      try {
        const { state } = await this.api.send(box, held.pending);
        if (held !== this.held()) {
          return;
        }
        if (state === 'sent' || state === 'sent_without_copy') {
          this.sent(state === 'sent');
          return;
        }
        if (state === 'unknown') {
          this.patch({ phase: 'unknown' });
          return;
        }
        held.isOutcomeOpen = true;
        waits = 0;
      } catch (error) {
        if (held !== this.held()) {
          return;
        }
        const code = codeOf(error);
        if (code === 'not_found' && box !== held.box) {
          continue;
        }
        if (code === 'signed_out' || code === 'not_found') {
          this.awaitSignIn(held);
          return;
        }
        const isSilent = code === 'network' || code === 'internal' || code === 'too_slow';
        held.isOutcomeOpen ||= isSilent;
        if (isSilent || (held.isOutcomeOpen && !CLOSING.has(code))) {
          if (waits === PAUSES.length) {
            this.patch({ phase: 'unresolved' });
            return;
          }
          await pauseFor(PAUSES[waits]);
          waits += 1;
        } else if (code === 'upload_gone' && !isUploadedAgain && this.uploads().length > 0) {
          isUploadedAgain = true;
          held.isOutcomeOpen = false;
          const isUploaded = await held.uploads.restart();
          if (held !== this.held()) {
            return;
          }
          if (!isUploaded) {
            this.refused(held, error);
            return;
          }
          held.pending = { ...held.pending, uploads: uploadsOf(held) };
        } else {
          this.refused(held, error);
          return;
        }
      }
    }
  }

  private awaitSignIn(held: Held): void {
    held.isAwaitingSignIn = true;
    held.isOutcomeOpen = true;
    this.patch({ phase: 'unresolved' });
  }

  private sent(hasCopy: boolean): void {
    if (hasCopy) {
      this.toasts.success(this.words.t('webmail.compose.sent'));
    } else {
      this.toasts.warning(this.words.t('webmail.compose.sent_without_copy'));
    }
    this.discard(false);
  }

  private refused(held: Held, error: unknown): void {
    const code = codeOf(error);
    const refused = error instanceof ApiError ? error.recipients : [];
    held.pending = null;
    held.isOutcomeOpen = false;
    if (code === 'recipients_refused' && refused.length > 0) {
      this.patch({ phase: 'editing', refused });
      return;
    }
    const problem = REFUSALS[code] ?? 'webmail.compose.error.failed';
    this.patch({ phase: 'editing', problem });
  }

  private requestOf(held: Held, number: string): Send {
    const letter = this.composing()!;
    const request: Send = {
      number,
      to: recipientsOf(letter.to),
      cc: recipientsOf(letter.cc),
      bcc: recipientsOf(letter.bcc),
      subject: letter.subject,
      text: letter.text,
      uploads: uploadsOf(held),
    };
    if (letter.answers) {
      request.answers = { ...letter.answers, parts: letter.parts.map((part) => part.part) };
    }
    return request;
  }

  private sourceOf(kind: AnswerKind, original: Original): QuoteSource {
    const { contents } = original;
    const sent = receivedAt(contents.sent) ?? receivedAt(original.received);
    const date = sent ? fullDate(sent, this.words.locale) : '';
    if (kind === 'reply') {
      const name = contents.from ? nameOf(contents.from) : this.words.t('webmail.letter.no_sender');
      const heading = this.words
        .t('webmail.compose.quote_reply', { date, name })
        .replace(/^, /, '');
      return { quoted: (text) => replyQuote(heading, text) };
    }
    const listed = (people: Person[]) => people.map(labelOf).join(', ');
    const line = (key: WordKey, value: string) => (value ? [this.words.t(key, { value })] : []);
    const headings = [
      this.words.t('webmail.compose.quote_forward'),
      ...line('webmail.compose.quote_from', contents.from ? labelOf(contents.from) : ''),
      ...line('webmail.compose.quote_date', date),
      ...line('webmail.compose.quote_subject', contents.subject),
      ...line('webmail.compose.quote_to', listed(contents.to)),
    ];
    return { quoted: (text) => forwardQuote(headings, text) };
  }

  private transportOf(box: () => string): UploadTransport {
    return {
      newUpload: (upload) => this.api.newUpload(box(), upload),
      piece: (upload, from, piece, signal) =>
        this.api.uploadPiece(box(), upload, from, piece, signal),
      remove: (upload) => this.api.removeUpload(box(), upload),
    };
  }

  private async ask(options: PhxConfirmOptions): Promise<boolean> {
    this.isAsking = true;
    try {
      return await this.confirms.confirm({
        cancelLabel: this.words.t('webmail.common.cancel'),
        ...options,
      });
    } finally {
      this.isAsking = false;
    }
  }

  private patch(change: Partial<Composing>): void {
    this.composing.update((letter) => (letter ? { ...letter, ...change } : null));
  }
}

function recipientsOf(labels: string[]): Recipient[] {
  return labels.map(recipientOf).filter((recipient) => recipient !== null);
}

function uploadsOf(held: Held): string[] {
  return held.uploads.items().flatMap((item) => (item.upload === null ? [] : [item.upload]));
}
