import { codeOf } from './api-error';
import { MailEvent } from './contracts.generated';

const FIRST_PAUSE = 1000;
const LONGEST_PAUSE = 60_000;
const STEADY_AFTER = 10_000;
const SILENCE = 70_000;

export interface MailStreamListener {
  opened(): void;
  told(event: MailEvent): void;
}

export type MailStreamSource = (signal: AbortSignal) => Promise<ReadableStream<Uint8Array>>;

export class EventParser {
  private held = '';

  push(text: string): MailEvent[] {
    const blocks = (this.held + text).split('\n\n');
    this.held = blocks.pop() ?? '';
    return blocks.flatMap((block) => {
      const data = block
        .split('\n')
        .filter((line) => line.startsWith('data:'))
        .map((line) => line.slice(5).trim())
        .join('\n');
      return data === '' ? [] : [JSON.parse(data) as MailEvent];
    });
  }
}

export class MailStream {
  private stopped = false;
  private abort = new AbortController();
  private wake: (() => void) | null = null;
  private connected = false;

  constructor(
    private readonly source: MailStreamSource,
    private readonly listener: MailStreamListener,
  ) {}

  get isOpen(): boolean {
    return this.connected;
  }

  start(): void {
    void this.listen();
  }

  stop(): void {
    this.stopped = true;
    this.abort.abort();
    this.wake?.();
  }

  private async listen(): Promise<void> {
    let pause = FIRST_PAUSE;
    while (!this.stopped) {
      const begun = Date.now();
      this.abort = new AbortController();
      try {
        const body = await this.source(this.abort.signal);
        this.connected = true;
        this.listener.opened();
        await this.receive(body);
      } catch (error) {
        const code = codeOf(error);
        if (code === 'signed_out') {
          return;
        }
        if (!this.stopped) {
          console.warn('the event stream broke off', code);
        }
      }
      this.connected = false;
      if (this.stopped) {
        return;
      }
      if (Date.now() - begun > STEADY_AFTER) {
        pause = FIRST_PAUSE;
      }
      await this.sleep(pause);
      pause = Math.min(pause * 2, LONGEST_PAUSE);
    }
  }

  private async receive(body: ReadableStream<Uint8Array>): Promise<void> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    const parser = new EventParser();
    let silence = this.watch();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) {
          return;
        }
        clearTimeout(silence);
        silence = this.watch();
        for (const event of parser.push(decoder.decode(value, { stream: true }))) {
          this.listener.told(event);
        }
      }
    } finally {
      clearTimeout(silence);
    }
  }

  private watch(): ReturnType<typeof setTimeout> {
    const abort = this.abort;
    return setTimeout(() => abort.abort(), SILENCE);
  }

  private sleep(time: number): Promise<void> {
    return new Promise((done) => {
      const timer = setTimeout(done, time);
      this.wake = () => {
        clearTimeout(timer);
        done();
      };
    });
  }
}
