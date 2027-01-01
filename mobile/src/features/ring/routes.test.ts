import { extendRoutes } from './routes';
import type { RoamingCapability } from '../roaming/types';
const prior = {
  boardKey: 'K',
  writerPublicKeys: ['W'],
  capabilityEpoch: 4,
  canWrite: false,
  minimumRelayAcks: 2,
  relays: ['wss://a', 'wss://b'],
} as RoamingCapability;
test('signed ring route extension preserves old addresses, rights and minimum', () => {
  const next = extendRoutes(
    prior,
    [
      'ws://local',
      'wss://10.0.0.1',
      'wss://unknown',
      'wss://relay.nostr.net/',
      'wss://relay.nostr.net',
    ],
    1,
  );
  expect(next).toEqual({
    ...prior,
    relays: [...prior.relays, 'wss://relay.nostr.net'],
  });
  expect(extendRoutes(next, ['wss://relay.nostr.net'], 1)).toBe(next);
});
test('never evict a bootstrap address or install an impossible threshold', () => {
  const full = {
    ...prior,
    relays: Array.from({ length: 16 }, (_, i) => 'wss://x' + i),
  };
  expect(extendRoutes(full, ['wss://relay.nostr.net'], 1)).toBe(full);
  expect(extendRoutes(prior, ['wss://relay.nostr.net'], 5)).toBe(prior);
});
