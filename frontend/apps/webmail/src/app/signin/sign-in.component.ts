import { ChangeDetectionStrategy, Component, inject, signal, viewChild } from '@angular/core';
import { FormsModule } from '@angular/forms';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxCheckboxComponent,
  PhxInputComponent,
  PhxPasswordComponent,
} from '@globalart/phoenix-ui';
import { MailApi } from '../api/mail-api';
import { Session } from '../session/session';
import { WordPipe } from '../words/word.pipe';
import { addressOfHash, domainOf, pageDomain, problemOf, SignInProblem } from './sign-in-problem';

@Component({
  selector: 'mail-sign-in',
  imports: [
    FormsModule,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCheckboxComponent,
    PhxInputComponent,
    PhxPasswordComponent,
    WordPipe,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './sign-in.component.html',
  styleUrl: './sign-in.component.css',
})
export class SignInComponent {
  private readonly api = inject(MailApi);
  protected readonly session = inject(Session);

  private readonly addressField = viewChild.required<PhxInputComponent>('address');
  private readonly passwordField = viewChild.required<PhxPasswordComponent>('secret');

  protected readonly login = signal(addressOfHash(location.hash));
  protected readonly password = signal('');
  protected readonly remember = signal(true);
  protected readonly busy = signal(false);
  protected readonly problem = signal<SignInProblem | null>(null);

  protected domain(): string {
    return domainOf(this.login()) || pageDomain(location.hostname);
  }

  protected async submit(): Promise<void> {
    if (this.busy()) {
      return;
    }
    if (this.login().trim() === '') {
      this.addressField().focus();
      return;
    }
    if (this.password() === '') {
      this.passwordField().focus();
      return;
    }
    this.busy.set(true);
    this.problem.set(null);
    try {
      const me = await this.api.signIn({
        login: this.login().trim(),
        password: this.password(),
        remember: this.remember(),
      });
      history.replaceState(null, '', location.pathname + location.search);
      this.session.enter(me);
    } catch (error) {
      this.problem.set(problemOf(error, this.domain()));
    } finally {
      this.busy.set(false);
    }
  }
}
