import { inject, Pipe, PipeTransform } from '@angular/core';
import { WordKey } from './keys';
import { WordParams, Words } from './words';

@Pipe({ name: 'word' })
export class WordPipe implements PipeTransform {
  private readonly words = inject(Words);

  transform(key: WordKey, params?: WordParams): string {
    return this.words.t(key, params);
  }
}
