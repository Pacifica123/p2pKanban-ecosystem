import { accountInitial } from '@/shared/ui/accountInitial';

describe('account initials', () => {
  it.each([
    ['  Иван', 'fallback@example.test', 'И'],
    ['alice', 'fallback@example.test', 'A'],
    ['   ', '  bob@example.test', 'B'],
    [undefined, '', '?'],
    [null, null, '?'],
    ['𐐨name', null, '𐐀'], // a surrogate pair must not be sliced in half
    ['ß', null, 'S'], // one glyph, even when uppercasing expands
  ])('derives one initial for %s / %s', (name, email, expected) => {
    expect(accountInitial(name, email)).toBe(expected);
  });
});
