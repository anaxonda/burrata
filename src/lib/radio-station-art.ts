import { call } from "./api";

/** A station logo the page may load directly. Plain-http logos are blocked by the page's image policy (and
 *  would be mixed content over https), so they are never used as-is: the host fetches them instead
 *  (`resolve_radio_station_artwork`) and hands back a data image. */
export function directStationLogo(url: string | null | undefined): string {
  if (!url) return "";
  return /^(https:|data:image\/)/i.test(url.trim()) ? url.trim() : "";
}

/** What a live station shows as its picture: the identified song's artwork, else the station logo, else
 *  nothing (the caller draws the placeholder). */
export function radioCover(input: { songArtwork?: string | null; stationLogo?: string | null }): string | null {
  return input.songArtwork || input.stationLogo || null;
}

const resolved = new Map<string, Promise<string | null>>();
let running = 0;
const waiting: Array<() => void> = [];

/** The host-resolved logo of one station, cached; one lookup runs at a time (the host allows each eight seconds including its own queue, so parallel ones starve) so a long station list
 *  does not flood the host. */
export function resolveStationLogo(stationId: string): Promise<string | null> {
  const known = resolved.get(stationId);
  if (known) return known;
  const task = new Promise<string | null>(done => {
    const start = () => {
      running += 1;
      call<string | null>("resolve_radio_station_artwork", { stationId })
        .then(image => done(typeof image === "string" && image.startsWith("data:image/") ? image : null))
        .catch(() => done(null))
        .finally(() => { running -= 1; waiting.shift()?.(); });
    };
    if (running < 1) start(); else waiting.push(start);
  });
  resolved.set(stationId, task);
  task.then(image => { if (!image) resolved.delete(stationId); });
  return task;
}

export function resetStationLogoCache() { resolved.clear(); }
