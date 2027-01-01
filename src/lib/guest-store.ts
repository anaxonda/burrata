import { guestRadioFavorite, type GuestRadioFavorite } from "./guest-radio";
import type { Track } from "./types";
import { randomUuid } from "./uuid";

/**
 * A web guest's listening history and likes, kept in this browser. The server keeps none of it.
 *
 * The records belong to this browser and this host: a guest who joins again, under a new session,
 * continues them. Every play and every like is its own key, so two tabs never overwrite each other.
 * Unscoped v1 and v2 records have no trustworthy host association. Never read or change them.
 */
export interface GuestHistoryItem {
  trackId: string;
  playedAt: number;
  sessionId: string;
  track?: Track;
}
export interface GuestLike {
  trackId: string;
  likedAt: number;
  track?: Track;
}

const PREFIX = "burrata.guest.v3.";
export const HISTORY_LIMIT = 500;

export type GuestStorage = Pick<Storage, "getItem" | "setItem" | "removeItem" | "key" | "length">;

export class GuestStore {
  private readonly prefix: string;
  /** Said once a page each. */
  private told = new Set<string>();

  constructor(
    private readonly storage: GuestStorage,
    /** The host's own id: another host at the same address does not inherit the records. */
    hostId: string,
    private readonly now: () => number = () => Date.now(),
    private readonly notify: (message: string) => void = () => {},
  ) {
    this.prefix = hostId ? `${PREFIX}${encodeURIComponent(hostId).replaceAll(".", "%2E")}.` : "";
  }

  /** Whether a `storage` event's key is one of this host's likes. */
  isLikeKey(key: string | null): boolean {
    return Boolean(this.prefix && key?.startsWith(`${this.prefix}like.`));
  }

  isRadioFavoriteKey(key: string | null): boolean {
    return Boolean(this.prefix && key?.startsWith(`${this.prefix}radio.`));
  }

  radioFavorites(): GuestRadioFavorite[] {
    return this.keys("radio.").flatMap(key => {
      try {
        const id = key.slice(this.prefix.length + "radio.".length);
        const saved = JSON.parse(this.storage.getItem(key) ?? "null") as { name?: unknown } | null;
        const favorite = saved && guestRadioFavorite(id, saved.name);
        return favorite ? [favorite] : [];
      } catch { return []; }
    });
  }

  setRadioFavorite(station: GuestRadioFavorite, saved: boolean): boolean {
    if (!this.prefix) return false;
    const favorite = guestRadioFavorite(station.id, station.name);
    if (!favorite) return false;
    const name = `radio.${favorite.id}`;
    if (saved) return this.put(name, { name: favorite.name });
    try {
      this.storage.removeItem(this.prefix + name);
      return true;
    } catch { return false; }
  }

  /** Newest first. */
  history(): GuestHistoryItem[] {
    return this.records<GuestHistoryItem>("play.").reverse();
  }

  /** In the order they were liked. */
  likes(): GuestLike[] {
    return this.records<GuestLike>("like.").sort((a, b) => a.likedAt - b.likedAt);
  }

  /** Never throws: full or blocked storage must not disturb playback. */
  recordPlay(track: Track): void {
    const playedAt = this.now();
    // The time comes first, so the keys sort by it.
    const sessionId = `guest-${String(playedAt).padStart(15, "0")}-${randomUuid()}`;
    const item: GuestHistoryItem = { trackId: track.id, playedAt, sessionId, track: storedTrack(track) };
    if (!this.put(`play.${sessionId}`, item)) return this.tell("This browser's storage is full or blocked, so your listening history is not being kept.");
    const plays = this.keys("play.");
    for (const key of plays.slice(0, Math.max(0, plays.length - HISTORY_LIMIT))) this.remove(key);
  }

  removePlay(sessionId: string): void {
    if (this.prefix) this.remove(`${this.prefix}play.${sessionId}`);
  }

  clearHistory(): void {
    for (const key of this.keys("play.")) this.remove(key);
  }

  /** False: the like could not be kept. */
  setLiked(track: Track, liked: boolean): boolean {
    if (!this.prefix) return false;
    const key = `like.${track.id}`;
    if (!liked) {
      this.remove(this.prefix + key);
      return true;
    }
    if (this.isLiked(track.id)) return true;
    return this.put(key, { trackId: track.id, likedAt: this.now(), track: storedTrack(track) } satisfies GuestLike);
  }

  isLiked(trackId: string): boolean {
    if (!this.prefix) return false;
    try {
      return this.storage.getItem(`${this.prefix}like.${trackId}`) !== null;
    } catch {
      return false;
    }
  }

  /** Only quota pressure can retire plays. Keep their exact bytes until the replacement sticks. */
  private put(name: string, value: unknown): boolean {
    if (!this.prefix) return false;
    const key = this.prefix + name, text = JSON.stringify(value);
    const quota = (error: unknown) => error instanceof DOMException && error.name === "QuotaExceededError";
    try {
      this.storage.setItem(key, text);
      return true;
    } catch (error) {
      if (!quota(error)) return false;
    }
    const removed = new Map<string, string>();
    try {
      // localStorage exposes no remaining capacity. Require enough reclaimable space
      // even if the store is completely full, then retry after each oldest play.
      const plays = new Map<string, string>();
      let room = 0;
      for (const play of this.keys("play.")) {
        const data = this.storage.getItem(play);
        if (data === null) continue;
        plays.set(play, data);
        room += play.length + data.length;
      }
      if (room < key.length + text.length) return false;
      for (const [play, data] of plays) {
        if (this.storage.getItem(play) !== data) continue;
        this.storage.removeItem(play);
        removed.set(play, data);
        try {
          this.storage.setItem(key, text);
        } catch (error) {
          if (quota(error)) continue;
          return false;
        }
        removed.clear();
        this.tell("This browser's storage is full, so your oldest listening history is being removed.");
        return true;
      }
    } catch {
      /* storage became unavailable */
    } finally {
      for (const [play, data] of removed) {
        try {
          if (this.storage.getItem(play) === null) this.storage.setItem(play, data);
        } catch { /* keep restoring the other plays if storage is blocked */ }
      }
    }
    return false;
  }

  private tell(message: string): void {
    if (this.told.has(message)) return;
    this.told.add(message);
    this.notify(message);
  }

  /** The keys of one kind, sorted. */
  private keys(kind: "play." | "like." | "radio."): string[] {
    if (!this.prefix) return [];
    const prefix = this.prefix + kind, found: string[] = [];
    try {
      for (let i = 0; i < this.storage.length; i++) {
        const key = this.storage.key(i);
        if (key?.startsWith(prefix)) found.push(key);
      }
    } catch {
      /* blocked storage holds nothing */
    }
    return found.sort();
  }

  private records<T extends { trackId: string; track?: Track }>(kind: "play." | "like."): T[] {
    return this.keys(kind).flatMap((key) => {
      try {
        const record = JSON.parse(this.storage.getItem(key) ?? "null") as T | null;
        if (!record || !isId(record.trackId)) return [];
        if (kind === "play." && !(isPlay(record) && typeof (record as unknown as GuestHistoryItem).sessionId === "string")) return [];
        const track = record.track;
        if (track && !(track.id === record.trackId && typeof track.title === "string" && typeof track.artist === "string")) return [{ ...record, track: undefined }];
        return [record];
      } catch {
        return [];
      }
    });
  }

  private remove(key: string): void {
    try {
      this.storage.removeItem(key);
    } catch {
      /* blocked storage */
    }
  }
}

/** What the host takes in a question about remembered songs: 1 to 2000 UTF-8 bytes. */
const isId = (id: unknown): id is string => typeof id === "string" && id.length > 0 && id.length <= 2000 && new TextEncoder().encode(id).length <= 2000;

/** A time a date can be made of. */
const isPlay = (play: unknown): boolean => {
  const { trackId, playedAt } = (play ?? {}) as Partial<GuestHistoryItem>;
  return isId(trackId) && typeof playedAt === "number" && playedAt >= 0 && playedAt <= 8.64e15;
};

const TRACK_FIELDS = [
  "id", "provider", "providerId", "sourceUrl", "artist", "title", "version", "album", "albumArtist", "recordingDate", "trackNumber",
  "trackTotal", "discNumber", "discTotal", "remixers", "playbackRange", "label", "genre", "normalizedGenre", "durationSeconds", "bpm",
  "key", "releaseDate", "dateAdded", "artworkUrl", "isrc", "catalogNumber", "provenance",
] as const;
const SECRET_NAME = /token|secret|passw|cookie|credential|signature|^sig$|^auth$|authorization|api_?key|session|path$|(preview|stream|download)url/i;
const SIGNED_QUERY = /[?&](sig|signature|token|access_token|auth|api_?key|key|expires|exp|hmac|jwt|password|x-amz-[a-z-]+|x-goog-[a-z-]+)=/i;

/** Signed links, media-server links with a login in them and file paths are not kept in the browser. */
function kept(value: unknown, depth = 0): unknown {
  if (typeof value === "string") {
    const private_ = SIGNED_QUERY.test(value) || /\/v1\/stream\/|\/rest\/[^?]*\?|^(file:|\/|[a-z]:\\)|^[a-z]+:\/\/[^/?#]*@/i.test(value);
    return private_ ? undefined : value.slice(0, 2000);
  }
  if (typeof value === "number" || typeof value === "boolean" || value === null) return value;
  if (depth >= 4 || typeof value !== "object") return undefined;
  if (Array.isArray(value)) return value.slice(0, 20).map((item) => kept(item, depth + 1)).filter((item) => item !== undefined);
  return Object.fromEntries(Object.entries(value).flatMap(([name, item]) => {
    const clean = SECRET_NAME.test(name) ? undefined : kept(item, depth + 1);
    return clean === undefined ? [] : [[name, clean]];
  }));
}

/** What is kept of a song to show and replay it; the server checks the permission again on every play. */
export function storedTrack(track: Track): Track {
  const source = track as unknown as Record<string, unknown>;
  const clean = Object.fromEntries(TRACK_FIELDS.flatMap((name) => {
    const value = kept(source[name]);
    return value === undefined ? [] : [[name, value]];
  }));
  return { sourceUrl: "", ...clean, favorite: false, provenance: clean.provenance ?? {} } as unknown as Track;
}

/** A finished download iOS wants a fresh tap for: a sheet to show. False: it failed again, the file is still there. */
export type ReadyDownload = { share: () => Promise<boolean> };

/**
 * "Download to this device": ask the daemon for a signed download link and to make the file
 * (converted or tagged, named `Artist - Title.ext`) ready, and only then hand it to the browser.
 * The browser never gets a link that may still answer with an error. Returns what is left to do
 * by a tap, if iOS refused to go on by itself.
 */
export async function downloadToThisDevice(
  trackId: string,
  deps: {
    sign: (trackId: string) => Promise<{ downloadUrl?: string }>;
    /** Resolves once the file can be fetched without waiting; rejects with words to show. */
    prepare: (url: string) => Promise<void>;
    save?: (url: string) => void;
    /** Safari asks for a file its own apps can play (`format=safari`). */
    safari?: boolean;
    /** Leaving or another download: nothing is handed over any more. */
    signal?: AbortSignal;
  },
): Promise<ReadyDownload | null> {
  let { downloadUrl } = await deps.sign(trackId);
  deps.signal?.throwIfAborted();
  if (!downloadUrl) throw new Error("Downloads aren’t allowed.");
  if (deps.safari) downloadUrl += `${downloadUrl.includes("?") ? "&" : "?"}format=safari`;
  await deps.prepare(downloadUrl);
  deps.signal?.throwIfAborted();
  if (deps.save) deps.save(downloadUrl);
  else if (isIosHomeScreenApp()) return handOverOutsideApp(downloadUrl, deps.signal);
  else saveViaAnchor(downloadUrl);
  return null;
}

/** Only iOS and iPadOS have `navigator.standalone`. */
export function isIosHomeScreenApp(): boolean {
  if (typeof navigator === "undefined" || !("standalone" in navigator)) return false;
  return navigator.standalone === true
    || typeof matchMedia === "function" && matchMedia("(display-mode: standalone)").matches;
}

/** The share sheet needs https. */
export const sharesFiles = () => window.isSecureContext && canShareFile(new File([""], "song.m4a", { type: "audio/mp4" }));

/**
 * Why this page cannot save files at all, or null. An iOS home-screen app has no download list: a link to
 * an attachment replaces the app or leaves a page without a way back (WebKit bug 290847, and tried on an
 * iPhone with iOS 27), so without the share sheet only Safari itself can do it, or a window on another port
 * (save-window.ts, asked first). Ask before preparing anything.
 */
export function downloadsBlocked(): string | null {
  return isIosHomeScreenApp() && !sharesFiles()
    ? "iPhone and iPad can't save files from a home-screen app. Open Burrata in Safari to download."
    : null;
}

/** In an iOS home-screen app the file goes through the share sheet. */
async function handOverOutsideApp(url: string, signal?: AbortSignal): Promise<ReadyDownload | null> {
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error("The song could not be prepared for download.");
  const type = response.headers.get("content-type") ?? "audio/mp4";
  const file = new File([await response.blob()], attachmentName(response.headers.get("content-disposition")), { type });
  signal?.throwIfAborted();
  const share = () => navigator.share({ files: [file] });
  try {
    await share();
  } catch (failure) {
    const name = (failure as { name?: string } | null)?.name;
    // Closing the sheet is an answer too. Anything else needs a tap that is still fresh.
    if (name !== "AbortError") return { share: () => share().then(() => true, (again: { name?: string } | null) => again?.name === "AbortError") };
  }
  return null;
}

function canShareFile(file: File): boolean {
  return typeof navigator.share === "function" && navigator.canShare?.({ files: [file] }) === true;
}

/** The file name the server gave (`filename*` first, it has every letter). */
function attachmentName(disposition: string | null): string {
  const encoded = /filename\*=UTF-8''([^;]+)/i.exec(disposition ?? "")?.[1];
  if (encoded) try { return decodeURIComponent(encoded); } catch { /* the plain one below */ }
  return /filename="([^"]+)"/i.exec(disposition ?? "")?.[1] ?? "song.m4a";
}

function saveViaAnchor(url: string): void {
  const anchor = document.createElement("a");
  anchor.href = url;
  // The response carries Content-Disposition: attachment, which names the file. `download` also
  // keeps a late error from replacing the app, and asks Safari to save rather than open audio.
  // A same-window link needs no user gesture, so clicking it after the wait is fine.
  anchor.download = "";
  anchor.rel = "noopener";
  anchor.style.display = "none";
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
}
