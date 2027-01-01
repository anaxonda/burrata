import { call } from "./api";
import { safeArtworkUrl } from "./artwork-url";

/** A station logo the page may load directly. Plain-http logos are blocked by the page's image policy (and
 *  would be mixed content over https), so they are never used as-is: the host fetches them instead
 *  (`resolve_radio_station_artwork`) and hands back a data image. */
export function directStationLogo(url: string | null | undefined): string {
  if (!url) return "";
  const value = url.trim();
  if (/^data:image\//i.test(value)) return value;
  return /^https:\/\//i.test(value) && safeArtworkUrl(value) ? value : "";
}

/** What a live station shows as its picture: the identified song's artwork, else the station logo, else
 *  nothing (the caller draws the placeholder). */
export function radioCover(input: { songArtwork?: string | null; stationLogo?: string | null }): string | null {
  return input.songArtwork || input.stationLogo || null;
}

export type StationLogoLookup = (stationId: string) => Promise<string | null>;

const MAX_RESOLVED = 64;
const MAX_WAITING = 50;
let running = 0;
const waiting: Array<() => void> = [];

/** Share two thumbnail slots across consumers, including scoped guest lookups. */
export function createStationLogoResolver(load: StationLogoLookup, signal?: AbortSignal) {
  const pending = new Map<string, Promise<string | null>>();
  const resolved = new Map<string, { image: string | null; expires: number }>();
  const resolve: StationLogoLookup = stationId => {
    if (!stationId || signal?.aborted) return Promise.resolve(null);
    const known = resolved.get(stationId);
    if (known && known.expires > Date.now()) return Promise.resolve(known.image);
    resolved.delete(stationId);
    const active = pending.get(stationId);
    if (active) return active;
    if (waiting.length >= MAX_WAITING) return Promise.resolve(null);

    const task = new Promise<string | null>(done => {
      const start = () => {
        if (signal?.aborted) {
          done(null);
          return;
        }
        running += 1;
        load(stationId)
          .then(image => done(typeof image === "string" && image.length <= 192 * 1024 && image.startsWith("data:image/") ? image : null))
          .catch(() => done(null))
          .finally(() => {
            running -= 1;
            while (running < 2 && waiting.length) waiting.shift()!();
          });
      };
      if (running < 2) start(); else waiting.push(start);
    });
    const guarded = task.then(image => {
      if (pending.get(stationId) === guarded) {
        pending.delete(stationId);
        if (!signal?.aborted && (image || signal)) {
          resolved.set(stationId, { image, expires: signal ? Date.now() + (image ? 10 * 60_000 : 30_000) : Infinity });
          if (resolved.size > MAX_RESOLVED) resolved.delete(resolved.keys().next().value!);
        }
      }
      return signal?.aborted ? null : image;
    });
    pending.set(stationId, guarded);
    return guarded;
  };
  return { resolve, reset: () => { resolved.clear(); pending.clear(); } };
}

const hostLogo = createStationLogoResolver(stationId => call<string | null>("resolve_radio_station_artwork", { stationId }));
export const resolveStationLogo = hostLogo.resolve;
export const resetStationLogoCache = hostLogo.reset;
