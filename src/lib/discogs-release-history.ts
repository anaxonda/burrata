import type { ArtistReleaseRef } from "./artist-types";
import { territoryLabel } from "./territory-label";

export interface DiscogsHistoryMaster {
  masterId: string;
  sourceUrl: string;
}

export interface DiscogsHistoryVersion {
  id: string;
  title: string;
  year: number | null;
  market: string | null;
  label: string | null;
  catalogNumber: string | null;
  format: string | null;
  sourceUrl: string;
}

export interface DiscogsHistoryPage {
  items: DiscogsHistoryVersion[];
  nextCursor: string | null;
  total: number | null;
  partial: boolean;
}

export type LoadDiscogsHistory = (master: DiscogsHistoryMaster, cursor: string | null, signal: AbortSignal) => Promise<DiscogsHistoryPage>;

function validDiscogsId(id: unknown): id is string {
  return typeof id === "string" && /^[1-9]\d{0,19}$/.test(id) && BigInt(id) <= 18446744073709551615n;
}

export function discogsHistoryMaster(release: Pick<ArtistReleaseRef, "release" | "sourceUrl">): DiscogsHistoryMaster | null {
  const { provider, id } = release.release;
  if (provider !== "discogs" || !validDiscogsId(id)) return null;
  const sourceUrl = `https://www.discogs.com/master/${id}`;
  return release.sourceUrl === sourceUrl ? { masterId: id, sourceUrl } : null;
}

function knownText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const text = value.normalize("NFKC").trim().replace(/\s+/g, " ");
  return text && !/^(?:unknown|n\/?a|none|0000|[-?]+)$/i.test(text) ? text : null;
}

export function readDiscogsHistoryPage(page: DiscogsHistoryPage): DiscogsHistoryPage {
  if (!page || !Array.isArray(page.items) || page.items.length > 100 || typeof page.partial !== "boolean"
    || page.nextCursor !== null && (typeof page.nextCursor !== "string" || !page.nextCursor || page.nextCursor.length > 512)
    || page.total !== null && (!Number.isSafeInteger(page.total) || page.total < 0)) {
    throw new Error("Invalid Discogs history response");
  }
  const items = page.items.flatMap((row) => {
    if (!row || !validDiscogsId(row.id) || typeof row.title !== "string" || !row.title.trim()) return [];
    const sourceUrl = `https://www.discogs.com/release/${row.id}`;
    if (row.sourceUrl !== sourceUrl) return [];
    const market = knownText(row.market);
    return [{
      id: row.id,
      title: row.title.trim(),
      year: row.year != null && Number.isInteger(row.year) && row.year >= 1 && row.year <= 9999 ? row.year : null,
      market: market ? territoryLabel(market) : null,
      label: knownText(row.label),
      catalogNumber: knownText(row.catalogNumber),
      format: knownText(row.format),
      sourceUrl,
    }];
  });
  return { ...page, items, partial: page.partial || items.length !== page.items.length };
}

function addMarket(markets: Map<string, string>, market: string | null) {
  if (market) {
    const key = market.toLowerCase();
    if (!markets.has(key)) markets.set(key, market);
  }
}

const sortedMarkets = (markets: Map<string, string>) => [...markets.values()].sort((a, b) => a.localeCompare(b));

export function summarizeDiscogsHistory(versions: readonly DiscogsHistoryVersion[]) {
  let firstYear: number | null = null;
  let undated = 0;
  let unknownMarket = 0;
  let firstMarkets = new Map<string, string>();
  const markets = new Map<string, string>();
  const decades = new Map<number, { groups: Set<string>; markets: Map<string, string> }>();

  for (const version of versions) {
    const { id, year, market, label, catalogNumber } = version;
    if (!market) unknownMarket++;
    addMarket(markets, market);
    if (year === null) { undated++; continue; }

    if (firstYear === null || year < firstYear) {
      firstYear = year;
      firstMarkets = new Map();
    }
    if (year === firstYear) addMarket(firstMarkets, market);

    const decade = Math.floor(year / 10) * 10;
    const existing = decades.get(decade) ?? { groups: new Set<string>(), markets: new Map<string, string>() };
    // Normalize formatting only. Suffixes and digits can identify distinct pressings.
    const family = catalogNumber?.toLowerCase().replace(/[\s\p{Dash_Punctuation}]+/gu, "");
    const imprint = label && !/^not on label\b/i.test(label) ? label.toLowerCase() : null;
    const key = market && imprint && family ? JSON.stringify([year, market.toLowerCase(), imprint, family]) : id;
    existing.groups.add(key);
    addMarket(existing.markets, market);
    decades.set(decade, existing);
  }

  return {
    firstYear, firstMarkets: sortedMarkets(firstMarkets), markets: sortedMarkets(markets), undated, unknownMarket,
    decades: [...decades.entries()].sort(([a], [b]) => a - b).map(([year, data]) => ({
      year, groups: data.groups.size, markets: sortedMarkets(data.markets),
    })),
  };
}

export function discogsHistoryFailure(error: unknown): "unsupported" | "denied" | "retry" | null {
  const failure = error as { name?: unknown; code?: unknown; message?: unknown; status?: unknown } | null;
  const code = String(failure?.code);
  if (failure?.name === "AbortError") return null;
  if (["UNKNOWN_TOOL", "UNKNOWN_COMMAND", "UNSUPPORTED_ON_WEB"].includes(code)) return "unsupported";
  if (["NOT_ALLOWED_FOR_THIS_DEVICE", "TOKEN_SCOPE_DENIED", "PERMISSION_DENIED", "REMOTE_FORBIDDEN", "FORBIDDEN"].includes(code)
    || failure?.status === 401 || failure?.status === 403) return "denied";
  const message = typeof error === "string" ? error : failure?.message;
  return typeof message === "string" && /\b(?:unknown (?:tool|command)|command .*not found)\b/i.test(message)
    ? "unsupported" : "retry";
}
