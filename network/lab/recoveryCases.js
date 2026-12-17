import { bindIO } from '../engine/src/io';
import { fetchFromRelays } from '../engine/src/transport';
import { beginRead } from '../engine/src/features/roaming/readPolicy';

// Delayed publication with an old timestamp. Exercise the real N2 filters,
// signature verifier and pagination, including a saturated unknown head.
export async function recoveryCases(peer) {
  const events = Array.from({ length: 40 }, (_, i) => peer.wire('', String(i), undefined, 1000 - i));
  const knownIds = new Set(),
    limits = [];
  const need = (v, why) => {
    if (!v) throw Error('recovery: ' + why);
  };
  class Socket {
    constructor() {
      queueMicrotask(() => this.onopen());
    }
    close() {
      this.closed = true;
    }
    send(raw) {
      const [type, id, f] = JSON.parse(raw);
      if (type !== 'REQ') return;
      limits.push(f.limit);
      const send = (frame) => {
        if (!this.closed) this.onmessage({ data: JSON.stringify(frame) });
      };
      queueMicrotask(() => {
        for (const row of events
          .filter((e) => f.until == null || e.created_at <= f.until)
          .slice(0, f.limit))
          send(['EVENT', id, row]);
        send(['EOSE', id]);
      });
    }
  }
  const restore = bindIO({
    connect: () => new Socket(),
    now: Date.now,
    timer: (fn,ms) => setTimeout(fn,ms),
    cancel: (id) => clearTimeout(id),
  });
  const key = 'l5/' + peer.tag;
  async function pull(depth) {
    const policy = beginRead(key, true, knownIds.size);
    need(policy.depth === depth, 'depth');
    const r = await fetchFromRelays({
      relays: ['a'],
      kind: 1979,
      boardTag: peer.tag,
      knownIds,
      depth: policy.depth,
    });
    need(r.coverage === 'unproven' && r.relayCount === 1 && !r.partialCount && !r.truncated, 'coverage');
    for (const ev of r.events) knownIds.add(ev.id);
    policy.committed(true);
    return r.events;
  }
  try {
    need((await pull('deep')).length === 40, 'bootstrap');
    const late = peer.wire('', 'late', undefined, 900);
    events.push(late);
    for (let i = 0; i < 3; i++) need(!(await pull('head')).length, 'short');
    const recovered = await pull('deep');
    need(
      recovered.length === 1 && recovered[0].id === late.id && limits.join() === '250,32,32,32,250',
      'late record',
    );
    events.unshift(
      ...Array.from({ length: 33 }, (_, i) => peer.wire('', 'new' + i, undefined, 1100 - i)),
    );
    need((await pull('head')).length === 33 && limits.slice(-2).join() === '32,250', 'expansion');
    beginRead(key, true, knownIds.size).committed(false);
    need(beginRead(key, true, knownIds.size).depth === 'deep', 'incomplete');
    return { limits, late_rank: 41, expanded: 33 };
  } finally {
    restore();
  }
}
