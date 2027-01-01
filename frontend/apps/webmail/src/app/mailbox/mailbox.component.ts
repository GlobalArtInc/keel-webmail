import { ChangeDetectionStrategy, Component, inject, OnInit, signal } from '@angular/core';
import {
  PHX_LAYOUT_MOBILE_QUERY,
  PhxLayoutComponent,
  PhxSidebarComponent,
} from '@globalart/phoenix-ui';
import { matches } from '../platform/narrow';
import { Session } from '../session/session';
import { WordPipe } from '../words/word.pipe';
import { AccountComponent } from './account.component';
import { FoldersComponent } from './folders.component';
import { LetterListComponent } from './letter-list.component';
import { LetterViewComponent } from './letter-view.component';
import { MailboxStore } from './mailbox.store';
import { domainOf } from '../signin/sign-in-problem';

@Component({
  selector: 'mail-mailbox',
  imports: [
    AccountComponent,
    FoldersComponent,
    LetterListComponent,
    LetterViewComponent,
    PhxLayoutComponent,
    PhxSidebarComponent,
    WordPipe,
  ],
  providers: [MailboxStore],
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './mailbox.component.html',
  styleUrl: './mailbox.component.css',
})
export class MailboxComponent implements OnInit {
  protected readonly store = inject(MailboxStore);
  protected readonly domain = domainOf(inject(Session).me()?.address ?? '');
  protected readonly mobile = matches(PHX_LAYOUT_MOBILE_QUERY);
  protected readonly foldersOpen = signal(false);

  ngOnInit(): void {
    void this.store.start();
  }

  protected choose(folder: string): void {
    this.foldersOpen.set(false);
    this.store.openFolder(folder);
  }
}
