import { dayGroup, receivedAt, rowTime } from './letter-dates';

const now = new Date(2027, 0, 15, 12, 0);

describe('the date of a letter', () => {
  it('is today, yesterday or earlier by the days of the calendar', () => {
    expect(dayGroup(new Date(2027, 0, 15, 0, 0), now)).toBe('today');
    expect(dayGroup(new Date(2027, 0, 14, 23, 59), now)).toBe('yesterday');
    expect(dayGroup(new Date(2027, 0, 13, 23, 59), now)).toBe('earlier');
    expect(dayGroup(null, now)).toBe('earlier');
  });

  it('shows the year only when it is not this one', () => {
    expect(rowTime(new Date(2027, 0, 9), now, 'en-US')).toBe('Jan 9');
    expect(rowTime(new Date(2026, 11, 9), now, 'en-US')).toBe('Dec 9, 2026');
    expect(rowTime(null, now, 'en-US')).toBe('');
  });

  it('is nothing when the server gives none or one that cannot be read', () => {
    expect(receivedAt(null)).toBeNull();
    expect(receivedAt('not a date')).toBeNull();
  });
});
