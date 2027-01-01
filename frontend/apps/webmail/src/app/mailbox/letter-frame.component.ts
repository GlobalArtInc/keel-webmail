import {
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  inject,
  input,
} from '@angular/core';
import { DomSanitizer, SafeResourceUrl } from '@angular/platform-browser';
import { WordPipe } from '../words/word.pipe';

export interface FrameSource {
  address: string;
  trusted: SafeResourceUrl;
}

const SCROLLBAR = 16;

@Component({
  selector: 'mail-letter-frame',
  imports: [WordPipe],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @for (source of sources(); track source.address) {
      <iframe
        sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
        data-testid="letter-body"
        [src]="source.trusted"
        [title]="'webmail.letter.body' | word"
        (load)="fit($event)"
      ></iframe>
    }
  `,
  styles: `
    :host {
      display: block;
    }

    iframe {
      display: block;
      width: 100%;
      min-height: 120px;
      border: 0;
      border-radius: 8px;
      background: #fff;
      color-scheme: light;
    }
  `,
})
export class LetterFrameComponent {
  readonly address = input.required<string>();

  private readonly sanitizer = inject(DomSanitizer);
  private observer: ResizeObserver | null = null;

  protected readonly sources = computed<FrameSource[]>(() => {
    const address = this.address();
    return [{ address, trusted: this.sanitizer.bypassSecurityTrustResourceUrl(address) }];
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => this.observer?.disconnect());
  }

  protected fit(event: Event): void {
    const frame = event.target as HTMLIFrameElement;
    this.observer?.disconnect();
    const page = frame.contentDocument?.documentElement;
    if (!page) {
      return;
    }
    this.observer = new ResizeObserver(() => {
      const scrollbar = page.scrollWidth > page.clientWidth ? SCROLLBAR : 0;
      frame.style.height = `${Math.ceil(page.getBoundingClientRect().height) + scrollbar}px`;
    });
    this.observer.observe(page);
  }
}
