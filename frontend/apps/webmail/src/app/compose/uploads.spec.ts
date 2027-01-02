import { ApiError, ErrorCode } from '../api/api-error';
import { NewUpload, Upload } from '../api/contracts.generated';
import { fitted, MOST_BYTES, PIECE, UploadSource, Uploads, UploadTransport } from './uploads';

class Server implements UploadTransport {
  readonly made: NewUpload[] = [];
  readonly pieces: number[] = [];
  readonly removed: string[] = [];
  readonly failures: ErrorCode[] = [];
  readonly answers: number[] = [];
  private received = 0;

  async newUpload(upload: NewUpload): Promise<Upload> {
    this.made.push(upload);
    this.received = 0;
    return { upload: `u${this.made.length}`, received: 0 };
  }

  async piece(upload: string, from: number, piece: Blob): Promise<Upload> {
    this.pieces.push(from);
    const failure = this.failures.shift();
    if (failure) {
      throw new ApiError(failure);
    }
    this.received = this.answers.shift() ?? from + piece.size;
    return { upload, received: this.received };
  }

  async remove(upload: string): Promise<void> {
    this.removed.push(upload);
  }
}

function file(size: number, isGone = false): UploadSource {
  return {
    name: 'a.bin',
    type: '',
    size,
    slice: (start, end) => ({
      arrayBuffer: async () => {
        if (isGone) {
          throw new Error('the file cannot be read');
        }
        return new ArrayBuffer(Math.max(0, Math.min(end, size) - start));
      },
    }),
  };
}

function queue(server: Server) {
  const pauses: number[] = [];
  const uploads = new Uploads<UploadSource>(server, async (ms) => {
    pauses.push(ms);
  });
  return { uploads, pauses };
}

describe('the upload of files', () => {
  beforeEach(() => {
    jest.spyOn(console, 'warn').mockImplementation(() => undefined);
  });
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it('sends pieces from where the server says it is', async () => {
    const server = new Server();
    server.answers.push(100);
    const { uploads } = queue(server);
    await uploads.add([file(PIECE + 200)]);
    expect(server.made).toEqual([
      { name: 'a.bin', type: 'application/octet-stream', size: PIECE + 200 },
    ]);
    expect(server.pieces).toEqual([0, 100, PIECE + 100]);
    expect(uploads.items()[0]).toMatchObject({ status: 'done', upload: 'u1' });
  });

  it('asks for no piece of an empty file', async () => {
    const server = new Server();
    const { uploads } = queue(server);
    await uploads.add([file(0)]);
    expect(server.pieces).toEqual([]);
    expect(uploads.items()[0].status).toBe('done');
  });

  it('repeats a piece after longer and longer pauses, then gives the file up', async () => {
    const server = new Server();
    server.failures.push(
      'network',
      'try_later',
      'too_many_streams',
      'internal',
      'too_slow',
      'network',
    );
    const { uploads, pauses } = queue(server);
    await uploads.add([file(10)]);
    expect(pauses).toEqual([1000, 2000, 4000, 8000, 15_000]);
    expect(server.pieces).toEqual([0, 0, 0, 0, 0, 0]);
    expect(uploads.items()[0]).toMatchObject({ status: 'failed', problem: 'upload' });

    await uploads.retry();
    expect(server.made).toHaveLength(1);
    expect(uploads.items()[0].status).toBe('done');
  });

  it('starts a file afresh when the server has lost it', async () => {
    const server = new Server();
    server.failures.push('upload_gone');
    const { uploads } = queue(server);
    await uploads.add([file(10)]);
    expect(server.made).toHaveLength(2);
    expect(uploads.items()[0]).toMatchObject({ status: 'done', upload: 'u2' });
  });

  it('gives up at once when there is no room or the file cannot be read', async () => {
    const server = new Server();
    server.failures.push('no_room');
    const { uploads, pauses } = queue(server);
    await uploads.add([file(10), file(10, true)]);
    expect(pauses).toEqual([]);
    expect(uploads.items().map((item) => item.problem)).toEqual(['no_room', 'file_changed']);
  });

  it('waits for the next session and removes what is taken away', async () => {
    const server = new Server();
    server.failures.push('signed_out');
    const { uploads } = queue(server);
    const held = file(10);
    await uploads.add([held]);
    expect(uploads.items()[0]).toMatchObject({ status: 'queued', upload: null });

    await uploads.resume();
    expect(uploads.items()[0].status).toBe('done');
    uploads.remove(held);
    expect(uploads.items()).toEqual([]);
    expect(server.removed).toEqual(['u2']);
  });
});

describe('the limits of attachments', () => {
  it('take twenty files of 35 000 000 bytes together, with the forwarded ones', () => {
    const small = Array.from({ length: 20 }, () => ({ size: 1 }));
    expect(fitted(small.slice(1), [{ size: 0 }, { size: 0 }])).toMatchObject({
      excess: 'too_many',
    });
    expect(fitted(small.slice(1), [{ size: 0 }]).excess).toBeNull();
    const half = { size: MOST_BYTES / 2 };
    expect(fitted([half], [half]).excess).toBeNull();
    expect(fitted([half], [{ size: half.size + 1 }, half])).toEqual({
      accepted: [half],
      excess: 'too_large',
    });
  });
});
