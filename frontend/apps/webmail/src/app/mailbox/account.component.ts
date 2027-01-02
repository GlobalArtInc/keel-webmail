import { booleanAttribute, ChangeDetectionStrategy, Component, inject, input } from '@angular/core';
import {
  PhxDropdownComponent,
  PhxDropdownItemComponent,
  PhxDropdownTriggerDirective,
  PhxIconComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { ComposeStore } from '../compose/compose.store';
import { initialsOf } from '../format/people';
import { Session } from '../session/session';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';

@Component({
  selector: 'mail-account',
  imports: [
    PhxDropdownComponent,
    PhxDropdownItemComponent,
    PhxDropdownTriggerDirective,
    PhxIconComponent,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <button
      #trigger
      type="button"
      class="account"
      data-testid="account"
      [class.compact]="compact()"
      [attr.aria-label]="'webmail.account.label' | word: { address: address }"
      [phxDropdownTrigger]="menu"
    >
      <span class="mail-initials" aria-hidden="true">{{ initials }}</span>
      @if (!compact()) {
        <span class="mail-line">{{ address }}</span>
        <phx-icon name="chevron-down" />
      }
    </button>
    <phx-dropdown #menu [anchor]="trigger" menu align="end" [label]="address">
      <div class="address">{{ address }}</div>
      <phx-dropdown-item icon="log-out" data-testid="sign-out" (select)="menu.select(); signOut()">
        {{ 'webmail.account.sign_out' | word }}
      </phx-dropdown-item>
    </phx-dropdown>
  `,
  styles: `
    .account {
      display: flex;
      align-items: center;
      gap: 8px;
      max-width: 360px;
      padding: 4px 8px;
      border: 0;
      border-radius: 22px;
      background: none;
      color: inherit;
      font: inherit;
      cursor: pointer;
    }

    .account.compact {
      padding: 4px;
    }

    .account:hover {
      background: var(--phx-surface);
    }

    .account:focus-visible {
      outline: var(--phx-focus-ring);
    }

    .address {
      padding: 8px 16px;
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
  `,
})
export class AccountComponent {
  readonly compact = input(false, { transform: booleanAttribute });

  private readonly session = inject(Session);
  private readonly toasts = inject(PhxToastService);
  private readonly compose = inject(ComposeStore);
  private readonly words = inject(Words);

  protected readonly address = this.session.me()?.address ?? '';
  protected readonly initials = initialsOf(this.address);

  protected async signOut(): Promise<void> {
    if (this.compose.holdsSomething() && !(await this.compose.agreesToLose())) {
      return;
    }
    try {
      await this.session.signOut();
      this.compose.discard(false);
    } catch {
      this.toasts.danger(this.words.t('webmail.account.sign_out_failed'));
    }
  }
}
