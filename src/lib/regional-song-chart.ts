import countrySlugs from "../../crates/burrata-service/data/regional-song-chart-countries.json";
import { territoryLabel } from "./territory-label";
import { CHART_PAGE_SIZE, type RegionalChart, type RegionalChartEntry, type RegionalChartSort, type RegionalChartState } from "./regional-song-chart-types";
import { defaultState, type ListFilterSpec, type ListFilterState } from "./list-filters";
import { broadcast } from "./radio-song-identity";
import { sha256Hex } from "./sha256";
import type { Track } from "./types";

const slugs: Record<string, string> = countrySlugs;
const source = "https://www.shazam.com/charts/top-200/";
export const CHART_SIZE = 200;
export const regionalChartCountries = Object.keys(slugs)
  .map(code => ({ code, label: territoryLabel(code) }))
  .sort((a, b) => a.label.localeCompare(b.label) || a.code.localeCompare(b.code));

export function hasRegionalChart(countryCode: string): boolean {
  return Object.prototype.hasOwnProperty.call(slugs, countryCode);
}

export function chartSourceUrl(raw: string, countryCode: string): string | undefined {
  const slug = countryCode === "world" ? "world" : hasRegionalChart(countryCode) ? slugs[countryCode] : "";
  if (!slug) return;
  try {
    // The shared directory already stores canonical URL path segments.
    const expected = `${source}${slug}`;
    const candidate = new URL(raw);
    if (candidate.href === expected) return candidate.href;
  } catch { /* Omit an invalid provider link. */ }
}

function chartRank(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= CHART_SIZE;
}

export function isRegionalChart(result: RegionalChart, countryCode: string): boolean {
  if (result?.countryCode !== countryCode || result.windowDays !== 7
    || !/^\d{4}-\d{2}-\d{2}$/.test(result.asOf)
    || !Array.isArray(result.entries) || result.entries.length !== CHART_SIZE) return false;
  const date = new Date(`${result.asOf}T00:00:00Z`);
  if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== result.asOf) return false;
  const distinct = new Set<number>();
  const matchedWorldRanks = new Set<number>();
  for (const row of result.entries) {
    if (!chartRank(row?.rank) || distinct.has(row.rank) || typeof row.artist !== "string" || !row.artist.trim()
      || typeof row.title !== "string" || !row.title.trim()) return false;
    if (row.comparison === "matched") {
      if (!chartRank(row.worldRank) || matchedWorldRanks.has(row.worldRank)) return false;
      matchedWorldRanks.add(row.worldRank);
    } else if (!["unmatched", "ambiguous"].includes(row.comparison) || row.worldRank !== null) {
      return false;
    }
    distinct.add(row.rank);
  }
  return true;
}

export function regionalRankGap(row: RegionalChartEntry): number | null {
  return row.comparison === "matched" && row.worldRank !== null ? row.worldRank - row.rank : null;
}

export function sortRegionalChart(rows: readonly RegionalChartEntry[], mode: RegionalChartSort): RegionalChartEntry[] {
  if (mode === "unmatched") return rows.filter(row => row.comparison === "unmatched").sort((a, b) => a.rank - b.rank);
  if (mode === "higher") return rows.filter(row => (regionalRankGap(row) ?? 0) > 0)
    .sort((a, b) => (regionalRankGap(b) ?? 0) - (regionalRankGap(a) ?? 0) || a.rank - b.rank);
  return [...rows].sort((a, b) => a.rank - b.rank);
}

/** The chart's own choices, for the shared filter window of the page that shows it. */
export const chartFilterSpec: ListFilterSpec = {
  id: "regional-chart", unsaved: true,
  sorts: [
    { id: "country", label: "Country rank", fixed: true },
    { id: "higher", label: "More popular here than worldwide", fixed: true },
    { id: "unmatched", label: "Not in the worldwide chart", fixed: true },
  ],
  extras: [{ id: "country", label: "Country", section: "show", none: "", transient: true,
    choices: [{ id: "", label: "Choose a country" }, ...regionalChartCountries.map(option => ({ id: option.code, label: option.label }))] }],
};

export function chartFilterState(chart: RegionalChartState): ListFilterState {
  return { ...defaultState(chartFilterSpec), sort: chart.sort, extras: { country: chart.countryCode } };
}

/** Another country starts over; another order starts at the top of the same chart. */
export function applyChartFilter(chart: RegionalChartState, next: ListFilterState): RegionalChartState {
  // Reset in the window keeps the country: a chart needs one.
  const countryCode = next.extras.country || chart.countryCode;
  const sort = (next.sort || "country") as RegionalChartSort;
  if (countryCode !== chart.countryCode && hasRegionalChart(countryCode)) {
    return { countryCode, result: null, sort, visible: CHART_PAGE_SIZE, from: chart.from };
  }
  return sort === chart.sort ? chart : { ...chart, sort, visible: CHART_PAGE_SIZE };
}

/** A chart row as a song named but not yet matched to a recording: the same identity a radio observation
 *  of it has, so playing, liking and adding it work as they do for a song heard on the radio. */
export function chartSongTrack(row: Pick<RegionalChartEntry, "artist" | "title">, countryCode: string): Track {
  const artist = row.artist.trim(), title = row.title.trim();
  const providerId = sha256Hex(`${artist.toLowerCase()}\n${title.toLowerCase()}`);
  return broadcast({
    id: `radio_song:${providerId}`, provider: "radio_song", providerId, sourceUrl: "", artist, title, favorite: false,
    provenance: { sourceKind: "radioSong", identity: "chart entry; no catalog recording confirmed", catalogVerified: false, chartCountry: countryCode },
  });
}

/** The worldwide part of a row's second line; nothing when there is no rank to show. */
export function chartRankText(row: RegionalChartEntry): string | null {
  return row.comparison === "matched" && row.worldRank !== null ? `#${row.worldRank} worldwide` : null;
}
