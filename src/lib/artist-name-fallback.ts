import type { ArtistProvider, ArtistRef, ArtistSearchResult } from "./artist-types";
import { normalizeArtistLookup } from "./album-navigation";
import { normalizeRecordingIsrc } from "./recording-information";

/**
 * Name-only artist pages (a radio song that never resolved to a catalog id): find the catalog artist by verified exact name.
 * A provider's candidate is accepted when it is the only exact normalised name match, or, among several homonyms, when
 * exactly one of them carries the song title. Nothing is guessed: no accepted candidate means the page stays name-only.
 */
export const NAME_FALLBACK_PROVIDERS: readonly ArtistProvider[] = ["musicbrainz", "youtube-music", "monochrome", "discogs"];

export interface NameFallbackDeps {
  providers?: readonly ArtistProvider[];
  guestEvidence?: {
    anchor: PublicArtistEvidence;
    catalog: (artist: ArtistRef, signal: AbortSignal) => Promise<PublicArtistEvidence>;
  };
  /** Use the official roster for homonyms, independent of typing suggestions. */
  musicbrainz: (name: string) => Promise<readonly ArtistSearchResult[]>;
  /** Catalog artist search for one provider (exact-name filtering happens here, not in the lookup). */
  suggest: (provider: ArtistProvider, name: string, signal: AbortSignal) => Promise<readonly ArtistSearchResult[]>;
  /** Titles used by the existing owner fallback. */
  titles: (artist: ArtistRef, signal: AbortSignal) => Promise<readonly string[]>;
}

export type NameFallbackResult =
  | { status: "resolved"; artist: ArtistRef; linked: ArtistRef[]; name: string }
  | { status: "ambiguous" | "none" };

const norm = (value: string) => normalizeArtistLookup(value);

export interface PublicArtistEvidence {
  isrcs?: readonly string[];
  releaseTitles?: readonly string[];
  trackTitles?: readonly string[];
}

const normalizedTitle = (title: string) => norm(title).replace(/[^\p{L}\p{N}]+/gu, " ").trim();
const genericTitle = /^(?:greatest hits|the best of|the very best of|best of|greatest|hits|collection|collections|anthology|the collection|singles|essentials|selected works|various artists|various|live|demo|demos|untitled|album|intro|interlude|outro|track|bonus|bonus track|hidden track|instrumental|self titled|eponymous|mixtape|mixtapes|compilation|skit|prelude|reprise)(?:[ ](?:vol|volume|part|pt|collection|[ivxlcdm]+|\d+))*$/u;

function distinctiveTitles(titles: readonly string[] | undefined, name: string): Set<string> {
  return new Set((titles ?? []).slice(0, 100).filter(title => title.length <= 500).map(normalizedTitle)
    .filter(title => title && title !== name && !genericTitle.test(title) &&
      (title.split(" ").length >= 2 || (title.match(/\p{L}/gu)?.length ?? 0) >= 6)));
}

function publicEvidence(evidence: PublicArtistEvidence, name: string) {
  const isrcs = new Set((evidence.isrcs ?? []).slice(0, 100).map(normalizeRecordingIsrc).filter(code => code !== null));
  return { isrcs, releases: distinctiveTitles(evidence.releaseTitles, name), tracks: distinctiveTitles(evidence.trackTitles, name) };
}

function commonCount(left: ReadonlySet<string>, right: ReadonlySet<string>): number {
  return [...left].filter(value => right.has(value)).length;
}

function exactArtists(rows: readonly ArtistSearchResult[], provider: ArtistProvider, name: string) {
  return [...new Map(rows.filter(row => row.artist.provider === provider && norm(row.name) === name)
    .map(row => [row.artist.id, row])).values()];
}

async function guestNameFallback(name: string, wanted: string, deps: NameFallbackDeps, signal: AbortSignal): Promise<NameFallbackResult> {
  const guest = deps.guestEvidence!;
  const foldedName = normalizedTitle(name);
  const anchor = publicEvidence(guest.anchor, foldedName);
  if (signal.aborted || !(anchor.isrcs.size || anchor.releases.size || anchor.tracks.size >= 2)) return { status: "none" };
  const providers = deps.providers ?? NAME_FALLBACK_PROVIDERS;
  const rosters = await Promise.all(providers.map(async provider => {
    const lookup = provider === "musicbrainz" ? deps.musicbrainz(name) : deps.suggest(provider, name, signal);
    try { return exactArtists(await lookup, provider, wanted); }
    catch { return null; }
  }));
  if (signal.aborted) return { status: "none" };
  if (rosters.some(rows => !rows || rows.length > 4)) return { status: "ambiguous" };
  const matches: ArtistSearchResult[] = [];
  for (const candidate of rosters.flatMap(rows => rows ?? [])) {
    if (signal.aborted) return { status: "none" };
    try {
      const found = publicEvidence(await guest.catalog(candidate.artist, signal), foldedName);
      if (commonCount(anchor.isrcs, found.isrcs) || commonCount(anchor.releases, found.releases) ||
          commonCount(anchor.tracks, found.tracks) >= 2) matches.push(candidate);
    } catch { return { status: "ambiguous" }; }
    if (matches.length > 1) return { status: "ambiguous" };
  }
  if (signal.aborted || !matches.length) return { status: "none" };
  // Only the anchor is chosen here. Cross-provider merging requires the public crosswalk.
  return { status: "resolved", artist: matches[0]!.artist, name: matches[0]!.name, linked: [] };
}

export async function resolveNameOnlyArtist(name: string, songTitle: string | null | undefined, deps: NameFallbackDeps, signal: AbortSignal): Promise<NameFallbackResult> {
  const wanted = norm(name);
  if (!wanted) return { status: "none" };
  if (deps.guestEvidence) return guestNameFallback(name, wanted, deps, signal);
  const title = songTitle ? norm(songTitle) : "";
  const providers = deps.providers ?? NAME_FALLBACK_PROVIDERS;
  const accepted = await Promise.all(providers.map(async provider => {
    const lookup = provider === "musicbrainz" ? deps.musicbrainz(name) : deps.suggest(provider, name, signal);
    const rows = await lookup.catch(() => [] as readonly ArtistSearchResult[]);
    const candidates = exactArtists(rows, provider, wanted);
    if (!candidates.length) return null;
    const carries = async (row: ArtistSearchResult) => Boolean(title) && (await deps.titles(row.artist, signal).catch(() => [])).some(item => norm(item) === title);
    if (candidates.length === 1) return { provider, row: candidates[0]!, corroborated: await carries(candidates[0]!) };
    const matching: ArtistSearchResult[] = [];
    for (const row of candidates) if (await carries(row)) matching.push(row);
    return matching.length === 1 ? { provider, row: matching[0]!, corroborated: true } : { provider, ambiguous: true as const };
  }));
  if (signal.aborted) return { status: "none" };
  const found = accepted.filter((item): item is { provider: ArtistProvider; row: ArtistSearchResult; corroborated: boolean } => Boolean(item && "row" in item && item.row));
  if (!found.length) return { status: accepted.some(item => item && "ambiguous" in item) ? "ambiguous" : "none" };
  // Several providers each offering a lone, unverified name match could be different people: trust only the corroborated ones.
  const trusted = (found.length === 1 ? found : found.filter(item => item.corroborated)).sort((a, b) => Number(b.corroborated) - Number(a.corroborated));
  if (!trusted.length) return { status: "ambiguous" };
  const [primary, ...rest] = trusted;
  return { status: "resolved", artist: primary!.row.artist, linked: rest.map(item => item.row.artist), name: primary!.row.name };
}
