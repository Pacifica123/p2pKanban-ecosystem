// One native connection per URL. Each caller owns its deadline and subscription.
type Lease = {
  open: () => void;
  message: (e: MessageEvent) => void;
  fail: () => void;
  key?: string;
  sub?: string;
};
type Entry = {
  socket: WebSocket;
  active: Set<Lease>;
  idle?: ReturnType<typeof setTimeout>;
  open: boolean;
  nextWrite?: number;
};
const pool = new Map<string, Entry>();
const retry = new Map<string, { until: number; count: number }>();
const writes = new Map<string, number>();
let enabled = false;
function discard(url: string, entry: Entry) {
  if (pool.get(url) !== entry) return;
  pool.delete(url);
  clearTimeout(entry.idle);
  try {
    entry.socket.close();
  } catch {}
  for (const lease of [...entry.active]) lease.fail();
}
export function changeNetwork() {
  enabled = true;
  retry.clear();
  writes.clear();
  for (const [url, entry] of pool) discard(url, entry);
}
function pause(url: string, seconds = 0) {
  const count = Math.min((retry.get(url)?.count ?? 0) + 1, 7);
  retry.set(url, { count, until: Date.now() + 1000 * (seconds || 2 ** count) });
}
export function penalize(url: string, reason: string) {
  if (!enabled) return;
  if (reason === 'rate-limited') writes.set(url, Date.now() + 300000);
  else if (['blocked', 'restricted', 'auth-required'].includes(reason))
    writes.set(url, Date.now() + 900000);
}
export function relaySocket(url: string, write = false): WebSocket {
  if (!enabled || !url.startsWith('wss://')) return new WebSocket(url);
  if (
    (write && (writes.get(url) ?? 0) > Date.now()) ||
    (retry.get(url)?.until ?? 0) > Date.now()
  )
    throw new Error('Пауза после ошибки реле.');
  let existing = pool.get(url);
  if (!existing) {
    if (pool.size >= 16) {
      const idle = [...pool].find(([, e]) => !e.active.size);
      if (!idle) throw new Error('Заняты соединения реле.');
      discard(...idle);
    }
    const socket = new WebSocket(url);
    const created: Entry = { socket, active: new Set(), open: false };
    existing = created;
    pool.set(url, created);
    socket.onopen = () => {
      created.open = true;
      for (const l of [...created.active]) l.open();
    };
    socket.onerror = socket.onclose = () => {
      if (pool.get(url) === created) {
        pause(url);
        discard(url, created);
      }
    };
    socket.onmessage = (e) => {
      let frame;
      try {
        frame = JSON.parse(String(e.data));
      } catch {
        return;
      }
      if (!Array.isArray(frame)) return;
      const key = (frame[0] === 'OK' ? 'w' : 'r') + frame[1];
      if (frame[0] === 'EOSE' || (frame[0] === 'OK' && frame[2] === true)) {
        if ((retry.get(url)?.until ?? 0) <= Date.now()) retry.delete(url);
      }
      for (const l of [...created.active])
        if (l.key === key || ['NOTICE', 'AUTH'].includes(frame[0]))
          l.message(e);
    };
  }
  const entry = existing;
  if (entry.active.size >= 12)
    throw new Error('Достигнут лимит запросов к реле.');
  clearTimeout(entry.idle);
  const lease: Lease = {
    open: () => proxy.onopen?.({} as Event),
    message: (e) => proxy.onmessage?.(e),
    fail: () => proxy.onerror?.({} as Event),
  };
  let scheduled: ReturnType<typeof setTimeout> | undefined;
  const proxy = {
    send(data: string) {
      const [type, target] = JSON.parse(data);
      if (type === 'REQ') {
        lease.sub = target;
        lease.key = 'r' + target;
      }
      if (type === 'CLOSE') lease.sub = undefined;
      if (type === 'EVENT') {
        lease.key = 'w' + target.id;
        const now = Date.now();
        const at = Math.max(entry.nextWrite ?? 0, now);
        entry.nextWrite = at + 250;
        if (at > now) {
          scheduled = setTimeout(() => {
            if (!entry.active.has(lease)) return;
            if ((writes.get(url) ?? 0) > Date.now()) {
              lease.fail();
              return;
            }
            try {
              entry.socket.send(data);
            } catch {
              lease.fail();
            }
          }, at - now);
          return;
        }
      }
      entry.socket.send(data);
    },
    close() {
      clearTimeout(scheduled);
      if (!entry.active.delete(lease)) return;
      if (lease.sub && entry.open)
        try {
          entry.socket.send(JSON.stringify(['CLOSE', lease.sub]));
        } catch {}
      if (entry.active.size || pool.get(url) !== entry) return;
      if (!entry.open) {
        pause(url);
        discard(url, entry);
        return;
      }
      entry.idle = setTimeout(() => discard(url, entry), 60000);
    },
  } as unknown as WebSocket;
  entry.active.add(lease);
  if (entry.open)
    void Promise.resolve().then(() => {
      if (entry.active.has(lease)) lease.open();
    });
  return proxy;
}
