import { inject, Injectable, signal } from '@angular/core';
import { codeOf } from '../api/api-error';
import { Me } from '../api/contracts.generated';
import { MailApi } from '../api/mail-api';

export type SessionState = 'checking' | 'unreachable' | 'out' | 'in';

@Injectable({ providedIn: 'root' })
export class Session {
  private readonly api = inject(MailApi);

  readonly state = signal<SessionState>('checking');
  readonly me = signal<Me | null>(null);
  readonly ended = signal(false);

  private checked: string | null = null;

  constructor() {
    this.api.lost.subscribe(() => this.expire());
    this.api.unknownBox.subscribe((box) => this.check(box));
  }

  async restore(): Promise<void> {
    this.state.set('checking');
    try {
      this.enter(await this.api.me());
    } catch (error) {
      this.state.set(codeOf(error) === 'signed_out' ? 'out' : 'unreachable');
    }
  }

  enter(me: Me): void {
    this.me.set(me);
    this.ended.set(false);
    this.state.set('in');
  }

  async signOut(): Promise<void> {
    await this.api.signOut();
    this.leave();
  }

  private check(box: string): void {
    if (this.state() !== 'in' || this.me()?.box !== box || this.checked === box) {
      return;
    }
    this.checked = box;
    history.replaceState(null, '');
    void this.restore();
  }

  private expire(): void {
    if (this.state() === 'in') {
      this.leave();
      this.ended.set(true);
    }
  }

  private leave(): void {
    history.replaceState(null, '');
    this.me.set(null);
    this.state.set('out');
  }
}
