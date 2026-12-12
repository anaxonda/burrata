import type { NativeCommand } from "./native-playback";
import type { NativePlaybackSnapshot, Track } from "./types";

export type PlaybackEventName = "native-playback-state" | "native-playback-position";

/**
 * What the UI's playback bridge talks to. The desktop app implements it with
 * the native engine behind Tauri commands (unchanged); a browser implements it
 * with `WebPlaybackBackend` (HTMLAudioElement + signed daemon stream URLs).
 */
export interface PlaybackBackend {
  /** Only the daemon output shares the server's current playback scope. */
  readonly usesDaemonPlayback?: boolean;
  snapshot(): NativePlaybackSnapshot;
  command(command: NativeCommand): Promise<NativePlaybackSnapshot | void>;
  on(event: PlaybackEventName, handler: (payload: unknown) => void): () => void;
  dispose(): void;
}

/** The queue and position of one client, as synced through the daemon. */
export interface ClientSession {
  queue: Track[];
  /** Index into `queue`, -1 when nothing is loaded. */
  index: number;
  /** Seconds into the current track. */
  position: number;
  repeat: "off" | "all" | "one";
  shuffle: boolean;
  volume: number;
  contextName?: string | null;
}

export interface SavedClientSession {
  deviceId: string;
  deviceName: string;
  updatedAt: string;
  session: ClientSession & { offerId?: string; offerClosed?: boolean };
}
