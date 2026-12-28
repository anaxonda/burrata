import { NativePlaybackBridge, type NativeCommand, type NativePositionEvent } from "./native-playback";
import { QUEUE_SAVE_ERROR } from "./playback-queue";
import type { ClientSession, PlaybackBackend, PlaybackEventName } from "./playback-backend";
import { claimPlaybackTakeover, playbackTakeovers } from "./playback-claim";
import type { NativePlaybackSnapshot } from "./types";

/** What the server says about its own speakers (`speakers_status`). */
export interface SpeakerStatus {
  available: boolean;
  /** Why the option is not offered. */
  reason: string | null;
  serverName: string;
  /** "This phone" when the server is the device this UI runs on (embedded daemon). */
  ownDevice?: string | null;
  owner: { deviceId: string; deviceName: string } | null;
}

export function hasOtherPlaybackOutput(status: SpeakerStatus | null | undefined): boolean {
  return Boolean(status?.available && !status.ownDevice);
}

export type OutputTarget = "device" | "daemon";

/** The slice of the HTTP transport the output controller needs. */
export interface SpeakerHttp {
  callTool<T>(tool: string, args?: Record<string, unknown>): Promise<T>;
  listenServer<T>(event: string, handler: (event: { event: string; id: number; payload: T }) => void): Promise<() => void>;
}

/** The browser (or desktop native-audio) player this controller can hand over from and back to. */
export interface LocalPlayer extends PlaybackBackend {
  exportSession(): ClientSession;
  adopt(session: ClientSession, play: boolean): Promise<void>;
}

type Handler = (payload: unknown) => void;

/**
 * Remote control for the server's speakers: commands go to the daemon's
 * playback engine (`playback_command`) and state comes back through the
 * daemon's playback events, using the same bridge the desktop uses for its
 * native engine.
 */
export class DaemonSpeakerBackend implements PlaybackBackend {
  private readonly bridge: NativePlaybackBridge;
  private readonly listeners = new Map<PlaybackEventName, Set<Handler>>();

  constructor(private readonly http: SpeakerHttp) {
    this.bridge = new NativePlaybackBridge(
      (command, args) => this.http.callTool(command, args ?? {}),
      (event, handler) => this.http.listenServer(event, handler as never),
    );
  }

  /** Subscribe to the daemon's playback and read its current state. */
  async attach(): Promise<NativePlaybackSnapshot> {
    return this.bridge.initialize(
      (snapshot) => this.emit("native-playback-state", snapshot),
      (position: NativePositionEvent) => this.emit("native-playback-position", position),
    );
  }

  snapshot(): NativePlaybackSnapshot {
    if (!this.bridge.snapshot) throw new Error("The server speakers are not connected");
    return this.bridge.snapshot;
  }

  command(command: NativeCommand): Promise<NativePlaybackSnapshot | void> {
    return this.bridge.command(command);
  }

  on(event: PlaybackEventName, handler: Handler): () => void {
    let set = this.listeners.get(event);
    if (!set) this.listeners.set(event, (set = new Set()));
    set.add(handler);
    return () => set!.delete(handler);
  }

  dispose(): void {
    this.bridge.dispose();
    this.listeners.clear();
  }

  private emit(event: PlaybackEventName, payload: unknown): void {
    for (const handler of [...(this.listeners.get(event) ?? [])]) handler(payload);
  }
}

export interface OutputControllerOptions {
  local: LocalPlayer;
  http: SpeakerHttp;
  deviceId: string;
  deviceName: string;
  /** Test seam: builds the remote control (default: `DaemonSpeakerBackend`). */
  createRemote?: (http: SpeakerHttp) => DaemonSpeakerBackend;
  /**
   * Start on the server's speakers whenever they are free (the Android app: its embedded
   * server *is* the device, and native playback keeps going with the screen off).
   */
  preferDaemon?: boolean;
  /** The next session save number (see `nextSessionRevision`), so a late older save cannot undo the hand-over. */
  revision?: () => number;
  /** Told the number the server holds when it refused that one. */
  sawRevision?: (stored: unknown) => void;
}

/**
 * The output selector's model: "This device" plays in the browser/desktop
 * player; "<server> speakers" hands the session to the daemon and turns this
 * client into its remote control. It is itself the `PlaybackBackend` the UI
 * talks to, so every command and event follows the selected output.
 *
 * Snapshot and position revisions are kept increasing across a switch (the
 * UI drops state older than what it has seen, and the two engines count
 * independently).
 */
export class OutputController implements PlaybackBackend {
  private target: OutputTarget = "device";
  private remote: DaemonSpeakerBackend | null = null;
  private status: SpeakerStatus | null = null;
  private readonly listeners = new Map<PlaybackEventName, Set<Handler>>();
  private readonly changeListeners = new Set<() => void>();
  private stops: Array<() => void> = [];
  private stopServerEvents: (() => void) | null = null;
  private revisionOffset = 0;
  private lastRevision = 0;
  private busy = false;
  /** Commands given so far, to tell whether one came during a switch. */
  private commands = 0;
  private error: string | null = null;

  constructor(private readonly options: OutputControllerOptions) {
    this.attachLocal();
  }

  // ------------------------------------------------------------ model

  get usesDaemonPlayback(): boolean { return this.target === "daemon"; }
  get current(): OutputTarget { return this.target; }
  get speakers(): SpeakerStatus | null { return this.status; }
  get switching(): boolean { return this.busy; }
  get lastError(): string | null { return this.error; }

  onChange(handler: () => void): () => void {
    this.changeListeners.add(handler);
    return () => this.changeListeners.delete(handler);
  }

  private changed(): void {
    for (const handler of [...this.changeListeners]) handler();
  }

  /**
   * Ask the server about its speakers. A device that already owns them (a
   * reloaded page) reattaches as their remote control.
   */
  async refresh(): Promise<SpeakerStatus | null> {
    try {
      this.status = await this.options.http.callTool<SpeakerStatus>("speakers_status");
    } catch {
      this.status = null;
    }
    if (this.status?.owner && this.status.owner.deviceId === this.options.deviceId && this.target === "device" && this.status.available && !this.busy) {
      try { await this.enterDaemon(); } catch { /* stay on this device */ }
    } else if (this.options.preferDaemon && this.target === "device" && this.status?.available && !this.status.owner && !this.busy) {
      // The server *is* this device: drive its engine directly (no ownership hand-over, the queue
      // may hold tracks that are not in its library yet).
      try { await this.enterDaemon(); } catch { /* stay on this device */ }
    } else if (this.target === "daemon" && !this.options.preferDaemon && (!this.status?.available || this.status.owner?.deviceId !== this.options.deviceId)) {
      this.leaveDaemon();
    }
    this.changed();
    return this.status;
  }

  /** Watch for another device taking the speakers over. */
  async watchServer(): Promise<void> {
    this.stopServerEvents?.();
    try {
      this.stopServerEvents = await this.options.http.listenServer<{ owner: { deviceId: string } | null }>("speakers-changed", ({ payload }) => {
        if (this.target === "daemon" && !this.options.preferDaemon && payload.owner?.deviceId !== this.options.deviceId) this.leaveDaemon();
        void this.refresh();
      });
    } catch {
      this.stopServerEvents = null;
    }
  }

  // ------------------------------------------------------------ switching

  /** Hand the current queue and position to the server speakers. */
  async useDaemon(): Promise<void> {
    if (this.target === "daemon" || this.busy) return;
    await this.guard(async () => {
      const { local, http, deviceId, deviceName } = this.options;
      // A party's queue belongs to the party: take control of it as it is and hand nothing over. The server refuses to replace it too.
      const party = await http.callTool<{ active?: boolean } | null>("get_party", {}).then((state) => state?.active === true, () => false);
      const wasPlaying = !local.snapshot().paused;
      const session = local.exportSession();
      if (!party && !session.queue.length) throw new Error("Queue something to play on the server speakers first.");
      claimPlaybackTakeover();
      // The browser's own media buttons reach the player directly, but claim it like this hand-over did.
      const commands = this.commands, claims = playbackTakeovers();
      await local.command({ action: "pause" });
      let asked = false;
      try {
        const revision = party ? undefined : this.options.revision?.();
        const saved = party ? null : await http.callTool<{ stale?: boolean; revision?: number } | null>("session_save", { deviceId, deviceName, session: revision ? { ...session, revision } : session });
        if (saved?.stale) { this.options.sawRevision?.(saved.revision); throw new Error(QUEUE_SAVE_ERROR); }
        asked = true;
        // Exactly this session, not one saved since. A server that does not name the number knows no such condition.
        await http.callTool("speakers_take", { deviceId, play: !party && wasPlaying, ...(revision && saved?.revision === revision ? { expectedRevision: revision } : {}) });
      } catch (failure) {
        // Nothing was handed over: go on here, unless the speakers may play after all or the user did something since.
        const taken = asked && await http.callTool<SpeakerStatus>("speakers_status").then((status) => status.owner?.deviceId === deviceId, () => true);
        if (wasPlaying && !taken && commands === this.commands && claims === playbackTakeovers() && local.snapshot().paused) await local.command({ action: "resume" });
        throw failure;
      }
      await this.enterDaemon();
    });
  }

  /** Take the session back: the server pauses and this device resumes at the same position. */
  async useDevice(): Promise<void> {
    if (this.target === "device" || this.busy) return;
    await this.guard(async () => {
      const { local, http, deviceId } = this.options;
      claimPlaybackTakeover();
      const released = await http.callTool<{ session: ClientSession; wasPlaying: boolean }>("speakers_release", { deviceId });
      this.leaveDaemon();
      await local.adopt(released.session, released.wasPlaying);
      this.publishActive();
    });
  }

  private async guard(action: () => Promise<void>): Promise<void> {
    this.busy = true;
    this.error = null;
    this.changed();
    try {
      await action();
    } catch (failure) {
      this.error = failure instanceof Error ? failure.message : String(failure);
      throw failure;
    } finally {
      this.busy = false;
      await this.refreshQuietly();
      this.changed();
    }
  }

  private async refreshQuietly(): Promise<void> {
    try { this.status = await this.options.http.callTool<SpeakerStatus>("speakers_status"); } catch { /* keep the last answer */ }
  }

  private async enterDaemon(): Promise<void> {
    const remote = (this.options.createRemote ?? ((http) => new DaemonSpeakerBackend(http)))(this.options.http);
    const snapshot = await remote.attach();
    this.setOffsetFor(snapshot.revision);
    this.remote = remote;
    this.target = "daemon";
    this.stops.push(
      remote.on("native-playback-state", (payload) => this.forward("native-playback-state", payload)),
      remote.on("native-playback-position", (payload) => this.forward("native-playback-position", payload)),
    );
    this.publishActive();
  }

  /** Drop the remote control; the device player becomes active again (without touching the server). */
  private leaveDaemon(): void {
    if (this.target === "device") return;
    for (const stop of this.stops.splice(0)) stop();
    this.stops.push(...this.localStops());
    this.remote?.dispose();
    this.remote = null;
    this.target = "device";
    this.setOffsetFor(this.options.local.snapshot().revision);
    this.publishActive();
    this.changed();
  }

  // ------------------------------------------------------------ PlaybackBackend

  private active(): PlaybackBackend {
    return this.target === "daemon" && this.remote ? this.remote : this.options.local;
  }

  snapshot(): NativePlaybackSnapshot {
    return this.adjust(this.active().snapshot());
  }

  command(command: NativeCommand): Promise<NativePlaybackSnapshot | void> {
    this.commands++;
    return this.active().command(command);
  }

  on(event: PlaybackEventName, handler: Handler): () => void {
    let set = this.listeners.get(event);
    if (!set) this.listeners.set(event, (set = new Set()));
    set.add(handler);
    return () => set!.delete(handler);
  }

  dispose(): void {
    this.stopServerEvents?.();
    for (const stop of this.stops.splice(0)) stop();
    this.remote?.dispose();
    this.options.local.dispose();
    this.listeners.clear();
    this.changeListeners.clear();
  }

  // ------------------------------------------------------------ plumbing

  private attachLocal(): void {
    this.stops.push(...this.localStops());
  }

  private localStops(): Array<() => void> {
    const { local } = this.options;
    return [
      local.on("native-playback-state", (payload) => { if (this.target === "device") this.forward("native-playback-state", payload); }),
      local.on("native-playback-position", (payload) => { if (this.target === "device") this.forward("native-playback-position", payload); }),
    ];
  }

  private setOffsetFor(innerRevision: number): void {
    this.revisionOffset = this.lastRevision + 1 - innerRevision;
  }

  private adjust<T extends { revision?: number }>(payload: T): T {
    if (typeof payload.revision !== "number") return payload;
    const revision = payload.revision + this.revisionOffset;
    this.lastRevision = Math.max(this.lastRevision, revision);
    return { ...payload, revision };
  }

  private forward(event: PlaybackEventName, payload: unknown): void {
    const adjusted = this.adjust(payload as { revision?: number });
    for (const handler of [...(this.listeners.get(event) ?? [])]) handler(adjusted);
  }

  /** Tell the UI the active player's full state (after a switch). */
  private publishActive(): void {
    this.forward("native-playback-state", this.active().snapshot());
  }
}
