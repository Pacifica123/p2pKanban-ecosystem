import { expect, it } from 'vitest';
import { describePublication } from '@/features/sync/components/RecoveryPublication';

it('does not present a previous receipt as proof of the current publication', () => {
  const ok = {
    enabled: true,
    pending: false,
    head: 'ab',
    seq: 1,
    attempts: 0,
    error: null,
    at: '2027-01-01T10:00:00Z',
  };
  expect(describePublication(ok)).toContain('подтвердили');
  expect(describePublication({ ...ok, pending: true })).toContain('ожидает');
  expect(describePublication({ ...ok, head: null })).toContain('ожидает');
  expect(describePublication({ ...ok, error: 'quorum' })).toContain('Недостаточно');
  expect(describePublication({ ...ok, enabled: false })).toContain('отключена');
});
