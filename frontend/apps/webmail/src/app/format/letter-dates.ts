export type DayGroup = 'today' | 'yesterday' | 'earlier';

export function receivedAt(received: string | null | undefined): Date | null {
  if (!received) {
    return null;
  }
  const date = new Date(received);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function dayGroup(date: Date | null, now: Date): DayGroup {
  if (date === null) {
    return 'earlier';
  }
  if (date >= startOfDay(now, 0)) {
    return 'today';
  }
  return date >= startOfDay(now, 1) ? 'yesterday' : 'earlier';
}

export function rowTime(date: Date | null, now: Date, locale: string): string {
  if (date === null) {
    return '';
  }
  if (dayGroup(date, now) !== 'earlier') {
    return clock(date, locale);
  }
  const sameYear = date.getFullYear() === now.getFullYear();
  return new Intl.DateTimeFormat(locale, {
    month: 'short',
    day: 'numeric',
    year: sameYear ? undefined : 'numeric',
  }).format(date);
}

export function clock(date: Date, locale: string): string {
  return new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit' }).format(date);
}

export function fullDate(date: Date, locale: string): string {
  return new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(date);
}

function startOfDay(now: Date, daysBefore: number): Date {
  return new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBefore);
}
