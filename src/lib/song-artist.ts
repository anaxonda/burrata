import type { ArtistRef, ArtistReleasePage, ArtistSearchPage, ArtistSearchResult } from "./artist-types";
import { canBrowseArtistCredit, completeSpotifyTrackCredits, foldCreditName, performerRole, trackCreditArtistRef, type SearchSourceState } from "./artist-navigation";
import { artistCreditNames } from "./track-display";
import { withDeadline } from "./deadline";
import type { Track } from "./types";

export type ArtistChoice = {
  id: string; name: string; provider?: ArtistRef["provider"]; detail?: string;
  artworkUrl?: string | null; followers?: number; topRelease?: string;
};
type Outcome = { artist: ArtistRef } | { choices: ArtistChoice[] } | null;

export function storedArtist(track: Track, sources: readonly SearchSourceState[]) {
  if (track.provider === "spotify") {
    const credits = completeSpotifyTrackCredits(track);
    return credits.length === 1 ? { provider: credits[0]!.provider, id: credits[0]!.id } : null;
  }
  const ref = trackCreditArtistRef(track, track.artist);
  return ref && (canBrowseArtistCredit(ref.provider, sources) || ref.provider === "spotify") ? ref : null;
}

export function performerChoices(track: Track, sources: readonly SearchSourceState[]): ArtistChoice[] {
  const data = track.provenance as { artistCredits?: unknown; catalog?: { artists?: unknown } } | undefined;
  const credits = [data?.artistCredits, data?.catalog?.artists].find((value): value is { name?: string; role?: unknown }[] => Array.isArray(value) && value.length > 0);
  if (!credits) return [];
  const names = [...new Set(credits.filter(c => typeof c?.name === "string" && performerRole(c.role))
    .map(c => String(c.name).trim()).filter(Boolean))];
  if (names.length < 2 || !names.every(name => foldCreditName(track.artist).includes(foldCreditName(name)))) return [];
  return names.map(name => ({ name, id: name, ...storedArtist({ ...track, artist: name }, sources) }));
}

function exactRows(page: ArtistSearchPage, name: string) {
  const wanted = foldCreditName(name);
  const rows = new Map<string, ArtistSearchResult>();
  for (const row of page.results ?? []) {
    if (row.artist?.provider === "musicbrainz" && row.artist.id &&
      [row.name, ...(row.nameAliases ?? []).map(alias => alias.name)].some(value => value && foldCreditName(value) === wanted)) {
      rows.set(row.artist.id, row);
    }
  }
  return [...rows.values()];
}

type Reads = {
  search: (name: string) => Promise<ArtistSearchPage>;
  recording: (candidates: ArtistRef[]) => Promise<ArtistRef | null>;
  radio: () => Promise<ArtistRef | null>;
  library: () => Promise<ArtistRef | null>;
  releases: (artist: ArtistRef) => Promise<ArtistReleasePage>;
};

/** The MusicBrainz artist that the song's own recording proves, never one that only shares the
 * name: old record labels credit many performers whose names others carry too. */
export async function provenArtist(track: Track, reads: Pick<Reads, "search" | "recording">, budget = 2900): Promise<ArtistRef | null> {
  const name = track.artist.trim();
  const proof = reads.search(name).then(async page => {
    const candidates = exactRows(page, name).map(row => row.artist);
    const found = candidates.length ? await reads.recording(candidates) : null;
    return found?.provider === "musicbrainz" ? found : null;
  });
  return withDeadline(proof, budget, "").catch(() => null);
}

// A failed or truncated discography is unknown, never proof that a namesake has no releases.
export async function resolveSongArtist(track: Track, reads: Reads, signal: AbortSignal, budget = 2900): Promise<Outcome> {
  if (signal.aborted) return null;
  const name = track.artist.trim();
  const candidates: ArtistRef[] = [];
  let choices: ArtistChoice[] = [];
  let bestAlternative: ArtistRef | null = null;
  function fallback(): Outcome {
    if (bestAlternative) return { artist: bestAlternative };
    if (choices.length < 2) return null;
    return { choices: choices.map(choice => choice.detail && choices.some(other => other !== choice && other.detail === choice.detail)
      ? { ...choice, detail: choice.detail + " · " + choice.id } : choice) };
  }
  const search = reads.search(name).then(async page => {
    if (signal.aborted) return null;
    const rows = exactRows(page, name);
    candidates.push(...rows.map(row => row.artist));
    choices = rows.map(row => ({ ...row.artist, name: row.name,
      detail: [row.disambiguation, row.artistType, row.country, row.beginDate].filter(Boolean).join(" · ") || row.artist.id }));
    if (!rows.length) {
      // Keep band names intact when the whole name matches.
      const parts = artistCreditNames(name.replace(/\s+(?:feat\.?|ft\.?|featuring|with|vs\.?)\s+/gi, ", "));
      if (parts.length > 1) choices = [...new Set(parts)].map(name => ({ name, id: name }));
    }
    if (!rows.length || rows.length > 5) return null;
    const pages = await Promise.all(rows.map(row => reads.releases(row.artist).catch(() => null)));
    const title = foldCreditName(track.title);
    const confirmed = pages.map(page => !!title && page?.items.some(item =>
      item.tracks?.some(t => foldCreditName(t.title) === title) || item.primaryType === "Single" && foldCreditName(item.title) === title));
    const active = pages.map(page => !!page?.items.length);
    for (const [index, choice] of choices.entries()) {
      const release = pages[index]?.items[0]?.title;
      if (release) choice.detail = [choice.detail === choice.id ? "" : choice.detail, release].filter(Boolean).join(" · ");
    }
    if (pages.some(page => !page || (!page.items.length && (page.nextCursor || page.warnings?.length)))) return null;
    const matches = confirmed.some(Boolean) ? confirmed : active;
    return matches.filter(Boolean).length === 1 ? rows[matches.indexOf(true)]!.artist : null;
  }).catch(() => null);
  const library = reads.library().catch(() => null);
  const evidence = Promise.any([reads.radio(), reads.recording(candidates)].map(async read => {
    const ref = await read;
    if (!ref) throw new Error();
    return ref;
  })).catch(() => null);
  // Keep the best fallback ready while recording evidence has the full deadline.
  const alternatives = search.then(async match => {
    if (match) bestAlternative = match;
    else if (choices.length < 2) {
      const known = await library;
      if (known && (!candidates.length || candidates.some(c => c.provider === known.provider && c.id === known.id))) bestAlternative = known;
    }
    return fallback();
  });
  const resolve = async (): Promise<Outcome> => {
    const ref = await evidence;
    return ref ? { artist: ref } : alternatives;
  };
  const result = await withDeadline(resolve(), budget, "").catch(fallback);
  return signal.aborted ? null : result;
}
