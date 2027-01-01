import type { RoamingCapability } from '../roaming/types';

// Keep the old bootstrap set. Route hints grant no new writer or board access.
export function extendRoutes(
  cap: RoamingCapability,
  urls: string[],
  min: number,
) {
  const seen = new Set(cap.relays.map((u) => u.replace(/\/$/, '')));
  const relays = [...cap.relays];
  for (const input of urls) {
    const u = input.replace(/\/$/, '');
    if (
      !['wss://relay.nostr.net', 'wss://relay.nos.social'].includes(u) ||
      seen.has(u) ||
      relays.length >= 16
    )
      continue;
    seen.add(u);
    relays.push(u);
  }
  const minimumRelayAcks = Math.max(cap.minimumRelayAcks, min);
  if (
    minimumRelayAcks > seen.size ||
    (relays.length === cap.relays.length &&
      minimumRelayAcks === cap.minimumRelayAcks)
  )
    return cap;
  return { ...cap, relays, minimumRelayAcks };
}
