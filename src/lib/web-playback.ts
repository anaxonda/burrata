import { aiUnavailable } from "./ai-matching";
import { BrowserAudio, BrowserFormats, playFailure, streamUrl, type SignedStream, type UnverifiedUpload } from "./browser-audio";
export { playsOpus, wantsAac, type SignedStream, type UnverifiedUpload } from "./browser-audio";
import { exactYouTubeMusicTrack } from "./album-navigation";
import { audioSessionType } from "./audio-session";
import { isStationPlaybackTrack, isTemporaryStation } from "./radio-song-identity";
import { isRetryableSpotifyPlaybackMessage, spotifyPlaybackMessage } from "./spotify-playback-errors";
import type { RadioTrackMetadata } from "../RadioView.svelte";
import type { NativeCommand } from "./native-playback";
import { claimPlaybackTakeover } from "./playback-claim";
import type { ClientSession, PlaybackBackend, PlaybackEventName } from "./playback-backend";
import type { Candidate, NativePlaybackSnapshot, Track } from "./types";
import { randomUuid } from "./uuid";
import { sortTracks, type SortDirection, type TrackSortField } from "./track-sort";

export type BeatReply = import("./stream-grid").StreamGridAnalysis & { done: boolean };
export type BeatRequest = { key: string; clientId: string; mode: "off" | "light" | "balanced" | "accurate" };

export interface WebPlaybackDeps {
  streamBeats?(request: BeatRequest): Promise<BeatReply>;
  stationDetails?(stationId: string): Promise<{ nowPlaying?: RadioTrackMetadata | null; songId?: string }>;
  ensureVideoListing?(video: Track, signal: AbortSignal): Promise<boolean>;
  signStream(trackId: string, options?: { probe?: boolean; format?: string; preload?: boolean }, signal?: AbortSignal): Promise<SignedStream>;
  /** A guest's song the host refused: list it again ([`guestRelist`]). True to sign once more. */
  relist?(track: Track, signal: AbortSignal): Promise<boolean>;
  /** A URL the OS media controls can load for this track's artwork, when any. */
  artworkUrl?(track: Track): Promise<string | null> | string | null;
  /** Safari cannot play Opus in WebM: ask the daemon for AAC instead. */
  preferAac?: boolean;
  /** This Safari says it plays Opus, so such sources need no conversion (AAC if a song then fails). */
  nativeOpus?: boolean;
  createAudio?(): HTMLAudioElement;
  /** A silent, looping element that plays under the songs (iOS, see `silent-track.ts`). */
  createSilence?(): HTMLAudioElement;
  fetch?: typeof fetch;
  mediaSession?: MediaSession | null;
  /** A track has played for a few seconds (guests record it in their own browser). */
  onPlayed?(track: Track): void;
  /** The queue, position or settings changed (debounced by the caller). */
  onSessionChange?(session: ClientSession, entryId: string): void;
  now?(): number;
}

/** The codec of what the browser gets (converted or not): the server serves one codec per type. */
export function servedCodec(mimeType: string | null | undefined): string | undefined {
  switch (mimeType?.split(";")[0].trim().toLowerCase()) {
    case "audio/mpeg": return "mp3";
    case "audio/flac": return "flac";
    case "audio/ogg": case "audio/webm": return "opus";
    case "audio/mp4": case "audio/aac": return "aac";
    default: return undefined;
  }
}

interface StreamInfo {
  beatKey?: string;
  analysisSourceId?: string;
  unverified?: UnverifiedUpload;
  /** The daemon cannot serve byte ranges: seek by restarting with `?start=`. */
  transcoded: boolean;
  duration: number | null;
  mimeType: string | null;
}

/**
 * One use of a slot by one queue entry. Everything that answers later (signing, probing, retries,
 * `play()`) keeps the claim it started with and may only act while `owns(claim)` holds.
 * `release()` is the one place that ends a claim, and every new generation releases the current slot.
 */
interface Claim {
  slot: Slot;
  entryId: string;
  /** Aborted when the claim ends, to cancel requests made for it. */
  abort: AbortController;
}

interface Slot extends BrowserAudio {
  claim: Claim | null;
  entryId: string | null;
  baseUrl: string;
  /** When `baseUrl` stops working. */
  expiresAt: number;
  info: StreamInfo | null;
  /** When a new beat ticket was last asked for. */
  beatsAskedAt: number;
}

/** The server refused the stream; the status says whether another song would fare better. */
class StreamRefusal extends Error {
  constructor(readonly status: number, code?: string | null) {
    super(spotifyPlaybackMessage(code) ?? (code === "AI_MATCHING_UNAVAILABLE" ? `This track has no playable source. ${aiUnavailable}` : status === 503 ? code === LOOKUP_TIMEOUT ? LOOKUP_SLOW_TEXT : code === STATIONS_BUSY ? STATIONS_BUSY_TEXT : HOST_BUSY_TEXT
      : status === 404 ? "This track has no playable source." : `The server could not stream this track (HTTP ${status}).`));
  }
}

const SIGN_REFRESH_MARGIN_MS = 5 * 60_000;
/** A link this close to its end is renewed rather than handed to an element. */
const LINK_EXPIRY_MARGIN_MS = 30_000;
const SIGNED_CACHE_LIMIT = 32;
const PLAYED_AFTER_SECONDS = 5;
const SESSION_POSITION_INTERVAL_MS = 5_000;
/** The server runs few conversions at once: a play that finds none free waits this often, then says so. */
export const BUSY_RETRY_MS = 2_000;
const BUSY_RETRIES = 4;
/** The server is still looking for the song: asking again joins that lookup, and each ask waits half a minute. */
const LOOKUP_TIMEOUT = "LOOKUP_TIMEOUT";
const LOOKUP_RETRIES = 2;
/** The server plays only a few stations for guests at once. */
const STATIONS_BUSY = "STATIONS_BUSY";
/** How long to wait for a server to say why a stream failed. */
export const STATUS_TIMEOUT_MS = 10_000;
/** How long a signature, or a HEAD, may take: the server itself gives resolving a source 45 seconds. */
export const SIGN_TIMEOUT_MS = 60_000;
export const PROBE_TIMEOUT_MS = 60_000;
/** A fresh beat ticket that is refused too was not just expired: do not ask in a loop. */
const BEAT_REFRESH_INTERVAL_MS = 60_000;
/** Beats are usually ready within this many quick polls; a longer wait is polled slowly. */
const BEAT_QUICK_POLLS = 15;
const BEAT_POLL_MS = 2_000;
/** Still inside the server's 8 second view lease. */
const BEAT_SLOW_POLL_MS = 6_000;
/** About nine minutes: a server that could not read the song answers "not done" for ever. */
export const BEAT_MAX_POLLS = 100;
/** This many tracks failing in a row stops the queue instead of racing through it. */
const MAX_CONSECUTIVE_FAILURES = 3;
export const HOST_BUSY_TEXT = "The host is busy. Try again in a moment.";
export const LOOKUP_SLOW_TEXT = "Finding this song is taking longer than usual. Try again in a moment.";
export const STATIONS_BUSY_TEXT = "Too many guests are listening to radio right now. Try again in a moment.";
/** The player stopped on a song that may well play the next time. */
export const worthTryingAgain = (message: string | null | undefined) => message === HOST_BUSY_TEXT || message === LOOKUP_SLOW_TEXT || message === STATIONS_BUSY_TEXT || isRetryableSpotifyPlaybackMessage(message);

const clampVolume = (value: number) => (Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 1);

/**
 * Browser playback: the queue, shuffle and repeat live here; audio comes from
 * the daemon's `/v1/stream/{id}` through two HTMLAudioElements (the second
 * preloads the next track for a near-gapless handover). It speaks the same
 * snapshot and event protocol as the native engine so the UI is unchanged.
 */
let activeBackend: WebPlaybackBackend | null = null;
/** The next play of this song asks the server for its source again. */
export function forgetWebSource(trackId: string) { activeBackend?.forgetSource(trackId); }
// Keep the device-bound ticket out of snapshots, saved sessions and handoff.
export function webBeatKey(entryId: string | null | undefined) {
  return (entryId && activeBackend?.beatKey(entryId)) || null;
}

export function watchWebBeats(key: string, mode: "light" | "balanced" | "accurate", receive: (result: BeatReply) => void, sender?: WebPlaybackDeps["streamBeats"], unavailable?: () => void) {
  const backend = sender ? null : activeBackend;
  const send = sender ?? backend?.beatSender();
  if (!send) { unavailable?.(); return; }
  let timer: ReturnType<typeof setTimeout> | undefined;
  let clientId = "";
  let done = false;
  let failures = 0;
  let pending = 0;
  let gaveUp = false;
  // Asking again is worth it only after a seek, or once the browser holds the whole song.
  const audio = backend?.currentAudioElement();
  const whole = () => {
    const loaded = audio?.buffered;
    return !!audio && !!loaded && loaded.length === 1 && loaded.start(0) < 1 && loaded.end(0) >= audio.duration - 1;
  };
  let captured = whole();
  function restart() {
    if (!gaveUp) return;
    gaveUp = false;
    failures = 0;
    pending = 0;
    clearTimeout(timer);
    clientId = "";
    visibility();
  }
  function progress() {
    if (captured || !whole()) return;
    captured = true;
    restart();
  }
  function giveUp() {
    gaveUp = true;
    stop();
    unavailable?.();
  }
  function stop() {
    clearTimeout(timer);
    if (clientId && !done) void send!({ key, clientId, mode: "off" }).catch(() => {});
    clientId = "";
  }
  async function poll(id: string) {
    let refused = false;
    const result = await send!({ key, clientId: id, mode }).catch((failure) => {
      refused = failure?.code === "NOT_FOUND";
      return null;
    });
    if (id !== clientId) return;
    if (refused) {
      // The ticket expired or made room for newer ones: the song itself can go on.
      const fresh = await backend?.refreshBeatKey(key);
      if (id !== clientId) return;
      if (fresh) {
        key = fresh;
        timer = setTimeout(() => void poll(id), 0);
        return;
      }
    }
    failures = result ? 0 : failures + 1;
    if (failures >= 5) { gaveUp = true; unavailable?.(); return; }
    if (result?.done) {
      done = true;
      receive(result);
    } else if (result && pending >= BEAT_MAX_POLLS - 1) giveUp();
    else timer = setTimeout(() => void poll(id), !result ? 5000 : ++pending < BEAT_QUICK_POLLS ? BEAT_POLL_MS : BEAT_SLOW_POLL_MS);
  }
  function visibility() {
    if (document.hidden) stop();
    else if (!clientId && !done && !gaveUp) { pending = 0; void poll(clientId = randomUuid()); }
  }
  document.addEventListener("visibilitychange", visibility);
  if (backend) backend.onSeek = restart;
  audio?.addEventListener("progress", progress);
  audio?.addEventListener("suspend", progress);
  visibility();
  return () => {
    document.removeEventListener("visibilitychange", visibility);
    if (backend?.onSeek === restart) backend.onSeek = null;
    audio?.removeEventListener?.("progress", progress);
    audio?.removeEventListener?.("suspend", progress);
    stop();
  };
}

/** The browser audio element that is playing, if this client plays in the browser. */
export function activeWebAudio(): HTMLAudioElement | null { return activeBackend?.currentAudioElement() ?? null; }

/**
 * iOS can leave a loaded song "playing" while its time stands still: seen at the change to the next song with
 * the screen off, without any event. Seconds of standstill before each try to get it going again.
 */
export const FROZEN_SECONDS = [3, 4, 8, 15, 30] as const;
/** Safari guesses the length of some files too short: its clock then stands at the end while the song still sounds. */
export const FROZEN_AT_END_SECONDS = 15;
/** With the screen off, the element of the song that ended is left alone until the next one plays safely. */
export const HANDOVER_SETTLE_MS = 3000;
/** A song that cannot play is skipped within this time: the silence goes on until the next one starts. */
export const SILENCE_REST_MS = 1000;
/**
 * iOS puts a home-screen app to sleep seconds after its sound stops, and the lock screen's Play then reaches it only
 * when it is opened (WebKit bug 243258). The silence keeps it awake this long after a pause with the screen off.
 */
export const PAUSED_AWAKE_MS = 10 * 60_000;

export class WebPlaybackBackend implements PlaybackBackend {
  private queue: Track[] = [];
  private entryIds: string[] = [];
  private pauseAfterEntryId: string | null = null;
  private userQueued = new Set<string>();
  private index = -1;
  private contextName: string | null = null;
  /** Playlist each entry was played from; this page only, like the entry ids. */
  private sources = new Map<string, string>();
  private status: NativePlaybackSnapshot["status"] = "idle";
  private paused = true;
  private fadingOut = false;
  private fadeTimer: ReturnType<typeof setInterval> | undefined;
  private volumeAdjustable: boolean | undefined;
  private message = "";
  private volume = 1;
  private shuffle = false;
  private repeat: "off" | "all" | "one" = "off";
  private revision = 1;
  private queueRevision = 1;
  private generation = 0;
  private seekSerial = 0;
  private naturalQueueEnd = false;
  private lastPosition = 0;
  private lastDuration = 0;
  private played = new Set<string>();
  private history: string[] = [];
  private plannedNext: string | null = null;
  private busyRetries = 0;
  private recovering = "";
  /** The entry whose link was renewed after an error: a second refusal in a row is a real one. */
  private renewedEntry: string | null = null;
  private consecutiveFailures = 0;
  /** Songs whose unconverted Opus did not start: they are asked for as AAC. */
  private readonly formats = new BrowserFormats();
  private recordedGeneration = -1;
  /** Seconds the current song has stood still, and the tries since it last moved. */
  private frozen = { entryId: null as string | null, time: -1, seconds: 0, tries: 0 };
  private frozenTimer: ReturnType<typeof setInterval> | undefined;
  private settling: ReturnType<typeof setTimeout> | undefined;
  private silence: HTMLAudioElement | undefined;
  private silenceRest: ReturnType<typeof setTimeout> | undefined;
  /** Paused with the screen off, and kept awake for the lock screen's Play. */
  private awake = false;
  private lastSessionEmit = 0;
  private readonly listeners = new Map<PlaybackEventName, Set<(payload: unknown) => void>>();
  private signed = new Map<string, SignedStream & { expiresAt: number }>();
  private current: Slot;
  private standby: Slot;
  private disposed = false;
  private readonly fetchImpl: typeof fetch;
  private readonly now: () => number;

  constructor(private readonly deps: WebPlaybackDeps) {
    this.fetchImpl = deps.fetch ?? ((...args) => fetch(...args));
    this.now = deps.now ?? (() => Date.now());
    this.current = this.makeSlot();
    this.standby = this.makeSlot();
    this.installMediaSession();
    activeBackend = this;
  }

  /** The element that is playing now (the output delay measurement taps it on a user click). */
  beatKey(entryId: string) {
    return this.current.entryId === entryId ? this.current.info?.beatKey : undefined;
  }

  /** A new ticket for the playing song, whose old one was refused. The audio keeps its link. */
  async refreshBeatKey(refused: string): Promise<string | null> {
    const slot = this.current, claim = slot.claim, track = this.queue[this.index];
    if (!claim || !track || slot.info?.beatKey !== refused || this.now() - slot.beatsAskedAt < BEAT_REFRESH_INTERVAL_MS) return null;
    slot.beatsAskedAt = this.now();
    this.signed.delete(track.id);
    const beatKey = (await this.urlsFor(track, claim.abort.signal).catch(() => null))?.info?.beatKey;
    if (!this.owns(claim) || !slot.info || !beatKey) return null;
    slot.info = { ...slot.info, beatKey };
    this.publish(false);
    return beatKey;
  }

  beatSender() { return this.deps.streamBeats; }

  /** Set while beats are watched: a seek is a reason to ask for them again. */
  onSeek: (() => void) | null = null;

  currentAudioElement(): HTMLAudioElement | null {
    return this.current.entryId ? this.current.audio : null;
  }

  // ------------------------------------------------------------ interface

  on(event: PlaybackEventName, handler: (payload: unknown) => void): () => void {
    let set = this.listeners.get(event);
    if (!set) this.listeners.set(event, (set = new Set()));
    set.add(handler);
    return () => set!.delete(handler);
  }

  /** Only an unverified upload has a candidate here, so that it is marked and can be refused. */
  private unverifiedCandidate(entryId: string | null): Candidate | null {
    const chosen = this.current.entryId === entryId ? this.current.info?.unverified : undefined;
    return chosen ? { id: chosen.id, provider: chosen.provider, title: chosen.title, uploader: chosen.uploader ?? undefined, url: chosen.url, formats: [],
      permission: "unknown", confidence: "review", score: 0, reasons: [], official: false, sourceMetadata: chosen.sourceMetadata } : null;
  }

  /** The source of this song changed: its saved link describes the old one. */
  forgetSource(trackId: string) {
    this.signed.delete(trackId);
  }

  snapshot(): NativePlaybackSnapshot {
    const track = this.queue[this.index] ?? null;
    const entryId = this.entryIds[this.index] ?? null;
    return {
      handoffId: null,
      failure: null,
      engine: "native",
      revision: this.revision,
      naturalQueueEnd: this.naturalQueueEnd,
      pauseAfterEntryId: this.pauseAfterEntryId,
      ...(this.shuffle ? {
        pauseAfterUpcomingEntryIds: this.entryIds.filter((_, index) => this.pauseAfterUpcoming(index)),
      } : {}),
      diagnostics: {},
      generation: this.generation,
      seekSerial: this.seekSerial,
      status: this.status,
      trackId: track?.id ?? null,
      entryId,
      transition: null,
      track,
      radioNowPlaying: this.radioNowPlaying,
      candidate: this.unverifiedCandidate(entryId),
      queue: [...this.queue],
      queueRevision: this.queueRevision,
      queueEntryIds: [...this.entryIds],
      queueUserQueuedEntryIds: this.entryIds.filter((id) => this.userQueued.has(id)),
      queueContextName: this.contextName,
      queueSource: entryId && this.sources.has(entryId) ? { playlistId: this.sources.get(entryId)!, occurrenceId: "" } : null,
      queueUndo: null,
      currentIndex: Math.max(0, this.index),
      paused: this.paused,
      fading: this.fadingOut,
      canFade: this.canFade(),
      position: this.position(),
      duration: this.duration(),
      volume: this.volume,
      canSeek: true,
      canVolume: true,
      shuffle: this.shuffle,
      repeat: this.repeat,
      playerMessage: this.message,
      quality: { ...(this.current.entryId === entryId && this.current.info?.analysisSourceId && /^[a-f0-9]{64}$/.test(this.current.info.analysisSourceId)
        ? { analysisSourceId: this.current.info.analysisSourceId, provider: track?.provider } : {}),
        mimeType: this.current.info?.mimeType ?? undefined, codec: this.current.entryId === entryId ? servedCodec(this.current.info?.mimeType) : undefined, sourceKind: "stream" },
      chapter: null,
    };
  }

  /** Read-only view of the active audio element, for browser qualification runs. */
  diagnostics(): { src: string; paused: boolean; currentTime: number; readyState: number; duration: number; volume: number; standbySrc: string; mediaTitle: string | null } {
    const audio = this.current.audio;
    return {
      src: audio.src,
      paused: audio.paused,
      currentTime: audio.currentTime,
      readyState: audio.readyState,
      duration: audio.duration,
      volume: audio.volume,
      standbySrc: this.standby.audio.src,
      mediaTitle: (this.mediaSession()?.metadata as MediaMetadata | null)?.title ?? null,
    };
  }

  exportSession(): ClientSession {
    // A station tuned without saving it is never saved, handed over or restored.
    const queue = this.queue.filter(track => !isTemporaryStation(track));
    const current = this.queue[this.index];
    const playingTemporary = isTemporaryStation(current);
    return {
      queue,
      index: playingTemporary ? 0 : Math.max(0, current ? queue.indexOf(current) : this.index),
      position: playingTemporary ? 0 : this.position(),
      repeat: this.repeat,
      shuffle: this.shuffle,
      volume: this.volume,
      contextName: this.contextName,
    };
  }

  /** Take over a session from another device (or a saved one), optionally playing it. */
  async adopt(session: ClientSession, play: boolean): Promise<void> {
    if (!play) this.stopSilence();
    const queue = Array.isArray(session.queue) ? session.queue : [];
    this.queue = queue;
    this.pauseAfterEntryId = null;
    this.entryIds = queue.map(randomUuid);
    this.userQueued.clear();
    this.index = queue.length ? Math.min(Math.max(0, session.index), queue.length - 1) : -1;
    this.repeat = session.repeat === "all" || session.repeat === "one" ? session.repeat : "off";
    this.shuffle = Boolean(session.shuffle);
    this.volume = clampVolume(session.volume ?? this.volume);
    this.contextName = session.contextName ?? null;
    this.resetOrder();
    this.queueRevision++;
    if (this.index < 0) {
      this.stopAudio();
      this.status = "idle";
      this.paused = true;
      this.publish();
      return;
    }
    await this.load(this.index, { position: Math.max(0, session.position ?? 0), autoplay: play });
  }

  async command(command: NativeCommand): Promise<NativePlaybackSnapshot | void> {
    // Asking for something to play starts a new count of failures.
    if (["play", "next", "previous", "select", "resume"].includes(command.action)) this.consecutiveFailures = 0;
    switch (command.action) {
      case "play": {
        const tracks = command.tracks ?? [];
        if (!tracks.length) return;
        this.queue = [...tracks];
        this.pauseAfterEntryId = null;
        this.entryIds = tracks.map(randomUuid);
        this.userQueued.clear();
        this.contextName = command.contextName ?? null;
        const source = command.queueSource;
        this.sources = new Map(source?.positions.length === tracks.length
          ? this.entryIds.flatMap((id, at) => source.positions[at] === null ? [] : [[id, source.playlistId] as const]) : []);
        this.queueRevision++;
        this.resetOrder();
        const index = Math.min(Math.max(0, command.index ?? 0), tracks.length - 1);
        await this.load(index, { position: command.position ?? 0, autoplay: true });
        return;
      }
      case "queue":
        return this.queueTracks(command);
      case "restore_queue":
        return;
      case "next":
        await this.advance(true);
        return;
      case "previous":
        await this.previous();
        return;
      case "select":
        if (command.retryOtherYoutubeSource) {
          const track = this.queue[this.index];
          const provenance = track?.provenance as Record<string, unknown> | undefined;
          if (command.index !== this.index || this.status !== "failed" || !track ||
              command.expectedQueueRevision !== this.queueRevision || !command.expectedEntryId ||
              command.expectedEntryId !== this.entryIds[this.index] ||
              !exactYouTubeMusicTrack(track) || provenance?.userSelectedSource !== true) {
            throw new Error("The failed YouTube queue entry changed before retry");
          }
          // A browser can request a fresh signed stream for the track ID,
          // but it cannot change the server's selected source via local metadata.
          this.signed.delete(track.id);
          if (this.standby.entryId === command.expectedEntryId) this.release(this.standby);
        }
        if (command.index >= 0 && command.index < this.queue.length) {
          if (!this.shuffle && this.pauseAfterEntryId && command.index > this.index) {
            const marked = this.entryIds.indexOf(this.pauseAfterEntryId);
            if (marked >= this.index && marked < command.index) this.pauseAfterEntryId = null;
          }
          await this.load(command.index, { position: 0, autoplay: true, remember: true });
        }
        return;
      case "remove":
        return this.removeEntries([command.index]);
      case "remove_many":
        return this.removeEntries(command.indices);
      case "reorder":
        return this.reorder(command.from, command.to, command.expectedQueueRevision);
      case "sort_upcoming":
        return this.sortUpcoming(command.field, command.direction);
      case "pause_after":
        if ("expectedEntryId" in command && (typeof command.expectedEntryId !== "string" ||
            command.expectedEntryId !== this.entryIds[this.index] || command.expectedEntryId !== command.entryId)) {
          throw new Error("The current queue entry changed");
        }
        this.setPauseAfter(command.entryId);
        return this.snapshot();
      case "pause":
        if (command.fade && !this.paused && !this.fadingOut && this.canFade()) this.fadeOut(command.fadeSeconds ?? 3);
        else this.pause();
        return;
      case "resume":
        if (this.fadingOut) {
          this.callOffFade();
          this.publish(false);
          return;
        }
        await this.resume();
        return;
      case "stop":
        this.stop();
        return;
      case "seek":
        this.endFade();
        await this.seek(command.position);
        return;
      case "volume":
        this.volume = clampVolume(command.volume);
        this.applyVolume();
        this.publish(false);
        return;
      case "shuffle":
        this.shuffle = command.enabled;
        this.resetOrder();
        this.planNext();
        this.publish(false);
        return;
      case "repeat":
        this.repeat = command.mode === "all" || command.mode === "one" ? command.mode : "off";
        this.planNext();
        this.publish(false);
        return;
      case "restore": {
        this.queue = [...command.tracks];
        this.pauseAfterEntryId = null;
        this.entryIds = command.tracks.map(randomUuid);
        this.userQueued.clear();
        this.queueRevision++;
        this.volume = clampVolume(command.volume);
        this.shuffle = command.shuffle;
        this.repeat = command.repeat === "all" || command.repeat === "one" ? command.repeat : "off";
        this.resetOrder();
        if (!this.queue.length) {
          this.index = -1;
          this.stopAudio();
          this.status = "idle";
          this.paused = true;
          this.publish();
          return;
        }
        await this.load(Math.min(Math.max(0, command.index), this.queue.length - 1), { position: command.position, autoplay: false });
        return;
      }
    }
  }

  dispose(): void {
    clearInterval(this.frozenTimer);
    clearTimeout(this.settling);
    this.disposed = true;
    this.stopRadioPoll?.();
    this.stopAudio();
    this.stopSilence();
    if (this.silence?.src.startsWith("blob:")) URL.revokeObjectURL(this.silence.src);
    this.listeners.clear();
    const session = this.mediaSession();
    if (session) {
      for (const action of ["play", "pause", "nexttrack", "previoustrack", "seekto", "seekbackward", "seekforward", "stop"] as const) {
        try { session.setActionHandler(action, null); } catch { /* unsupported action */ }
      }
      session.metadata = null;
    }
  }

  // ------------------------------------------------------------ state helpers

  private position(): number {
    if (this.current.startAt !== null) return this.current.startAt;
    const audio = this.current.audio;
    const raw = this.current.entryId && Number.isFinite(audio.currentTime) ? this.current.offset + audio.currentTime : this.lastPosition;
    return Math.max(0, raw);
  }

  private duration(): number {
    const track = this.queue[this.index];
    const known = this.current.info?.duration ?? track?.durationSeconds ?? 0;
    const element = this.current.audio.duration;
    if (this.current.info?.transcoded || !Number.isFinite(element)) return Number.isFinite(known) ? known || 0 : 0;
    return element > 0 ? element : known || 0;
  }

  private emit(event: PlaybackEventName, payload: unknown): void {
    for (const handler of [...(this.listeners.get(event) ?? [])]) handler(payload);
  }

  private radioNowPlaying: NativePlaybackSnapshot["radioNowPlaying"] = null;
  private stopRadioPoll?: () => void;
  private radioGeneration = -1;

  // Browser audio has no native radio events. Publish metadata separately from
  // the queue so a saved session never restores yesterday's song.
  private followRadio(): void {
    const station = this.queue[this.index];
    const details = this.deps.stationDetails;
    const active = details && station && isStationPlaybackTrack(station) &&
      !(station.provenance as { temporaryRadio?: boolean } | null)?.temporaryRadio &&
      !this.disposed && !this.paused && this.status === "playing";
    if (active && this.radioGeneration === this.generation) return;
    this.stopRadioPoll?.();
    this.stopRadioPoll = undefined;
    this.radioGeneration = -1;
    this.radioNowPlaying = null;
    if (!active) return;

    this.radioGeneration = this.generation;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    this.stopRadioPoll = () => { stopped = true; clearTimeout(timer); };
    const stationId = (station.provenance as {stationId?: string} | null)?.stationId || station.providerId;
    const poll = async () => {
      const result = await details(stationId).catch(() => null);
      const metadata = result?.nowPlaying;
      if (stopped) return;
      const song = metadata?.stationId === stationId && metadata.artist?.trim() && metadata.title?.trim()
        ? { id: result?.songId, artist: metadata.artist, title: metadata.title, stationName: station.title, metadata }
        : null;
      timer = setTimeout(poll, 15_000);
      if (JSON.stringify(song) !== JSON.stringify(this.radioNowPlaying)) {
        this.radioNowPlaying = song;
        this.publish(false);
      }
    };
    void poll();
  }

  /** Publish a state change; `queueChanged` is implied by `queueRevision` bumps. */
  private publish(sessionChange = true): void {
    this.followRadio();
    if (this.paused) this.restSilence();
    this.revision++;
    this.emit("native-playback-state", this.snapshot());
    this.updateMediaSession();
    if (sessionChange) this.notifySession(true);
  }

  private emitPosition(): void {
    this.lastPosition = this.position();
    this.emit("native-playback-position", {
      generation: this.generation,
      revision: this.revision,
      position: this.lastPosition,
      duration: this.duration() || undefined,
    });
    this.notifySession(false);
  }

  private notifySession(force: boolean): void {
    if (!this.deps.onSessionChange || this.queue.every(isTemporaryStation)) return;
    const now = this.now();
    if (!force && (this.paused || now - this.lastSessionEmit < SESSION_POSITION_INTERVAL_MS)) return;
    this.lastSessionEmit = now;
    this.deps.onSessionChange(this.exportSession(), this.entryIds[this.index]);
  }

  private resetOrder(): void {
    this.played.clear();
    this.history = [];
    this.plannedNext = null;
    const entry = this.entryIds[this.index];
    if (entry) this.played.add(entry);
  }

  // ------------------------------------------------------------ ordering

  private pauseAfterCurrent(): boolean {
    return this.pauseAfterEntryId !== null && this.pauseAfterEntryId === this.entryIds[this.index];
  }

  private clearCurrentPauseAfter(): boolean {
    if (!this.pauseAfterCurrent()) return false;
    this.pauseAfterEntryId = null;
    return true;
  }

  private pauseAfterUpcoming(index: number): boolean {
    if (this.shuffle) {
      return index !== this.index && (this.repeat === "all" || !this.played.has(this.entryIds[index]));
    }
    return index > this.index;
  }

  private setPauseAfter(entryId: string | null): void {
    if (entryId !== null) {
      const index = this.entryIds.indexOf(entryId);
      if (!entryId || index < 0 || (index !== this.index && !this.pauseAfterUpcoming(index)) || isStationPlaybackTrack(this.queue[index]) ||
          (index === this.index && ["ended", "failed"].includes(this.status))) {
        throw new Error("Choose a playable queue entry");
      }
    }
    const wasCurrent = this.pauseAfterCurrent();
    this.pauseAfterEntryId = entryId;
    // A background browser can start a prepared element on its own. Keep
    // the shuffle plan, but withdraw the stream and any pending signature.
    if (this.pauseAfterCurrent()) this.release(this.standby);
    else if (wasCurrent && !this.paused) void this.preloadNext();
    this.publish(false);
  }

  private chooseNext(ignoreRepeatOne = false): number | null {
    const length = this.queue.length;
    if (!length) return null;
    if (!ignoreRepeatOne && this.repeat === "one") return this.index;
    if (this.shuffle) {
      const candidates = this.entryIds.map((id, i) => ({ id, i })).filter(({ id }) => !this.played.has(id));
      // Keep the entry that was already preloaded so the handover plays what was prepared.
      const planned = this.plannedNext ? this.entryIds.indexOf(this.plannedNext) : -1;
      // A repeat-one plan may still name the old entry after a marked
      // boundary. Only repeat-all can reuse a played entry on a new lap.
      if (planned >= 0 && planned !== this.index &&
          (!this.played.has(this.entryIds[planned]) || (!candidates.length && this.repeat === "all"))) return planned;
      if (candidates.length) return candidates[Math.floor(Math.random() * candidates.length)].i;
      if (this.repeat === "all") {
        const others = this.entryIds.map((_, i) => i).filter((i) => i !== this.index);
        return others.length ? others[Math.floor(Math.random() * others.length)] : this.index;
      }
      return null;
    }
    if (this.index + 1 < length) return this.index + 1;
    return this.repeat === "all" ? 0 : null;
  }

  private planNext(): void {
    const next = this.chooseNext();
    this.plannedNext = next === null ? null : (this.entryIds[next] ?? null);
    void this.preloadNext();
  }

  // ------------------------------------------------------------ queue edits

  private queueTracks(command: Extract<NativeCommand, { action: "queue" }>): void {
    const added = command.tracks ?? [];
    if (!added.length) return;
    const ids = added.map(randomUuid);
    const userQueued = command.origin === "userQueued" || command.mode === "next";
    if (command.mode === "append") {
      this.queue.push(...added);
      this.entryIds.push(...ids);
    } else if (command.mode === "next") {
      const at = this.index + 1;
      this.queue.splice(at, 0, ...added);
      this.entryIds.splice(at, 0, ...ids);
    } else {
      const keep = command.preserveCurrent && this.index >= 0 ? this.index : -1;
      const current = keep >= 0 ? { track: this.queue[keep], id: this.entryIds[keep] } : null;
      this.queue = current ? [current.track, ...added] : [...added];
      this.entryIds = current ? [current.id, ...ids] : [...ids];
      if (this.pauseAfterEntryId !== current?.id) this.pauseAfterEntryId = null;
      this.userQueued = new Set([...this.userQueued].filter((id) => id === current?.id));
      this.index = current ? 0 : this.index;
      this.contextName = command.contextName ?? this.contextName;
      if (!current) {
        this.queueRevision++;
        this.resetOrder();
        void this.load(0, { position: 0, autoplay: true });
        return;
      }
    }
    if (userQueued) for (const id of ids) this.userQueued.add(id);
    this.queueRevision++;
    if (this.index < 0) {
      void this.load(0, { position: 0, autoplay: false });
      return;
    }
    this.planNext();
    this.publish();
  }

  /** Discard old grants immediately, including a preload still being signed. */
  async refreshGuestQueue(visible: (ids: string[]) => Promise<Set<string> | null>): Promise<boolean> {
    this.release(this.standby);
    this.signed = new Map();
    const cache = this.signed;
    const ids = new Set(this.queue.map(track => track.id));
    if (!ids.size) return false;
    const allowed = await visible([...ids]);
    if (!allowed || cache !== this.signed || this.disposed) return false;
    const denied = (track: Track) => ids.has(track.id) && !allowed.has(track.id);
    const drop = this.queue.flatMap((track, i) => denied(track) ? [i] : []);
    if (!drop.length) {
      if (!this.paused) this.planNext();
      return false;
    }
    this.release(this.standby);
    this.signed = new Map();
    await this.removeEntries(drop, true);
    return true;
  }

  private async removeEntries(indices: number[], refused = false): Promise<void> {
    const drop = new Set(indices.filter((i) => Number.isInteger(i) && i >= 0 && i < this.queue.length));
    if (!drop.size) return;
    const currentId = this.entryIds[this.index];
    const removedCurrent = drop.has(this.index);
    // The track that follows the removed run takes the current slot.
    let successor: string | null = null;
    if (removedCurrent && !refused) {
      for (let i = this.index + 1; i < this.entryIds.length; i++) if (!drop.has(i)) { successor = this.entryIds[i]; break; }
    }
    // Keep the current occurrence just long enough to choose the next as for a refused stream.
    if (removedCurrent && refused) drop.delete(this.index);
    this.queue = this.queue.filter((_, i) => !drop.has(i));
    this.entryIds = this.entryIds.filter((_, i) => !drop.has(i));
    if (this.pauseAfterEntryId && !this.entryIds.includes(this.pauseAfterEntryId)) this.pauseAfterEntryId = null;
    this.queueRevision++;
    if (removedCurrent && refused) {
      this.index = this.entryIds.indexOf(currentId);
      this.stopAudio();
      this.lastPosition = 0;
      return this.onFailure("The host has not allowed you to play this song.", true);
    }
    if (removedCurrent) {
      const at = successor ? this.entryIds.indexOf(successor) : -1;
      if (at >= 0) {
        this.index = at;
        await this.load(at, { position: 0, autoplay: !this.paused });
      } else {
        this.index = this.queue.length ? this.queue.length - 1 : -1;
        this.stopAudio();
        this.status = this.queue.length ? "ended" : "idle";
        this.paused = true;
        this.naturalQueueEnd = this.queue.length > 0;
        this.publish();
      }
      return;
    }
    this.index = this.entryIds.indexOf(currentId);
    this.planNext();
    this.publish();
  }

  /**
   * Like the desktop engine, a reorder acknowledges with the new snapshot so the queue panel can chain
   * multi-step moves on `queueRevision`; a stale expected revision is refused.
   */
  /** Sorts only the entries after the current one; the current entry and everything before it keep their places and entry ids. */
  private sortUpcoming(field: TrackSortField, direction: SortDirection): NativePlaybackSnapshot | void {
    const start = this.index + 1;
    if (start < 0 || this.queue.length - start < 2) return;
    const keyed = this.queue.slice(start).map((track, offset) => ({ ...track, __entry: offset }));
    const order = sortTracks(keyed, field, direction).map(item => item.__entry);
    if (order.every((value, at) => value === at)) return;
    const tracks = this.queue.slice(start), ids = this.entryIds.slice(start);
    this.queue.splice(start, tracks.length, ...order.map(at => tracks[at]!));
    this.entryIds.splice(start, ids.length, ...order.map(at => ids[at]!));
    this.queueRevision++;
    this.planNext();
    this.publish();
    return this.snapshot();
  }
  private reorder(from: number, to: number, expectedQueueRevision?: number): NativePlaybackSnapshot | void {
    const length = this.queue.length;
    if (expectedQueueRevision !== undefined && expectedQueueRevision !== this.queueRevision) throw new Error("Queue revision changed");
    if (![from, to].every((i) => Number.isInteger(i) && i >= 0 && i < length) || from === to) return;
    const currentId = this.entryIds[this.index];
    const [track] = this.queue.splice(from, 1);
    const [id] = this.entryIds.splice(from, 1);
    this.queue.splice(to, 0, track);
    this.entryIds.splice(to, 0, id);
    this.index = this.entryIds.indexOf(currentId);
    this.queueRevision++;
    this.planNext();
    this.publish();
    return this.snapshot();
  }

  // ------------------------------------------------------------ transport

  private makeSlot(): Slot {
    const slot: Slot = Object.assign(new BrowserAudio(this.deps.createAudio, {
      timeupdate: () => { if (slot === this.current && slot.entryId) this.onTimeUpdate(); },
      ended: () => { if (slot === this.current && slot.entryId) void this.onEnded(); },
      waiting: () => { if (slot === this.current && slot.entryId && !this.paused) this.setStatus("buffering"); },
      playing: () => {
        // iOS itself starts the prepared song when the current one hangs: another song than the one shown.
        if (slot !== this.current && slot.entryId && !slot.audio.paused) { void this.startedBySystem(slot); return; }
        if (slot !== this.current || !slot.entryId || slot.audio.paused) return;
        this.consecutiveFailures = 0;
        this.renewedEntry = null;
        this.paused = false;
        this.setStatus("playing");
        if (this.busyRetries) { this.busyRetries = 0; this.planNext(); }
      },
      error: () => {
        if (!slot.entryId) return;
        // A failed preload is dropped, so the handover loads it afresh.
        if (slot !== this.current) this.release(slot);
        else void this.onAudioError(slot);
      },
    }), { claim: null, entryId: null, baseUrl: "", expiresAt: 0, info: null, beatsAskedAt: -Infinity });
    return slot;
  }

  private setStatus(status: NativePlaybackSnapshot["status"]): void {
    if (this.status === status) return;
    this.status = status;
    this.publish(false);
  }

  /** Hand the slot to `entryId`, ending whatever used it before. */
  private claim(slot: Slot, entryId: string): Claim {
    this.release(slot);
    slot.entryId = entryId;
    return (slot.claim = { slot, entryId, abort: new AbortController() });
  }

  private owns(claim: Claim | null): claim is Claim {
    return !this.disposed && claim !== null && claim.slot.claim === claim;
  }

  /** Still being signed or probed: the element has nothing to play yet. */
  private preparing(slot: Slot): boolean {
    return slot.claim !== null && !slot.audio.src;
  }

  private linkExpired(slot: Slot): boolean {
    return slot.claim !== null && Boolean(slot.audio.src) && slot.expiresAt - LINK_EXPIRY_MARGIN_MS <= this.now();
  }

  private release(slot: Slot): void {
    slot.claim?.abort.abort();
    slot.claim = null;
    slot.entryId = null;
    slot.info = null;
    slot.baseUrl = "";
    slot.expiresAt = 0;
    slot.beatsAskedAt = -Infinity;
    slot.reset();
  }

  /** End playback and everything still loading for it. */
  private stopAudio(): void {
    this.generation++;
    this.release(this.current);
    this.release(this.standby);
  }

  /**
   * `work` with a signal that aborts when `ended` does or after `limit`, and settling then even if the
   * work ignores it. A time-out reads as a busy host: the player stays on the song and can ask again.
   */
  private bounded<T>(ended: AbortSignal, limit: number, work: (signal: AbortSignal) => Promise<T>): Promise<T> {
    if (ended.aborted) return Promise.reject(new DOMException("The request was dropped.", "AbortError"));
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let cancel = () => {};
    const stopped = new Promise<never>((_, reject) => {
      const stop = (reason: unknown) => { reject(reason); abort.abort(); };
      timer = setTimeout(() => stop(new StreamRefusal(503)), limit);
      cancel = () => stop(new DOMException("The request was dropped.", "AbortError"));
      ended.addEventListener("abort", cancel);
    });
    return Promise.race([work(abort.signal), stopped]).finally(() => {
      clearTimeout(timer);
      ended.removeEventListener("abort", cancel);
    });
  }

  private async urlsFor(track: Track, ended: AbortSignal, preload = false): Promise<SignedStream & { expiresAt: number }> {
    const cache = this.signed;
    const cached = cache.get(track.id);
    if (cached && cached.expiresAt - this.now() > SIGN_REFRESH_MARGIN_MS) return cached;
    const format = this.formatFor(track.id);
    // The link's life starts when the server signs it, which is before its probe: count from the request.
    const asked = this.now();
    const sign = () => this.bounded(ended, SIGN_TIMEOUT_MS, async (signal) => {
      // A browser restart can interrupt registration after the queue has already been saved.
      if (this.deps.ensureVideoListing && (track.provenance as { wholeVideo?: boolean } | null)?.wholeVideo === true
          && track.id === `youtube:${track.providerId}` && /^[A-Za-z0-9_-]{11}$/.test(track.providerId)
          && track.sourceUrl === `https://www.youtube.com/watch?v=${track.providerId}`) {
        if (!await this.deps.ensureVideoListing(track, signal)) throw new StreamRefusal(404);
        signal.throwIfAborted();
      }
      return this.deps.signStream(track.id, { probe: true, ...(format ? { format } : {}), ...(preload ? { preload } : {}) }, signal);
    });
    const fresh = await sign().catch(async (error: { status?: number }) => {
      // Not for a song that may never play: the search is spent when it is wanted.
      if (error?.status !== 403 || preload || !this.deps.relist
          || !await this.bounded(ended, SIGN_TIMEOUT_MS, (signal) => this.deps.relist!(track, signal))) throw error;
      return sign();
    });
    const entry = { ...fresh, expiresAt: asked + fresh.expiresInSeconds * 1000 };
    if (cache !== this.signed || fresh.probeError) return entry; // a refusal is not cached: the next attempt asks again
    this.signed.delete(track.id);
    this.signed.set(track.id, entry);
    // Bounded: drop expired entries, then the oldest beyond the cap (Map keeps insertion order).
    const now = this.now();
    for (const [id, value] of this.signed) if (value.expiresAt <= now) this.signed.delete(id);
    while (this.signed.size > SIGNED_CACHE_LIMIT) {
      const oldest = this.signed.keys().next().value as string;
      this.signed.delete(oldest);
    }
    return entry;
  }

  private formatFor(trackId: string): "safari" | "safari-opus" | undefined {
    return this.formats.forTrack(trackId, this.deps.preferAac, this.deps.nativeOpus);
  }

  private async probe(base: string, format: string | undefined, ended: AbortSignal): Promise<StreamInfo> {
    const response = await this.bounded(ended, PROBE_TIMEOUT_MS, (signal) =>
      this.fetchImpl(streamUrl(base, 0, format), { method: "HEAD", signal }));
    if (!response.ok) throw new StreamRefusal(response.status, response.headers.get("x-burrata-error"));
    const duration = Number(response.headers.get("x-burrata-duration"));
    return {
      analysisSourceId: response.headers.get("x-burrata-analysis-id") ?? undefined,
      transcoded: (response.headers.get("accept-ranges") ?? "").toLowerCase() === "none",
      duration: Number.isFinite(duration) && duration > 0 ? duration : null,
      mimeType: response.headers.get("content-type"),
    };
  }

  /** Resolve the claimed slot: signed URL, then a HEAD for range support and duration. False when the claim ended. */
  private async prepare(claim: Claim, track: Track, preload: boolean): Promise<boolean> {
    const { slot } = claim;
    slot.format = this.formatFor(track.id);
    let urls = await this.urlsFor(track, claim.abort.signal, preload);
    for (let tries = 0; this.owns(claim) && urls.probeError?.status === 503 && !spotifyPlaybackMessage(urls.probeError.code)
      && tries < ((urls.probeError.code === LOOKUP_TIMEOUT || urls.probeError.code === "AI_MATCHING_UNAVAILABLE") ? LOOKUP_RETRIES : BUSY_RETRIES); tries++) {
      await new Promise((resolve) => setTimeout(resolve, BUSY_RETRY_MS));
      if (!this.owns(claim)) return false;
      urls = await this.urlsFor(track, claim.abort.signal, preload);
    }
    if (!this.owns(claim)) return false;
    if (urls.probeError) throw new StreamRefusal(urls.probeError.status, urls.probeError.code);
    const info = urls.info
      ? { beatKey: urls.info.beatKey, analysisSourceId: urls.info.analysisSourceId, unverified: urls.info.unverified, transcoded: urls.info.transcoded, duration: urls.info.duration, mimeType: urls.info.mimeType }
      : await this.probe(urls.url, slot.format, claim.abort.signal);
    if (!this.owns(claim)) return false;
    slot.baseUrl = urls.url;
    slot.expiresAt = urls.expiresAt;
    slot.info = info;
    return true;
  }

  private async preloadNext(): Promise<void> {
    // A preload would compete for the conversion the current track is waiting for.
    if (this.disposed || this.busyRetries || this.settling || this.pauseAfterCurrent()) return;
    const planned = this.plannedNext;
    if (!planned || planned === this.entryIds[this.index]) return;
    if (this.standby.entryId === planned && !this.linkExpired(this.standby)) return;
    const index = this.entryIds.indexOf(planned);
    if (index < 0) return;
    const slot = this.standby;
    const claim = this.claim(slot, planned);
    try {
      if (!(await this.prepare(claim, this.queue[index], true))) return;
      // A station is live: opened early it would only hold a conversion on the server.
      if (isStationPlaybackTrack(this.queue[index])) { this.release(slot); return; }
      slot.loadStream(slot.baseUrl, 0, slot.info);
      slot.audio.load();
    } catch {
      // Preload is best effort: the handover loads it again and reports then.
      if (this.owns(claim)) this.release(slot);
    }
  }

  private async load(index: number, options: { position: number; autoplay: boolean; remember?: boolean; renew?: boolean }): Promise<void> {
    if (index < 0 || index >= this.queue.length) return;
    this.endFade();
    if (index !== this.index) this.clearCurrentPauseAfter();
    if (options.remember && this.index >= 0 && this.index !== index) this.history.push(this.entryIds[this.index]);
    this.index = index;
    const entryId = this.entryIds[index];
    const track = this.queue[index];
    if (this.pauseAfterCurrent() && this.standby.entryId !== entryId) this.release(this.standby);
    // Live radio has no past to return to.
    const position = isStationPlaybackTrack(track) ? 0 : options.position;
    this.played.add(entryId);
    // A renewed link continues the same play: it is not recorded twice.
    if (options.renew && this.recordedGeneration === this.generation) this.recordedGeneration++;
    this.generation++;
    if (!options.renew) {
      this.seekSerial = 0;
      this.renewedEntry = null;
    }
    this.naturalQueueEnd = false;
    this.message = "";
    this.busyRetries = 0;
    this.lastPosition = position;
    this.paused = !options.autoplay;
    // Loading is only shown (and paused by the play button) when it will lead to sound.
    this.status = this.paused ? "paused" : "resolving";
    // A fresh lookup can spend an AI request. Let resume load paused selections on demand.
    if (this.paused && !options.renew) {
      this.release(this.current);
      this.release(this.standby);
      this.publish();
      return;
    }
    let claim: Claim;
    if (this.standby.entryId === entryId && this.standby.claim && this.standby.audio.src && !this.linkExpired(this.standby) && position <= 0) {
      // The preloaded element becomes current: no gap.
      claim = this.standby.claim;
      [this.current, this.standby] = [this.standby, this.current];
      if (this.standby.audio.ended && typeof document !== "undefined" && document.hidden) this.letSettle(this.standby);
      else this.release(this.standby);
    } else {
      const slot = this.current;
      claim = this.claim(slot, entryId);
      slot.startAt = position;
      if (this.standby.entryId === entryId) this.release(this.standby);
      this.publish();
      try {
        if (!(await this.prepare(claim, track, !options.autoplay))) return;
      } catch (failure) {
        if (!this.owns(claim)) return;
        if ((failure as { status?: number } | null)?.status === 503) {
          this.onHostBusy(slot, (failure as Error).message);
          return;
        }
        this.lastPosition = this.position();
        this.release(slot);
        await this.onFailure(failure instanceof Error ? failure.message : String(failure));
        return;
      }
      if (this.paused && this.leaveStation()) {
        this.publish();
        this.planNext();
        return;
      }
      // Seeking may have moved the start while the track was resolving.
      slot.loadStream(slot.baseUrl, slot.startAt ?? 0, slot.info);
    }
    this.applyVolume();
    // Pause may have been pressed while the track was resolving.
    this.status = this.paused ? "paused" : "buffering";
    this.publish();
    if (!this.paused) await this.play(claim);
    if (this.owns(claim)) this.planNext();
  }

  /** A paused station is let go: its connection would hold a conversion on the server, and Play goes on live. */
  private leaveStation(): boolean {
    if (!isStationPlaybackTrack(this.queue[this.index])) return false;
    this.lastPosition = 0;
    this.release(this.current);
    return true;
  }

  /** Load the current track again at `position` with a new link. */
  private async renew(position: number): Promise<void> {
    const track = this.queue[this.index];
    if (track) this.signed.delete(track.id);
    await this.load(this.index, { position, autoplay: !this.paused, renew: true });
  }

  /** Counts the page's own ticks, not the clock: a page iOS put to sleep has not been standing still. */
  private watchFrozen(): void {
    this.frozenTimer ??= setInterval(() => {
      const { audio, entryId } = this.current;
      const state = this.frozen;
      if (this.disposed || this.paused) {
        clearInterval(this.frozenTimer);
        this.frozenTimer = undefined;
        state.seconds = 0;
        return;
      }
      if (state.entryId !== entryId) Object.assign(state, { entryId, time: -1, seconds: 0, tries: 0 });
      // Without data it is loading, and paused by the system it is not ours to start.
      if (!entryId || !audio.src || audio.paused || audio.seeking || audio.readyState < 3) { state.seconds = 0; return; }
      if (audio.currentTime !== state.time) {
        // A reload starts at the same place: only real progress ends the tries.
        if (state.time >= 0 && audio.currentTime > state.time && audio.currentTime - state.time < 5) state.tries = 0;
        state.time = audio.currentTime;
        state.seconds = 0;
        return;
      }
      const atEnd = audio.currentTime >= audio.duration - 0.5;
      if (++state.seconds < (state.tries >= FROZEN_SECONDS.length ? Infinity : atEnd ? FROZEN_AT_END_SECONDS : FROZEN_SECONDS[state.tries])) return;
      state.seconds = 0;
      state.tries++;
      void this.unfreeze(state.tries);
    }, 1000);
  }

  /** Emptying an element at the moment another one starts can take the sound away from both on iOS. */
  private letSettle(slot: Slot): void {
    slot.claim?.abort.abort();
    slot.claim = null;
    slot.entryId = null;
    clearTimeout(this.settling);
    this.settling = setTimeout(() => { this.settling = undefined; void this.preloadNext(); }, HANDOVER_SETTLE_MS);
  }

  private async startedBySystem(slot: Slot): Promise<void> {
    slot.audio.pause();
    // A pause stays a pause: the user's own Play comes through the media keys.
    if (this.paused) slot.audio.currentTime = 0;
    // That element has the sound now, so the current song goes on there.
    else await this.unfreeze(2);
  }

  private async unfreeze(attempt: number): Promise<void> {
    const slot = this.current;
    if (attempt === 1 && slot.claim) {
      const at = slot.audio.currentTime;
      slot.audio.pause();
      slot.audio.currentTime = at;
      await this.play(slot.claim);
      return;
    }
    // The element itself hangs: the other one goes on at the same place.
    const position = this.position();
    [this.current, this.standby] = [this.standby, this.current];
    this.release(this.standby);
    await this.renew(position);
  }

  private async play(claim: Claim): Promise<void> {
    const { slot } = claim;
    this.watchFrozen();
    audioSessionType("playback");
    this.playSilence();
    try {
      await slot.audio.play();
    } catch (failure) {
      if (!this.owns(claim)) return;
      const reason = playFailure(failure);
      if (reason === "blocked") {
        this.paused = true;
        this.leaveStation();
        this.message = "Press play to start (the browser blocked autoplay).";
        this.setStatus("paused");
        return;
      }
      if (reason === "stream") {
        await this.onAudioError(slot);
      }
    }
  }

  /**
   * `<audio>` hides the HTTP status, so ask again before giving up on a converted stream that never
   * started: a server with no free conversion (503) is worth a short wait, not a skipped track.
   */
  private async onAudioError(slot: Slot): Promise<void> {
    const src = slot.audio.src, claim = slot.claim;
    if (!this.owns(claim)) return;
    const attempt = `${this.generation} ${src}`;
    // The element's error event and the rejected play() report the same failure.
    if (this.recovering === attempt) return;
    this.recovering = attempt;
    const stale = () => !this.owns(claim) || slot.audio.src !== src;
    const renewable = this.renewedEntry !== claim.entryId;
    try {
      if (renewable && this.linkExpired(slot)) {
        this.renewedEntry = claim.entryId;
        await this.renew(this.position());
        return;
      }
      // canPlayType can promise too much: ask once for this song as AAC before counting a failure.
      if (slot.passedOpus(slot.info)) {
        await this.reloadAsAac(slot.audio.currentTime > 0 ? this.position() : this.lastPosition);
        return;
      }
      // Safari's converted files are ranged (not `transcoded`) but can meet a busy server too.
      const converts = slot.info?.transcoded || this.deps.preferAac;
      const asks = converts && !(slot.audio.currentTime > 0);
      // A link that names its source is refused once the song has another one, also in the middle of it.
      const named = renewable && /[?&]src=/.test(src);
      const answer = asks || named ? await this.streamStatus(src, claim.abort.signal) : null;
      const { status, code } = asks && answer ? answer : { status: 0, code: null };
      if (stale()) return;
      const spotifyFailure = spotifyPlaybackMessage(answer?.code);
      if (spotifyFailure) {
        if (answer?.status === 503) this.onHostBusy(slot, spotifyFailure);
        else await this.onFailure(spotifyFailure);
        return;
      }
      if (renewable && (status === 403 || (named && (answer?.status === 409 || answer?.status === 404)))) {
        this.renewedEntry = claim.entryId;
        await this.renew(this.position());
        return;
      }
      const busy = status === 503;
      // A conversion may have come free between the failure and the question, or the server gave no answer: one more try.
      if (busy ? this.busyRetries < BUSY_RETRIES : (status === 200 || status === "timeout") && !this.busyRetries) {
        this.busyRetries++;
        if (!this.paused) this.setStatus("buffering");
        await new Promise((resolve) => setTimeout(resolve, BUSY_RETRY_MS));
        if (stale()) return;
        this.recovering = "";
        slot.audio.src = src;
        if (!this.paused) await this.play(claim);
        return;
      }
      if (!busy) {
        await this.onFailure("The audio could not be played.");
        return;
      }
      this.onHostBusy(slot, new StreamRefusal(503, code).message);
    } finally {
      if (this.recovering === attempt) this.recovering = "";
    }
  }

  /** Every other track would meet the same server: stay here, and ask afresh on the next play. */
  private onHostBusy(slot: Slot, message = HOST_BUSY_TEXT): void {
    this.lastPosition = this.position();
    this.release(slot);
    this.message = worthTryingAgain(message) || message.endsWith(aiUnavailable) ? message : HOST_BUSY_TEXT;
    this.paused = true;
    this.clearCurrentPauseAfter();
    this.status = "failed";
    this.publish();
  }

  /** The HTTP status of a stream, 0 when it cannot be reached; `ended` cancels the question. */
  private async streamStatus(url: string, ended: AbortSignal): Promise<{ status: number | "timeout"; code: string | null }> {
    const abort = new AbortController();
    const cancel = () => abort.abort();
    let late = false;
    const timer = setTimeout(() => { late = true; cancel(); }, STATUS_TIMEOUT_MS);
    ended.addEventListener("abort", cancel);
    try {
      const response = await this.fetchImpl(url, { signal: abort.signal });
      return { status: response.status, code: response.headers.get("x-burrata-error") };
    } catch {
      return { status: late ? "timeout" : 0, code: null };
    } finally {
      clearTimeout(timer);
      ended.removeEventListener("abort", cancel);
      cancel(); // only the status matters
    }
  }

  private async onFailure(message: string, removeCurrent = false): Promise<void> {
    // A paused player stays where it is; only one that is meant to play skips on.
    const playing = !this.paused;
    this.message = message;
    this.paused = true;
    this.clearCurrentPauseAfter();
    this.status = "failed";
    this.consecutiveFailures++;
    // Like the native engine, skip a bad track unless everything is failing.
    const limit = Math.min(MAX_CONSECUTIVE_FAILURES, Math.max(1, this.queue.length));
    const next = playing && this.consecutiveFailures < limit && !this.disposed ? this.chooseNext() : null;
    const nextId = next !== null && next !== this.index ? this.entryIds[next] : null;
    if (removeCurrent) {
      this.queue.splice(this.index, 1);
      this.entryIds.splice(this.index, 1);
      this.index = Math.min(this.index, this.queue.length - 1);
      if (this.index < 0) this.status = "idle";
    }
    this.publish();
    if (nextId) await this.load(this.entryIds.indexOf(nextId), { position: 0, autoplay: true });
  }

  private onTimeUpdate(): void {
    if (this.status === "buffering" && !this.current.audio.paused) {
      this.paused = false;
      this.setStatus("playing");
    }
    this.emitPosition();
    const track = this.queue[this.index];
    if (track && this.recordedGeneration !== this.generation && this.position() >= PLAYED_AFTER_SECONDS) {
      this.recordedGeneration = this.generation;
      this.deps.onPlayed?.(track);
    }
    this.updatePositionState();
  }

  private async onEnded(): Promise<void> {
    // Safari can take a decoding fault in the middle of an Opus file for its end.
    const slot = this.current;
    // A queued DOM event may belong to a URL that the same element
    // has since dropped, sought away from or replaced.
    if (this.paused || slot.audio.ended === false || slot.entryId !== this.entryIds[this.index]) return;
    if (slot.endedEarly(slot.info)) {
      await this.reloadAsAac(this.position(), !this.fadingOut);
      return;
    }
    // A pause still fading counts too: the next song waits at its start.
    if (this.pauseAfterCurrent() || this.fadingOut) {
      if (this.pauseAfterCurrent()) this.pauseAfterEntryId = null;
      // Skip repeat-one once. At the end of a non-looping queue, leave
      // this entry selected for replay without starting radio continuation.
      const next = this.chooseNext(true) ?? this.index;
      await this.load(next, { position: 0, autoplay: false, remember: true });
      return;
    }
    await this.advance(false);
  }

  private async reloadAsAac(position: number, autoplay = !this.paused): Promise<void> {
    const track = this.queue[this.index];
    if (!track) return;
    this.formats.retryAsAac(track.id);
    this.signed.delete(track.id);
    // The same play goes on: it is not recorded twice.
    if (this.recordedGeneration === this.generation) this.recordedGeneration++;
    await this.load(this.index, { position, autoplay });
  }

  private async advance(userInitiated: boolean): Promise<void> {
    if (!this.queue.length) return;
    const clearedMarker = userInitiated && this.clearCurrentPauseAfter();
    let next = this.chooseNext();
    // A user pressing Next on repeat-one still moves on.
    if (userInitiated && this.repeat === "one") {
      const saved = this.repeat;
      this.repeat = "off";
      next = this.chooseNext();
      this.repeat = saved;
      if (next === null) next = this.queue.length > 1 ? (this.index + 1) % this.queue.length : null;
    }
    if (next === null) {
      if (userInitiated) {
        if (clearedMarker) this.publish(false);
        return;
      }
      this.pauseAfterEntryId = null;
      this.paused = true;
      this.naturalQueueEnd = true;
      this.status = "ended";
      this.lastPosition = this.duration();
      this.publish();
      return;
    }
    if (next === this.index) {
      // Decided before waiting: a pause pressed meanwhile stays a pause.
      // The browser itself pauses an element that reached its end.
      const start = this.paused || this.current.audio.paused;
      const seeking = this.seek(0);
      if (start) await this.resume();
      await seeking;
      return;
    }
    this.history.push(this.entryIds[this.index]);
    await this.load(next, { position: 0, autoplay: true });
  }

  private async previous(): Promise<void> {
    if (this.index < 0) return;
    const atFirst = !this.history.length && this.index === 0 && this.repeat !== "all";
    if (this.position() <= 3 && !atFirst) {
      const entryId = this.history.pop();
      let target = entryId ? this.entryIds.indexOf(entryId) : -1;
      if (target < 0 && !this.shuffle) target = this.index > 0 ? this.index - 1 : this.repeat === "all" ? this.queue.length - 1 : -1;
      if (target >= 0) {
        if (target === this.index) this.clearCurrentPauseAfter();
        await this.load(target, { position: 0, autoplay: true });
        return;
      }
    }
    if (this.pauseAfterCurrent()) this.setPauseAfter(null);
    await this.seek(0);
  }

  private playSilence(): void {
    if (!this.deps.createSilence) return;
    this.awake = false;
    clearTimeout(this.silenceRest);
    this.silenceRest = undefined;
    this.silence ??= this.deps.createSilence();
    // Refused like the song itself: the next play asks again.
    if (this.silence.paused) void this.silence.play().catch(() => {});
  }

  private stopSilence(): void {
    this.awake = false;
    clearTimeout(this.silenceRest);
    this.silenceRest = undefined;
    this.silence?.pause();
  }

  private restSilence(after = SILENCE_REST_MS): void {
    if (!this.silence || this.silence.paused || this.silenceRest) return;
    this.silenceRest = setTimeout(() => {
      this.silenceRest = undefined;
      if (!this.paused) return;
      this.awake = false;
      this.silence?.pause();
    }, after);
  }

  /** An iPhone ignores the volume of a page's audio. */
  private canFade(): boolean {
    if (this.volumeAdjustable === undefined) {
      const audio = this.current.audio, before = audio.volume;
      audio.volume = 0.5;
      this.volumeAdjustable = audio.volume === 0.5;
      audio.volume = before;
    }
    return this.volumeAdjustable;
  }

  /** Move the sound's volume to `to` times the user's, which stays as it is. */
  private ramp(to: 0 | 1, milliseconds: number, done: () => void): void {
    const audio = this.current.audio;
    const from = this.volume ? Math.sqrt(Math.min(1, audio.volume / this.volume)) : 1;
    const started = Date.now();
    clearInterval(this.fadeTimer);
    this.fadeTimer = setInterval(() => {
      const through = Math.min(1, (Date.now() - started) / milliseconds);
      const level = from + (to - from) * through;
      audio.volume = this.volume * level * level;
      if (through === 1) done();
    }, 40);
  }

  private fadeOut(seconds: number): void {
    this.fadingOut = true;
    this.ramp(0, seconds * 1000, () => this.pause());
    this.publish(false);
  }

  private callOffFade(): void {
    this.ramp(1, 200, () => this.endFade());
    this.fadingOut = false;
  }

  private endFade(): void {
    this.fadingOut = false;
    if (this.fadeTimer === undefined) return;
    clearInterval(this.fadeTimer);
    this.fadeTimer = undefined;
    this.applyVolume();
  }

  private pause(): void {
    this.current.audio.pause();
    this.endFade();
    // Only music that was playing: after the end of the queue or a failure, a second Pause must not start anything.
    if (!this.paused && typeof document !== "undefined" && document.hidden && this.silence && !this.silence.paused) {
      clearTimeout(this.silenceRest);
      this.silenceRest = undefined;
      this.restSilence(PAUSED_AWAKE_MS);
      this.awake = true;
    }
    else this.stopSilence();
    this.paused = true;
    if (this.status === "playing" || this.status === "buffering" || this.status === "resolving") this.status = "paused";
    this.lastPosition = this.position();
    // While it is still being signed nothing is connected: that load ends itself.
    if (!this.preparing(this.current)) this.leaveStation();
    this.publish();
  }

  private async resume(): Promise<void> {
    if (this.index < 0) return;
    const slot = this.current;
    if (this.preparing(slot)) {
      // Paused while resolving: the load under way plays when it is ready.
      this.paused = false;
      this.message = "";
      this.status = "resolving";
      this.publish();
      return;
    }
    if (!slot.claim || !slot.audio.src || this.status === "failed") {
      // Restored, ended or failed: load the current track at the saved position.
      // A paused station goes on: the same play, not a new one.
      const renew = this.status === "paused" && isStationPlaybackTrack(this.queue[this.index]);
      await this.load(this.index, { position: this.status === "ended" ? 0 : this.lastPosition, autoplay: true, renew });
      return;
    }
    this.paused = false;
    if (this.linkExpired(slot)) {
      await this.renew(this.status === "ended" ? 0 : this.position());
      return;
    }
    this.message = "";
    this.status = slot.audio.readyState >= 3 ? "playing" : "buffering";
    this.publish();
    await this.play(slot.claim);
  }

  private stop(): void {
    this.endFade();
    this.stopAudio();
    this.stopSilence();
    this.pauseAfterEntryId = null;
    this.paused = true;
    this.status = "idle";
    this.lastPosition = 0;
    this.publish();
  }

  private async seek(position: number): Promise<void> {
    if (this.index < 0 || !Number.isFinite(position)) return;
    const duration = this.duration();
    const target = Math.max(0, duration > 0 ? Math.min(position, Math.max(0, duration - 0.05)) : position);
    const slot = this.current;
    this.seekSerial++;
    this.onSeek?.();
    this.lastPosition = target;
    if (!slot.claim || this.preparing(slot)) {
      if (slot.claim) slot.startAt = target;
      this.publish();
      return;
    }
    if (this.linkExpired(slot)) {
      await this.renew(target);
      return;
    }
    if (slot.info?.transcoded) {
      // No byte ranges on a transcode: restart the stream at the new offset.
      slot.offset = target;
      slot.audio.src = streamUrl(slot.baseUrl, target, slot.format);
      if (!this.paused) {
        this.status = "buffering";
        await this.play(slot.claim);
      }
    } else if (slot.startAt !== null || slot.audio.readyState < 1) {
      slot.startAt = target; // the length is not known yet: the metadata listener applies it
    } else {
      slot.audio.currentTime = target;
    }
    this.publish();
  }

  private applyVolume(): void {
    this.current.audio.volume = this.volume;
    this.standby.audio.volume = this.volume;
  }

  // ------------------------------------------------------------ MediaSession

  private mediaSession(): MediaSession | null {
    if (this.deps.mediaSession !== undefined) return this.deps.mediaSession;
    return typeof navigator !== "undefined" && "mediaSession" in navigator ? navigator.mediaSession : null;
  }

  private installMediaSession(): void {
    const session = this.mediaSession();
    if (!session) return;
    const set = (action: MediaSessionAction, handler: MediaSessionActionHandler) => {
      try { session.setActionHandler(action, handler); } catch { /* unsupported action */ }
    };
    // The user's buttons, like those in the app: a Play that is still waiting must not start after them.
    set("play", () => { claimPlaybackTakeover(); void this.command({ action: "resume" }); });
    // While the silence keeps the app awake, the lock screen may still offer Pause: then it means Play.
    set("pause", () => { claimPlaybackTakeover(); if (this.paused && this.awake) void this.command({ action: "resume" }); else this.pause(); });
    set("stop", () => { claimPlaybackTakeover(); this.stop(); });
    set("nexttrack", () => { claimPlaybackTakeover(); void this.command({ action: "next" }); });
    set("previoustrack", () => { claimPlaybackTakeover(); void this.command({ action: "previous" }); });
    set("seekto", (details) => { if (typeof details.seekTime === "number") void this.seek(details.seekTime); });
    set("seekbackward", (details) => { void this.seek(this.position() - (details.seekOffset ?? 10)); });
    set("seekforward", (details) => { void this.seek(this.position() + (details.seekOffset ?? 10)); });
  }

  private lastMediaTrackKey = "";
  private mediaArtwork: { id: string; url: string } | null = null;

  setMediaArtwork(trackId: string, url: string | null): void {
    if (this.queue[this.index]?.id !== trackId) return;
    this.mediaArtwork = url ? { id: trackId, url } : null;
    this.updateMediaSession();
  }

  private updateMediaSession(): void {
    const session = this.mediaSession();
    if (!session) return;
    const track = this.queue[this.index];
    session.playbackState = !track ? "none" : this.paused ? "paused" : "playing";
    if (this.mediaArtwork?.id !== track?.id) this.mediaArtwork = null;
    const key = track ? JSON.stringify([track.id, track.title, track.artist, this.mediaArtwork]) : "";
    if (key === this.lastMediaTrackKey) return;
    this.lastMediaTrackKey = key;
    if (!track) {
      session.metadata = null;
      return;
    }
    const make = (artwork: string | null) => new MediaMetadata({
      title: track.title,
      artist: track.artist,
      album: track.album ?? "",
      artwork: artwork ? [{ src: artwork, sizes: "512x512" }] : [],
    });
    session.metadata = make(null);
    const wanted = this.lastMediaTrackKey;
    void Promise.resolve(this.deps.artworkUrl?.(this.mediaArtwork ? { ...track, artworkUrl: this.mediaArtwork.url } : track)).then((src) => {
      if (src && this.lastMediaTrackKey === wanted) session.metadata = make(src);
    }).catch(() => {});
  }

  private updatePositionState(): void {
    const session = this.mediaSession();
    const duration = this.duration();
    if (!session?.setPositionState || !(duration > 0)) return;
    try {
      session.setPositionState({ duration, position: Math.min(duration, this.position()), playbackRate: 1 });
    } catch { /* out-of-range values while loading */ }
  }
}
