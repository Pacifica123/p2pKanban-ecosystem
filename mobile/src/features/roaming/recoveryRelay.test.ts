const realSocket = globalThis.WebSocket;
import {finalizeEvent} from 'nostr-tools/pure';
import {
  fetchRecoveryRecords,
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
afterEach(() => { globalThis.WebSocket = realSocket; jest.useRealTimers(); });
test.each(['ok','stall','silent'])('two serial recovery reads %s', async mode=>{
 const start=Date.now();
 for(let i=0;i<2;++i){
  const ev=event(i+1);
  let done=false;
  const job=fetchRecoveryRecords(['wss://fast','wss://other'],{kinds:[1979],ids:[ev.id],limit:1}).then(res=>{done=true;return res});
  const a=sockets[sockets.length-2]!, b=sockets[sockets.length-1]!;
  a.onopen?.();
  if (mode!=='stall') b.onopen?.();
  jest.advanceTimersByTime(100);
  a.receive(['EVENT',a.subscription,ev]);
  a.receive(['EOSE',a.subscription]);
  if(mode==='ok')b.receive(['EOSE',b.subscription]);
  await jest.advanceTimersByTimeAsync(0);
  expect(done).toBe(true);
  expect(b.closed).toBe(true);

  expect((await job).map(x=>x.id)).toEqual([ev.id]);
 }
 expect(Date.now()-start).toBe(200);

});
test('empty EOSE differs from total failure',async()=>{
 const x=fetchRecoveryRecords(['wss://one'],{kinds:[1979],limit:16});
 sockets[0]!.onopen?.();sockets[0]!.receive(['EOSE',sockets[0]!.subscription]);
 expect(await x).toEqual([]);
 const y=fetchRecoveryRecords(['wss://one'],{kinds:[1979],limit:16});
 jest.advanceTimersByTime(10000);await expect(y).rejects.toThrow('Нет пригодного ответа');
});

test.each(['heads','pages'])('await another relay for %s or invalid signatures',async mode=>{
  const e=event(2);
  const job=fetchRecoveryRecords(['wss://a','wss://b'],{kinds:[1979],ids:mode==='heads'?undefined:[e.id],limit:1});
  const a=sockets[0]!, b=sockets[1]!;
  a.onopen?.(); b.onopen?.();
  a.receive(['EVENT',a.subscription,mode==='heads'?event(1):{...e,content:'forged'}]);
  a.receive(['EOSE',a.subscription]);
  await jest.advanceTimersByTimeAsync(0);
  expect(b.closed).toBe(false);
  b.receive(['EVENT',b.subscription,e]);
  b.receive(['EOSE',b.subscription]);
  expect((await job).map(x=>x.content)).toEqual(mode==='heads'?['e1','e2']:['e2']);
});
