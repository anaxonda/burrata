import { call } from "./api";
import type { Track } from "./types";

export type ShareMode = "off" | "library" | "chosen";
interface ShareStatus { mode: ShareMode; chosen?: string[]; enabled?: boolean }

/** A track can be shared when the library holds its file. */
export const sharable = (track: Pick<Track, "localAvailability" | "localPath">) =>
  track.localAvailability === "available" || (!track.localAvailability && Boolean(track.localPath));

/**
 * What the app knows of "Share on Soulseek": the mode and the chosen tracks. The choice
 * is offered only when Soulseek is set up and the mode is "chosen" (a toggle) or "off"
 * (an offer to switch to chosen). Sharing the whole library needs no per-track action.
 */
class SoulseekShare {
  mode = $state<ShareMode | null>(null);
  enabled = $state(false);
  chosen = $state<Set<string>>(new Set());

  private apply(status: ShareStatus) {
    this.mode = status.mode;
    this.enabled = status.enabled !== false;
    this.chosen = new Set(status.chosen ?? []);
  }

  async load() {
    try { this.apply(await call<ShareStatus>("get_soulseek_share")); }
    catch (error) { void error; this.mode = null; }
  }

  /** Whether the menu or bar should offer sharing at all. */
  get available() { return this.enabled && (this.mode === "chosen" || this.mode === "off"); }

  isShared(track: Pick<Track, "id">) { return this.mode === "chosen" && this.chosen.has(track.id); }

  /** The action for a set of tracks: stop when every one is already shared. */
  actionFor(tracks: Pick<Track, "id">[]): "share" | "unshare" {
    return tracks.length > 0 && tracks.every(track => this.isShared(track)) ? "unshare" : "share";
  }

  label(tracks: Pick<Track, "id">[]) {
    if (this.actionFor(tracks) === "unshare") return "Stop sharing on Soulseek";
    return this.mode === "off" ? "Share on Soulseek…" : "Share on Soulseek";
  }

  async run(tracks: Pick<Track, "id">[]) {
    const ids = tracks.map(track => track.id);
    const unshare = this.actionFor(tracks) === "unshare";
    const args = unshare ? { removeTrackIds: ids } : this.mode === "chosen" ? { addTrackIds: ids } : { mode: "chosen", addTrackIds: ids };
    this.apply(await call<ShareStatus>("set_soulseek_share", args));
  }
}

export const soulseekShare = new SoulseekShare();
