const db = new Map();
export async function init() {}
export async function batch(rows) {
  for (const [k, v] of rows) db.set(k, v);
}
export async function getItemAsync(k) {
  return db.get(k) ?? null;
}
export const setItemAsync = (k, v) => batch([[k, v]]);
export default { getItem: getItemAsync, setItem: setItemAsync, removeItem: async (k) => db.delete(k) };
export const sessionStorageKey = (s) => s;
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
