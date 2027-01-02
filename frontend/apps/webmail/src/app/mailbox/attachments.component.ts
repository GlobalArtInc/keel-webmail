import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { PhxIconComponent } from '@globalart/phoenix-ui';
import { Attachment } from '../api/contracts.generated';
import { sizeOf } from '../format/sizes';
import { WordPipe } from '../words/word.pipe';
import { Words } from '../words/words';

export interface LetterFile {
  part: string;
  name: string;
  size: string;
  address: string;
}

@Component({
  selector: 'mail-attachments',
  imports: [PhxIconComponent, WordPipe],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <h3 id="attachments">
      {{ 'webmail.letter.attachments' | word: { count: files().length } }}
    </h3>
    <ul aria-labelledby="attachments">
      @for (file of files(); track file.part) {
        <li>
          <a
            data-testid="attachment"
            [href]="file.address"
            [attr.download]="file.name"
            [attr.aria-label]="'webmail.letter.download' | word: { name: file.name }"
          >
            <phx-icon name="paperclip" [size]="18" />
            <span class="name" dir="auto">{{ file.name }}</span>
            <span class="size">{{ file.size }}</span>
            <phx-icon name="download" [size]="18" />
          </a>
        </li>
      }
    </ul>
  `,
  styles: `
    :host {
      display: block;
      margin-top: 20px;
      padding-top: 16px;
      border-top: 1px solid var(--phx-ground-deep);
    }

    h3 {
      margin: 0 0 10px;
      font: 600 14px/20px var(--phx-font-sans);
    }

    ul {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      margin: 0;
      padding: 0;
      list-style: none;
    }

    li {
      max-width: 100%;
    }

    a {
      display: flex;
      align-items: center;
      gap: 8px;
      min-height: 44px;
      padding: 0 12px;
      border: 1px solid var(--phx-ground-deep);
      border-radius: 8px;
      color: inherit;
      font-size: 14px;
      text-decoration: none;
    }

    a:hover {
      text-decoration: underline;
    }

    .name {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    .size {
      flex: none;
      color: var(--phx-ink-muted);
    }

    phx-icon {
      flex: none;
    }
  `,
})
export class AttachmentsComponent {
  readonly attachments = input.required<Attachment[]>();
  readonly address = input.required<string>();

  private readonly words = inject(Words);

  protected readonly files = computed<LetterFile[]>(() =>
    this.attachments().map((file) => ({
      part: file.part,
      name: file.name,
      size: sizeOf(file.size, this.words.locale),
      address: `${this.address()}&${new URLSearchParams({ part: file.part })}`,
    })),
  );
}
