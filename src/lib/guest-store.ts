import type { Track } from "./types";
import { randomUuid } from "./uuid";

/**
 * A web guest's listening history and likes, kept in this browser. The server keeps none of it.
 *
 * The records belong to this browser and this host: a guest who joins again, under a new session,
 * continues them. Every play and every like is its own key, so two tabs never overwrite each other.
 * Records of older versions are moved here. A record can lack its `track` (the oldest ones kept only
 * ids); the host's answer about what may still be shown fills it in. To get that answer the ids of the
 * remembered songs are sent to the host; it does not store them.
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
/** One shared record, up to 0.1.67. */
const OLD_KEY = "burrata.guest.v1";
/** One set of records per guest session; never released. */
const SESSION_PREFIX = "burrata.guest.v2.";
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
    this.prefix = `${PREFIX}${encodeURIComponent(hostId).replaceAll(".", "%2E")}.`;
    // Without the host's id the records would land where no later visit looks.
    if (hostId) this.moveOldRecords();
  }

  /** Whether a `storage` event's key is one of this host's likes. */
  isLikeKey(key: string | null): boolean {
    return Boolean(key?.startsWith(`${this.prefix}like.`));
  }

  /** Copies first and removes after, so a full storage loses nothing: the next visit tries again. */
  private moveOldRecords(): void {
    for (const { key, name } of this.sessionRecords()) {
      try {
        const value = this.storage.getItem(key);
        if (value !== null) this.keep(name, value);
        this.storage.removeItem(key);
      } catch {
        /* this one is tried again next time; the others go on */
      }
    }
    const old = this.readOld();
    if (!old) return;
    // What moved leaves the old record; what could not stays in it.
    const failed = <T>(entries: T[], move: (entry: T, order: number) => void) => entries.filter((entry, order) => {
      try {
        move(entry, order);
        return false;
      } catch {
        return true;
      }
    });
    const history = failed(old.history, (play) => {
      const sessionId = oldSessionId(play);
      this.keep(`play.${sessionId}`, JSON.stringify({ ...play, sessionId }));
    });
    const likes = failed(old.likes, (like, order) => this.keep(`like.${like.trackId}`, JSON.stringify({ likedAt: order, ...like })));
    try {
      this.writeOld({ ...old.data, history, likes });
    } catch {
      /* blocked storage */
    }
  }

  /** The records of one guest session each, from the version never released. */
  private sessionRecords(): { key: string; name: string }[] {
    const found: { key: string; name: string }[] = [];
    try {
      for (let i = 0; i < this.storage.length; i++) {
        const key = this.storage.key(i);
        if (!key?.startsWith(SESSION_PREFIX)) continue;
        const name = /^[^.]*\.((?:play|like)\..+)$/s.exec(key.slice(SESSION_PREFIX.length))?.[1];
        if (name) found.push({ key, name });
      }
    } catch {
      /* blocked storage holds nothing */
    }
    return found;
  }

  private forgetSessionRecords(matches: (name: string) => boolean): void {
    for (const { key, name } of this.sessionRecords()) if (matches(name)) this.remove(key);
  }

  private keep(name: string, value: string): void {
    if (this.storage.getItem(this.prefix + name) === null) this.storage.setItem(this.prefix + name, value);
  }

  private readOld() {
    try {
      const data = JSON.parse(this.storage.getItem(OLD_KEY) ?? "null") as Record<string, unknown> | null;
      if (!data || data.version !== 1) return null;
      // One unreadable entry must not stop the rest.
      const history = (Array.isArray(data.history) ? data.history : []).filter(isPlay) as (Omit<GuestHistoryItem, "sessionId"> & { sessionId?: string })[];
      // Likes were bare ids.
      const likes = (Array.isArray(data.likes) ? data.likes : []).flatMap((like) =>
        typeof like === "string" ? (isId(like) ? [{ trackId: like }] : []) : isId(like?.trackId) ? [like as GuestLike] : []);
      return { data, history, likes };
    } catch {
      return null;
    }
  }

  /** The old record goes once nothing is left in it. */
  private writeOld(data: Record<string, unknown>): void {
    const empty = ["queue", "history", "likes", "notes"].every((name) => !(data[name] as unknown[] | undefined)?.length);
    if (empty) this.storage.removeItem(OLD_KEY);
    else this.storage.setItem(OLD_KEY, JSON.stringify(data));
  }

  /** What could not be moved must not come back after it was removed. */
  private forgetOld(part: "history" | "likes", matches: (entry: never) => boolean): void {
    const old = this.readOld();
    if (!old) return;
    try {
      this.writeOld({ ...old.data, [part]: (old[part] as never[]).filter((entry) => !matches(entry)) });
    } catch {
      /* blocked storage */
    }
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
    this.remove(`${this.prefix}play.${sessionId}`);
    this.forgetOld("history", (play: GuestHistoryItem) => oldSessionId(play) === sessionId);
    this.forgetSessionRecords((name) => name === `play.${sessionId}`);
  }

  clearHistory(): void {
    this.forgetOld("history", () => true);
    this.forgetSessionRecords((name) => name.startsWith("play."));
    for (const key of this.keys("play.")) this.remove(key);
  }

  /** Keeps the listing the host gave for records that had only an id. */
  fill(track: Track): void {
    for (const key of [...this.keys("play."), this.prefix + `like.${track.id}`]) {
      try {
        const record = JSON.parse(this.storage.getItem(key) ?? "null") as GuestLike | null;
        if (record?.trackId === track.id && !record.track) this.storage.setItem(key, JSON.stringify({ ...record, track: storedTrack(track) }));
      } catch {
        /* a full storage keeps the id; the host is asked again */
      }
    }
  }

  /** False: the like could not be kept. */
  setLiked(track: Track, liked: boolean): boolean {
    const key = `like.${track.id}`;
    if (!liked) {
      this.forgetOld("likes", (like: GuestLike) => like.trackId === track.id);
      this.forgetSessionRecords((name) => name === `like.${track.id}`);
      this.remove(this.prefix + key);
      return true;
    }
    if (this.isLiked(track.id)) return true;
    return this.put(key, { trackId: track.id, likedAt: this.now(), track: storedTrack(track) } satisfies GuestLike);
  }

  isLiked(trackId: string): boolean {
    try {
      return this.storage.getItem(`${this.prefix}like.${trackId}`) !== null;
    } catch {
      return false;
    }
  }

  /** Writes one record; a full storage gives up the oldest plays, one at a time, until it fits. */
  private put(name: string, value: unknown): boolean {
    const key = this.prefix + name, text = JSON.stringify(value);
    let removed = 0;
    for (const oldest of [...this.keys("play."), undefined]) {
      try {
        this.storage.setItem(key, text);
        if (removed) this.tell("This browser's storage is full, so your oldest listening history is being removed.");
        return true;
      } catch {
        if (oldest === undefined) break;
        this.remove(oldest);
        removed++;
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
  private keys(kind: "play." | "like."): string[] {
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

/** The time comes first, so moved plays sort among the new ones. */
const oldSessionId = (play: { trackId: string; playedAt: number; sessionId?: string }) =>
  `guest-${String(Math.floor(play.playedAt)).padStart(15, "0")}-old-${play.sessionId ?? play.trackId}`;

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
    sign: (trackId: string) => Promise<{ downloadUrl: string }>;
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
