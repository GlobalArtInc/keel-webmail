import { filled, languageOf } from './words';

describe('the words', () => {
  it('are Russian for a Russian browser and English for any other', () => {
    expect(languageOf(['ru-RU', 'en'])).toBe('ru');
    expect(languageOf(['de-DE', 'ru'])).toBe('en');
    expect(languageOf([])).toBe('en');
  });

  it('fill their placeholders and leave unknown ones as they are', () => {
    expect(filled('{count} of {total}', { count: 2 })).toBe('2 of {total}');
  });
});
