/**
 * Personal data for guest browser sessions (step U1).
 *
 * A guest may browse and play the shared library but changes nothing on the
 * server, so their queue, history, likes and notes live in this browser's
 * localStorage under `burrata.guest.*`. The data can be exported as JSON (to
 * claim it into an account later).
 */
export interface GuestQueueItem {
  trackId: string;
  addedAt: number;
}
export interface GuestHistoryItem {
  trackId: string;
  playedAt: number;
}
export interface GuestNote {
  /** Same target keys the server-side notes use (`track:<id>`, ...). */
  targetKey: string;
  body: string;
  updatedAt: number;
}
export interface GuestData {
  version: 1;
  queue: GuestQueueItem[];
  history: GuestHistoryItem[];
  likes: string[];
  notes: GuestNote[];
}

const KEY = "burrata.guest.v1";
export const HISTORY_LIMIT = 500;
export const QUEUE_LIMIT = 1000;

const empty = (): GuestData => ({ version: 1, queue: [], history: [], likes: [], notes: [] });

export class GuestStore {
  constructor(
    private readonly storage: Pick<Storage, "getItem" | "setItem" | "removeItem">,
    private readonly now: () => number = () => Date.now(),
  ) {}

  read(): GuestData {
    try {
      const parsed = JSON.parse(this.storage.getItem(KEY) ?? "null");
      if (parsed && parsed.version === 1) {
        return {
          version: 1,
          queue: Array.isArray(parsed.queue) ? parsed.queue : [],
          history: Array.isArray(parsed.history) ? parsed.history : [],
          likes: Array.isArray(parsed.likes) ? parsed.likes : [],
          notes: Array.isArray(parsed.notes) ? parsed.notes : [],
        };
      }
    } catch {
      /* corrupt: start over */
    }
    return empty();
  }

  private write(data: GuestData): GuestData {
    this.storage.setItem(KEY, JSON.stringify(data));
    return data;
  }

  enqueue(trackId: string): GuestData {
    const data = this.read();
    data.queue = [...data.queue, { trackId, addedAt: this.now() }].slice(-QUEUE_LIMIT);
    return this.write(data);
  }

  dequeue(index: number): GuestData {
    const data = this.read();
    data.queue = data.queue.filter((_, i) => i !== index);
    return this.write(data);
  }

  clearQueue(): GuestData {
    const data = this.read();
    data.queue = [];
    return this.write(data);
  }

  recordPlay(trackId: string): GuestData {
    const data = this.read();
    data.history = [{ trackId, playedAt: this.now() }, ...data.history].slice(0, HISTORY_LIMIT);
    return this.write(data);
  }

  setLiked(trackId: string, liked: boolean): GuestData {
    const data = this.read();
    const rest = data.likes.filter((id) => id !== trackId);
    data.likes = liked ? [...rest, trackId] : rest;
    return this.write(data);
  }

  isLiked(trackId: string): boolean {
    return this.read().likes.includes(trackId);
  }

  setNote(targetKey: string, body: string): GuestData {
    const data = this.read();
    const rest = data.notes.filter((note) => note.targetKey !== targetKey);
    data.notes = body.trim() ? [...rest, { targetKey, body, updatedAt: this.now() }] : rest;
    return this.write(data);
  }

  exportJson(): string {
    return JSON.stringify(this.read(), null, 2);
  }

  clear(): void {
    this.storage.removeItem(KEY);
  }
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
