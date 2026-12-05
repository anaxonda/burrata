export const DISPLAY_LINKED_ARTIST_CREDIT = Symbol("display linked artist credit");

import type { ArtistSearchResult } from "./artist-types";

function isLatin(name: string): boolean {
  const letters = name.match(/\p{L}/gu) ?? [];
  return letters.length > 0 && letters.every(letter => /\p{Script=Latin}/u.test(letter));
}

function displayLocale(locale: string): { language: string; script: string } {
  try {
    const normalized = new Intl.Locale(locale.trim().replaceAll("_", "-"));
    return { language: normalized.language, script: normalized.maximize().script ?? "Latn" };
  } catch {
    // WebView locale settings can be POSIX values such as C or C.UTF-8.
    return { language: "en", script: "Latn" };
  }
}

export function artistDisplayName(artist: ArtistSearchResult, aliases: readonly string[] = [], locale = "en") {
  const original = artist.name;
  if (artist.artist.provider !== "musicbrainz" || isLatin(original)) return { name: original };
  const { language, script } = displayLocale(locale);
  if (script !== "Latn") return { name: original };
  const candidates = (artist.nameAliases ?? []).filter(alias => isLatin(alias.name));
  const sortName = artist.sortName?.split(",").map(part => part.trim()).filter(Boolean).reverse().join(" ");
  const preferred = candidates.find(alias => alias.primary && alias.locale?.split("-")[0]?.toLowerCase() === language);
  const name = preferred?.name ?? candidates[0]?.name ?? aliases.find(isLatin) ?? (sortName && isLatin(sortName) ? sortName : original);
  return name === original ? { name } : { name, original };
}
