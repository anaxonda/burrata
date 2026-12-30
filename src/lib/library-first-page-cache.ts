// The Library's first page, remembered between launches so the table fills at once while the
// real request runs. Only the last Library page for one exact set of options is kept; it is
// replaced by the live result as soon as that arrives, and never used for any other request.
const KEY = "burrata.libraryFirstPage.v1";
const MAX_TRACKS = 100;
const MIN_TRACKS = 12;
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

// Desktop pages can be longer than the cached prefix. Preserve row identity
// through that extension, but never keep stale playback or menu metadata.
export function reuseLibraryPrefix<T>(cached: T[], displayed: T[], live: T[]): T[] | undefined {
  if (cached.length > live.length || cached.length !== displayed.length) return undefined;
  for (let i = 0; i < cached.length; i++) {
    if (JSON.stringify(cached[i]) !== JSON.stringify(live[i])) return undefined;
  }
  return cached.length === live.length ? displayed : [...displayed, ...live.slice(cached.length)];
}

export function writeLibraryFirstPage<T>(storage: CacheStorage | undefined, signature: string, tracks: T[], total: number): void {
  try {
    if (!storage) return;
    if (tracks.length === 0) {
      storage.removeItem(KEY);
      return;
    }
    // A real record is ~5 KB: keep as many of the first rows as fit, down to what one screen shows.
    for (let keep = Math.min(MAX_TRACKS, tracks.length); keep > 0; keep = keep > MIN_TRACKS ? Math.max(MIN_TRACKS, Math.floor(keep / 2)) : 0) {
      const serialized = JSON.stringify({ signature, tracks: tracks.slice(0, keep), total });
      if (serialized.length <= MAX_BYTES) { storage.setItem(KEY, serialized); return; }
    }
    storage.removeItem(KEY);
  } catch {
    // A full or unavailable store only loses the head start.
  }
}

/** A guest's browser keeps nothing of the host's library. */
export function forgetLibraryFirstPage(storage: CacheStorage | undefined): void {
  try { storage?.removeItem(KEY); } catch { /* Unavailable storage holds nothing. */ }
}
