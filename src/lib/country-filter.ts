// "Country" of artist lists: the shared multiple-choice filter, with how many artists each country has.
import type { ExtraFilter } from "./list-filters";

/** Artists without a stored country. The list value cannot be empty, so it has a name of its own. */
export const UNKNOWN_COUNTRY = "unknown";
export interface CountryCount { code: string; count: number }

let regions: Intl.DisplayNames | undefined;
export const countryName = (code: string) => !code || code === UNKNOWN_COUNTRY ? "Unknown"
  : (regions ??= new Intl.DisplayNames(["en"], { type: "region" })).of(code) ?? code;

/** Most artists first, Unknown last. A chosen country stays listed when nothing else matches it now. */
export function countryFilter(counts: readonly CountryCount[], chosen: readonly string[]): ExtraFilter {
  const rows = counts.map(row => ({ id: row.code || UNKNOWN_COUNTRY, count: row.count }));
  for (const id of chosen) if (!rows.some(row => row.id === id)) rows.push({ id, count: 0 });
  rows.sort((a, b) => Number(a.id === UNKNOWN_COUNTRY) - Number(b.id === UNKNOWN_COUNTRY) || b.count - a.count);
  return { id: "country", label: "Country", section: "type", none: "", transient: true, multi: { search: true }, placeholder: "Find a country",
    choices: rows.map(row => ({ id: row.id, label: `${countryName(row.id)} (${row.count.toLocaleString("en-US")})` })) };
}

/** The codes a server is asked for: "" stands for unknown. */
export const countryCodes = (chosen: readonly string[]) => chosen.map(id => id === UNKNOWN_COUNTRY ? "" : id);
