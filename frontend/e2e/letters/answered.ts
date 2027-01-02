import { readdirSync, readFileSync } from 'node:fs';
import { createServer, Server, ServerResponse } from 'node:http';
import { AddressInfo } from 'node:net';
import { join } from 'node:path';

const KEPT = [
  'content-security-policy',
  'content-type',
  'content-disposition',
  'cross-origin-opener-policy',
  'cross-origin-resource-policy',
  'referrer-policy',
  'x-content-type-options',
  'x-dns-prefetch-control',
  'x-frame-options',
];
const HOSTILE = join(__dirname, '..', '..', '..', 'hack', 'stand', 'letters');
const SANDBOX = 'allow-same-origin allow-popups allow-popups-to-escape-sandbox';

export const FRAME = '/webmail/api/m/1/letter/body';
export const PICTURE = '/webmail/api/m/1/letter/part';

export const hostile = readdirSync(HOSTILE).map((file) => file.replace(/\.html$/, ''));

export class Answered {
  readonly asked: string[] = [];
  origin = '';
  private body: Buffer = Buffer.alloc(0);
  private isHeld = true;
  private server: Server | null = null;

  constructor(private readonly directory: string) {}

  show(letter: string): void {
    this.body = this.read(`${letter}.html`);
  }

  showUncleaned(letter: string): void {
    this.body = readFileSync(join(HOSTILE, `${letter}.html`));
  }

  holdNothing(): void {
    this.isHeld = false;
  }

  async start(): Promise<void> {
    const server = createServer((request, response) => this.answer(request.url ?? '/', response));
    await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
    this.server = server;
    this.origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  }

  async stop(): Promise<void> {
    this.server?.closeAllConnections();
    await new Promise<void>((done) => (this.server ? this.server.close(() => done()) : done()));
  }

  private answer(address: string, response: ServerResponse): void {
    const path = new URL(address, this.origin).pathname;
    if (path === '/webmail/') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      const sandbox = this.isHeld ? `sandbox="${SANDBOX}"` : '';
      response.end(`<!doctype html><iframe ${sandbox} src="api/m/1/letter/body"></iframe>`);
      return;
    }
    this.asked.push(address);
    if (path === FRAME) {
      if (this.isHeld) {
        this.dress(response, 'html.headers');
      } else {
        response.setHeader('content-type', 'text/html; charset=utf-8');
      }
      response.end(this.body);
    } else if (path === PICTURE) {
      this.dress(response, 'picture.part');
      response.end(this.read('picture.bytes'));
    } else {
      response.writeHead(404).end();
    }
  }

  private dress(response: ServerResponse, file: string): void {
    for (const line of this.read(file).toString().split('\r\n').slice(1)) {
      const at = line.indexOf(':');
      const name = line.slice(0, at).toLowerCase();
      if (KEPT.includes(name)) {
        response.setHeader(name, line.slice(at + 1).trim());
      }
    }
  }

  private read(file: string): Buffer {
    return readFileSync(join(this.directory, file));
  }
}
