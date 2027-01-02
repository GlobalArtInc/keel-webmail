import { AddressInfo, createServer, Server } from 'node:net';

const NAME = /[a-z.]+\.example/;

export class Outside {
  readonly reached: string[] = [];
  port = 0;
  private server: Server | null = null;

  async start(): Promise<void> {
    const server = createServer((socket) => {
      const at = this.reached.push('a connection') - 1;
      socket.on('error', () => socket.destroy());
      socket.once('data', (bytes) => {
        const name = NAME.exec(bytes.toString('latin1'))?.[0];
        if (name && at < this.reached.length) {
          this.reached[at] = `a connection to ${name}`;
        }
        socket.destroy();
      });
    });
    await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
    this.server = server;
    this.port = (server.address() as AddressInfo).port;
  }

  async stop(): Promise<void> {
    await new Promise<void>((done) => (this.server ? this.server.close(() => done()) : done()));
  }
}
