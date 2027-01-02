import { signal } from '@angular/core';
import { ApiError, codeOf, ErrorCode } from '../api/api-error';
import { NewUpload, Upload } from '../api/contracts.generated';

export const PIECE = 524_288;
export const PAUSES = [1000, 2000, 4000, 8000, 15_000];
export const MOST_FILES = 20;
export const MOST_BYTES = 35_000_000;

const STARTS_AFRESH = 2;
const PASSING: ReadonlySet<ErrorCode> = new Set([
  'network',
  'internal',
  'too_many_streams',
  'too_slow',
  'try_later',
]);

export interface SourcePiece {
  arrayBuffer(): Promise<ArrayBuffer>;
}

export interface UploadSource {
  name: string;
  type: string;
  size: number;
  slice(start: number, end: number): SourcePiece;
}

export interface UploadTransport {
  newUpload(upload: NewUpload): Promise<Upload>;
  piece(upload: string, from: number, piece: Blob, signal: AbortSignal): Promise<Upload>;
  remove(upload: string): Promise<void>;
}

export type Pause = (ms: number, signal?: AbortSignal) => Promise<void>;
export type UploadStatus = 'queued' | 'uploading' | 'done' | 'failed';
export type UploadProblem = 'no_room' | 'file_changed' | 'upload';
export type Excess = 'too_many' | 'too_large';

export interface UploadItem<F extends UploadSource> {
  file: F;
  status: UploadStatus;
  received: number;
  upload: string | null;
  problem: UploadProblem | null;
}

export interface Sized {
  size: number;
}

export interface Fitted<F extends Sized> {
  accepted: F[];
  excess: Excess | null;
}

interface Running<F extends UploadSource> {
  file: F;
  controller: AbortController;
}

class FileChanged extends Error {}

export function excessOf(files: Sized[]): Excess | null {
  if (files.length > MOST_FILES) {
    return 'too_many';
  }
  const bytes = files.reduce((sum, file) => sum + file.size, 0);
  return bytes > MOST_BYTES ? 'too_large' : null;
}

export function fitted<F extends Sized>(held: Sized[], added: F[]): Fitted<F> {
  const accepted: F[] = [];
  let excess: Excess | null = null;
  for (const file of added) {
    const over = excessOf([...held, ...accepted, file]);
    if (over) {
      excess = over;
    } else {
      accepted.push(file);
    }
  }
  return { accepted, excess };
}

export function pauseFor(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((done, fail) => {
    const timer = setTimeout(done, ms);
    signal?.addEventListener(
      'abort',
      () => {
        clearTimeout(timer);
        fail(signal.reason);
      },
      { once: true },
    );
  });
}

export class Uploads<F extends UploadSource> {
  private readonly held = signal<UploadItem<F>[]>([]);
  readonly items = this.held.asReadonly();

  private running: Promise<void> | null = null;
  private current: Running<F> | null = null;
  private isSuspended = false;

  constructor(
    private readonly transport: UploadTransport,
    private readonly pause: Pause = pauseFor,
  ) {}

  add(files: F[]): Promise<void> {
    const added = files.map<UploadItem<F>>((file) => ({
      file,
      status: 'queued',
      received: 0,
      upload: null,
      problem: null,
    }));
    this.held.update((items) => [...items, ...added]);
    return this.run();
  }

  remove(file: F): void {
    const item = this.items().find((each) => each.file === file);
    if (!item) {
      return;
    }
    this.held.update((items) => items.filter((each) => each.file !== file));
    if (this.current?.file === file) {
      this.current.controller.abort();
    }
    if (item.upload !== null) {
      this.forget(item.upload);
    }
  }

  retry(): Promise<void> {
    this.held.update((items) =>
      items.map((item) =>
        item.status === 'failed' ? { ...item, status: 'queued', problem: null } : item,
      ),
    );
    return this.resume();
  }

  resume(): Promise<void> {
    this.isSuspended = false;
    return this.run();
  }

  async restart(): Promise<boolean> {
    this.current?.controller.abort();
    for (const item of this.items()) {
      if (item.upload !== null) {
        this.forget(item.upload);
      }
    }
    this.held.update((items) =>
      items.map((item) => ({
        ...item,
        status: 'queued',
        received: 0,
        upload: null,
        problem: null,
      })),
    );
    await this.resume();
    return this.items().every((item) => item.status === 'done');
  }

  discard(isServerTold: boolean): void {
    this.isSuspended = true;
    this.current?.controller.abort();
    if (isServerTold) {
      for (const item of this.items()) {
        if (item.upload !== null) {
          this.forget(item.upload);
        }
      }
    }
    this.held.set([]);
  }

  private run(): Promise<void> {
    this.running ??= this.drain();
    return this.running;
  }

  private async drain(): Promise<void> {
    await Promise.resolve();
    for (let next = this.next(); next; next = this.next()) {
      await this.carry(next.file);
    }
    this.running = null;
  }

  private next(): UploadItem<F> | undefined {
    return this.isSuspended ? undefined : this.items().find((item) => item.status === 'queued');
  }

  private async carry(file: F): Promise<void> {
    const controller = new AbortController();
    this.current = { file, controller };
    this.patch(file, { status: 'uploading', problem: null });
    try {
      await this.deliver(file, controller.signal);
      if (!controller.signal.aborted) {
        this.patch(file, { status: 'done' });
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        this.fail(file, error);
      }
    }
    this.current = null;
  }

  private fail(file: F, error: unknown): void {
    const code = codeOf(error);
    if (code === 'signed_out') {
      this.isSuspended = true;
      this.patch(file, { status: 'queued', received: 0, upload: null });
      return;
    }
    if (error instanceof FileChanged) {
      this.patch(file, { status: 'failed', problem: 'file_changed' });
      return;
    }
    console.warn('a file could not be uploaded', code);
    this.patch(file, { status: 'failed', problem: code === 'no_room' ? 'no_room' : 'upload' });
  }

  private async deliver(file: F, signal: AbortSignal): Promise<void> {
    for (let afresh = 0; ; afresh += 1) {
      try {
        await this.pieces(file, signal);
        return;
      } catch (error) {
        if (signal.aborted || codeOf(error) !== 'upload_gone' || afresh === STARTS_AFRESH) {
          throw error;
        }
        this.patch(file, { upload: null, received: 0 });
      }
    }
  }

  private async pieces(file: F, signal: AbortSignal): Promise<void> {
    const item = this.items().find((each) => each.file === file);
    let upload = item?.upload ?? null;
    let received = item?.received ?? 0;
    if (upload === null) {
      const asked = {
        name: file.name,
        type: file.type || 'application/octet-stream',
        size: file.size,
      };
      const made = await this.patiently(() => this.transport.newUpload(asked), signal);
      if (signal.aborted) {
        this.forget(made.upload);
        return;
      }
      upload = made.upload;
      received = made.received;
      this.patch(file, { upload, received });
    }
    const name = upload;
    let stalls = 0;
    while (received < file.size) {
      const from = received;
      const bytes = await read(file, from);
      if (signal.aborted) {
        return;
      }
      const answer = await this.patiently(
        () => this.transport.piece(name, from, new Blob([bytes]), signal),
        signal,
      );
      if (signal.aborted) {
        return;
      }
      if (answer.received > file.size || (answer.received === from && stalls === PAUSES.length)) {
        throw new ApiError('internal');
      }
      if (answer.received === from) {
        await this.pause(PAUSES[stalls], signal);
        stalls += 1;
      } else {
        stalls = 0;
      }
      received = answer.received;
      this.patch(file, { received });
    }
  }

  private async patiently<T>(ask: () => Promise<T>, signal: AbortSignal): Promise<T> {
    for (let attempt = 0; ; attempt += 1) {
      try {
        return await ask();
      } catch (error) {
        if (signal.aborted || attempt === PAUSES.length || !PASSING.has(codeOf(error))) {
          throw error;
        }
        await this.pause(PAUSES[attempt], signal);
      }
    }
  }

  private patch(file: F, change: Partial<UploadItem<F>>): void {
    this.held.update((items) =>
      items.map((item) => (item.file === file ? { ...item, ...change } : item)),
    );
  }

  private forget(upload: string): void {
    this.transport.remove(upload).catch((error: unknown) => {
      console.warn('an upload could not be removed', codeOf(error));
    });
  }
}

async function read(file: UploadSource, from: number): Promise<ArrayBuffer> {
  const length = Math.min(PIECE, file.size - from);
  let bytes: ArrayBuffer;
  try {
    bytes = await file.slice(from, from + PIECE).arrayBuffer();
  } catch {
    throw new FileChanged();
  }
  if (bytes.byteLength !== length) {
    throw new FileChanged();
  }
  return bytes;
}
