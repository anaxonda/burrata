import { isTemporaryStation } from "./radio-song-identity";
import { OFFER_TTL_MS, offerRemaining } from "./handoff";
import { guestRelist } from "./guest-relist";
import { GuestStore } from "./guest-store";
import { GuestPersonal } from "./guest-personal";
import type { HttpTransport } from "./http-transport";
import type { ClientSession, SavedClientSession } from "./playback-backend";
import { claimPlaybackTakeover } from "./playback-claim";
import { QUEUE_SAVE_ERROR } from "./playback-queue";
import { createSilentTrack, isIos } from "./silent-track";
import { OutputController } from "./speaker-output";
import type { Track } from "./types";
import { randomUuid } from "./uuid";
import { WebPlaybackBackend, playsOpus, wantsAac } from "./web-playback";

const DEVICE_KEY = "burrata.web.deviceId";
const SAVE_DELAY_MS = 1500;
const REVISION_KEY = "burrata.web.sessionRevision.v1";
let lastRevision = 0;
/** The number of this page's newest save; `lastRevision` may be higher, from what the server said. */
let newestSave = 0;
/**
 * The order of this browser's session saves: the server ignores one older than what it holds, however late
 * it arrives. The clock carries it over a cleared counter; the counter over a clock set back.
 */
export function nextSessionRevision(storage: Pick<Storage, "getItem" | "setItem">): number {
  let used = 0;
  try { used = Number(storage.getItem(REVISION_KEY)) || 0; } catch { /* storage unavailable */ }
  lastRevision = Math.max(Date.now(), used + 1, lastRevision + 1);
  try { storage.setItem(REVISION_KEY, String(lastRevision)); } catch { /* storage full: memory still orders this page */ }
  return newestSave = lastRevision;
}
/** Later saves are numbered above `stored`, what the server holds: the counter may be lost and the clock set back. */
function sawSessionRevision(stored: unknown): void {
  if (typeof stored === "number" && Number.isSafeInteger(stored)) lastRevision = Math.max(lastRevision, stored);
}
/**
 * This browser gave out `stored` itself. A save the server calls stale then lost to another tab's newer one; a
 * counter behind the server (lost, or the clock set back) or not readable says nothing of the kind.
 */
function issuedByThisBrowser(storage: Pick<Storage, "getItem">, stored: number): boolean {
  try { return Number(storage.getItem(REVISION_KEY)) >= stored; } catch { return false; }
}
/** How often one save is numbered again after the server called it stale. */
const SAVE_RENUMBERS = 2;
/** A save with no answer by then is given up, so it cannot hold back the later ones. */
export const SAVE_TIMEOUT_MS = 30_000;

/** A stable id for this browser profile (keys its session on the daemon). */
export function browserDeviceId(storage: Pick<Storage, "getItem" | "setItem"> = localStorage): string {
  let id = storage.getItem(DEVICE_KEY);
  if (!id) {
    id = randomUuid();
    storage.setItem(DEVICE_KEY, id);
  }
  return id;
}

export function browserDeviceName(userAgent: string = navigator.userAgent): string {
  const browser = /Edg\//.test(userAgent) ? "Edge" : /Firefox\//.test(userAgent) ? "Firefox" : /Chrome\/|CriOS\//.test(userAgent) ? "Chrome" : /Safari\//.test(userAgent) ? "Safari" : "Browser";
  const os = /Android/.test(userAgent) ? "Android" : /iPhone|iPad/.test(userAgent) ? "iOS" : /Mac OS X/.test(userAgent) ? "Mac" : /Windows/.test(userAgent) ? "Windows" : /Linux/.test(userAgent) ? "Linux" : "";
  return os ? `${browser} on ${os}` : browser;
}

export interface WebPlayer {
  /** The player of this device (browser audio or the desktop's native engine). */
  backend: WebPlaybackBackend;
  /** The output selector's model; null for guests (they never use the server speakers). */
  output: OutputController | null;
  deviceId: string;
  /** This browser is Safari, which plays and saves AAC rather than WebM. */
  safari?: boolean;
  /** The most recent session saved by another of the owner's devices. */
  otherSession(): Promise<SavedClientSession | null>;
  refreshGuestQueue?(): Promise<void>;
  disconnect(): void;
  /** Take over that session and start playing. */
  continueHere(saved: SavedClientSession): Promise<void>;
}

/** The browser player for the current session, with its queue synced to the right place. */
export async function installWebPlayer(
  http: HttpTransport,
  options: {
    guest: boolean;
    /** The host's id: a guest's history and likes in this browser belong to it. */
    hostId?: string;
    storage?: Storage;
    /** Audio elements other than `new Audio()` (the desktop's native engine). */
    createAudio?: () => HTMLAudioElement;
    preferAac?: boolean;
    deviceName?: string;
    /** Used for the player's HEAD probes (default: the page's `fetch`). */
    fetch?: typeof fetch;
    /** The session could not be saved; told once until a save works again. */
    onSaveError?: (message: string) => void;
  },
): Promise<WebPlayer> {
  const storage = options.storage ?? localStorage;
  const deviceId = browserDeviceId(storage);
  const deviceName = options.deviceName ?? browserDeviceName();
  // A guest's History and Liked Songs pages read this browser's own records. Party guests get no player here.
  const guestStore = options.guest ? new GuestStore(storage, options.hostId ?? "", undefined, options.onSaveError) : null;
  const personal = guestStore ? new GuestPersonal(guestStore, (ids) => http.visibleRecords(ids)) : null;
  if (personal) http.setGuestPersonal(personal);
  const sessionKey = options.guest && options.hostId ? `burrata.guest.session.v1.${encodeURIComponent(options.hostId)}` : null;
  const saveGuest = (session: ClientSession) => {
    if (!sessionKey) return;
    try {
      if (session.queue.length) storage.setItem(sessionKey, JSON.stringify(session));
      else storage.removeItem(sessionKey);
    } catch { /* storage unavailable */ }
  };
  const safari = options.preferAac ?? wantsAac();
  let timer: ReturnType<typeof setTimeout> | null = null;
  let latest: { session: ClientSession; entryId: string } | null = null;
  let restoring = true;
  let disconnected = false;
  let offer: { id: string; entryId: string; updated: number } | null = null;
  // The queue the server says it holds (later saves name it instead of resending it), and the
  // queue it refused as too large (not sent again until it changes).
  let stored: { ref: string; queue: Track[] } | null = null;
  let refused: Track[] | null = null;
  const sameQueue = (a: Track[], b: Track[]) => a.length === b.length && a.every((track, i) => track === b[i]);
  type Saved = ClientSession & { offerId: string; offerClosed: boolean; revision: number };
  // Saves go out one at a time, so an older one can never land on a newer one. `waiting` is the newest
  // session still to send; `closed` counts page closes, after which earlier answers mean nothing.
  let saving = false;
  let waiting: { session: Saved; entryId: string } | null = null;
  let closed = 0;
  let saveFailed = false;
  /**
   * After a `stale` answer: true when `session`, still this page's newest, got a number above the server's. One
   * overtaken by a newer save, here or in another tab (or by a change about to be saved), stays unsent.
   */
  const renumber = (session: Saved, stored: unknown, tries: number): boolean => {
    const newest = session.revision === newestSave && !latest;
    sawSessionRevision(stored);
    if (!newest || typeof stored !== "number" || issuedByThisBrowser(storage, stored)) return false;
    if (tries < SAVE_RENUMBERS) { session.revision = nextSessionRevision(storage); return true; }
    if (!saveFailed) options.onSaveError?.(QUEUE_SAVE_ERROR);
    saveFailed = true;
    return false;
  };
  /** Sends one session; true when the server asks for the whole queue. */
  const send = async (session: Saved, tries = 0): Promise<boolean> => {
    const { queue, ...state } = session;
    if (refused && sameQueue(refused, queue)) return false;
    let limit: ReturnType<typeof setTimeout> | undefined;
    const call = <T>(body: unknown) => {
      const abort = new AbortController();
      return Promise.race([
        http.callTool<T>("session_save", { deviceId, deviceName, session: body }, false, abort.signal),
        new Promise<never>((_, reject) => { limit = setTimeout(() => { reject(new Error("The save timed out")); abort.abort(); }, SAVE_TIMEOUT_MS); }),
      ]).finally(() => clearTimeout(limit));
    };
    // A closing page sends everything: there is no second chance if the server has lost the queue.
    if (!state.offerClosed && stored && sameQueue(stored.queue, queue)) {
      const held = stored;
      try {
        const reply = await call<{ needQueue?: boolean; stale?: boolean; revision?: number } | null>({ ...state, queueRef: held.ref });
        if (reply?.stale) return renumber(session, reply.revision, tries) ? send(session, tries + 1) : false;
        if (!reply?.needQueue) { saveFailed = false; return false; }
        if (stored === held) stored = null;
        return true;
      } catch {
        if (stored === held) stored = null;
        return false;
      }
    }
    const ref = randomUuid();
    try {
      const reply = await call<{ positionUpdates?: boolean; stale?: boolean; revision?: number } | null>({ ...session, queueRef: ref });
      // The server did not take this queue: it holds a higher number.
      if (reply?.stale) return renumber(session, reply.revision, tries) ? send(session, tries + 1) : false;
      saveFailed = false;
      stored = reply?.positionUpdates ? { ref, queue } : null;
    } catch (failure) {
      const { message, status } = (failure ?? {}) as { message?: string; status?: number };
      if (status === 413 || /session (queue is too long|is too large)/.test(message ?? "")) refused = queue;
    }
    return false;
  };
  const save = (session: Saved, entryId: string) => {
    // A closing page cannot wait for the save in flight.
    if (session.offerClosed) { closed++; waiting = null; void send(session); return; }
    if (saving) { waiting = { session, entryId }; return; }
    saving = true;
    const since = closed;
    void send(session).then((needQueue) => {
      saving = false;
      const newer = waiting;
      waiting = null;
      if (newer) save(newer.session, newer.entryId);
      // Something else replaced the stored session (or the server forgot it): send it all now,
      // unless a newer state is on its way anyway.
      else if (needQueue && since === closed && !latest && !disconnected) save(session, entryId);
    });
  };
  const flush = (closing = false) => {
    timer = null;
    if (!latest) return;
    // The session being handed to the speakers stays the stored one until they have it.
    if (!closing && output?.switching) { timer = setTimeout(flush, SAVE_DELAY_MS); return; }
    const { session, entryId } = latest;
    latest = null;
    if (options.guest) {
      // Guests change nothing on the server: queue and position stay in this browser.
      saveGuest(session);
    } else {
      // Keep the same ID through position saves, even for repeated tracks.
      const now = Date.now();
      if (!offer || offer.entryId !== entryId || now - offer.updated >= OFFER_TTL_MS) {
        offer = { id: randomUuid(), entryId, updated: now };
      }
      offer.updated = now;
      save({ ...session, offerId: offer.id, offerClosed: closing, revision: nextSessionRevision(storage) }, entryId);
    }
  };
  const backend = new WebPlaybackBackend({
    stationDetails: async (stationId) => {
      const { nowPlaying } = await http.call<{ nowPlaying?: import("../RadioView.svelte").RadioTrackMetadata | null }>("get_station_details", { stationId });
      if (options.guest || !nowPlaying || nowPlaying.stationId !== stationId) return { nowPlaying };
      const song = await http.call<Track>("get_radio_song_track", { stationId, metadata: nowPlaying }).catch(() => null);
      return { nowPlaying, songId: song?.id };
    },
    streamBeats: request => http.call<import("./web-playback").BeatReply>("get_stream_beats", request),
    // Saving a chapter registers its catalog parent, which can be a different recording.
    // Exact URL search caches the upload, but can also fall back to unrelated results.
    ensureVideoListing: options.guest ? undefined : async (video, signal) => {
      const saved = await http.callTool<Track[]>("get_tracks", { ids: [video.id] }, false, signal);
      if (saved.some(row => row.id === video.id)) return true;
      signal.throwIfAborted();
      const page = await http.callTool<{ results: { track?: Track | null }[] }>("search_source", {
        query: video.sourceUrl, sourceIds: ["youtube"], kinds: ["video"], exactVideoUrl: true, limit: 1,
      }, false, signal);
      return page.results.some(row => row.track?.id === video.id);
    },
    signStream: (trackId, probe, signal) => http.signStream(trackId, probe, signal),
    relist: options.guest ? guestRelist((args, signal) => http.callTool("search_source", args, false, signal)) : undefined,
    artworkUrl: (track: Track) => (track.artworkUrl ? http.signArtwork(track.artworkUrl) : null),
    preferAac: safari,
    nativeOpus: safari && playsOpus(typeof Audio === "function" ? new Audio() : null),
    ...(options.createAudio ? { createAudio: options.createAudio } : isIos() ? { createSilence: createSilentTrack } : {}),
    ...(options.fetch ? { fetch: options.fetch } : {}),
    onPlayed: (track) => {
      if (options.guest) { guestStore?.recordPlay(track); return; }
      if (isTemporaryStation(track)) return;
      // The server's History and Recently played also show what a browser played.
      void http.callTool("record_playback", { sessionId: `web-${deviceId}-${Date.now()}`, provider: track.provider, track }).catch(() => {});
    },
    onSessionChange: (session, entryId) => {
      if (restoring || disconnected) return;
      latest = { session, entryId };
      timer ??= setTimeout(flush, SAVE_DELAY_MS);
    },
  });
  // The Android app: the embedded engine is the only audible output (the browser player never plays).
  const nativeOnly = !options.guest && (globalThis as { __BURRATA_NATIVE_OUTPUT__?: boolean }).__BURRATA_NATIVE_OUTPUT__ === true;
  const output = options.guest ? null : new OutputController({ local: backend, http, deviceId, deviceName, preferDaemon: nativeOnly, revision: () => nextSessionRevision(storage), sawRevision: sawSessionRevision });
  http.setPlayback(output ?? backend);
  // Diagnostic seam for browser qualification runs (read-only).
  (globalThis as { __burrataWebPlayer?: unknown }).__burrataWebPlayer = { diagnostics: () => backend.diagnostics(), snapshot: () => backend.snapshot() };
  const closeOffer = () => {
    disconnected = true;
    if (offer) {
      void http.callTool("session_save", { deviceId, session: { withdrawOfferId: offer.id } }, true).catch(() => {});
    }
    if (timer) { clearTimeout(timer); flush(true); }
    else if (waiting) save({ ...waiting.session, offerClosed: true }, waiting.entryId);
    offer = null;
  };
  const resume = () => { disconnected = false; };
  window.addEventListener("pagehide", closeOffer);
  window.addEventListener("pageshow", resume);

  // Resume this browser's own last session, paused.
  try {
    let saved: ClientSession | null = null;
    if (nativeOnly) {
      // The native engine is the only output: a browser session would be discarded, so don't fetch it.
    } else if (options.guest) {
      saved = sessionKey && personal ? JSON.parse(storage.getItem(sessionKey) ?? "null") : null;
      if (saved && personal && Array.isArray(saved.queue) && saved.queue.length) {
        const result = await personal.visibility(saved.queue.map(track => track.id));
        if (!result) saved = null;
        else {
          const current = saved.queue[saved.index];
          const queue = saved.queue.filter(track => result.allowed.has(track.id));
          if (queue.length !== saved.queue.length) {
            const index = queue.indexOf(current);
            saved = { ...saved, queue, index: Math.max(0, index), position: index < 0 ? 0 : saved.position };
            saveGuest(saved);
          }
        }
      }
    } else {
      saved = (await http.callTool<SavedClientSession | null>("session_get", { deviceId }))?.session ?? null;
      sawSessionRevision((saved as { revision?: unknown } | null)?.revision);
    }
    if (!nativeOnly && saved && Array.isArray(saved.queue) && saved.queue.length) await backend.adopt(saved, false);
  } catch {
    /* no saved session */
  }

  restoring = false;
  if (output && nativeOnly) {
    // Attach to the native engine before any command can be accepted (a few retries: the engine
    // may still be starting); the browser backend is never selected for playback in this mode.
    for (let attempt = 0; attempt < 5 && (output.current as string) !== "daemon"; attempt += 1) {
      try { await output.refresh(); } catch { /* retry */ }
      if ((output.current as string) !== "daemon" && attempt < 4) await new Promise((resolve) => setTimeout(resolve, 400));
    }
    void output.watchServer();
  } else if (output) {
    void output.refresh().then(() => output.watchServer());
  }

  return {
    backend,
    output,
    deviceId,
    safari,
    async refreshGuestQueue() {
      if (!personal) return;
      let unavailable = false;
      const changed = await backend.refreshGuestQueue(async ids => {
        try { return (await personal.visibility(ids))?.allowed ?? null; }
        catch {
          // Hide unverified entries but leave the saved queue for a later, successful restore.
          unavailable = true;
          return new Set<string>();
        }
      });
      if (!changed || disconnected) return;
      latest = null;
      if (!unavailable) saveGuest(backend.exportSession());
    },
    disconnect() {
      window.removeEventListener("pagehide", closeOffer);
      window.removeEventListener("pageshow", resume);
      closeOffer();
    },
    otherSession: async () => {
      if (options.guest) return null;
      try {
        const saved = await http.callTool<SavedClientSession | null>("session_get", { excludeDeviceId: deviceId });
        if (!saved || (offer && saved.session?.offerId === offer.id)) return null;
        return offerRemaining(saved, deviceId) ? saved : null;
      } catch {
        return null;
      }
    },
    continueHere: async (saved) => {
      claimPlaybackTakeover();
      if (!nativeOnly || !output) return backend.adopt(saved.session, true);
      // Native-only: hand the other device's queue to the engine, never to the browser player.
      const s = saved.session;
      await output.command({ action: "restore", tracks: s.queue, index: s.index, position: s.position, volume: s.volume, repeat: s.repeat, shuffle: s.shuffle });
      await output.command({ action: "resume" });
    },
  };
}
