import { ChangeDetectionStrategy, Component, inject, OnInit } from '@angular/core';
import {
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxToastOutletComponent,
} from '@globalart/phoenix-ui';
import { MailboxComponent } from './mailbox/mailbox.component';
import { Session } from './session/session';
import { SignInComponent } from './signin/sign-in.component';
import { WordPipe } from './words/word.pipe';

@Component({
  selector: 'mail-root',
  imports: [
    MailboxComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxToastOutletComponent,
    SignInComponent,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @switch (session.state()) {
      @case ('checking') {
        <main class="wait"><phx-loader [loading]="true" /></main>
      }
      @case ('unreachable') {
        <main class="wait">
          <phx-error
            [title]="'webmail.signin.unavailable' | word"
            [retryLabel]="'webmail.common.retry' | word"
            (retry)="session.restore()"
          />
        </main>
      }
      @case ('out') {
        <mail-sign-in />
      }
      @case ('in') {
        <mail-mailbox />
      }
    }
    <phx-toast-outlet />
  `,
  styles: `
    .wait {
      display: grid;
      place-items: center;
      height: 100%;
    }
  `,
})
export class AppComponent implements OnInit {
  protected readonly session = inject(Session);

  ngOnInit(): void {
    void this.session.restore();
  }
}
