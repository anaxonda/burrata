/**
 * Audio elements backed by the desktop's native engine, for remote mode.
 *
 * `WebPlaybackBackend` keeps the queue on the client and plays through two
 * `HTMLAudioElement`s (current and standby). In remote mode on the desktop the
 * same backend runs with these look-alike elements instead: each `src` is a
 * loopback proxy URL for the daemon's stream, and the Rust side
 * (`remote_audio_*` commands) decodes and outputs it with the native engine
 * (device handling, gapless hand-over). Only the parts of the element API that
 * the backend uses are implemented.
 */
export interface NativeAudioBridge {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  listen<T>(event: string, handler: (event: { payload: T }) => void): Promise<() => void>;
}

type EngineEvent =
  | { kind: "started"; generation: number; duration: number | null }
  | { kind: "position"; generation: number; seconds: number }
  | { kind: "buffering"; generation: number }
  | { kind: "ended"; generation: number }
  | { kind: "failed"; generation: number; message: string }
  | { kind: "gapless"; from: number; to: number };

const HANDOVER_WINDOW_MS = 2000;
const HANDOVER_WAIT_MS = 1500;
const EARLY_EVENT_LIMIT = 64;

export class NativeAudio extends EventTarget {
  preload = "auto";
  private source = "";
  private generation: number | null = null;
  private loaded = false;
  private pausedFlag = true;
  private position = 0;
  private lengthSeconds = Number.NaN;
  private pendingSeek: number | null = null;
  private wantPlay = false;
  private endedFlag = false;
  private ready: Promise<void> = Promise.resolve();
  /** The Rust side holds a preloaded decoder for this element (not yet active). */
  preloaded = false;

  constructor(private readonly hub: NativeAudioHub) {
    super();
  }

  get src(): string {
    return this.source;
  }
  set src(url: string) {
    if (url === this.source) return;
    this.cancel();
    this.source = url;
  }
  get paused(): boolean {
    return this.pausedFlag;
  }
  get readyState(): number {
    return this.loaded ? 4 : 0;
  }
  get duration(): number {
    return this.lengthSeconds;
  }
  get ended(): boolean {
    return this.endedFlag;
  }
  get volume(): number {
    return this.hub.volume;
  }
  set volume(value: number) {
    this.hub.setVolume(value);
  }
  get currentTime(): number {
    return this.pendingSeek ?? this.position;
  }
  set currentTime(seconds: number) {
    if (!Number.isFinite(seconds)) return;
    if (this.generation !== null && this.loaded && this.hub.active === this) {
      this.position = seconds;
      this.pendingSeek = null;
      void this.hub.control("seek", this.generation, seconds);
      this.emit("seeking");
      this.emit("timeupdate");
    } else {
      this.pendingSeek = Math.max(0, seconds);
    }
  }

  removeAttribute(name: string): void {
    if (name === "src") {
      this.cancel();
      this.source = "";
    }
  }

  /** Preload when something else is playing; otherwise it loads on `play()`. */
  load(): void {
    if (!this.source || this.generation !== null) return;
    const active = this.hub.active;
    if (active && active !== this) void this.startPreload(active);
  }

  async play(): Promise<void> {
    if (!this.source) throw new DOMException("No source", "NotSupportedError");
    this.wantPlay = true;
    this.pausedFlag = false;
    if (this.generation !== null && this.hub.active === this) {
      if (this.loaded) {
        await this.hub.control("resume");
        this.emit("playing");
      }
      return;
    }
    if (this.generation !== null && this.preloaded) {
      // A gapless hand-over may be in flight: give the engine a moment.
      if (this.hub.recentlyEnded() && (await this.hub.waitActive(this, HANDOVER_WAIT_MS))) {
        if (this.loaded) {
          await this.hub.control("resume");
          this.emit("playing");
        }
        return;
      }
      this.hub.forget(this);
      this.generation = null;
      this.preloaded = false;
    }
    await this.startLoad();
  }

  pause(): void {
    this.wantPlay = false;
    this.pausedFlag = true;
    if (this.generation !== null && this.loaded && this.hub.active === this) void this.hub.control("pause");
  }

  // ------------------------------------------------------------ internals

  private emit(type: string): void {
    this.dispatchEvent(new Event(type));
  }

  private reset(): void {
    this.generation = null;
    this.loaded = false;
    this.position = 0;
    this.lengthSeconds = Number.NaN;
    this.pendingSeek = null;
    this.wantPlay = false;
    this.endedFlag = false;
    this.preloaded = false;
    this.ready = Promise.resolve();
  }

  private cancel(): void {
    const generation = this.generation;
    if (generation !== null) {
      const wasActive = this.hub.active === this;
      this.hub.forget(this);
      if (wasActive) void this.hub.control("stop");
      else if (this.preloaded && this.hub.active?.generationId != null) void this.hub.control("clear_preload", this.hub.active.generationId);
    }
    this.reset();
  }

  get generationId(): number | null {
    return this.generation;
  }

  private async startLoad(): Promise<void> {
    const url = this.source;
    const seek = this.pendingSeek ?? 0;
    this.pendingSeek = null;
    this.hub.setActive(this);
    this.endedFlag = false;
    let resolveReady!: () => void;
    this.ready = new Promise<void>((resolve) => (resolveReady = resolve));
    try {
      const generation = await this.hub.bridge.invoke<number>("remote_audio_load", {
        path: this.hub.pathOf(url),
        position: seek,
        // Not paused: the engine reports `started` only once playback pulls the first PCM, so a paused load would
        // never get past loading. A start position set before `started` rides along as `position`; one set during
        // `loadedmetadata` becomes a seek right after (a few milliseconds of audio at most).
        paused: false,
      });
      if (this.source !== url || this.hub.active !== this) return;
      this.generation = generation;
      this.hub.register(generation, this);
    } catch (failure) {
      if (this.source === url) {
        this.hub.fail(this, failure);
      }
    } finally {
      resolveReady();
    }
  }

  private async startPreload(active: NativeAudio): Promise<void> {
    const url = this.source;
    await active.ready;
    const current = active.generation;
    if (current === null || this.source !== url || this.hub.active !== active) return;
    try {
      const generation = await this.hub.bridge.invoke<number>("remote_audio_preload", {
        path: this.hub.pathOf(url),
        current,
      });
      if (this.source !== url) return;
      this.generation = generation;
      this.preloaded = true;
      this.hub.register(generation, this);
    } catch {
      /* preload is best effort; play() loads it normally */
    }
  }

  /** Called by the hub for engine events addressed to this element. */
  handle(event: EngineEvent): void {
    switch (event.kind) {
      case "started": {
        if (event.duration && Number.isFinite(event.duration) && event.duration > 0) this.lengthSeconds = event.duration;
        this.preloaded = false;
        if (!this.loaded) {
          this.loaded = true;
          this.emit("loadedmetadata");
          this.emit("canplay");
          // A listener may have asked for a start position.
          if (this.pendingSeek !== null && this.generation !== null) {
            const target = this.pendingSeek;
            this.pendingSeek = null;
            this.position = target;
            void this.hub.control("seek", this.generation, target);
          }
          // The engine is already playing (see startLoad); only a pause that arrived while loading needs acting on.
          if (this.wantPlay) this.emit("playing");
          else void this.hub.control("pause");
        }
        break;
      }
      case "position":
        this.position = event.seconds;
        this.emit("timeupdate");
        break;
      case "buffering":
        this.emit("waiting");
        break;
      case "ended":
        this.endedFlag = true;
        this.emit("ended");
        break;
      case "failed":
        this.emit("error");
        break;
      default:
        break;
    }
  }

  /** The preloaded decoder took over: this element is the active one, already audible. */
  activatedByEngine(): void {
    this.preloaded = false;
    this.loaded = true;
    this.hub.setActive(this);
  }
}

/** Shared state for the two elements the backend creates. */
export class NativeAudioHub {
  active: NativeAudio | null = null;
  volume = 1;
  private readonly byGeneration = new Map<number, NativeAudio>();
  private readonly early = new Map<number, EngineEvent[]>();
  private activeWaiters = new Set<{ element: NativeAudio; resolve: (ok: boolean) => void }>();
  private lastEndedAt = 0;
  private unlisten: (() => void) | null = null;
  /** Reports a failed load (the element's `error` event). */
  onError: ((message: string) => void) | null = null;

  constructor(
    readonly bridge: NativeAudioBridge,
    /** `http://127.0.0.1:<port>/remote-audio/<secret>`: what every `src` starts with. */
    private readonly proxyBase: string,
    private readonly now: () => number = () => Date.now(),
  ) {}

  /** The factory handed to `WebPlaybackBackend` as `createAudio`. */
  createAudio = (): HTMLAudioElement => new NativeAudio(this) as unknown as HTMLAudioElement;

  async start(): Promise<void> {
    this.unlisten = await this.bridge.listen<EngineEvent>("remote-audio", ({ payload }) => this.dispatch(payload));
  }

  dispose(): void {
    this.unlisten?.();
    this.unlisten = null;
    void this.control("stop");
    this.byGeneration.clear();
    this.early.clear();
    this.active = null;
  }

  pathOf(url: string): string {
    if (!url.startsWith(this.proxyBase)) throw new Error("This audio address is not served by the connected server.");
    return url.slice(this.proxyBase.length);
  }

  setActive(element: NativeAudio): void {
    this.active = element;
    for (const waiter of [...this.activeWaiters]) {
      if (waiter.element === element) {
        this.activeWaiters.delete(waiter);
        waiter.resolve(true);
      }
    }
  }

  register(generation: number, element: NativeAudio): void {
    this.byGeneration.set(generation, element);
    for (const event of this.early.get(generation) ?? []) this.dispatch(event);
    this.early.delete(generation);
  }

  forget(element: NativeAudio): void {
    for (const [generation, owner] of this.byGeneration) if (owner === element) this.byGeneration.delete(generation);
    if (this.active === element) this.active = null;
  }

  fail(element: NativeAudio, failure: unknown): void {
    this.onError?.(failure instanceof Error ? failure.message : String(failure));
    element.dispatchEvent(new Event("error"));
  }

  recentlyEnded(): boolean {
    return this.now() - this.lastEndedAt < HANDOVER_WINDOW_MS;
  }

  waitActive(element: NativeAudio, timeoutMs: number): Promise<boolean> {
    if (this.active === element) return Promise.resolve(true);
    return new Promise((resolve) => {
      const waiter = { element, resolve };
      this.activeWaiters.add(waiter);
      setTimeout(() => {
        if (this.activeWaiters.delete(waiter)) resolve(false);
      }, timeoutMs);
    });
  }

  setVolume(value: number): void {
    this.volume = Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 1;
    void this.control("volume", undefined, this.volume);
  }

  control(action: string, generation?: number, value?: number): Promise<void> {
    return this.bridge.invoke<void>("remote_audio_control", { action, generation: generation ?? null, value: value ?? null }).catch(() => undefined);
  }

  private dispatch(event: EngineEvent): void {
    if (event.kind === "gapless") {
      const next = this.byGeneration.get(event.to);
      if (next) next.activatedByEngine();
      const previous = this.byGeneration.get(event.from);
      if (previous && previous !== next) {
        this.lastEndedAt = this.now();
        previous.handle({ kind: "ended", generation: event.from });
      }
      return;
    }
    const element = this.byGeneration.get(event.generation);
    if (!element) {
      const queued = this.early.get(event.generation) ?? [];
      if (queued.length < EARLY_EVENT_LIMIT) this.early.set(event.generation, [...queued, event]);
      return;
    }
    // Only the active element's playback events matter; a preloaded decoder
    // reports `started` when the engine hands over to it.
    if (event.kind === "started" && element !== this.active && element.preloaded) {
      element.activatedByEngine();
    } else if (element !== this.active) {
      return;
    }
    if (event.kind === "ended") this.lastEndedAt = this.now();
    element.handle(event);
  }
}
