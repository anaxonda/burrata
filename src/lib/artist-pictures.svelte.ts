// "Show pictures" of artist lists, on unless turned off, and the picture of one artist in such a list.
import type { ArtworkLookup } from "./visible-artwork";

const key = "burrata.artist-pictures.v1";

function stored(): boolean {
  try { return localStorage.getItem(key) !== "off"; } catch { return true; }
}

let show = $state(stored());

export const artistPictures = {
  get show() { return show; },
  set show(value: boolean) {
    show = value;
    try { localStorage.setItem(key, value ? "on" : "off"); } catch { /* private window: lasts until closed */ }
  },
};

/** A wrong picture is worse than none: only one found through the artist's own or linked identities counts. A picture
 *  found by name alone, or from a server that does not say how it found it, is left out. */
export function linkedArtistPicture(
  call: <T>(command: string, args: Record<string, unknown>) => Promise<T>,
  artist: { provider: string; id: string },
): ArtworkLookup {
  return {
    key: `artist-linked:${artist.provider}:${artist.id}`,
    keepNone: true,
    load: async () => {
      const found = await call<{ imageUrl?: string | null; source?: string | null }>("get_artist_artwork", { artist: { provider: artist.provider, id: artist.id } });
      return found?.source && found.source !== "name" ? found.imageUrl ?? null : null;
    },
  };
}
