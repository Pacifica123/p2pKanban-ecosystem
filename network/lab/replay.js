import samples from './pc.json';
import { bindIO } from '../engine/src/io';
import { fetchFromRelays } from '../engine/src/transport';
import { fetchFromRelays as android } from '../reference/android/features/roaming/nostrRelay';
const tick = globalThis.setTimeout.bind(globalThis);
export async function replay() {
  const results = [];
  for (const [variant, read] of [
    ['engine', fetchFromRelays],
    ['android-r87', android],
  ]) {
    for (const round of [1, 2, 3])
      for (const mode of ['all', 'reachable']) {
        const rows = samples.filter((r) => r.round === round && (mode === 'all' || r.open_ms != null));
        let now = 0,
          key = 0,
          done = false,
          first = null;
        const timers = new Map(),
          ends = [];
        const timer = (fn, ms) => {
          timers.set(++key, { at: now + ms, fn });
          return key;
        };
        const cancel = (k) => timers.delete(k);
        class Socket {
          constructor(host) {
            this.r = rows.find((r) => r.host === host);
            if (this.r.open_ms != null) timer(() => this.onopen(), this.r.open_ms);
          }
          send(frame) {
            const [type, id] = JSON.parse(frame);
            if (type !== 'REQ') return;
            const r = this.r,
              ok = !r.closed_ms;
            timer(
              () => {
                if (this.closed) return;
                if (ok && first === null) first = now;
                this.onmessage({ data: JSON.stringify(ok ? ['EOSE', id] : ['CLOSED', id, 'unspecified']) });
              },
              ok ? r.first_ms : r.closed_ms - r.open_ms,
            );
          }
          close() {
            this.closed = true;
          }
        }
        const restore = bindIO({ connect: (u) => new Socket(u), timer, cancel, now: () => now });
        // Frozen Android imports platform globals. Only this disposable worker sees the shim.
        const before = [globalThis.WebSocket, globalThis.setTimeout, globalThis.clearTimeout, Date.now];
        try {
          globalThis.WebSocket = Socket;
          if (variant !== 'engine') {
            globalThis.setTimeout = timer;
            globalThis.clearTimeout = cancel;
            Date.now = () => now;
          }
          let error, result;
          read({
            relays: rows.map((r) => r.host),
            kind: 1979,
            boardTag: 'trial',
            depth: 'head',
            attempt: {
              mark: (ch, phase, v, state) => {
                if (ch === 'relay' && phase === 'end')
                  ends.push({ host: rows[v.relay_index].host, ms: now, state });
              },
            },
          }).then(
            (v) => {
              result = v;
              done = true;
            },
            (e) => {
              error = e;
              done = true;
            },
          );
          for (let i = 0; !done && i < 64; i++) {
            await new Promise((ok) => tick(ok, 0));
            if (done) break;
            if (!timers.size) throw Error('L0 stalled');
            const [id, t] = [...timers].sort((a, b) => a[1].at - b[1].at)[0];
            timers.delete(id);
            now = t.at;
            t.fn();
          }
          if (error) throw error;
          if (!done || first === null || !result.relayCount) throw Error('L0 no usable reply');
          results.push({ variant, round, mode, first_ms: first, finish_ms: now, ends });
        } finally {
          restore();
          [globalThis.WebSocket, globalThis.setTimeout, globalThis.clearTimeout, Date.now] = before;
        }
      }
  }
  return results;
}
