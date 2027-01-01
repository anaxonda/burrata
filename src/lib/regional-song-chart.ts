import countrySlugs from "../../crates/burrata-service/data/regional-song-chart-countries.json";
import { territoryLabel } from "./territory-label";
import type { RegionalChart, RegionalChartEntry, RegionalChartSort } from "./regional-song-chart-types";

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
