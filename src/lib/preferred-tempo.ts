/**
 * The tempo a list row shows. A saved estimate (marked "≈") can differ from what the player shows for the same song
 * (the person's beat correction, or the whole-song beat grid): the list then shows the player's value. A typed value
 * or a file tag is left alone.
 *
 * List rows do not carry the engine's saved grid or correction, so the player's value is remembered per track when it
 * is shown. Songs never played on this device keep the value their row carries.
 */
import { resolveBeatModel } from "./beat-source";
import type { Track } from "./types";

export const PLAYER_TEMPO_KEY = "burrata.player-tempo.v1";
const LIMIT = 1000;

/** Grid tempo (with the person's correction applied) stored in a track's provenance, or null. */
export function gridTempo(provenance: unknown): number | null {
  const model = resolveBeatModel({ provenance });
  return model?.source === "grid" ? model.grid.bpm : null;
}

export function loadPlayerTempos(storage: Pick<Storage, "getItem"> | undefined): Record<string, number> {
  try {
    const value: unknown = JSON.parse(storage?.getItem(PLAYER_TEMPO_KEY) ?? "{}");
    if (!value || typeof value !== "object") return {};
    return Object.fromEntries(Object.entries(value).filter((e): e is [string, number] => typeof e[1] === "number" && e[1] > 0));
  } catch { return {}; }
}

/** A new map with this track's tempo (newest last, bounded), or the same map when nothing changes. */
export function rememberPlayerTempo(known: Record<string, number>, id: string, bpm: number, storage: Pick<Storage, "setItem"> | undefined): Record<string, number> {
  const value = Math.round(bpm * 100) / 100;
  if (known[id] === value) return known;
  const entries = Object.entries(known).filter(([key]) => key !== id).slice(-(LIMIT - 1));
  const next = Object.fromEntries([...entries, [id, value]]);
  try { storage?.setItem(PLAYER_TEMPO_KEY, JSON.stringify(next)); } catch { /* Quota: the list keeps working. */ }
  return next;
}

/** `estimated` says the row's BPM is a saved analysis estimate rather than a tag or a typed value. */
export function listTempo(track: Track, estimated: boolean, known: Record<string, number>): { bpm: number; estimated: boolean } | null {
  if (track.bpm == null) return null;
  if (estimated) {
    const preferred = known[track.id] ?? gridTempo(track.provenance);
    if (preferred && Math.abs(preferred - track.bpm) > 0.5) return { bpm: preferred, estimated: true };
  }
  return { bpm: track.bpm, estimated };
}
