import { verifiedLiveArtist, type LiveArtist } from "./live-concerts";

/** Whether Relisten lists a MusicBrainz artist, asked once per run. Artist pages show Concerts only then. */
const asked = new Map<string, Promise<LiveArtist | null>>();

export function relistenHas(mbid: string, call: <T>(command: string, args: Record<string, unknown>) => Promise<T>): Promise<LiveArtist | null> {
  let found = asked.get(mbid);
  if (!found) {
    found = Promise.resolve(call<{ artists?: LiveArtist[] } | undefined>("search_live_artists", { query: mbid, limit: 5 }))
      .then(result => verifiedLiveArtist(result?.artists ?? [], mbid));
    asked.set(mbid, found);
    found.catch(() => asked.delete(mbid));
  }
  return found;
}
