import { randomUuid } from "./uuid";
import type { Track } from "./types";

/**
 * A guest's own playlists, kept in this browser (IndexedDB). The server is not
 * involved unless the host allows "Save their playlists on your server".
 */
export interface GuestPlaylist {
  id: string;
  name: string;
  trackIds: string[];
  /** Snapshots of tracks added from the normal UI, so the playlist opens without the host's library. */
  tracks?: Track[];
  updatedAt: number;
}

/** The slice of IndexedDB the store needs; tests pass an in-memory one. */
export interface PlaylistBackend {
  all(): Promise<GuestPlaylist[]>;
  put(playlist: GuestPlaylist): Promise<void>;
  remove(id: string): Promise<void>;
}

export class MemoryBackend implements PlaylistBackend {
  private rows = new Map<string, GuestPlaylist>();
  async all() {
    return [...this.rows.values()].map((p) => structuredClone(p));
  }
  async put(playlist: GuestPlaylist) {
    this.rows.set(playlist.id, structuredClone(playlist));
  }
  async remove(id: string) {
    this.rows.delete(id);
  }
}

const DB = "burrata-guest";
const STORE = "playlists";

export function indexedDbBackend(factory?: IDBFactory): PlaylistBackend {
  const open = () =>
    new Promise<IDBDatabase>((resolve, reject) => {
      const request = (factory ?? indexedDB).open(DB, 1);
      request.onupgradeneeded = () => request.result.createObjectStore(STORE, { keyPath: "id" });
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
  const run = async <T>(mode: IDBTransactionMode, work: (s: IDBObjectStore) => IDBRequest<T>) => {
    const db = await open();
    try {
      return await new Promise<T>((resolve, reject) => {
        const request = work(db.transaction(STORE, mode).objectStore(STORE));
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
      });
    } finally {
      db.close();
    }
  };
  return {
    all: () => run("readonly", (s) => s.getAll() as IDBRequest<GuestPlaylist[]>),
    // Track snapshots arrive as the page's reactive proxies, which IndexedDB cannot clone: store plain data.
    put: async (playlist) => void (await run("readwrite", (s) => s.put(JSON.parse(JSON.stringify(playlist)) as GuestPlaylist))),
    remove: async (id) => void (await run("readwrite", (s) => s.delete(id))),
  };
}

export class GuestPlaylists {
  constructor(
    private readonly backend: PlaylistBackend,
    private readonly now: () => number = () => Date.now(),
    private readonly newId: () => string = randomUuid,
  ) {}

  async list(): Promise<GuestPlaylist[]> {
    return (await this.backend.all()).sort((a, b) => b.updatedAt - a.updatedAt);
  }

  async create(name: string): Promise<GuestPlaylist> {
    const playlist = { id: this.newId(), name: name.trim() || "Untitled", trackIds: [], updatedAt: this.now() };
    await this.backend.put(playlist);
    return playlist;
  }

  async rename(id: string, name: string): Promise<void> {
    const playlist = await this.get(id);
    if (playlist && name.trim()) await this.backend.put({ ...playlist, name: name.trim(), updatedAt: this.now() });
  }

  async add(id: string, trackIds: string[], tracks: Track[] = []): Promise<void> {
    const playlist = await this.get(id);
    if (!playlist) return;
    const known = new Map((playlist.tracks ?? []).map(track => [track.id, track]));
    for (const track of tracks) known.set(track.id, track);
    const all = [...playlist.trackIds, ...trackIds];
    await this.backend.put({ ...playlist, trackIds: all, tracks: [...known.values()].filter(track => all.includes(track.id)), updatedAt: this.now() });
  }

  async removeIds(id: string, gone: Set<string>): Promise<void> {
    const playlist = await this.get(id);
    if (playlist) await this.backend.put({ ...playlist, trackIds: playlist.trackIds.filter(trackId => !gone.has(trackId)), tracks: playlist.tracks?.filter(track => !gone.has(track.id)), updatedAt: this.now() });
  }

  async move(id: string, from: number, to: number): Promise<void> {
    const playlist = await this.get(id);
    if (!playlist || from < 0 || to < 0 || from >= playlist.trackIds.length || to >= playlist.trackIds.length) return;
    const ids = [...playlist.trackIds];
    const [moved] = ids.splice(from, 1);
    ids.splice(to, 0, moved);
    await this.backend.put({ ...playlist, trackIds: ids, updatedAt: this.now() });
  }

  async removeAt(id: string, index: number): Promise<void> {
    const playlist = await this.get(id);
    if (playlist) {
      await this.backend.put({ ...playlist, trackIds: playlist.trackIds.filter((_, i) => i !== index), updatedAt: this.now() });
    }
  }

  /** Put a playlist back as it was before a removal, unless it has changed since. */
  async restore(before: GuestPlaylist, after: readonly string[]): Promise<void> {
    const playlist = await this.get(before.id);
    if (!playlist || playlist.trackIds.length !== after.length || playlist.trackIds.some((id, i) => id !== after[i])) throw new Error("The playlist changed. Could not undo the removal.");
    await this.backend.put({ ...playlist, trackIds: before.trackIds, tracks: before.tracks, updatedAt: this.now() });
  }

  async delete(id: string): Promise<void> {
    await this.backend.remove(id);
  }

  async get(id: string): Promise<GuestPlaylist | undefined> {
    return (await this.backend.all()).find((p) => p.id === id);
  }

  /** The playlist as JSON the guest can keep (needs the "Export playlists" switch on the host for server-rendered formats; this one is local). */
  async exportJson(id: string): Promise<string | null> {
    const playlist = await this.get(id);
    if (!playlist) return null;
    // Version 2 carries the track snapshots: the playlist reader only shows tracks it has a snapshot for.
    const snapshots = new Map((playlist.tracks ?? []).map(track => [track.id, track]));
    const tracks = [...new Set(playlist.trackIds)].flatMap(trackId => snapshots.get(trackId) ?? []);
    return JSON.stringify({ format: EXPORT_FORMAT, version: 2, name: playlist.name, trackIds: playlist.trackIds, tracks }, null, 2);
  }

  /**
   * "Save to server": create the playlist on the host and add all its tracks in one
   * batch; the host keeps nothing until that batch is accepted. It refuses unless the
   * guest may save playlists there. It takes at most 500 tracks.
   */
  async saveToServer(
    id: string,
    call: (tool: string, args: object) => Promise<unknown>,
  ): Promise<string | null> {
    const playlist = await this.get(id);
    // An empty one would only reserve a name on the host, which then lapses: nothing to save.
    if (!playlist?.trackIds.length) return null;
    const created = (await call("create_playlist", { name: playlist.name })) as { playlistId?: string };
    if (!created.playlistId) return null;
    try {
      await call("add_tracks_to_playlist", { playlistId: created.playlistId, trackIds: playlist.trackIds });
    } catch (failure) {
      throw new HostRefusedTracks(playlist.name, playlist.trackIds.length, (failure as { code?: string } | null)?.code === "GUEST_PLAYLIST_LIMIT");
    }
    return created.playlistId;
  }
}

/** The host would not take the playlist's tracks, so it saved nothing. */
export class HostRefusedTracks extends Error {
  constructor(name: string, tracks: number, full = false) {
    super(`${name} was not saved, and nothing was left on the host.${full ? " You have already saved 20 playlists there, which is the limit." : tracks > 500 ? " A host playlist holds at most 500 tracks." : ""}`);
  }
}

export const EXPORT_FORMAT = "burrata-guest-playlist";

export interface ParsedGuestExport {
  name: string;
  trackIds: string[];
  tracks: Track[];
  /** Track ids in the file that have no snapshot (older exports): they cannot be shown or played. */
  unresolved: number;
}

/** Reads a file written by `exportJson` (version 2, or the older ids-only shape). Throws when it is not a playlist. */
export function parseGuestExport(text: string, fallbackName = "Imported playlist"): ParsedGuestExport {
  const data = JSON.parse(text) as { name?: unknown; trackIds?: unknown; tracks?: unknown };
  if (!data || typeof data !== "object" || !Array.isArray(data.trackIds)) throw new Error("not a playlist");
  const trackIds = data.trackIds.filter((id): id is string => typeof id === "string");
  const tracks = (Array.isArray(data.tracks) ? data.tracks : []).filter(
    (track): track is Track => Boolean(track) && typeof (track as Track).id === "string");
  const known = new Set(tracks.map(track => track.id));
  return {
    name: typeof data.name === "string" && data.name.trim() ? data.name.trim() : fallbackName,
    trackIds,
    tracks,
    unresolved: trackIds.filter(id => !known.has(id)).length,
  };
}

/** Shown beside the guest's playlists: they are stored per address of the host. */
export const ADDRESS_CHANGE_NOTE = "If the address changes, export your playlists first: they are kept in this browser for this address only.";

let shared: GuestPlaylists | null = null;
/** The one browser-side playlist store every guest component shares. */
export function getGuestPlaylistStore(): GuestPlaylists {
  return (shared ??= new GuestPlaylists(indexedDbBackend()));
}
