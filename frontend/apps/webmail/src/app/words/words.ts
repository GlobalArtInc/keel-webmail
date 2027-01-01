import { DOCUMENT, inject, Injectable } from '@angular/core';
import { WordKey } from './keys';

export type Language = 'en' | 'ru';

export type WordParams = Readonly<Record<string, string | number>>;

export type Dictionary = Readonly<Record<string, string>>;

export function languageOf(preferred: readonly string[]): Language {
  return preferred[0]?.toLowerCase().startsWith('ru') ? 'ru' : 'en';
}

export function filled(text: string, params: WordParams): string {
  return text.replace(/\{(\w+)\}/g, (whole, name: string) =>
    Object.hasOwn(params, name) ? String(params[name]) : whole,
  );
}

@Injectable({ providedIn: 'root' })
export class Words {
  private readonly document = inject(DOCUMENT);
  private dictionary: Dictionary = {};

  readonly language = languageOf(this.document.defaultView?.navigator.languages ?? []);
  readonly locale = this.localeOf();

  async load(): Promise<void> {
    this.document.documentElement.lang = this.language;
    try {
      const response = await fetch(`words/${this.language}.json`);
      if (!response.ok) {
        throw new Error(`the answer was ${response.status}`);
      }
      this.dictionary = (await response.json()) as Dictionary;
    } catch (error) {
      console.error('the words could not be loaded, keys are shown instead', error);
    }
    this.document.title = this.t('webmail.title');
  }

  t(key: WordKey, params: WordParams = {}): string {
    const text = Object.hasOwn(this.dictionary, key) ? this.dictionary[key] : key;
    return filled(text, params);
  }

  private localeOf(): string {
    const preferred = this.document.defaultView?.navigator.languages[0] ?? '';
    return preferred.toLowerCase().startsWith(this.language) ? preferred : this.language;
  }
}
