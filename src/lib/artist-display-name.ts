export const DISPLAY_LINKED_ARTIST_CREDIT = Symbol("display linked artist credit");

import type { ArtistSearchResult } from "./artist-types";

function isLatin(name: string): boolean {
  const letters = name.match(/\p{L}/gu) ?? [];
  return letters.length > 0 && letters.every(letter => /\p{Script=Latin}/u.test(letter));
}

export function artistDisplayName(artist: ArtistSearchResult, aliases: readonly string[] = [], locale = "en") {
  const original = artist.name;
  if (artist.artist.provider !== "musicbrainz" || isLatin(original)) return { name: original };
  const uiLocale = new Intl.Locale(locale);
  if (uiLocale.maximize().script !== "Latn") return { name: original };
  const language = uiLocale.language;
  const candidates = (artist.nameAliases ?? []).filter(alias => isLatin(alias.name));
  const sortName = artist.sortName?.split(",").map(part => part.trim()).filter(Boolean).reverse().join(" ");
  const preferred = candidates.find(alias => alias.primary && alias.locale?.split("-")[0]?.toLowerCase() === language);
  const name = preferred?.name ?? candidates[0]?.name ?? aliases.find(isLatin) ?? (sortName && isLatin(sortName) ? sortName : original);
  return name === original ? { name } : { name, original };
}
