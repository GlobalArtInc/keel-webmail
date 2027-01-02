import { sizeOf } from './sizes';

describe('the size of a file', () => {
  it.each([
    [0, '0 byte'],
    [1023, '1,023 byte'],
    [1536, '1.5 kB'],
    [20 * 1024, '20 kB'],
    [5_000_000, '4.8 MB'],
    [3 * 1024 ** 3, '3 GB'],
  ])('tells %d bytes as %s', (bytes, told) => {
    expect(sizeOf(bytes, 'en')).toBe(told);
  });
});
