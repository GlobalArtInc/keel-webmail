import { ApiError } from '../api/api-error';
import { addressOfHash, domainOf, pageDomain, problemOf } from './sign-in-problem';

describe('the sign-in page', () => {
  it('takes the address from the hash and survives a malformed one', () => {
    expect(addressOfHash('#anna%40example.org')).toBe('anna@example.org');
    expect(addressOfHash('#%E0%A4%A')).toBe('');
    expect(domainOf('anna@example.org')).toBe('example.org');
    expect(domainOf('anna@call this number.example.org')).toBe('');
    expect(domainOf('anna@example.org/reset')).toBe('');
    expect(pageDomain('webmail.example.net')).toBe('example.net');
    expect(pageDomain('panel.example.net')).toBe('');
  });

  it('says why a sign-in failed', () => {
    const wait = problemOf(new ApiError('too_many_attempts', 61), '');
    expect([wait.key, wait.params]).toEqual(['webmail.signin.too_many', { minutes: 2 }]);
    expect(problemOf(new ApiError('sign_in_failed'), 'example.net').params).toEqual({
      example: 'anna@example.net',
    });
    expect(problemOf(new ApiError('mail_unavailable'), '').key).toBe('webmail.signin.unavailable');
    expect(problemOf(new Error('other'), '').key).toBe('webmail.signin.failed');
  });
});
