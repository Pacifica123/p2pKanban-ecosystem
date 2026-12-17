// One origin, one local device. Each encrypted write resolves on transaction commit.
const enc = new TextEncoder(),
  dec = new TextDecoder();
let db: IDBDatabase, key: CryptoKey;
function tx<T>(mode: IDBTransactionMode, fn: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return new Promise((ok, fail) => {
    const t = db.transaction('data', mode, { durability: 'strict' });
    const r = fn(t.objectStore('data'));
    t.oncomplete = () => ok(r.result);
    t.onabort = () => fail(t.error ?? Error('Запись прервана'));
  });
}
export async function init() {
  db = await new Promise<IDBDatabase>((ok, fail) => {
    const req = indexedDB.open('p2pKanban.v1', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('data');
    req.onerror = () => fail(req.error);
    req.onsuccess = () => ok(req.result);
  });
  key = await tx('readonly', (s) => s.get('master'));
  if (!key) {
    if (await tx('readonly', (s) => s.count())) throw Error('Нет ключа хранилища');
    key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
    await tx('readwrite', (s) => s.add(key, 'master'));
  }
}
async function seal(id: string, value: string) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  return {
    iv,
    cipher: await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv, additionalData: enc.encode(id) },
      key,
      enc.encode(value),
    ),
  };
}
export async function batch(rows: [string, string][]) {
  const items = await Promise.all(rows.map(async ([id, v]) => ({ id, data: await seal(id, v) })));
  await tx('readwrite', (s) => items.map(({ id, data }) => s.put(data, 'v:' + id)).at(-1)!);
}
export async function getItemAsync(id: string) {
  const row = await tx('readonly', (s) => s.get('v:' + id));
  if (!row) return null;
  return dec.decode(
    await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: row.iv, additionalData: enc.encode(id) },
      key,
      row.cipher,
    ),
  );
}
export const setItemAsync = (k: string, v: string) => batch([[k, v]]);
export default {
  getItem: getItemAsync,
  setItem: setItemAsync,
  removeItem: async (k: string) => tx('readwrite', (s) => s.delete('v:' + k)),
};
export const sessionStorageKey = (s: string) => s;
export async function readSessionJson<T>(id: string, fallback: T): Promise<T> {
  const v = await getItemAsync(id);
  return v === null ? fallback : JSON.parse(v);
}
export const writeSessionJson = (id: string, v: unknown) => setItemAsync(id, JSON.stringify(v));
export const loadCachedWorkspaces = () => readSessionJson<any[]>('spaces', []);
export const saveCachedWorkspaces = (v: any[]) => writeSessionJson('spaces', v);
export const loadCachedBoards = (id: string) => readSessionJson<any[]>('boards/' + id, []);
export const saveCachedBoards = (id: string, v: any[]) => writeSessionJson('boards/' + id, v);
export const loadStoredSession = async () => null;
