import { stationCountries } from "./radio-countries";
import { PLACE_GENRE_LIMIT, PLACE_QUERY_LIMIT } from "./artist-places";
import type { DiscoveryDestination } from "./search-results";

export interface DiscoveryTarget {
  song?: string;
  country?: string;
  genre?: string;
  /** Concerts, starting on the venues view. */
  venues?: boolean;
}

type Shortcut = {
  destination: DiscoveryDestination;
  draft: string;
  label: string;
  target?: DiscoveryTarget;
};

/** Suggest one explicit alternative. The normal query, including its spelling
 * and chosen providers, always stays in the search box. */
export function discoveryShortcut(text: string, available: readonly DiscoveryDestination[]): Shortcut | null {
  if (!text || text.length > 520 || /[\n\r\u0000-\u001f]|:\/\//.test(text)) return null;
  const query = text.trim().replace(/\s+/g, " ");
  const valid = (value: string) => /[\p{L}\p{N}]/u.test(value) && Array.from(value).length <= 120;
  if (available.includes("concerts")) {
    const live = /^(?:find )?live (?:versions?|performances?) of (.+)$/i.exec(query);
    if (live) {
      const [song, artist, ...extra] = live[1]!.split(/ by /i);
      if (song && artist && !extra.length && valid(song) && valid(artist)) {
        return { destination: "concerts", draft: artist, target: { song }, label: `Find “${song}” in concerts by ${artist}` };
      }
    }
    const concerts = /^(?:concerts|live shows) (?:by|for) (.+)$/i.exec(query)?.[1];
    if (concerts && valid(concerts)) return { destination: "concerts", draft: concerts, label: `Browse concerts by ${concerts}` };
  }
  if (available.includes("concerts")) {
    const venues = /^venues (?:for|played by) (.+)$/i.exec(query)?.[1];
    if (venues && valid(venues)) return { destination: "concerts", draft: venues, target: { venues: true }, label: `Find venues played by ${venues}` };
  }
  if (available.includes("works")) {
    const composer = /^(?:works|compositions) by (.+)$/i.exec(query)?.[1];
    if (composer && valid(composer)) return { destination: "works", draft: composer, label: `Browse works by ${composer}` };
  }
  if (available.includes("places")) {
    // A suggestion only. The user still picks the exact place and can choose
    // worldwide popularity separately after seeing its scope.
    const artists = /^(?:(?:most )?popular )?(?:(.+?) )?(?:artists|musicians) (?:in|from) (.+)$/i.exec(query);
    if (artists) {
      const [, genre, place] = artists;
      if (place && valid(place) && Array.from(place).length >= 2 && Array.from(place).length <= PLACE_QUERY_LIMIT
        && (!genre || valid(genre) && Array.from(genre).length <= PLACE_GENRE_LIMIT)) {
        return { destination: "places", draft: place, target: genre ? { genre } : undefined,
          label: `Browse ${genre ? genre + " " : ""}artists in ${place}` };
      }
    }
  }
  if (available.includes("radio")) {
    const place = /^radio stations in (.+)$/i.exec(query)?.[1]?.toLowerCase();
    if (place && place.length <= 80) {
      const country = stationCountries().find(item => item.code.toLowerCase() === place || item.name.toLowerCase() === place);
      if (country) return { destination: "radio", draft: "", target: { country: country.code }, label: `Browse radio stations in ${country.name}` };
    }
  }
  return null;
}
