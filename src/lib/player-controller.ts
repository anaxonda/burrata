import type { NativeCommand, NativePlaybackBridge } from "./native-playback";
import type { AppCapabilities } from "./page-capabilities";
import type { PartySkip, PartyYou } from "./party";
import type { NativePlaybackSnapshot } from "./types";

export type PlayerState = Pick<NativePlaybackSnapshot,
  "track" | "entryId" | "pauseAfterEntryId" | "position" | "duration" | "status" | "paused" | "queue" |
  "queueEntryIds" | "queueOffset" | "currentIndex" | "queueRevision" | "revision"
> & { connected: boolean; queueTotal: number; skip?: PartySkip; you?: PartyYou };

type Action = Exclude<NativeCommand["action"], "queue"> | "append" | "playNext" | "replace";
type Actions = Partial<Record<Action, { label: string; disabledReason?: string }>>;

export interface PlayerController {
  readonly state: PlayerState | null;
  readonly actions: Actions;
  subscribe(receive: (state: PlayerState | null) => void): () => void;
  supports(command: NativeCommand): boolean;
  command: NativePlaybackBridge["command"];
}

function actionFor(command: NativeCommand): Action {
  if (command.action !== "queue") return command.action;
  return command.mode === "next" ? "playNext" : command.mode;
}

/** Both the desktop engine and the browser player speak the bridge protocol.
 * Keep its occurrence checks, cancellation signal and reorder acknowledgement intact. */
export class LocalPlayerController implements PlayerController {
  private listeners = new Set<(state: PlayerState | null) => void>();
  private connected = false;

  constructor(private bridge: NativePlaybackBridge, private capabilities: () => AppCapabilities) {}

  get state(): PlayerState | null {
    const snapshot = this.bridge.snapshot;
    if (!snapshot) return null;
    const { track, entryId, pauseAfterEntryId, position, duration, status, paused, queue, queueEntryIds,
      queueOffset, currentIndex, queueRevision, revision, queueTotal } = snapshot;
    return { track, entryId, pauseAfterEntryId, position, duration, status, paused, queue, queueEntryIds,
      queueOffset, currentIndex, queueRevision, revision, queueTotal: queueTotal ?? queue.length,
      connected: this.connected };
  }

  subscribe(receive: (state: PlayerState | null) => void) {
    this.listeners.add(receive);
    receive(this.state);
    return () => this.listeners.delete(receive);
  }

  private publish(connected: boolean) {
    this.connected = connected;
    for (const receive of this.listeners) receive(this.state);
  }

  initialize(...[onState, onPosition]: Parameters<NativePlaybackBridge["initialize"]>) {
    return this.bridge.initialize(
      snapshot => { onState(snapshot); this.publish(true); },
      event => { onPosition(event); this.publish(true); },
    );
  }

  dispose() {
    this.bridge.dispose();
    this.publish(false);
    this.listeners.clear();
  }

  get actions(): Actions {
    const page = this.capabilities();
    if (page.profile !== "owner" && page.profile !== "listening") return {};
    const actions: Actions = {};
    // Losing the grant must still let a listener silence an active browser stream.
    const snapshot = this.bridge.snapshot;
    if (page.pause || (page.profile === "listening" && snapshot?.track && snapshot.status !== "idle")) {
      actions.pause = { label: "Pause" };
      actions.stop = { label: "Stop" };
    }
    if (page.pause) {
      actions.resume = { label: "Play" };
      if (snapshot?.pauseAfterEntryId !== undefined) actions.pause_after = { label: "Pause after" };
    }
    if (page.skip === "direct") {
      actions.next = { label: "Next" };
      actions.previous = { label: "Previous" };
    }
    if (page.add) {
      actions.play = actions.select = { label: "Play" };
      if (page.profile === "owner" && page.hostTools) actions.play_directory_radio = { label: "Play" };
      actions.append = { label: "Add to queue" };
      if (page.playNext) actions.playNext = { label: "Play next" };
      actions.replace = { label: "Replace queue" };
      actions.restore = actions.restore_queue = { label: "Restore queue" };
      actions.reorder = { label: "Move" };
      actions.sort_upcoming = { label: "Sort upcoming" };
      actions.shuffle = { label: "Shuffle" };
      actions.repeat = { label: "Repeat" };
      if (this.bridge.snapshot?.canSeek) actions.seek = { label: "Seek" };
      if (this.bridge.snapshot?.canVolume) actions.volume = { label: "Volume" };
    }
    if (page.removeOwn) actions.remove = actions.remove_many = { label: "Remove" };
    return actions;
  }

  supports(command: NativeCommand) {
    const action = this.actions[actionFor(command)];
    return !!action && !action.disabledReason;
  }

  async command(command: NativeCommand, signal?: AbortSignal) {
    if (!this.supports(command)) throw new Error("Playback unavailable");
    return this.bridge.command(command, signal);
  }
}
