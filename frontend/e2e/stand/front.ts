import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { IncomingMessage, request as ask, ServerResponse } from 'node:http';
import { createServer, Server } from 'node:https';
import { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const ADDRESS = '127.0.0.1';

interface Identity {
  key: Buffer;
  cert: Buffer;
}

function certificate(): Identity {
  const directory = mkdtempSync(join(tmpdir(), 'keel-webmail-'));
  const [key, cert] = ['key.pem', 'cert.pem'].map((name) => join(directory, name));
  try {
    execFileSync(
      'openssl',
      ['req', '-x509', '-nodes', '-days', '1', '-subj', '/CN=localhost']
        .concat('-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1')
        .concat('-keyout', key, '-out', cert),
      { stdio: 'pipe' },
    );
    return { key: readFileSync(key), cert: readFileSync(cert) };
  } finally {
    rmSync(directory, { recursive: true });
  }
}

export class Front {
  readonly missing: string[] = [];
  origin = '';
  private host = '';
  private server: Server | null = null;

  constructor(private readonly socket: string) {}

  async start(): Promise<void> {
    const server = createServer(certificate(), (request, response) => this.pass(request, response));
    await new Promise<void>((done) => server.listen(0, ADDRESS, done));
    this.server = server;
    this.host = `localhost:${(server.address() as AddressInfo).port}`;
    this.origin = `https://${this.host}`;
  }

  async stop(): Promise<void> {
    this.server?.closeAllConnections();
    await new Promise<void>((done) => (this.server ? this.server.close(() => done()) : done()));
  }

  private pass(request: IncomingMessage, response: ServerResponse): void {
    const { method, url: path, headers: sent } = request;
    const headers = { ...sent, host: this.host, 'x-real-ip': ADDRESS, connection: 'close' };
    const passed = ask({ socketPath: this.socket, method, path, headers }, (answer) => {
      if (answer.statusCode === 404) {
        this.missing.push(`${method} ${path}`);
      }
      delete answer.headers.connection;
      response.writeHead(answer.statusCode ?? 502, answer.headers);
      answer.pipe(response);
      answer.on('error', () => response.destroy());
    });
    passed.on('error', () => response.destroy());
    response.on('close', () => passed.destroy());
    request.pipe(passed);
  }
}
