import { existsSync, readFileSync, statSync } from 'node:fs';
import { createServer, IncomingMessage, Server, ServerResponse } from 'node:http';
import { AddressInfo } from 'node:net';
import { extname, join, normalize } from 'node:path';
import {
  Act,
  Code,
  Contents,
  Folder,
  Letter,
  MailEvent,
  NewUpload,
  Send,
  SentState,
  SignIn,
} from '../apps/webmail/src/app/api/contracts.generated';
import { breaks, Contract } from './contracts';
import { ADDRESS, folders, inbox, PASSWORD } from './data';

const DIST = join(__dirname, '..', 'dist', 'webmail');
const BOX = '184467';
const PREFIXES = ['/webmail/', '/'];
const FRAME_POLICY =
  "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; form-action 'none'; " +
  "base-uri 'none'; frame-ancestors 'self'; " +
  'sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox';
const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.woff': 'font/woff',
};
const STATUS: Partial<Record<Code, number>> = {
  sign_in_failed: 401,
  signed_out: 401,
  too_many_attempts: 429,
  mail_unavailable: 503,
  no_folder: 404,
  no_trash: 409,
  folder_changed: 409,
  too_many_streams: 429,
  too_slow: 503,
  no_sending: 409,
  recipients_refused: 422,
  letter_refused: 422,
  letter_too_large: 413,
  try_later: 503,
  no_room: 507,
  upload_gone: 410,
  original_gone: 409,
  internal: 500,
};
const PIECE = 524_288;

export interface Recorded {
  method: string;
  path: string;
  body: unknown;
}

export interface Refusal {
  code: Code;
  retryAfter?: number;
  recipients?: string[];
}

export interface Partly {
  keep: number;
}

export type SendAnswer = SentState | Refusal | 'cut';
export type PieceAnswer = Partly | Refusal | 'cut';

export interface FakeUpload {
  asked: NewUpload;
  bytes: Buffer;
}

export interface Box {
  uidValidity: number;
  letters: Letter[];
  touched: Map<number, number>;
  vanished: Map<number, number>;
}

export class FakeMail {
  signedIn = false;
  address = ADDRESS;
  pageSize = 50;
  number = BOX;
  reloadOnce = false;
  letterStyle = '';
  contents: Partial<Contents> = {};
  refuseContents: Refusal | null = null;
  refuseSignIn: Refusal | null = null;
  refuseAct: Refusal | null = null;
  refuseQuote: Refusal | null = null;
  canSend = true;
  quoteText = 'Hi Anna,\n\nThe three test tiles came out of the kiln this morning.';
  isQuoteCut = false;
  readonly sendAnswers: SendAnswer[] = [];
  readonly pieceAnswers: PieceAnswer[] = [];
  readonly pieces: number[] = [];
  readonly uploads = new Map<string, FakeUpload>();
  readonly removed: string[] = [];
  dictionary: Record<string, string> | 'built' = {};
  folders: Folder[] = folders();
  readonly requests: Recorded[] = [];
  readonly problems: string[] = [];
  readonly streams = new Set<ServerResponse>();

  private readonly boxes = new Map<string, Box>();
  private modSeq = 1;
  private gate: Promise<void> | null = null;
  private pageGate: Promise<void> | null = null;
  private pieceGate: Promise<void> | null = null;
  private made = 0;
  private server: Server | null = null;
  origin = '';

  constructor() {
    for (const folder of this.folders) {
      this.fill(folder.folder, folder.folder === 'INBOX' ? inbox() : []);
    }
  }

  fill(folder: string, letters: Letter[]): void {
    this.boxes.set(folder, {
      uidValidity: 100,
      letters: [...letters].sort((left, right) => right.uid - left.uid),
      touched: new Map(),
      vanished: new Map(),
    });
  }

  letters(folder: string): Letter[] {
    return this.box(folder).letters;
  }

  deliver(folder: string, letter: Letter): void {
    this.box(folder).letters.unshift(letter);
    this.modSeq += 1;
  }

  renew(folder: string, letters: Letter[]): void {
    const uidValidity = this.box(folder).uidValidity + 1;
    this.fill(folder, letters);
    this.box(folder).uidValidity = uidValidity;
  }

  drop(folder: string): void {
    this.boxes.delete(folder);
    this.folders = this.folders.filter((each) => each.folder !== folder);
  }

  emit(event: MailEvent): void {
    this.check('Event', event);
    for (const stream of this.streams) {
      stream.write(`data: ${JSON.stringify(event)}\n\n`);
    }
  }

  tell(folder: string): void {
    this.emit({ box: this.number, folder });
  }

  poll(): void {
    this.emit({ box: this.number, poll: true });
  }

  holdActs(): () => void {
    let release: () => void = () => undefined;
    this.gate = new Promise((done) => (release = done));
    return () => release();
  }

  holdPages(): () => void {
    let release: () => void = () => undefined;
    this.pageGate = new Promise((done) => (release = done));
    return () => release();
  }

  holdLaterPieces(): void {
    this.pieceGate = new Promise(() => undefined);
  }

  sends(): Send[] {
    return this.requests
      .filter((request) => request.path.endsWith('/send'))
      .map((request) => request.body as Send);
  }

  acts(): Act[] {
    return this.requests
      .filter((request) => request.path.endsWith('/letters/act'))
      .map((request) => request.body as Act);
  }

  async start(): Promise<void> {
    if (!existsSync(join(DIST, 'index.html'))) {
      throw new Error(`${DIST} has no page: build the client first`);
    }
    const server = createServer((request, response) => {
      this.answer(request, response).catch((error: unknown) => {
        this.problems.push(String(error));
        response.destroy();
      });
    });
    await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
    this.server = server;
    this.origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  }

  async stop(): Promise<void> {
    this.server?.closeAllConnections();
    await new Promise<void>((done) => (this.server ? this.server.close(() => done()) : done()));
  }

  private async answer(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const url = new URL(request.url ?? '/', this.origin);
    const prefix = PREFIXES.find((each) => url.pathname.startsWith(each)) ?? '/';
    const path = url.pathname.slice(prefix.length);
    this.dress(response, prefix);
    if (path.startsWith('api/')) {
      await this.api(request, response, path.slice(4), url.searchParams);
    } else {
      this.file(response, path || 'index.html', prefix);
    }
  }

  private dress(response: ServerResponse, prefix: string): void {
    const own = `${this.origin}${prefix}`;
    response.setHeader(
      'content-security-policy',
      "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; " +
        `font-src 'self'; connect-src ${own}; form-action ${own}; frame-src ${own}; ` +
        "base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'",
    );
    response.setHeader('cache-control', 'no-store');
    response.setHeader('cross-origin-opener-policy', 'same-origin');
    response.setHeader('cross-origin-resource-policy', 'same-origin');
    response.setHeader('referrer-policy', 'no-referrer');
    response.setHeader('x-content-type-options', 'nosniff');
    response.setHeader('x-frame-options', 'DENY');
  }

  private file(response: ServerResponse, path: string, prefix: string): void {
    this.requests.push({ method: 'GET', path: `${prefix}${path}`, body: null });
    const words = /^words\/(en|ru)\.json$/.test(path);
    if (words && this.dictionary !== 'built') {
      this.json(response, 200, this.dictionary);
      return;
    }
    const file = join(DIST, normalize(`/${path}`));
    if (!existsSync(file) || !statSync(file).isFile()) {
      response.writeHead(404).end();
      return;
    }
    response.setHeader('content-type', TYPES[extname(file)] ?? 'application/octet-stream');
    response.end(readFileSync(file));
  }

  private async api(
    request: IncomingMessage,
    response: ServerResponse,
    path: string,
    query: URLSearchParams,
  ): Promise<void> {
    const method = request.method ?? 'GET';
    const raw = method === 'POST' ? await read(request) : Buffer.alloc(0);
    const isBytes = request.headers['content-type'] === 'application/octet-stream';
    const body = isBytes || raw.length === 0 ? null : JSON.parse(raw.toString('utf8'));
    const upload = new RegExp(`^m/${this.number}/uploads/([^/]+)(/remove)?$`).exec(path);
    this.requests.push({ method, path: request.url ?? '', body });
    if (method === 'POST' && !this.isOwn(request)) {
      this.refuse(response, { code: 'wrong_origin' });
    } else if (method === 'POST' && path === 'sign-in') {
      this.signIn(response, body);
    } else if (method === 'POST' && path === 'sign-out') {
      this.signedIn = false;
      response.writeHead(204).end();
    } else if (!this.signedIn) {
      this.refuse(response, { code: 'signed_out' });
    } else if (path === 'me') {
      this.me(response);
    } else if (path === 'events') {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.write(':\n\n');
      this.streams.add(response);
      response.on('close', () => this.streams.delete(response));
    } else if (path === `m/${this.number}/folders`) {
      this.send(response, 'Folders', { folders: this.counted() });
    } else if (path === `m/${this.number}/letters`) {
      await this.pageGate;
      this.page(response, query);
    } else if (path === `m/${this.number}/letters/changes`) {
      this.changes(response, query);
    } else if (path === `m/${this.number}/letters/act`) {
      await this.gate;
      this.act(response, body);
    } else if (path === `m/${this.number}/letter`) {
      this.opened(response, query);
    } else if (path === `m/${this.number}/letter/text`) {
      this.quote(response, query);
    } else if (method === 'POST' && path === `m/${this.number}/send`) {
      this.letter(response, body);
    } else if (method === 'POST' && path === `m/${this.number}/uploads`) {
      this.newUpload(response, body);
    } else if (method === 'POST' && upload?.[2]) {
      this.removed.push(upload[1]);
      this.uploads.delete(upload[1]);
      response.writeHead(204).end();
    } else if (method === 'POST' && upload) {
      await this.piece(response, upload[1], Number(query.get('from')), raw, isBytes);
    } else if (path === `m/${this.number}/letter/part`) {
      response.setHeader('content-type', 'application/octet-stream');
      response.setHeader('content-disposition', 'attachment; filename="sheet.pdf"');
      response.end(`the part ${query.get('part')}`);
    } else if (path === `m/${this.number}/letter/body`) {
      this.body(response, query);
    } else {
      this.refuse(response, { code: 'not_found' });
    }
  }

  private isOwn(request: IncomingMessage): boolean {
    return request.headers.origin === this.origin && request.headers['x-keel-mail'] === '1';
  }

  private signIn(response: ServerResponse, body: unknown): void {
    this.check('SignIn', body);
    const form = body as SignIn;
    if (this.refuseSignIn) {
      this.refuse(response, this.refuseSignIn);
    } else if (form.login !== this.address || form.password !== PASSWORD) {
      this.refuse(response, { code: 'sign_in_failed' });
    } else {
      this.signedIn = true;
      this.number = String(Number(this.number) + 1);
      this.uploads.clear();
      this.me(response);
    }
  }

  private me(response: ServerResponse): void {
    this.send(response, 'Me', { address: this.address, box: this.number, canSend: this.canSend });
  }

  private quote(response: ServerResponse, query: URLSearchParams): void {
    if (!this.asked(query) || this.refuseQuote) {
      this.refuse(response, this.refuseQuote ?? { code: 'not_found' });
      return;
    }
    this.send(response, 'Quote', { text: this.quoteText, isCut: this.isQuoteCut });
  }

  private letter(response: ServerResponse, body: unknown): void {
    this.check('Send', body);
    const isLost = (body as Send).uploads?.some((name) => !this.uploads.has(name)) ?? false;
    const answer = this.sendAnswers.shift() ?? (isLost ? { code: 'upload_gone' } : 'sent');
    if (answer === 'cut') {
      this.cut(response);
    } else if (typeof answer === 'string') {
      this.send(response, 'Sent', { state: answer });
    } else {
      this.refuse(response, answer);
    }
  }

  private newUpload(response: ServerResponse, body: unknown): void {
    this.check('NewUpload', body);
    this.made += 1;
    const name = `upload-${this.made}`;
    this.uploads.set(name, { asked: body as NewUpload, bytes: Buffer.alloc(0) });
    this.send(response, 'Upload', { upload: name, received: 0 });
  }

  private async piece(
    response: ServerResponse,
    name: string,
    from: number,
    bytes: Buffer,
    isBytes: boolean,
  ): Promise<void> {
    if (!isBytes || bytes.length > PIECE) {
      this.problems.push(`a piece of ${bytes.length} bytes, sent as bytes: ${isBytes}`);
    }
    this.pieces.push(from);
    if (from > 0) {
      await this.pieceGate;
    }
    const held = this.uploads.get(name);
    const answer = this.pieceAnswers.shift();
    if (answer === 'cut') {
      this.cut(response);
    } else if (!held) {
      this.refuse(response, { code: 'upload_gone' });
    } else if (answer && 'code' in answer) {
      this.refuse(response, answer);
    } else {
      if (from === held.bytes.length) {
        held.bytes = Buffer.concat([held.bytes, bytes.subarray(0, answer?.keep)]);
      }
      this.send(response, 'Upload', { upload: name, received: held.bytes.length });
    }
  }

  private cut(response: ServerResponse): void {
    response.writeHead(200, { 'content-type': 'application/json', 'content-length': '100' });
    response.write('{', () => response.destroy());
  }

  private counted(): Folder[] {
    return this.folders.map((folder) => {
      if (!folder.canOpen) {
        return folder;
      }
      const letters = this.box(folder.folder).letters;
      const unread = letters.filter((letter) => !letter.flags.includes('seen')).length;
      return { ...folder, total: letters.length, unread };
    });
  }

  private page(response: ServerResponse, query: URLSearchParams): void {
    const name = query.get('folder') ?? '';
    const box = this.boxes.get(name);
    if (!box) {
      this.refuse(response, { code: 'no_folder' });
      return;
    }
    const before = query.get('before')?.split('.').map(Number);
    if (before && before[0] !== box.uidValidity) {
      this.refuse(response, { code: 'folder_changed' });
      return;
    }
    const older = box.letters.filter((letter) => !before || letter.uid < before[1]);
    const letters = older.slice(0, this.pageSize);
    const last = letters.at(-1);
    this.send(response, 'Letters', {
      uidValidity: box.uidValidity,
      highestModSeq: String(this.modSeq),
      total: box.letters.length,
      next: last && older.length > letters.length ? `${box.uidValidity}.${last.uid}` : null,
      letters,
    });
  }

  private changes(response: ServerResponse, query: URLSearchParams): void {
    const box = this.boxes.get(query.get('folder') ?? '');
    if (!box) {
      this.refuse(response, { code: 'no_folder' });
      return;
    }
    if (Number(query.get('uidValidity')) !== box.uidValidity) {
      this.refuse(response, { code: 'folder_changed' });
      return;
    }
    const since = Number(query.get('since'));
    const from = Number(query.get('from') ?? 0);
    const to = Number(query.get('to') ?? 0);
    const reload = this.reloadOnce || !query.has('since');
    this.reloadOnce = false;
    const recent = (times: Map<number, number>) =>
      [...times].filter(([uid, at]) => at > since && uid >= from && uid <= to).map(([uid]) => uid);
    this.send(response, 'Changes', {
      uidValidity: box.uidValidity,
      highestModSeq: String(this.modSeq),
      total: box.letters.length,
      changed: reload
        ? []
        : box.letters
            .filter((letter) => recent(box.touched).includes(letter.uid))
            .map(({ uid, flags }) => ({ uid, flags })),
      vanished: reload ? [] : recent(box.vanished),
      added: reload ? [] : box.letters.filter((letter) => letter.uid > to),
      reload,
    });
  }

  private act(response: ServerResponse, body: unknown): void {
    this.check('Act', body);
    if (this.refuseAct) {
      this.refuse(response, this.refuseAct);
      return;
    }
    const { folder, uidValidity, uids, action } = body as Act;
    const box = this.box(folder);
    if (uidValidity !== box.uidValidity) {
      this.refuse(response, { code: 'folder_changed' });
      return;
    }
    this.modSeq += 1;
    for (const uid of uids) {
      const letter = box.letters.find((each) => each.uid === uid);
      if (!letter) {
        continue;
      }
      if (typeof action === 'object' && 'flags' in action) {
        const removed: string[] = action.flags.remove ?? [];
        letter.flags = [
          ...letter.flags.filter((flag) => !removed.includes(flag)),
          ...(action.flags.add ?? []),
        ];
        box.touched.set(uid, this.modSeq);
        continue;
      }
      box.letters = box.letters.filter((each) => each.uid !== uid);
      box.vanished.set(uid, this.modSeq);
      const to = typeof action === 'object' ? action.move.to : folder === 'Trash' ? null : 'Trash';
      if (to) {
        const target = this.box(to);
        const next = Math.max(0, ...target.letters.map((each) => each.uid)) + 1;
        target.letters.unshift({ ...letter, uid: next });
      }
    }
    response.writeHead(204).end();
  }

  private asked(query: URLSearchParams): Letter | null {
    const box = this.boxes.get(query.get('folder') ?? '');
    const letter = box?.letters.find((each) => each.uid === Number(query.get('uid')));
    return box && Number(query.get('uidValidity')) === box.uidValidity ? (letter ?? null) : null;
  }

  private opened(response: ServerResponse, query: URLSearchParams): void {
    const letter = this.asked(query);
    if (!letter || this.refuseContents) {
      this.refuse(response, this.refuseContents ?? { code: 'not_found' });
      return;
    }
    this.send(response, 'Contents', {
      uid: letter.uid,
      from: letter.from,
      to: letter.to,
      cc: [],
      replyTo: [],
      hasMorePeople: false,
      subject: letter.subject,
      sent: letter.received,
      size: letter.size,
      attachments: letter.hasAttachments
        ? [
            { part: '2', name: 'Test sheet.pdf', type: 'application/pdf', size: 1_572_864 },
            { part: '3', name: 'Tiles by the window.jpg', type: 'image/jpeg', size: 20_480 },
          ]
        : [],
      hasRemotePictures: false,
      isReduced: false,
      ...this.contents,
    });
  }

  private body(response: ServerResponse, query: URLSearchParams): void {
    const letter = this.asked(query);
    if (!letter) {
      this.refuse(response, { code: 'not_found' });
      return;
    }
    response.setHeader('content-security-policy', FRAME_POLICY);
    response.setHeader('x-frame-options', 'SAMEORIGIN');
    response.setHeader('content-type', 'text/html; charset=utf-8');
    response.end(
      '<!doctype html><meta charset="utf-8">' +
        '<style>body{margin:8px;font:16px/25px sans-serif;color:#242d42}</style>' +
        `<style>${this.letterStyle}</style>` +
        `<p>Hi Anna,</p><p>${letter.start}</p>` +
        '<ul><li>The hotel wants 120 plates by March 6.</li><li>No. 3 cracked at the foot.</li></ul>' +
        '<p>The full test sheet is attached, with a photo of each tile by the window.</p>',
    );
  }

  private box(folder: string): Box {
    const box = this.boxes.get(folder);
    if (!box) {
      throw new Error(`there is no folder ${folder}`);
    }
    return box;
  }

  private check(contract: Contract, value: unknown): void {
    const problem = breaks(contract, value);
    if (problem) {
      this.problems.push(problem);
    }
  }

  private send(response: ServerResponse, contract: Contract, value: unknown): void {
    this.check(contract, value);
    this.json(response, 200, value);
  }

  private refuse(response: ServerResponse, refusal: Refusal): void {
    this.check('Failure', refusal);
    this.json(response, STATUS[refusal.code] ?? 400, refusal);
  }

  private json(response: ServerResponse, status: number, value: unknown): void {
    response.writeHead(status, { 'content-type': 'application/json' });
    response.end(JSON.stringify(value));
  }
}

async function read(request: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of request) {
    chunks.push(chunk as Buffer);
  }
  return Buffer.concat(chunks);
}
