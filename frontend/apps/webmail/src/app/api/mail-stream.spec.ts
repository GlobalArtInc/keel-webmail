import { EventParser } from './mail-stream';

describe('the stream of events', () => {
  it('puts events together from pieces and skips the beats', () => {
    const parser = new EventParser();
    expect(parser.push(':\n\ndata: {"box":"1","fol')).toEqual([]);
    expect(parser.push('der":"INBOX"}\n\ndata: {"box":"1","poll":true}\n\n')).toEqual([
      { box: '1', folder: 'INBOX' },
      { box: '1', poll: true },
    ]);
  });
});
