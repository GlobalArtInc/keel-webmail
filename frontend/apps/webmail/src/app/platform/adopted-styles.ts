import { DOCUMENT, inject, Injectable, Provider } from '@angular/core';
import { ɵSharedStylesHost } from '@angular/platform-browser';

@Injectable()
export class AdoptedStylesHost {
  private readonly document = inject(DOCUMENT);
  private readonly adopted = new Set<string>();

  addStyles(styles: string[]): void {
    for (const style of styles) {
      if (!this.adopted.has(style)) {
        const sheet = new CSSStyleSheet();
        sheet.replaceSync(style);
        this.adopted.add(style);
        this.document.adoptedStyleSheets = [...this.document.adoptedStyleSheets, sheet];
      }
    }
  }

  removeStyles(): void {
    return;
  }

  addHost(): void {
    return;
  }

  removeHost(): void {
    return;
  }
}

export function provideAdoptedStyles(): Provider {
  return { provide: ɵSharedStylesHost, useClass: AdoptedStylesHost };
}
