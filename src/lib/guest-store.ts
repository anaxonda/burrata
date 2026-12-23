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

/**
 * "Download to this device": ask the daemon for a signed download link (the
 * transcoded or tagged file, named `Artist - Title.ext`) and let the browser
 * save it. Nothing is written on the server.
 */
export async function downloadToThisDevice(
  trackId: string,
  deps: {
    sign: (trackId: string) => Promise<{ downloadUrl: string }>;
    save?: (url: string) => void;
    /** Safari asks for a file its own apps can play (`format=safari`). */
    safari?: boolean;
  },
): Promise<void> {
  let { downloadUrl } = await deps.sign(trackId);
  if (deps.safari) downloadUrl += `${downloadUrl.includes("?") ? "&" : "?"}format=safari`;
  (deps.save ?? saveViaAnchor)(downloadUrl);
}

function saveViaAnchor(url: string): void {
  const anchor = document.createElement("a");
  anchor.href = url;
  // The response carries Content-Disposition: attachment, which names the file. `download` also
  // keeps an error response from replacing the app, and asks Safari to save rather than open audio.
  // A same-window link needs no user gesture, so clicking it after the signature is fine.
  anchor.download = "";
  anchor.rel = "noopener";
  anchor.style.display = "none";
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
}
