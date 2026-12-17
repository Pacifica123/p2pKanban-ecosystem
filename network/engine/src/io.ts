// One worker, one binding. Switch only between sessions.
export type RelayIO = {
  connect(url: string): WebSocket;
  now(): number;
  timer(callback: () => void, ms: number): number;
  cancel(id: number): void;
};
export let io: RelayIO = {
  connect: (url) => new WebSocket(url),
  now: () => Date.now(),
  timer: (fn, ms) => setTimeout(fn, ms),
  cancel: (id) => clearTimeout(id),
};
export function bindIO(next: RelayIO) {
  const saved = io;
  io = next;
  return () => {
    io = saved;
  };
}
