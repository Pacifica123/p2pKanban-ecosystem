import { bindIO } from '../engine/src/io';
import { fetchFromRelays, publishToRelays } from '../engine/src/transport';

// Virtual time advances only when an injected clock fires. No real sockets or board data.
export async function transportCases(peer) {
  const events = [1, 2, 3, 4].map((n) => peer.wire('', 'frame ' + n));
  const options = { relays: ['a'], kind: 1979, boardTag: peer.tag, depth: 'head' };
  const need = (v, why) => {
    if (!v) throw Error('transport: ' + why);
  };
  let now = 0,
    key = 0,
    mode = 'stream';
  const tasks = new Map(),
    opened = [];
  const timer = (fn, ms) => {
    tasks.set(++key, { at: now + ms, fn });
    return key;
  };
  const cancel = (k) => tasks.delete(k);
  class Socket {
    constructor(url) {
      this.url = url;
      opened.push(url);
      queueMicrotask(() => this.onopen());
    }
    close() {
      this.closed = true;
    }
    send(raw) {
      const [type, id] = JSON.parse(raw);
      const emit = (frame) => {
        if (!this.closed) this.onmessage({ data: JSON.stringify(frame) });
      };
      if (type === 'CLOSE') return;
      if (type === 'EVENT') {
        const ok = ['OK', id.id, true, ''];
        if (this.url === 'c') timer(() => emit(ok), 200);
        else if (this.url === 'b') timer(() => emit(ok), 20);
        else {
          emit(['OK', 'wrong', true, '']);
          emit(ok);
          emit(ok);
        }
        return;
      }
      emit(['CLOSED', 'wrong-id', 'irrelevant']);
      if (mode === 'stream') {
        events.forEach((w, i) => timer(() => emit(['EVENT', id, w]), 7000 * (i + 1)));
      } else {
        emit(['EVENT', id, events[0]]);
        emit(['EVENT', id, { ...events[1], sig: '0'.repeat(128) }]);
        emit([mode === 'partial' ? 'CLOSED' : 'EOSE', id, 'test']);
      }
    }
  }
  async function drive(promise) {
    let done = false,
      value,
      error;
    promise.then(
      (v) => {
        done = true;
        value = v;
      },
      (e) => {
        done = true;
        error = e;
      },
    );
    for (let i = 0; i < 20 && !done; i++) {
      await new Promise((ok) => setTimeout(ok, 0));
      if (done) break;
      const task = [...tasks].sort((a, b) => a[1].at - b[1].at)[0];
      if (task) {
        const [id, t] = task;
        tasks.delete(id);
        now = t.at;
        t.fn();
      }
    }
    if (error) throw error;
    need(done, 'stalled');
    return value;
  }
  const restore = bindIO({ connect: (u) => new Socket(u), timer, cancel, now: () => now });
  try {
    const stream = await drive(fetchFromRelays(options));
    need(
      stream.events.length === 4 &&
        stream.partialCount === 1 &&
        stream.relayCount === 0 &&
        stream.coverage === 'unproven' &&
        now === 30000,
      'continuous stream',
    );
    mode = 'partial';
    const partial = await drive(fetchFromRelays(options));
    need(
      partial.events.length === 1 &&
        partial.events[0].id === events[0].id &&
        partial.partialCount === 1 &&
        !partial.relayCount &&
        now === 30000,
      'partial or forgery',
    );
    mode = 'normal';
    const normal = await drive(fetchFromRelays(options));
    need(normal.events.length === 1 && normal.relayCount === 1 && !normal.partialCount, 'foreign CLOSED');
    opened.length = 0;
    const receipt = await drive(publishToRelays(['a', 'a', 'b', 'c'], events[0], 2));
    need(
      now === 30020 &&
        opened.length === 3 &&
        receipt.acceptedRelays.join() === 'a,b' &&
        receipt.pendingRelays.join() === 'c' &&
        !receipt.failedRelays.length,
      'distinct quorum',
    );
    const before = JSON.stringify(receipt);
    await drive(new Promise((ok) => timer(ok, 250)));
    need(JSON.stringify(receipt) === before && tasks.size === 0, 'late ack');
    return {
      continuous_ms: 30000,
      kept: stream.events.length,
      partial_verified: partial.events.length,
      quorum_ms: 20,
      late_receipt_stable: true,
    };
  } finally {
    restore();
  }
}
