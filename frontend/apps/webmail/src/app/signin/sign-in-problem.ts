import { ApiError, ErrorCode } from '../api/api-error';
import { WordKey } from '../words/keys';
import { WordParams } from '../words/words';

export interface SignInProblem {
  code: ErrorCode;
  key: WordKey;
  params: WordParams;
}

const DOMAIN_NAME = /^(?=.{1,253}$)(?:[\p{L}\p{M}\p{N}-]{1,63}\.)+[\p{L}\p{M}\p{N}-]{2,63}$/u;

export function domainOf(address: string): string {
  const at = address.lastIndexOf('@');
  const domain = at < 0 ? '' : address.slice(at + 1).trim();
  return DOMAIN_NAME.test(domain) ? domain : '';
}

export function pageDomain(host: string): string {
  return host.startsWith('webmail.') ? host.slice('webmail.'.length) : '';
}

export function addressOfHash(hash: string): string {
  try {
    return decodeURIComponent(hash.replace(/^#/, '')).trim().slice(0, 320);
  } catch {
    return '';
  }
}

export function problemOf(error: unknown, domain: string): SignInProblem {
  const failure = error instanceof ApiError ? error : new ApiError('internal');
  const code = failure.code;
  switch (code) {
    case 'sign_in_failed':
      return {
        code,
        key: 'webmail.signin.wrong',
        params: { example: `anna@${domain || 'example.org'}` },
      };
    case 'too_many_attempts':
      return {
        code,
        key: 'webmail.signin.too_many',
        params: { minutes: Math.max(1, Math.ceil((failure.retryAfter ?? 60) / 60)) },
      };
    case 'mail_unavailable':
    case 'too_slow':
    case 'network':
      return { code, key: 'webmail.signin.unavailable', params: {} };
    default:
      return { code, key: 'webmail.signin.failed', params: {} };
  }
}
