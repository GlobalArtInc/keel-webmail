export const LONGEST_SUBJECT = 1000;

export function replySubject(subject: string): string {
  return prefixed(subject, 'Re:', /^\s*re:/i);
}

export function forwardSubject(subject: string): string {
  return prefixed(subject, 'Fwd:', /^\s*(fwd|fw):/i);
}

export function replyQuote(heading: string, text: string): string {
  const lines = linesOf(text).map((line) => (line === '' ? '>' : `> ${line}`));
  return `\n\n${heading}\n${lines.join('\n')}`;
}

export function forwardQuote(headings: string[], text: string): string {
  return `\n\n${headings.join('\n')}\n\n${linesOf(text).join('\n')}`;
}

function prefixed(subject: string, prefix: string, already: RegExp): string {
  const whole = already.test(subject) ? subject : `${prefix} ${subject}`.trim();
  return [...whole].slice(0, LONGEST_SUBJECT).join('');
}

function linesOf(text: string): string[] {
  return text.replace(/\r\n?/g, '\n').replace(/\n+$/, '').split('\n');
}
