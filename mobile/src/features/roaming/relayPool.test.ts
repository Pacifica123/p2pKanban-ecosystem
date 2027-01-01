import { changeNetwork, relaySocket, penalize } from './relayPool';
const url = 'wss://relay.invalid';
const opened: Mock[] = [];
class Mock {
  onopen?: () => void;
  onclose?: () => void;
  onmessage?: (e: { data: string }) => void;
  closed = false;
  sent: string[] = [];
  constructor() {
    opened.push(this);
  }
  close() {
    this.closed = true;
    this.onclose?.();
  }
  send(raw: string) {
    this.sent.push(raw);
  }
}
const original = globalThis.WebSocket;
beforeEach(() => {
  changeNetwork();
  opened.length = 0;
  globalThis.WebSocket = Mock as unknown as typeof WebSocket;
});
afterEach(() => {
  changeNetwork();
  globalThis.WebSocket = original;
});
test('read and write on one connection route frames only to their owners', async () => {
  const a = relaySocket(url),
    b = relaySocket(url);
  expect(opened).toHaveLength(1);
  const ws = opened[0]!;
  ws.onopen!();
  a.onmessage = jest.fn();
  b.onmessage = jest.fn();
  a.send('["REQ","sub",{}]');
  b.send('["EVENT",{"id":"id"}]');
  ws.onmessage!({ data: '["OK","id",true,""]' });
  expect(a.onmessage).not.toHaveBeenCalled();
  expect(b.onmessage).toHaveBeenCalledTimes(1);
  ws.onmessage!({ data: '["EOSE","sub"]' });
  expect(a.onmessage).toHaveBeenCalledTimes(1);
  expect(b.onmessage).toHaveBeenCalledTimes(1);
  a.close();
  expect(ws.sent).toContain('["CLOSE","sub"]');
  expect(ws.closed).toBe(false);
  b.close();
  const c = relaySocket(url);
  c.onopen = jest.fn();
  await Promise.resolve();
  expect(c.onopen).toHaveBeenCalledTimes(1);
  expect(opened).toHaveLength(1);
  c.onerror = jest.fn();
  changeNetwork();
  expect(c.onerror).toHaveBeenCalledTimes(1);
  expect(ws.closed).toBe(true);
});
test('rate limit stops writes until network change', () => {
  penalize(url, 'rate-limited');
  expect(() => relaySocket(url, true)).toThrow();
  expect(() => relaySocket(url)).not.toThrow();
  changeNetwork();
  expect(() => relaySocket(url, true)).not.toThrow();
});
test('a queued write is canceled when the network changes', () => {
  jest.useFakeTimers();
  try {
    const a = relaySocket(url, true),
      b = relaySocket(url, true);
    const ws = opened[0]!;
    ws.onopen!();
    a.send('["EVENT",{"id":"a"}]');
    b.send('["EVENT",{"id":"b"}]');
    expect(ws.sent).toHaveLength(1);
    a.onerror = () => a.close();
    b.onerror = () => b.close();
    changeNetwork();
    jest.advanceTimersByTime(1000);
    expect(ws.sent).toHaveLength(1);
  } finally {
    jest.useRealTimers();
  }
});
