import { randomUuid } from "./uuid";
import type { NativePlaybackSnapshot, Track, Candidate, PlaybackTransition } from "./types";
import type { LoudnessResourceIdentity } from "./loudness-normalization";
import { classifyPlaybackFailure, type PlaybackFailure } from "./playback-failure";

import type { TrackSortField, SortDirection } from "./track-sort";

/** Typed native details win; older backends retain the string fallback. */
export function nativeSnapshotFailure(snapshot: Pick<NativePlaybackSnapshot, "status" | "playerMessage" | "failure"> | null | undefined): PlaybackFailure | null {
  if (!snapshot || snapshot.status !== "failed") return null;
  return snapshot.failure ?? classifyPlaybackFailure(snapshot.playerMessage);
}

export interface PlaybackOperationTrace { operationId: string; clientStartedAtMs: number }
export function playbackOperationTrace(): PlaybackOperationTrace {
  return {operationId:randomUuid(),clientStartedAtMs:performance.timeOrigin+performance.now()};
}
export type NativeCommand = NativeCommandPayload & Partial<PlaybackOperationTrace>;
/** Playlist the list being played came from, with each row's 0-based playlist position (null if unknown). */
/** A list the host expands into the queue itself: the list-page arguments plus the track to start. */
export interface PlayFromView extends Record<string, unknown> { view: string; startTrackId?: string; startIndex?: number; startItemId?: string }
export interface QueueSourceRequest { playlistId: string; positions: (number | null)[] }
type NativeCommandPayload =
  | { action: "play"; tracks: Track[]; index: number; candidate?: Candidate; candidateOnly?: boolean; position?: number; loudnessAlbumResource?: LoudnessResourceIdentity | null; trackSelection?: boolean; contextName?: string | null; queueSource?: QueueSourceRequest; fromView?: PlayFromView }
  | { action: "queue"; tracks: Track[]; mode: "append" | "replace" | "next"; preserveCurrent?: boolean; loudnessAlbumResource?: LoudnessResourceIdentity | null; origin?: "userQueued" | "context"; contextName?: string | null }
  | { action: "restore_queue"; token: string }
  /** Owner only: tune a public directory station the host resolves itself. Takes no address and no trace fields. */
  | { action: "play_directory_radio"; stationId: string }
  | { action: "next" | "previous" }
  | { action: "select"; index: number; expectedQueueRevision?: number; expectedEntryId?: string; retryOtherYoutubeSource?: boolean; loudnessAlbumResource?: LoudnessResourceIdentity | null; trackSelection?: boolean }
  | { action: "remove"; index: number }
  | { action: "sort_upcoming"; field: TrackSortField; direction: SortDirection }
  | { action: "remove_many"; indices: number[]; expectedQueueRevision?: number }
  | { action: "reorder"; from: number; to: number; expectedQueueRevision?: number }
  | { action: "pause_after"; entryId: string | null; expectedEntryId?: string }
  /** `fade` lets the song fade out first; the host uses its own setting for the length, a browser player `fadeSeconds`. */
  | { action: "pause" | "resume" | "stop"; expectedHandoffId?: string; fade?: boolean; fadeSeconds?: number }
  | { action: "seek"; position: number; expectedEntryId?: string }
  | { action: "volume"; volume: number }
  | { action: "shuffle"; enabled: boolean }
  | { action: "repeat"; mode: "off" | "all" | "one" }
  | { action: "restore"; tracks: Track[]; index: number; position: number; volume: number; repeat: string; shuffle: boolean; queueLoudnessContexts?: Record<string, LoudnessResourceIdentity> };

export interface NativePositionEvent {
  positionSampledAtMs?: number;
  playbackRate?: number;
  generation: number;
  revision?: number;
  position: number;
  duration?: number;
  buffering?: boolean;
  chapter?: NativePlaybackSnapshot["chapter"];
  quality?: NativePlaybackSnapshot["quality"];
}
export type NativePlaybackEvent = (snapshot: NativePlaybackSnapshot) => void;
export type NativeStateEvent = Omit<NativePlaybackSnapshot, "queue"> & { queue?: Track[] };

/** Keep transition metadata bounded to occurrences owned by this queue. */
export function nativePlaybackTransition(value: unknown, entryId: string | null | undefined, entryIds: string[] | undefined): PlaybackTransition | null {
  if (!value || typeof value !== "object" || !entryIds) return null;
  const raw = value as Record<string, unknown>;
  const {fromEntryId, toEntryId, progress} = raw;
  const safeId = (id: unknown): id is string => typeof id === "string" && id.length > 0 && id.length <= 128 && !/[\x00-\x1f\x7f]/.test(id);
  if (!safeId(fromEntryId) || !safeId(toEntryId) || fromEntryId === toEntryId || entryId !== fromEntryId && entryId !== toEntryId ||
      entryIds.filter(id => id === fromEntryId).length !== 1 || entryIds.filter(id => id === toEntryId).length !== 1 ||
      typeof progress !== "number" || !Number.isFinite(progress) || progress < 0 || progress > 1) return null;
  return {fromEntryId,toEntryId,progress};
}

/** Keep the native bridge small and injectable so its event ordering is testable. */
export class NativePlaybackBridge {
  snapshot: NativePlaybackSnapshot | null = null;
  private stopState?: () => void;
  private stopPosition?: () => void;
  private pendingState: NativeStateEvent | null = null;
  private lifecycle = 0;
  private refreshingQueue = false;
  private stateRevision = -1;
  private latestPosition: NativePositionEvent | null = null;

  private withPosition(snapshot: NativePlaybackSnapshot, event: NativePositionEvent): NativePlaybackSnapshot {
    return {...snapshot,
      revision: Math.max(snapshot.revision, event.revision ?? snapshot.revision),
      position:event.position,
      positionSampledAtMs:event.positionSampledAtMs,
      playbackRate:event.playbackRate ?? snapshot.playbackRate,
      ...(event.duration !== undefined ? {duration:event.duration} : {}),
      ...(event.chapter !== undefined ? {chapter:event.chapter} : {}),
      ...(event.quality !== undefined ? {quality:event.quality} : {}),
    };
  }

  constructor(
    private invoke: <T>(command: string, args?: Record<string, unknown>) => Promise<T>,
    private listen: <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>,
  ) {}

  async initialize(onState: NativePlaybackEvent, onPosition: (event: NativePositionEvent) => void): Promise<NativePlaybackSnapshot> {
    this.dispose();
    this.snapshot = null;
    this.pendingState = null;
    const lifecycle = this.lifecycle;
    const ensureCurrent = () => {
      if (lifecycle !== this.lifecycle) throw new Error("Native playback initialization was cancelled");
    };
    let receivedStateEvent = false;
    try {
      // Register both listeners in one round trip. Each owns its cleanup even
      // when the other registration fails or a later initialization takes over.
      const stateReady = this.listen<NativeStateEvent>("native-playback-state", ({ payload }) => {
        if (lifecycle !== this.lifecycle) return;
        if (this.acceptSnapshot(payload)) { receivedStateEvent = true; onState(this.snapshot!); }
        else if (this.snapshot && this.pendingState && !this.refreshingQueue) {
          this.refreshingQueue = true;
          void this.invoke<NativePlaybackSnapshot>("get_playback_snapshot").then(full => {
            if (lifecycle === this.lifecycle && this.acceptSnapshot(full)) onState(this.snapshot!);
          }).catch(() => { /* A later full state event can still restore the queue. */ }).finally(() => {
            if (lifecycle === this.lifecycle) this.refreshingQueue = false;
          });
        }
      }).then(stop => {
        if (lifecycle !== this.lifecycle) stop();
        else this.stopState = stop;
      });
      const positionReady = this.listen<NativePositionEvent>("native-playback-position", ({ payload }) => {
        if (lifecycle !== this.lifecycle) return;
        if (!this.snapshot || payload.generation !== this.snapshot.generation ||
            payload.revision !== undefined && payload.revision < this.snapshot.revision) return;
        this.latestPosition = payload;
        this.snapshot = this.withPosition(this.snapshot, payload);
        onPosition(payload);
      }).then(stop => {
        if (lifecycle !== this.lifecycle) stop();
        else this.stopPosition = stop;
      });
      await Promise.all([stateReady, positionReady]);
      ensureCurrent();
      let initial = await this.invoke<NativePlaybackSnapshot>("get_playback_snapshot");
      ensureCurrent();
      if (!initial || typeof initial !== "object") throw new Error("Native playback snapshot is unavailable");
      const pendingQueue = this.pendingState as NativeStateEvent | null;
      if (pendingQueue?.queueRevision !== undefined && initial.queueRevision !== pendingQueue.queueRevision) {
        initial = await this.invoke<NativePlaybackSnapshot>("get_playback_snapshot");
        ensureCurrent();
      }
      const latest = this.snapshot as NativePlaybackSnapshot | null;
      if (!latest || initial.revision > this.stateRevision || !receivedStateEvent && initial.revision >= this.stateRevision) {
        this.acceptSnapshot(initial);
        onState(this.snapshot!);
      }
      if (!this.snapshot) throw new Error("Native playback queue is unavailable");
      return this.snapshot;
    } catch (error) {
      // An obsolete initialization must never tear down its replacement.
      if (lifecycle === this.lifecycle) {
        this.dispose();
        this.snapshot = null;
      }
      throw error;
    }
  }

  acceptSnapshot(snapshot: NativeStateEvent): boolean {
    snapshot = {...snapshot, failure:nativeSnapshotFailure(snapshot), paused:snapshot.status === "failed" || snapshot.paused};
    // Position messages have their own delivery order. They must not suppress
    // an unseen pause, buffering state or queue carried by an earlier revision.
    if (snapshot.revision < this.stateRevision) return false;
    if (!Array.isArray(snapshot.queue) && (!this.snapshot ||
        snapshot.queueRevision !== undefined && snapshot.queueRevision !== this.snapshot.queueRevision)) {
      if (!this.pendingState || snapshot.revision >= this.pendingState.revision) this.pendingState = snapshot;
      return false;
    }
    const entryIds = snapshot.queueEntryIds ?? (this.snapshot && snapshot.queueRevision === this.snapshot.queueRevision ? this.snapshot.queueEntryIds : undefined);
    const queue = Array.isArray(snapshot.queue) ? snapshot.queue : this.snapshot?.queue;
    const owned = queue && entryIds && queue.length === entryIds.length && Number.isSafeInteger(snapshot.currentIndex) && entryIds[snapshot.currentIndex - (snapshot.queueOffset ?? this.snapshot?.queueOffset ?? 0)] === snapshot.entryId;
    snapshot = {...snapshot, queueEntryIds:entryIds, transition:owned ? nativePlaybackTransition(snapshot.transition, snapshot.entryId, entryIds) : null};
    if (!Array.isArray(snapshot.queue)) {
      this.stateRevision = snapshot.revision;
      // Queue-scoped fields arrive with the queue; keep them for this revision.
      const previous = this.snapshot!;
      this.snapshot = {...snapshot,queue:previous.queue,
        queueOffset:previous.queueOffset,queueTotal:previous.queueTotal,queueLimit:previous.queueLimit,queueHasMore:previous.queueHasMore,
        queueLoudnessContexts:snapshot.queueLoudnessContexts ?? previous.queueLoudnessContexts,
        queueUserQueuedEntryIds:snapshot.queueUserQueuedEntryIds ?? previous.queueUserQueuedEntryIds,
        queueContextName:snapshot.queueContextName !== undefined ? snapshot.queueContextName : previous.queueContextName};
    } else {
      this.stateRevision = snapshot.revision;
      this.snapshot = snapshot as NativePlaybackSnapshot;
      const pending = this.pendingState;
      this.pendingState = null;
      if (pending && pending.revision > snapshot.revision) this.acceptSnapshot(pending);
    }
    const position = this.latestPosition;
    if (position?.generation !== this.snapshot.generation) this.latestPosition = null;
    else if (position.revision !== undefined && position.revision > this.snapshot.revision) {
      this.snapshot = this.withPosition(this.snapshot, position);
    }
    return true;
  }

  /** `signal` (browser transport only) drops a Play whose queue the server is still building. */
  command(command: NativeCommand, signal?: AbortSignal): Promise<NativePlaybackSnapshot | void> {
    return this.invoke<NativePlaybackSnapshot | void>("playback_command", signal ? { command, signal } : { command });
  }

  dispose(): void {
    const stops = [this.stopState, this.stopPosition];
    this.stopState = undefined; this.stopPosition = undefined;
    this.pendingState = null;
    this.refreshingQueue = false;
    this.stateRevision = -1;
    this.latestPosition = null;
    this.lifecycle++;
    for (const stop of stops) { try { stop?.(); } catch { /* Continue releasing the remaining listener. */ } }
  }
}
