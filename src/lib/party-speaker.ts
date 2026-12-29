import { createSilentTrack } from "./silent-track";
import type { SignedStream } from "./web-playback";
import type { PartyItem, PauseControl } from "./party";

export interface PartyRoles {
  partyId: string;
  revision: number;
  isSpeaker: boolean;
  isHost: boolean;
  speakerControl: PauseControl;
  output: { prepare: boolean; release: boolean; remote: boolean; target: string | null };
  playback?: { nowPlaying: PartyItem | null };
}

type Command = (args: Record<string, unknown>) => Promise<PartyRoles>;

/** One element per browser. A candidate must play muted before acknowledging readiness. */
export class PartySpeaker {
  private audio?: HTMLAudioElement;
  private entry?: string;
  private aiMatched = false;
  private stopped = false;
  private unlock?: Promise<void>;
  private busy = false;
  private deadline?: ReturnType<typeof setTimeout>;
  constructor(
    private send: Command,
    private sign: (id: string, options: { probe: true; preload: boolean }) => Promise<Pick<SignedStream, "url" | "info" | "probeError">>,
    private changed: (state: PartyRoles, aiMatched: boolean) => void,
    /** `gone`: not in the party any more (it ended, or this browser was removed). */
    private failed: (gone?: boolean) => void,
    private create = () => new Audio(),
  ) {}

  private stop() {
    this.audio?.pause();
    this.audio?.removeAttribute("src");
    this.audio = undefined;
    this.entry = undefined;
    clearTimeout(this.deadline);
  }

  destroy() {
    this.stopped = true;
    this.stop();
  }

  /** Start a silent element inside the click, before any request can use up Safari's gesture. */
  playHere() {
    if (this.busy || this.stopped) return;
    if (!this.audio) {
      const audio = createSilentTrack();
      const url = audio.src;
      this.audio = audio;
      this.unlock = audio.play().then(() => {
        audio.loop = false;
        audio.pause();
      }).finally(() => URL.revokeObjectURL(url));
    }
    return this.poll(true);
  }

  async decline(state: PartyRoles) {
    if (!state.output.prepare || state.isSpeaker || this.busy) return;
    this.stop();
    try {
      this.changed(await this.send({ action: "cancel", partyId: state.partyId, revision: state.revision }), false);
    } catch {
      this.failed();
    }
  }

  /** Separate from `poll`: a tap while a poll is on its way still counts, and the caller shows why it was refused. */
  async add(trackId: string, retry = true): Promise<void> {
    const { partyId, revision } = await this.send({ action: "state" });
    try {
      await this.send({ action: "add", partyId, revision, trackId });
    } catch (failure) {
      // The party moved on between the two calls.
      if (!retry || (failure as { code?: string } | null)?.code !== "BUSY") throw failure;
      await this.add(trackId, false);
    }
  }

  async poll(tap = false) {
    if (this.busy || this.stopped) return;
    this.busy = true;
    let state: PartyRoles | undefined;
    const command = (action: string, extra = {}) => this.send({
      partyId: state!.partyId, revision: state!.revision, action,
      entryId: state!.playback?.nowPlaying?.entryId, ...extra,
    });
    try {
      if (this.unlock) {
        const unlock = this.unlock;
        this.unlock = undefined;
        await unlock;
      }
      state = await this.send({ action: "state" });
      if (this.stopped) return;
      const item = state.playback?.nowPlaying;
      this.changed(state, !!item && this.entry === item.entryId && this.aiMatched);
      if (!item) { this.stop(); return; }
      if (tap && !state.isSpeaker && !state.output.prepare) {
        await command("move");
        state = await this.send({ action: "state" });
        if (this.stopped || state.playback?.nowPlaying?.entryId !== item.entryId) return;
      }
      if (!state.isSpeaker && !state.output.prepare) { this.stop(); return; }
      if (state.output.release) {
        // Keep the element and gesture grant until the server confirms.
        // After a lost acknowledgement, only a fresh state can resume us.
        const outgoing = this.audio;
        outgoing?.pause();
        const result = await command("released", { position: outgoing?.currentTime ?? item.position });
        if (!result.isSpeaker) this.stop();
        return;
      }
      if (!this.audio && !tap) return;
      if (this.entry !== item.entryId) {
        const audio = this.audio ??= this.create();
        audio.muted = true;
        audio.pause();
        // A paused queue can change before anyone presses Play.
        if (item.paused && !state.output.prepare && !(tap && state.isHost)) return;
        // The previous song's watchdog must not discard the muted element during a long probe.
        clearTimeout(this.deadline);
        this.entry = undefined;
        const { url, info, probeError } = await this.sign(item.track.id, { probe: true, preload: state.output.prepare });
        if (probeError) throw probeError;
        if (this.stopped) return;
        audio.src = url;
        audio.currentTime = item.position ?? 0;
        if (!item.paused || state.output.prepare) await audio.play();
        if (this.stopped) return;
        this.entry = item.entryId;
        this.aiMatched = info?.unverified?.sourceMetadata.aiMatched === true;
        this.changed(state, this.aiMatched);
        if (state.output.prepare) {
          state = await command("ready");
          if (this.stopped) return;
        }
      }
      const audio = this.audio;
      if (!audio || !state.isSpeaker) return;
      if (audio.ended) { await command("ended"); return; }
      if (item.paused && !tap) { audio.pause(); return; }
      if (item.paused && tap) {
        if (!state.isHost && !state.output.prepare) return;
        if (state.isHost) state = await command("pause", { paused: false });
      }
      if (audio.paused) await audio.play();
      if (this.stopped) return;
      if (audio.muted) {
        // Signing and buffering can outlast a handoff. Recheck before making sound.
        state = await this.send({ action: "state" });
        if (this.stopped || !state.isSpeaker || state.playback?.nowPlaying?.entryId !== this.entry) {
          this.stop();
          return;
        }
        const position = state.playback?.nowPlaying?.position;
        if (position != null && Math.abs(position - audio.currentTime) > 0.6) audio.currentTime = position;
        audio.muted = false;
      }
      clearTimeout(this.deadline);
      this.deadline = setTimeout(() => this.stop(), 10000);
      if (!state.output.target) await command("report", { position: audio.currentTime });
    } catch (failure) {
      if (!this.entry) this.stop();
      if (state?.output.prepare && !state.isSpeaker) {
        this.stop();
        await command("cancel").catch(() => {});
      }
      if (!this.stopped) this.failed(!state && (failure as { code?: string } | null)?.code === "NOT_FOUND");
    } finally {
      this.busy = false;
    }
  }
}
