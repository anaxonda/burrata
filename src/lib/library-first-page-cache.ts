// The Library's first page, remembered between launches so the table fills at once while the
// real request runs. Only the last Library page for one exact set of options is kept; it is
// replaced by the live result as soon as that arrives, and never used for any other request.
const KEY = "burrata.libraryFirstPage.v1";
const MAX_TRACKS = 100;
const MAX_BYTES = 400_000;

export interface CachedLibraryPage<T> {
  signature: string;
  tracks: T[];
  total: number;
}

export interface CacheStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export function librarySignature(options: unknown, context: string): string {
  return `${context}\u001f${JSON.stringify(options)}`;
}

export function readLibraryFirstPage<T>(storage: CacheStorage | undefined, signature: string): CachedLibraryPage<T> | null {
  try {
    const raw = storage?.getItem(KEY);
    if (!raw) return null;
    const entry = JSON.parse(raw) as Partial<CachedLibraryPage<T>>;
    if (entry.signature !== signature || !Array.isArray(entry.tracks) || entry.tracks.length === 0) return null;
    if (typeof entry.total !== "number" || !Number.isFinite(entry.total) || entry.total < entry.tracks.length) return null;
    return { signature, tracks: entry.tracks, total: entry.total };
  } catch {
    return null;
  }
}

export function writeLibraryFirstPage<T>(storage: CacheStorage | undefined, signature: string, tracks: T[], total: number): void {
  try {
    if (!storage) return;
    if (tracks.length === 0) {
      storage.removeItem(KEY);
      return;
    }
    const serialized = JSON.stringify({ signature, tracks: tracks.slice(0, MAX_TRACKS), total });
    if (serialized.length > MAX_BYTES) storage.removeItem(KEY);
    else storage.setItem(KEY, serialized);
  } catch {
    // A full or unavailable store only loses the head start.
  }
}
