/** What a double tap on the Now Playing artwork does. Every action goes through the same handler as its transport button. */
import type { SideTapAction } from "./artwork-gesture-prefs.svelte";
import type { TapZone } from "./touch-gestures";

export type ArtworkTransport = {
  togglePlay: () => void;
  previous: () => void;
  next: () => void;
  seek: (seconds: number) => void;
  /** Where the song is, or where a seek still on its way will put it. */
  position: () => number;
  /** 0 when there is nothing to seek in (live radio, unknown length). */
  duration: () => number;
  canSeek: () => boolean;
  /** Changes with the playing entry, so seconds never carry over to another song. */
  identity: () => string | null;
};

export type SkipHint = { side: "left" | "right"; text: string };

export function createArtworkDoubleTap(transport: () => ArtworkTransport, prefs: () => { sides: SideTapAction; skipSeconds: number }) {
  let run: { identity: string | null; zone: "left" | "right"; from: number; seconds: number; to: number } | null = null;
  /** Returns the hint to show, or null when there is nothing to say. */
  return (zone: TapZone, extra: boolean): SkipHint | null => {
    const player = transport();
    const { sides, skipSeconds } = prefs();
    if (!extra) run = null;
    if (zone === "middle") { if (!extra) player.togglePlay(); return null; }
    if (sides === "track") { if (!extra) (zone === "left" ? player.previous : player.next)(); return null; }
    const duration = player.duration();
    if (!player.canSeek() || !Number.isFinite(duration) || duration <= 0) return null;
    // Further taps only add to the run they belong to.
    if (extra && (!run || run.zone !== zone || run.identity !== player.identity())) return null;
    if (!run) {
      const from = Math.max(0, Math.min(duration, player.position()));
      run = { identity: player.identity(), zone, from, seconds: 0, to: from };
    }
    const seconds = run.seconds + skipSeconds;
    const to = Math.max(0, Math.min(duration, run.from + (zone === "left" ? -seconds : seconds)));
    if (to === run.to) return null; // already at the start or the end
    run.seconds = seconds;
    run.to = to;
    player.seek(to);
    return { side: zone, text: `${zone === "left" ? "-" : "+"}${seconds} s` };
  };
}
