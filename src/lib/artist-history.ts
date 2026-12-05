import type { Track } from "./types";

/** One playback history row as returned by `search_playback_history`. */
export type ArtistHistoryEntry = { sessionId: string; playedAt: string; provider: string; track: Track };

export type ArtistHistoryIdentity = {
  /** Linked identities of the page as `provider:id` keys. */
  refs: ReadonlySet<string>;
  /** Folded names (page name and aliases). */
  names: ReadonlySet<string>;
};

export function foldArtistName(value: string): string {
  return value.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase()
    .replace(/&/g, " and ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

const lead = /^the\s+/u;
// Unambiguous credit joiners always split.
const strongJoin = /\s+(?:feat\.?|featuring|ft\.?|with|x)\s+|\s*[,;]\s*|\s+\/\s+/giu;
// "and" / "&" splits only when the right side is not a band-style "the ..." name,
// so "Herb Alpert & the Tijuana Brass" stays one credit.
const weakJoin = /\s+(?:and|&)\s+(?!the\s)/iu;

export function artistCreditParts(name: string): string[] {
  const parts = name.split(strongJoin).flatMap(part => part.split(weakJoin));
  return [...new Set(parts.map(part => foldArtistName(part).replace(lead, "")).filter(Boolean))];
}

export function buildArtistHistoryIdentity(refs: readonly { provider: string; id: string }[], names: readonly string[]): ArtistHistoryIdentity {
  return {
    refs: new Set(refs.filter(ref => ref.provider && ref.id).map(ref => `${ref.provider}:${ref.id}`)),
    names: new Set(names.map(name => foldArtistName(name).replace(lead, "")).filter(Boolean)),
  };
}

const record = (value: unknown): Record<string, unknown> =>
  value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};

function refKey(value: unknown): string | null {
  const row = record(value);
  const source = record(row.artist).id !== undefined ? record(row.artist) : row;
  return typeof source.provider === "string" && typeof source.id === "string" && source.id ? `${source.provider}:${source.id}` : null;
}

function creditNames(value: unknown): string[] {
  return Array.isArray(value) ? value.slice(0, 32).flatMap(row => {
    const credit = record(row);
    const name = typeof credit.name === "string" ? credit.name : typeof record(credit.artist).name === "string" ? record(credit.artist).name as string : "";
    return name ? [name] : [];
  }) : [];
}

/**
 * True when the track belongs to the artist: a linked identity appears in its
 * credits, or a credit/artist/albumArtist name equals the page name (or alias)
 * after folding, either whole or as one part of a joint credit. Substrings never
 * match: "Herb Alpert" does not match "Herb Alpert & the Tijuana Brass".
 */
export function trackMatchesArtist(track: Track, identity: ArtistHistoryIdentity): boolean {
  const provenance = record(track.provenance);
  const catalog = record(provenance.catalog);
  for (const list of [provenance.artistCredits, provenance.libraryArtistCredits, catalog.artists]) {
    if (!Array.isArray(list)) continue;
    for (const row of list.slice(0, 32)) {
      const key = refKey(row);
      if (key && identity.refs.has(key)) return true;
    }
  }
  const catalogArtist = refKey(provenance.catalogArtist);
  if (catalogArtist && identity.refs.has(catalogArtist)) return true;
  const names = [track.artist, track.albumArtist ?? "", ...creditNames(provenance.artistCredits), ...creditNames(provenance.libraryArtistCredits), ...creditNames(catalog.artists)];
  for (const name of names) {
    if (!name) continue;
    const whole = foldArtistName(name).replace(lead, "");
    if (identity.names.has(whole)) return true;
    if (artistCreditParts(name).some(part => identity.names.has(part))) return true;
  }
  return false;
}

export function filterArtistHistory(entries: readonly ArtistHistoryEntry[], identity: ArtistHistoryIdentity): ArtistHistoryEntry[] {
  return entries.filter(entry => trackMatchesArtist(entry.track, identity));
}

export function historyTrackKey(track: Track): string {
  return track.id || `${foldArtistName(track.artist)}|${foldArtistName(track.title)}`;
}

export type ArtistHistorySummary = {
  plays: number;
  distinctTracks: number;
  firstPlayed: string | null;
  lastPlayed: string | null;
  mostPlayed: { track: Track; count: number }[];
};

export function summarizeArtistHistory(entries: readonly ArtistHistoryEntry[], topCount = 5): ArtistHistorySummary {
  const counts = new Map<string, { track: Track; count: number; latest: number }>();
  let first: number | null = null, last: number | null = null;
  for (const entry of entries) {
    const time = Date.parse(entry.playedAt);
    if (Number.isFinite(time)) {
      if (first === null || time < first) first = time;
      if (last === null || time > last) last = time;
    }
    const key = historyTrackKey(entry.track);
    const row = counts.get(key);
    const stamp = Number.isFinite(time) ? time : 0;
    if (row) { row.count++; if (stamp > row.latest) { row.latest = stamp; row.track = entry.track; } }
    else counts.set(key, { track: entry.track, count: 1, latest: stamp });
  }
  const mostPlayed = [...counts.values()].sort((a, b) => b.count - a.count || b.latest - a.latest)
    .slice(0, topCount).map(({ track, count }) => ({ track, count }));
  return {
    plays: entries.length, distinctTracks: counts.size,
    firstPlayed: first === null ? null : new Date(first).toISOString(),
    lastPlayed: last === null ? null : new Date(last).toISOString(),
    mostPlayed,
  };
}

const dayKey = (date: Date) => `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;

export function historyDayLabel(playedAt: string, now: Date = new Date(), locale?: string): string {
  const date = new Date(playedAt);
  if (!Number.isFinite(date.getTime())) return "Unknown date";
  const key = dayKey(date);
  if (key === dayKey(now)) return "Today";
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (key === dayKey(yesterday)) return "Yesterday";
  return date.toLocaleDateString(locale, { weekday: "short", year: "numeric", month: "short", day: "numeric" });
}

export type ArtistHistoryDay = { key: string; label: string; entries: ArtistHistoryEntry[] };

/** Groups entries (already newest first) into consecutive local calendar days. */
export function groupHistoryByDay(entries: readonly ArtistHistoryEntry[], now: Date = new Date(), locale?: string): ArtistHistoryDay[] {
  const days: ArtistHistoryDay[] = [];
  for (const entry of entries) {
    const date = new Date(entry.playedAt);
    const key = Number.isFinite(date.getTime()) ? dayKey(date) : "unknown";
    const last = days[days.length - 1];
    if (last && last.key === key) last.entries.push(entry);
    else days.push({ key, label: historyDayLabel(entry.playedAt, now, locale), entries: [entry] });
  }
  return days;
}

export function historyPlayedTime(playedAt: string, locale?: string): { label: string; full: string } | null {
  const date = new Date(playedAt);
  if (!Number.isFinite(date.getTime())) return null;
  return { label: date.toLocaleTimeString(locale, { hour: "numeric", minute: "2-digit" }), full: date.toLocaleString(locale) };
}
