import { Injectable } from '@angular/core';
import { Subject } from 'rxjs';
import { ApiError } from './api-error';
import {
  Act,
  Changes,
  Contents,
  Failure,
  Folders,
  Letters,
  Me,
  SignIn,
} from './contracts.generated';

const ANSWER_WITHIN = 35_000;

export interface ChangesQuery {
  folder: string;
  uidValidity: number;
  since: string | null;
  from: number | null;
  to: number | null;
}

export interface LetterAddresses {
  contents: string;
  body: string;
  part: string;
  raw: string;
}

@Injectable({ providedIn: 'root' })
export class MailApi {
  readonly lost = new Subject<void>();
  readonly unknownBox = new Subject<string>();

  me(): Promise<Me> {
    return this.read<Me>('api/me');
  }

  async signIn(form: SignIn): Promise<Me> {
    const response = await this.post('api/sign-in', form);
    return (await response.json()) as Me;
  }

  async signOut(): Promise<void> {
    await this.post('api/sign-out');
  }

  folders(box: string): Promise<Folders> {
    return this.read<Folders>(`${mailbox(box)}/folders`);
  }

  letters(box: string, folder: string, before: string | null): Promise<Letters> {
    const query = new URLSearchParams({ folder });
    if (before !== null) {
      query.set('before', before);
    }
    return this.read<Letters>(`${mailbox(box)}/letters?${query}`);
  }

  changes(box: string, shown: ChangesQuery): Promise<Changes> {
    const query = new URLSearchParams({
      folder: shown.folder,
      uidValidity: String(shown.uidValidity),
    });
    if (shown.since !== null) {
      query.set('since', shown.since);
    }
    if (shown.from !== null && shown.to !== null) {
      query.set('from', String(shown.from));
      query.set('to', String(shown.to));
    }
    return this.read<Changes>(`${mailbox(box)}/letters/changes?${query}`);
  }

  async act(box: string, act: Act): Promise<void> {
    await this.post(`${mailbox(box)}/letters/act`, act);
  }

  async events(signal: AbortSignal): Promise<ReadableStream<Uint8Array>> {
    const response = await this.send('api/events', { signal });
    if (response.body === null) {
      throw new ApiError('internal');
    }
    return response.body;
  }

  contents(address: string): Promise<Contents> {
    return this.read<Contents>(address);
  }

  addresses(box: string, folder: string, uidValidity: number, uid: number): LetterAddresses {
    const query = new URLSearchParams({
      folder,
      uidValidity: String(uidValidity),
      uid: String(uid),
    });
    const letter = `${mailbox(box)}/letter`;
    return {
      contents: `${letter}?${query}`,
      body: `${letter}/body?${query}`,
      part: `${letter}/part?${query}`,
      raw: `${letter}/raw?${query}`,
    };
  }

  private async read<T>(path: string): Promise<T> {
    const response = await this.send(path, { signal: AbortSignal.timeout(ANSWER_WITHIN) });
    return (await response.json()) as T;
  }

  private post(path: string, body?: unknown): Promise<Response> {
    const headers = new Headers({ 'X-Keel-Mail': '1' });
    if (body !== undefined) {
      headers.set('Content-Type', 'application/json');
    }
    return this.send(path, {
      method: 'POST',
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(ANSWER_WITHIN),
    });
  }

  private async send(path: string, init: RequestInit): Promise<Response> {
    let response: Response;
    try {
      response = await fetch(path, init);
    } catch {
      throw new ApiError('network');
    }
    if (response.ok) {
      return response;
    }
    const error = await failureOf(response);
    if (error.code === 'signed_out') {
      this.lost.next();
    }
    const box = /^api\/m\/([^/]+)\/(?!letter\?)/.exec(path)?.[1];
    if (error.code === 'not_found' && box !== undefined) {
      this.unknownBox.next(decodeURIComponent(box));
    }
    throw error;
  }
}

function mailbox(box: string): string {
  return `api/m/${encodeURIComponent(box)}`;
}

async function failureOf(response: Response): Promise<ApiError> {
  try {
    const failure = (await response.json()) as Failure;
    return new ApiError(failure.code ?? 'internal', failure.retryAfter ?? null);
  } catch {
    return new ApiError('internal');
  }
}
