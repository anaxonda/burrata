import { stationCountries } from "./radio-countries";
import type { DiscoveryDestination } from "./search-results";

export interface DiscoveryTarget {
  song?: string;
  country?: string;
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
  if (available.includes("venues")) {
    const venues = /^venues (?:for|played by) (.+)$/i.exec(query)?.[1];
    if (venues && valid(venues)) return { destination: "venues", draft: venues, label: `Find venues played by ${venues}` };
  }
  if (available.includes("works")) {
    const composer = /^(?:works|compositions) by (.+)$/i.exec(query)?.[1];
    if (composer && valid(composer)) return { destination: "works", draft: composer, label: `Browse works by ${composer}` };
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
