import { searchFold } from "./search-fold";

/** True when every word typed in a list filter appears in one of the fields (case- and accent-insensitive). */
export function matchesListFilter(query: string, ...fields: Array<string | null | undefined>): boolean {
  const words = searchFold(query).split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const haystack = searchFold(fields.filter(Boolean).join(" "));
  return words.every(word => haystack.includes(word));
}
