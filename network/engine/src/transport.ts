// The N0 contract retains signed Nostr frames and filters.
import * as nostr from './features/roaming/nostrRelay';
export type Transport = Pick<
  typeof nostr,
  | 'fetchFromRelays'
  | 'publishToRelays'
  | 'fetchTagged'
  | 'publishEach'
  | 'fetchRecoveryRecords'
  | 'wireTotals'
>;
const adapter: Transport = nostr;
export const {
  fetchFromRelays,
  publishToRelays,
  fetchTagged,
  publishEach,
  fetchRecoveryRecords,
  wireTotals,
} = adapter;
