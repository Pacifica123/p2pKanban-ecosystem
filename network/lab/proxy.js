// Runs before the unmodified Worker bundle in a fresh blob. No real sockets.
(() => {
  const name = '__DATABASE__';
  const open = indexedDB.open.bind(indexedDB);
  indexedDB.open = (_, version) => open(name, version);
  const lock = navigator.locks.request.bind(navigator.locks);
  navigator.locks.request = (id, ...args) => lock(name + id, ...args);
  let next = 0,
    signed;
  const time = () => performance.timeOrigin + performance.now();
  // Observe the first serialization of the signed journal before the encrypted write.
  const stringify = JSON.stringify;
  JSON.stringify = function (value, ...rest) {
    if (
      !signed &&
      value?.wire &&
      Array.isArray(value.pending) &&
      value.pending.some((id) => value.wire[id]?.sig)
    )
      signed = time();
    return stringify(value, ...rest);
  };
  const accepted = new Set();
  const sockets = new Map();
  self.WebSocket = class {
    constructor(url) {
      this.id = ++next;
      sockets.set(this.id, this);
      postMessage({ socket: this.id, url });
    }
    send(raw) {
      postMessage({ socket: this.id, raw, at: time(), signed });
    }
    close() {
      sockets.delete(this.id);
      postMessage({ socket: this.id, close: true });
    }
  };
  self.addEventListener('message', (e) => {
    const m = e.data;
    if (!m.socket) return;
    e.stopImmediatePropagation();
    const s = sockets.get(m.socket);
    if (!s) return;
    if (m.open) s.onopen?.();
    else {
      if (m.ack && !accepted.has(m.ack)) {
        accepted.add(m.ack);
        postMessage({ ackNumber: accepted.size, at: time() });
      }
      s.onmessage?.({ data: m.raw });
    }
  });
})();
