import {
  afterNextRender,
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  ElementRef,
  inject,
  input,
  viewChild,
} from '@angular/core';
import { DomSanitizer, SafeResourceUrl } from '@angular/platform-browser';
import { WordPipe } from '../words/word.pipe';

export interface FrameSource {
  address: string;
  trusted: SafeResourceUrl;
}

const SCROLLBAR = 16;
const TALLEST = 20_000;

@Component({
  selector: 'mail-letter-frame',
  imports: [WordPipe],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div #ruler></div>
    @for (source of sources(); track source.address) {
      <iframe
        sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
        data-testid="letter-body"
        [src]="source.trusted"
        [title]="'webmail.letter.body' | word"
        (load)="opened($event)"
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
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef).nativeElement;
  private readonly ruler = viewChild.required<ElementRef<HTMLElement>>('ruler');
  private frame: HTMLIFrameElement | null = null;

  protected readonly sources = computed<FrameSource[]>(() => {
    const address = this.address();
    return [{ address, trusted: this.sanitizer.bypassSecurityTrustResourceUrl(address) }];
  });

  constructor() {
    const destroyRef = inject(DestroyRef);
    afterNextRender(() => {
      const widths = new ResizeObserver(() => this.fit());
      widths.observe(this.ruler().nativeElement);
      destroyRef.onDestroy(() => widths.disconnect());
    });
  }

  protected opened(event: Event): void {
    this.frame = event.target as HTMLIFrameElement;
    this.fit();
  }

  private fit(): void {
    const frame = this.frame;
    const page = frame?.contentDocument?.scrollingElement;
    if (!frame?.isConnected || !page || frame.clientWidth === 0) {
      return;
    }
    this.host.style.minHeight = `${this.host.offsetHeight}px`;
    frame.style.minHeight = '0';
    frame.style.height = '0';
    const scrollbar = page.scrollWidth > page.clientWidth ? SCROLLBAR : 0;
    const height = Math.min(page.scrollHeight + scrollbar, TALLEST);
    frame.style.minHeight = '';
    frame.style.height = `${height}px`;
    this.host.style.minHeight = '';
  }
}
