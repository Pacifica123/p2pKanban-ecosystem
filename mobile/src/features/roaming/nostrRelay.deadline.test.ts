// Relay deadlines in mobile data (2026-10-22, er-01235c9feb389f7a): opening the
// socket, silence between frames and the whole exchange are separate budgets.
import {finalizeEvent} from 'nostr-tools/pure';
import {PullTrace} from '../../shared/debug/pullTrace';
import {
  fetchFromRelays,
  fetchRecoveryRecords,
  RELAY_OPEN_TIMEOUT_MS,
  RELAY_QUIET_TIMEOUT_MS,
  RELAY_TOTAL_TIMEOUT_MS,
} from './nostrRelay';

const key = new Uint8Array(32).fill(1);
const event = (n: number) => finalizeEvent({kind: 1979, created_at: n, tags: [['d', 'board']], content: `e${n}`}, key);
let sockets: FakeSocket[] = [];
class FakeSocket {
  onopen?: () => void;
  onmessage?: (message: {data: string}) => void;
  onerror?: () => void;
  onclose?: () => void;
  sent: any[][] = [];
  closed = false;
  constructor(public url: string) { sockets.push(this); }
  send(raw: string) { this.sent.push(JSON.parse(raw)); }
  close() { this.closed = true; this.onclose?.(); }
  receive(frame: any[]) { this.onmessage?.({data: JSON.stringify(frame)}); }
  get subscription() { return this.sent.find(frame => frame[0] === 'REQ')?.[1]; }
}
beforeEach(() => {
  jest.useFakeTimers();
  sockets = [];
  globalThis.WebSocket = FakeSocket as unknown as typeof WebSocket;
});
afterEach(() => jest.useRealTimers());
const read = (attempt?: PullTrace) => fetchFromRelays({relays: ['wss://slow'], kind: 1979, boardTag: 'board', attempt});
const traceTimeouts = () => {
  const attempt = new PullTrace('manual', 'full');
  const mark = jest.spyOn(attempt, 'mark').mockImplementation(() => {});
  return {attempt, mark};
};

test('a slow handshake does not eat the time for the answer', async () => {
  const result = read();
  jest.advanceTimersByTime(RELAY_OPEN_TIMEOUT_MS - 1_000);
  sockets[0]!.onopen?.();
  jest.advanceTimersByTime(RELAY_QUIET_TIMEOUT_MS - 1_000);
  sockets[0]!.receive(['EVENT', sockets[0]!.subscription, event(1)]);
  sockets[0]!.receive(['EOSE', sockets[0]!.subscription]);
  await expect(result).resolves.toMatchObject({relayCount: 1});
});

test('a relay that keeps streaming a long history is not silent', async () => {
  const result = read();
  sockets[0]!.onopen?.();
  for (let n = 1; n <= 4; n += 1) {
    jest.advanceTimersByTime(RELAY_QUIET_TIMEOUT_MS - 1_000);
    sockets[0]!.receive(['EVENT', sockets[0]!.subscription, event(n)]);
  }
  sockets[0]!.receive(['EOSE', sockets[0]!.subscription]);
  const {events} = await result;
  expect(events).toHaveLength(4);
});

test('silence after the socket opened fails at the quiet budget and reports its cause', async () => {
  const {attempt, mark} = traceTimeouts();
  const result = read(attempt);
  sockets[0]!.onopen?.();
  jest.advanceTimersByTime(RELAY_QUIET_TIMEOUT_MS - 1);
  expect(sockets[0]!.closed).toBe(false);
  jest.advanceTimersByTime(1);
  await expect(result).rejects.toThrow('ни один relay не предоставил пригодный ответ');
  expect(sockets[0]!.closed).toBe(true);
  expect(mark).toHaveBeenCalledWith('relay', 'end', expect.objectContaining({opened: 1, frames: 0}), 'quiet_timeout');
  attempt.finish();
});

test('a socket that never opens fails at the opening budget and reports its cause', async () => {
  const {attempt, mark} = traceTimeouts();
  const result = read(attempt);
  jest.advanceTimersByTime(RELAY_OPEN_TIMEOUT_MS - 1);
  expect(sockets[0]!.closed).toBe(false);
  jest.advanceTimersByTime(1);
  await expect(result).rejects.toThrow('ни один relay не предоставил пригодный ответ');
  expect(sockets[0]!.closed).toBe(true);
  expect(mark).toHaveBeenCalledWith('relay', 'end', expect.objectContaining({opened: 0, frames: 0}), 'open_timeout');
  attempt.finish();
});

test('the total budget closes a streaming board read and returns verified partial data, not coverage', async () => {
  const {attempt, mark} = traceTimeouts();
  const result = read(attempt);
  const socket = sockets[0]!;
  socket.onopen?.();
  const admitted: string[] = [];
  for (let n = 1; n * 5_000 < RELAY_TOTAL_TIMEOUT_MS; n += 1) {
    jest.advanceTimersByTime(5_000);
    const signed = event(n);
    admitted.push(signed.id);
    socket.receive(['EVENT', socket.subscription, signed]);
  }
  jest.advanceTimersByTime(RELAY_TOTAL_TIMEOUT_MS - admitted.length * 5_000 - 1);
  expect(socket.closed).toBe(false);
  jest.advanceTimersByTime(1);
  expect(socket.closed).toBe(true);
  const partial = await result;
  expect(partial.events.map(item => item.id)).toEqual(admitted);
  expect(partial).toMatchObject({relayCount: 0, partialCount: 1, coverage: 'unproven'});
  expect(mark).toHaveBeenCalledWith('relay', 'end', expect.objectContaining({opened: 1, frames: admitted.length, partial: 1}), 'total_timeout');
  attempt.finish();
});

test('leaving the board cancels open and connecting reads without waiting for either deadline',async()=>{
  const controller = new AbortController();
  const result = fetchFromRelays({relays:['r1','r2'],kind:1979,boardTag:'board',signal:controller.signal});
  sockets[0]!.onopen?.();
  sockets[0]!.receive(['EVENT',sockets[0]!.subscription,event(4)]);
  controller.abort();
  expect(sockets.map(socket=>socket.closed)).toEqual([true,true]);
  await expect(result).rejects.toThrow('Синхронизация остановлена');
});

test('CLOSED ends its subscription without EOSE and preserves a verified partial page', async () => {
  const result = read();
  const socket = sockets[0]!;
  socket.onopen?.();
  socket.receive(['CLOSED', 'unrelated', 'ignore']);
  expect(socket.closed).toBe(false);
  socket.receive(['EVENT', socket.subscription, event(1)]);
  socket.receive(['CLOSED', socket.subscription, 'private reason']);
  expect(socket.closed).toBe(true);
  const page = await result;
  expect(page.events).toHaveLength(1);
  expect(page.partialCount).toBe(1);
  expect(page.relayCount).toBe(0);
});

test('NOTICE and AUTH never prolong an idle subscription', async () => {
  const result = read();
  const socket = sockets[0]!;
  socket.onopen?.();
  jest.advanceTimersByTime(RELAY_QUIET_TIMEOUT_MS - 1);
  socket.receive(['NOTICE', 'private notice']);
  socket.receive(['AUTH', 'private challenge']);
  jest.advanceTimersByTime(1);
  expect(socket.closed).toBe(true);
  await expect(result).rejects.toThrow('ни один relay');
});

test('CLOSED keeps only a category and the relay index', async () => {
  const mark=jest.fn();
  const result=fetchRecoveryRecords(['wss://slow'],{kinds:[1979]},undefined,mark);
  const socket=sockets[0]!;
  socket.onopen?.();
  socket.receive(['CLOSED',socket.subscription,'restricted: private relay text']);
  await expect(result).rejects.toThrow();
  expect(mark).toHaveBeenCalledWith('heads',expect.objectContaining({
    relay:0,opened:1,outcome:'subscription_closed',reason:'restricted'}));
  expect(JSON.stringify(mark.mock.calls)).not.toContain('private');
});

test('one EOSE does not prevent discovering the second writer head', async () => {
  const result=fetchRecoveryRecords(['wss://a','wss://b'],{kinds:[1979]});
  const first=sockets[0]!, second=sockets[1]!;
  first.onopen?.(); second.onopen?.();
  first.receive(['EOSE',first.subscription]);
  await Promise.resolve();
  expect(second.closed).toBe(false);
  const newer=event(2);
  second.receive(['EVENT',second.subscription,newer]);
  second.receive(['EOSE',second.subscription]);
  expect((await result).map(e=>e.id)).toEqual([newer.id]);
});

test('explicit cancellation stays distinct from a complete set of pages', async () => {
  const mark=jest.fn();
  const controller=new AbortController();
  const result=fetchRecoveryRecords(['wss://a'],{ids:[event(1).id]},controller.signal,mark);
  controller.abort();
  await expect(result).rejects.toThrow();
  expect(mark).toHaveBeenCalledWith('pages',expect.objectContaining({outcome:'canceled'}));
});
