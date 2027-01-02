import { forwardQuote, forwardSubject, replyQuote, replySubject } from './quoting';

describe('an answered letter', () => {
  it('gets a prefix in its subject only once', () => {
    expect(replySubject('Tiles')).toBe('Re: Tiles');
    expect(replySubject('RE: Tiles')).toBe('RE: Tiles');
    expect(replySubject('')).toBe('Re:');
    expect(forwardSubject('Re: Tiles')).toBe('Fwd: Re: Tiles');
    expect(forwardSubject('fw: Tiles')).toBe('fw: Tiles');
    expect([...replySubject('a'.repeat(1000))]).toHaveLength(1000);
  });

  it('is quoted line by line in a reply and left as it is when forwarded', () => {
    expect(replyQuote('Monday, Ben:', 'Hi,\r\n\r\nyes\n')).toBe(
      '\n\nMonday, Ben:\n> Hi,\n>\n> yes',
    );
    expect(forwardQuote(['Forwarded', 'From: Ben'], 'Hi\n> old\n')).toBe(
      '\n\nForwarded\nFrom: Ben\n\nHi\n> old',
    );
  });
});
