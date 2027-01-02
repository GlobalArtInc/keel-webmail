import { computed, DestroyRef, inject, Injectable, signal } from '@angular/core';
import { PhxToastService } from '@globalart/phoenix-ui';
import { codeOf } from '../api/api-error';
import { Deed, Folder, Letter, Mark, MailEvent, Me, Role } from '../api/contracts.generated';
import { MailApi } from '../api/mail-api';
import { MailStream } from '../api/mail-stream';
import { Session } from '../session/session';
import { Words } from '../words/words';
import { Coalesced } from './coalesced';
import {
  appended,
  changed,
  has,
  Listing,
  listingOf,
  marked,
  restored,
  shownRange,
  without,
} from './listing';

const POLL_EVERY = 60_000;
const FIRST_FOLDER = 'INBOX';

export type ListStatus = 'loading' | 'ready' | 'failed';

export interface Place {
  folder: string;
  uid: number | null;
}

export interface PlaceState {
  mail?: Place;
  compose?: boolean;
}

@Injectable()
export class MailboxStore {
  private readonly api = inject(MailApi);
  private readonly words = inject(Words);
  private readonly toasts = inject(PhxToastService);
  private readonly me: Me = inject(Session).me()!;

  readonly address = this.me.address;
  readonly folders = signal<Folder[] | null>(null);
  readonly foldersFailed = signal(false);
  readonly current = signal<string>(FIRST_FOLDER);
  readonly listing = signal<Listing | null>(null);
  readonly status = signal<ListStatus>('loading');
  readonly moreFailed = signal(false);
  readonly openUid = signal<number | null>(null);

  readonly currentFolder = computed(() =>
    this.folders()?.find((folder) => folder.folder === this.current()),
  );
  readonly cursor = computed(() => {
    const next = this.listing()?.next;
    return next ? `${this.shown()}:${next}` : null;
  });
  readonly openLetter = computed(() =>
    this.listing()?.letters.find((letter) => letter.uid === this.openUid()),
  );
  readonly archiveFolder = computed(() => this.folderOf('archive'));
  readonly junkFolder = computed(() => this.folderOf('junk'));

  private generation = 0;
  private awaited = '';
  private notices = 0;
  private chosen = false;
  private polling = false;
  private stopped = false;
  private readonly shown = signal(0);
  private readonly leaving = new Map<string, Set<number>>();
  private readonly foldersSync = new Coalesced(() => this.readFolders());
  private readonly lettersSync = new Coalesced(() => this.readChanges());
  private readonly stream = new MailStream((signal) => this.api.events(signal), {
    opened: () => {
      this.notices += 1;
      this.refresh();
    },
    told: (event) => this.told(event),
  });

  constructor() {
    const back = (event: PopStateEvent) => this.went(event.state as PlaceState | null);
    const timer = setInterval(() => this.poll(), POLL_EVERY);
    addEventListener('popstate', back);
    inject(DestroyRef).onDestroy(() => {
      this.stopped = true;
      this.stream.stop();
      clearInterval(timer);
      removeEventListener('popstate', back);
    });
  }

  async start(): Promise<void> {
    const state = history.state as PlaceState | null;
    if (state?.compose) {
      history.replaceState({ mail: state.mail }, '');
    }
    const place = state?.mail;
    this.stream.start();
    await this.foldersSync.request();
    if (this.chosen) {
      return;
    }
    const wanted = this.folders()?.find(
      (folder) => folder.folder === place?.folder && folder.canOpen,
    );
    await this.load(wanted?.folder ?? this.folderOf('inbox')?.folder ?? FIRST_FOLDER);
    if (this.chosen) {
      return;
    }
    const uid = place?.uid ?? null;
    this.openUid.set(
      wanted && this.listing()?.letters.some((each) => each.uid === uid) ? uid : null,
    );
    this.remember(this.openUid(), 'replace');
  }

  retryFolders(): void {
    void this.foldersSync.request();
  }

  openFolder(folder: string): void {
    if (folder === this.current() && this.status() !== 'failed' && this.generation > 0) {
      this.closeLetter();
      return;
    }
    this.chosen = true;
    this.openUid.set(null);
    void this.load(folder);
    this.remember(null, 'replace');
  }

  reload(): void {
    void this.load(this.current());
  }

  open(letter: Letter): void {
    const isOpen = (history.state as PlaceState | null)?.mail?.uid != null;
    this.openUid.set(letter.uid);
    this.remember(letter.uid, isOpen ? 'replace' : 'push');
    if (!has(letter, 'seen')) {
      void this.mark(letter, 'seen', true);
    }
  }

  closeLetter(): void {
    if (this.openUid() === null) {
      return;
    }
    this.openUid.set(null);
    const state = history.state as PlaceState | null;
    if (state?.compose) {
      this.remember(null, 'replace');
    } else if (state?.mail?.uid != null) {
      history.back();
    }
  }

  stillShown(shown: Listing | null, uid: number): Letter | undefined {
    const held = this.listing();
    if (held?.folder !== shown?.folder || held?.uidValidity !== shown?.uidValidity) {
      return undefined;
    }
    return held?.letters.find((letter) => letter.uid === uid);
  }

  async more(): Promise<void> {
    const listing = this.listing();
    const generation = this.generation;
    const asked = `${generation}:${listing?.next}`;
    if (!listing?.next || this.awaited === asked) {
      return;
    }
    this.awaited = asked;
    this.moreFailed.set(false);
    try {
      const page = await this.api.letters(this.me.box, listing.folder, listing.next);
      const held = this.listing();
      if (generation === this.generation && held?.next === listing.next) {
        const longer = appended(held, page);
        if (longer) {
          this.listing.set(without(longer, this.leavingFrom(held.folder)));
        } else {
          await this.load(held.folder);
        }
      }
    } catch (error) {
      if (generation === this.generation) {
        if (codeOf(error) === 'folder_changed') {
          await this.load(listing.folder);
        } else {
          this.moreFailed.set(true);
        }
      }
    } finally {
      if (this.awaited === asked) {
        this.awaited = '';
      }
    }
  }

  async mark(letter: Letter, mark: Mark, on: boolean): Promise<void> {
    const listing = this.listing();
    if (!listing) {
      return;
    }
    const was = has(letter, mark);
    this.listing.set(marked(listing, letter.uid, mark, on));
    if (mark === 'seen' && was !== on) {
      this.countUnread(listing.folder, on ? -1 : 1);
    }
    const flags = on ? { add: [mark] } : { remove: [mark] };
    await this.act(listing, letter, { flags }, () => {
      const held = this.listing();
      if (held) {
        this.listing.set(marked(held, letter.uid, mark, was));
      }
    });
  }

  markUnread(letter: Letter): void {
    this.closeLetter();
    void this.mark(letter, 'seen', false);
  }

  async move(letter: Letter, to: string): Promise<void> {
    await this.remove(letter, { move: { to } });
  }

  async delete(letter: Letter): Promise<void> {
    await this.remove(letter, 'delete');
  }

  private async remove(letter: Letter, action: Deed): Promise<void> {
    const listing = this.listing();
    if (!listing) {
      return;
    }
    this.closeLetter();
    const leaving = this.leavingFrom(listing.folder);
    leaving.add(letter.uid);
    this.listing.set(without(listing, leaving));
    if (!has(letter, 'seen')) {
      this.countUnread(listing.folder, -1);
    }
    await this.act(listing, letter, action, () => {
      leaving.delete(letter.uid);
      const held = this.listing();
      if (held) {
        this.listing.set(restored(held, letter));
      }
    });
    leaving.delete(letter.uid);
  }

  private async act(
    listing: Listing,
    letter: Letter,
    action: Deed,
    undo: () => void,
  ): Promise<void> {
    try {
      await this.api.act(this.me.box, {
        folder: listing.folder,
        uidValidity: listing.uidValidity,
        uids: [letter.uid],
        action,
      });
    } catch (error) {
      const code = codeOf(error);
      if (code === 'signed_out') {
        return;
      }
      const held = this.listing();
      if (held?.folder === listing.folder && held.uidValidity === listing.uidValidity) {
        undo();
        if (code === 'folder_changed') {
          await this.load(listing.folder);
        }
      }
      this.toasts.danger(
        this.words.t(code === 'no_trash' ? 'webmail.error.no_trash' : 'webmail.error.action'),
      );
    }
    this.refresh();
  }

  private async load(folder: string): Promise<void> {
    const generation = ++this.generation;
    const notices = this.notices;
    this.current.set(folder);
    this.moreFailed.set(false);
    if (this.listing()?.folder !== folder) {
      this.listing.set(null);
      this.status.set('loading');
    }
    try {
      const page = await this.api.letters(this.me.box, folder, null);
      if (generation !== this.generation) {
        return;
      }
      const held = this.listing();
      if (held?.folder === folder && held.uidValidity !== page.uidValidity) {
        this.closeLetter();
      }
      let listing = listingOf(folder, page);
      while (this.isOpenBelow(listing)) {
        const longer = appended(listing, await this.api.letters(this.me.box, folder, listing.next));
        if (generation !== this.generation) {
          return;
        }
        if (!longer) {
          break;
        }
        listing = longer;
      }
      this.listing.set(without(listing, this.leavingFrom(folder)));
      this.status.set('ready');
      this.shown.update((times) => times + 1);
      this.forgetGoneLetter();
      if (notices !== this.notices) {
        void this.lettersSync.request();
      }
    } catch (error) {
      if (generation !== this.generation) {
        return;
      }
      const code = codeOf(error);
      if (code === 'no_folder' && folder !== FIRST_FOLDER) {
        this.openUid.set(null);
        await this.load(FIRST_FOLDER);
        void this.foldersSync.request();
        return;
      }
      console.warn('the folder could not be read', code);
      this.shown.update((times) => times + 1);
      if (!this.listing()) {
        this.status.set('failed');
        this.openUid.set(null);
      }
    }
  }

  private async readFolders(): Promise<void> {
    try {
      const { folders } = await this.api.folders(this.me.box);
      this.folders.set(folders);
      this.foldersFailed.set(false);
    } catch (error) {
      console.warn('the folders could not be read', codeOf(error));
      this.foldersFailed.set(this.folders() === null);
    }
  }

  private async readChanges(): Promise<void> {
    const listing = this.listing();
    if (!listing) {
      return;
    }
    const generation = this.generation;
    try {
      const changes = await this.api.changes(this.me.box, {
        folder: listing.folder,
        uidValidity: listing.uidValidity,
        since: listing.highestModSeq,
        ...shownRange(listing),
      });
      const held = this.listing();
      if (generation !== this.generation || !held) {
        return;
      }
      const now = changed(held, changes);
      if (!now) {
        await this.load(held.folder);
        return;
      }
      this.listing.set(without(now, this.leavingFrom(held.folder)));
      this.forgetGoneLetter();
      if (now.letters.length === 0 && now.next) {
        void this.more();
      }
    } catch (error) {
      const code = codeOf(error);
      console.warn('the changes of the folder could not be read', code);
      if (generation === this.generation && (code === 'folder_changed' || code === 'no_folder')) {
        await this.load(listing.folder);
      }
    }
  }

  private leavingFrom(folder: string): Set<number> {
    const uids = this.leaving.get(folder) ?? new Set<number>();
    this.leaving.set(folder, uids);
    return uids;
  }

  private isOpenBelow(listing: Listing): boolean {
    const uid = this.openUid();
    return (
      uid !== null && listing.next !== null && listing.letters.every((letter) => letter.uid > uid)
    );
  }

  private forgetGoneLetter(): void {
    if (this.openUid() !== null && !this.openLetter()) {
      this.closeLetter();
    }
  }

  private refresh(): void {
    if (this.stopped) {
      return;
    }
    void this.foldersSync.request();
    void this.lettersSync.request();
  }

  private poll(): void {
    if (this.polling || !this.stream.isOpen) {
      this.refresh();
    }
  }

  private told(event: MailEvent): void {
    if (event.box !== this.me.box) {
      return;
    }
    if ('poll' in event) {
      this.polling = event.poll;
      return;
    }
    const wasPolling = this.polling;
    this.polling = false;
    void this.foldersSync.request();
    if (wasPolling || event.folder === this.current()) {
      this.notices += 1;
      void this.lettersSync.request();
    }
  }

  private went(state: PlaceState | null): void {
    const place = state?.mail;
    if (!place) {
      return;
    }
    if (place.folder !== this.current()) {
      this.chosen = true;
      void this.load(place.folder);
    }
    const letters = this.listing()?.letters ?? [];
    this.openUid.set(letters.some((letter) => letter.uid === place.uid) ? place.uid : null);
  }

  private remember(uid: number | null, how: 'push' | 'replace'): void {
    const state: PlaceState = { mail: { folder: this.current(), uid } };
    if (how === 'replace' && (history.state as PlaceState | null)?.compose) {
      state.compose = true;
    }
    if (how === 'push') {
      history.pushState(state, '');
    } else {
      history.replaceState(state, '');
    }
  }

  private folderOf(role: Role): Folder | undefined {
    return this.folders()?.find((folder) => folder.role === role && folder.canOpen);
  }

  private countUnread(name: string, by: number): void {
    this.folders.update(
      (folders) =>
        folders?.map((folder) =>
          folder.folder === name && folder.unread != null
            ? { ...folder, unread: Math.max(0, folder.unread + by) }
            : folder,
        ) ?? null,
    );
  }
}
