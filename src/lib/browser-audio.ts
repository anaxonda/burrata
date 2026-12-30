import { createSilentTrack } from "./silent-track";

/** What plays without being verified as the song; `sourceMetadata` says who found it: the AI (`aiMatched`) or its album (`albumSongSource`). */
export interface UnverifiedUpload { id: string; provider: string; title: string; uploader?: string | null; url: string; sourceMetadata: Record<string, unknown> }

/** A signed stream URL and, when allowed, a download URL (see `POST /v1/stream/sign`). */
export interface SignedStream {
  url: string;
  downloadUrl?: string;
  expiresInSeconds: number;
  /** What a HEAD would report, answered with the signature (saves a round trip). */
  info?: { beatKey?: string; analysisSourceId?: string; unverified?: UnverifiedUpload; transcoded: boolean; duration: number | null; mimeType: string | null };
  /** The server's probe was refused: report it instead of resolving again with a HEAD. */
  probeError?: { status: number; code?: string };
}

/** Safari (and every iOS browser) cannot play Opus in WebM. */
export function wantsAac(userAgent: string = typeof navigator === "undefined" ? "" : navigator.userAgent): boolean {
  return /Safari\//.test(userAgent) && !/Chrome\/|Chromium\/|CriOS\/|Android/.test(userAgent) || /iPhone|iPad|iPod/.test(userAgent);
}

/** Whether an element says it plays Opus in both containers the server passes through. */
export function playsOpus(audio: Pick<HTMLAudioElement, "canPlayType"> | null): boolean {
  return ["audio/webm; codecs=\"opus\"", "audio/ogg; codecs=\"opus\""].every((type) => audio?.canPlayType?.(type) === "probably");
}

/** An Opus file that ends this much before its length did not play to the end. */
const EARLY_END_SECONDS = 5;

export function streamUrl(base: string, start = 0, format?: string): string {
  const extra: string[] = [];
  if (format) extra.push(`format=${format}`);
  if (start > 0) extra.push(`start=${start.toFixed(3)}`);
  if (!extra.length) return base;
  return `${base}${base.includes("?") ? "&" : "?"}${extra.join("&")}`;
}

export class BrowserFormats {
  private needsAac = new Set<string>();

  forTrack(id: string, safari = false, nativeOpus = false) {
    if (!safari) return undefined;
    return nativeOpus && !this.needsAac.has(id) ? "safari-opus" : "safari";
  }

  retryAsAac(id: string) { this.needsAac.add(id); }
}

/** Autoplay policy and an interrupted load are not codec failures. */
export function playFailure(error: unknown) {
  if (error instanceof DOMException) {
    if (error.name === "NotAllowedError") return "blocked";
    if (error.name === "AbortError") return "interrupted";
  }
  return "stream";
}

type StreamInfo = SignedStream["info"] | null;
type Events = Partial<Record<"timeupdate" | "ended" | "waiting" | "playing" | "error", () => void>>;

/** One reusable element. Queue ownership and what to do on completion belong to its caller. */
export class BrowserAudio {
  readonly audio: HTMLAudioElement;
  format?: string;
  offset = 0;
  startAt: number | null = null;

  constructor(create = () => new Audio(), events: Events = {}) {
    const audio = this.audio = create();
    audio.preload = "auto";
    audio.addEventListener("loadedmetadata", () => {
      if (this.startAt === null || !audio.src) return;
      audio.currentTime = this.startAt;
      this.startAt = null;
    });
    for (const [name, handler] of Object.entries(events)) audio.addEventListener(name, handler);
  }

  loadStream(url: string, start: number, info: StreamInfo) {
    // Transcodes have no byte ranges. For ranged files apply the last seek once metadata arrives.
    this.offset = info?.transcoded ? start : 0;
    this.startAt = !info?.transcoded && start > 0 ? start : null;
    this.audio.src = streamUrl(url, this.offset, this.format);
  }

  passedOpus(info: StreamInfo) {
    return this.format === "safari-opus" && /webm|ogg/.test(info?.mimeType ?? "");
  }

  endedEarly(info: StreamInfo) {
    return this.passedOpus(info) && (info?.duration ?? 0) - this.audio.currentTime > EARLY_END_SECONDS;
  }

  reset() {
    this.offset = 0;
    this.startAt = null;
    try {
      this.audio.pause();
      this.audio.removeAttribute("src");
      this.audio.load();
    } catch { /* detached element */ }
  }
}

export type SignAudio = (id: string, options: { probe: true; preload: boolean; format?: string }) =>
  Promise<Pick<SignedStream, "url" | "info" | "probeError">>;

/** A single assigned stream, with no local queue. Reuse the element unlocked by the tap. */
export class SingleStream extends BrowserAudio {
  private formats = new BrowserFormats();
  private info: StreamInfo;
  private baseUrl = "";
  private disposed = false;

  /** Start before any request can use up Safari's gesture. */
  static unlock() {
    const stream = new SingleStream(createSilentTrack);
    const { audio } = stream;
    const url = audio.src;
    const ready = audio.play().then(() => {
      audio.loop = false;
      audio.pause();
    }).finally(() => URL.revokeObjectURL(url));
    return { stream, ready };
  }

  get position() { return this.startAt ?? this.offset + this.audio.currentTime; }
  async correctPosition(seconds: number) {
    if (this.info?.transcoded) {
      this.loadStream(this.baseUrl, seconds, this.info);
      await this.audio.play();
      return true;
    }
    this.startAt = null;
    this.audio.currentTime = Math.max(0, seconds - this.offset);
    return false;
  }

  get ended() { return this.audio.ended && !this.endedEarly(this.info); }

  needsFallback(id: string) {
    if (!this.passedOpus(this.info) || !(this.audio.error || this.audio.ended && this.endedEarly(this.info))) return false;
    this.formats.retryAsAac(id);
    return true;
  }

  async prepare(sign: SignAudio, id: string, preload: boolean, start: number, play: boolean): Promise<boolean> {
    this.format = this.formats.forTrack(id, wantsAac(), playsOpus(this.audio));
    const { url, info, probeError } = await sign(id, { probe: true, preload, ...(this.format ? { format: this.format } : {}) });
    if (probeError) throw probeError;
    if (this.disposed) return false;
    this.baseUrl = url;
    this.info = info;
    this.loadStream(url, start, info);
    if (play) {
      try { await this.audio.play(); }
      catch (error) {
        if (this.disposed || !this.passedOpus(info) || playFailure(error) !== "stream") throw error;
        this.formats.retryAsAac(id);
        return this.prepare(sign, id, preload, start, play);
      }
    }
    return info?.unverified?.sourceMetadata.aiMatched === true;
  }

  dispose() {
    this.disposed = true;
    this.reset();
  }
}
