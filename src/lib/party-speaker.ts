import { playFailure, SingleStream, type SignAudio } from "./browser-audio";
import type { PartyItem, PauseControl, RoleSummary } from "./party";

export interface PartyRoles extends RoleSummary {
  members?: { id: string; name: string }[];
  settings?: { hostName?: string };
  outputError?: string | null;
  partyId: string;
  revision: number;
  speakerControl: PauseControl;
  output: { prepare: boolean; release: boolean; remote: boolean; target: string | null };
  playback?: { nowPlaying: PartyItem | null };
}

type Command = (args: Record<string, unknown>) => Promise<PartyRoles>;

/** One element per browser. A candidate must play muted before acknowledging readiness. */
export class PartySpeaker {
  private stream?: SingleStream;
  private entry?: string;
  private aiMatched = false;
  private stopped = false;
  private unlock?: Promise<void>;
  private busy = false;
  private deadline?: ReturnType<typeof setTimeout>;
  constructor(
    private send: Command,
    private sign: SignAudio,
    private changed: (state: PartyRoles, aiMatched: boolean) => void,
    /** `gone`: not in the party any more (it ended, or this browser was removed). */
    private failed: (gone?: boolean) => void,
    private create = () => new Audio(),
  ) {}

  private blocked = false;
  get needsTap() { return !this.stream || this.blocked; }

  private watchPlayback() {
    clearTimeout(this.deadline);
    this.deadline = setTimeout(() => this.stop(), 10000);
  }

  private stop() {
    this.stream?.dispose();
    this.stream = undefined;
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
    if (!this.stream) {
      const { stream, ready } = SingleStream.unlock();
      this.stream = stream;
      this.unlock = ready;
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
        const outgoing = this.stream;
        outgoing?.audio.pause();
        // While paused the server can select another occurrence before we load it.
        const position = outgoing && this.entry === item.entryId ? outgoing.position : item.position;
        const result = await command("released", { position });
        if (!result.isSpeaker) this.stop();
        return;
      }
      if (this.needsTap && !tap) return;
      const stream = this.stream ??= new SingleStream(this.create);
      const audio = stream.audio;
      if (item.paused && state.isSpeaker) {
        audio.pause();
        clearTimeout(this.deadline);
        if (!tap) return;
      }
      if (this.entry !== item.entryId || stream.needsFallback(item.track.id)) {
        audio.muted = true;
        audio.pause();
        // A paused queue can change before anyone presses Play.
        if (item.paused && !state.output.prepare && !(tap && state.isHost)) return;
        // The previous song's watchdog must not discard the muted element during a long probe.
        clearTimeout(this.deadline);
        this.entry = undefined;
        const matched = await stream.prepare(this.sign, item.track.id, state.output.prepare, item.position ?? 0, !item.paused || state.output.prepare);
        if (this.stopped || this.stream !== stream) return;
        this.entry = item.entryId;
        this.aiMatched = matched;
        this.changed(state, this.aiMatched);
        if (state.output.prepare) {
          state = await command("ready");
          if (this.stopped) return;
        }
      }
      if (!state.isSpeaker) return;
      if (stream.ended) { await command("ended"); return; }
      if (item.paused && !tap) { audio.pause(); return; }
      if (item.paused && tap) {
        if (!state.isHost && !state.output.prepare) return;
        if (state.isHost) state = await command("pause", { paused: false });
      }
      if (audio.paused) {
        // After a remote resume the first report can itself lose the connection.
        if (!audio.muted) this.watchPlayback();
        await audio.play();
      }
      if (this.stopped) return;
      if (audio.muted) {
        // Signing and buffering can outlast a handoff. Recheck before making sound.
        state = await this.send({ action: "state" });
        if (this.stopped || !state.isSpeaker || state.playback?.nowPlaying?.entryId !== this.entry) {
          this.stop();
          return;
        }
        const position = state.playback?.nowPlaying?.position;
        if (position != null && Math.abs(position - stream.position) > 0.6 &&
            await stream.correctPosition(position)) {
          // Restarting a converted stream can outlast the assignment too.
          if (this.stopped || this.stream !== stream) return;
          state = await this.send({ action: "state" });
          if (this.stopped || !state.isSpeaker || state.playback?.nowPlaying?.entryId !== this.entry) {
            this.stop();
            return;
          }
          if (state.output.release || state.playback?.nowPlaying?.paused) { audio.pause(); return; }
        }
        // removeOwn remains legal until the server records this occurrence.
        if (state.output.target || state.output.release || state.playback?.nowPlaying?.paused) { audio.pause(); return; }
        const ack = await command("report", { position: stream.position });
        if (this.stopped || this.stream !== stream || !ack.isSpeaker ||
            ack.partyId !== state.partyId || ack.revision !== state.revision || ack.output.release) { this.stop(); return; }
        audio.muted = false;
      } else if (!state.output.target) {
        await command("report", { position: stream.position });
        if (this.stopped) return;
      }
      this.blocked = false;
      this.watchPlayback();
    } catch (failure) {
      if (playFailure(failure) === "blocked") this.blocked = true;
      const gone = !state && (failure as { code?: string } | null)?.code === "NOT_FOUND";
      if (!this.entry || gone) this.stop();
      if (state?.output.prepare && !state.isSpeaker) {
        this.stop();
        await command("cancel").catch(() => {});
      }
      if (!this.stopped) this.failed(gone);
    } finally {
      this.busy = false;
    }
  }
}
