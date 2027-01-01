import { initialsOf, nameOf } from './people';

describe('a person', () => {
  it('is shown by the address when there is no name', () => {
    expect(nameOf({ name: '  ', address: 'ben@example.org' })).toBe('ben@example.org');
    expect(nameOf({ name: 'Ben Ode', address: 'ben@example.org' })).toBe('Ben Ode');
  });

  it('has initials of the words of the name or of the mailbox', () => {
    expect(initialsOf('Ben Ode')).toBe('BO');
    expect(initialsOf('anna@example.org')).toBe('AN');
    expect(initialsOf('<>')).toBe('?');
  });
});
