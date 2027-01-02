import type { ArtistBiographyOption, ArtistImageOption, ArtistProfile, ArtistRef, ArtistReleaseRef } from "./artist-types";

/** Matches the backend defaults: MusicBrainz-linked sources first, then the old built-in order. */
export const DEFAULT_BIOGRAPHY_ORDER = ["wikipedia", "discogs", "lastfm", "youtube-music", "monochrome", "spotify"] as const;
export const DEFAULT_IMAGE_ORDER = ["wikimedia", "discogs", "lastfm", "youtube-music", "monochrome", "spotify"] as const;

const shortNames: Record<string, string> = {
  wikipedia: "Wikipedia", wikimedia: "Wikimedia Commons", discogs: "Discogs", lastfm: "Last.fm",
  "youtube-music": "YouTube Music", monochrome: "Monochrome", spotify: "Spotify", lidarr: "Lidarr metadata",
};
const choiceLabels: Record<string, string> = {
  wikipedia: "Wikipedia (via MusicBrainz)", wikimedia: "Wikimedia Commons (via MusicBrainz)",
};

/** Short name shown beside "Biography ·". */
export function artistSourceName(id: string): string {
  return shortNames[id] ?? id;
}

/** Label for settings and the per-artist switcher; marks MusicBrainz-linked sources. */
export function artistSourceLabel(id: string): string {
  return choiceLabels[id] ?? artistSourceName(id);
}

/** Normalize a display label ("YouTube Music", "Last.fm") to a source id. */
export function artistSourceId(label: string): string {
  return label.trim().toLowerCase().replace(/\./g, "").replace(/\s+/g, "-");
}

/** The user's order first, then any remaining default sources, without duplicates. */
export function effectiveOrder(order: readonly string[] | null | undefined, defaults: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of [...(order ?? []), ...defaults]) {
    if (id && !seen.has(id)) { seen.add(id); out.push(id); }
  }
  return out;
}

function rank(order: readonly string[], source: string): number {
  const index = order.indexOf(source);
  return index < 0 ? order.length : index;
}

/** All biographies for the profile, falling back to the single chosen one from older responses. */
export function biographyOptions(profile: Pick<ArtistProfile, "biography" | "biographySource" | "biographies"> | null | undefined): ArtistBiographyOption[] {
  if (!profile) return [];
  const listed = (profile.biographies ?? []).filter(option => option.text.trim());
  if (listed.length) return listed;
  return profile.biography?.trim() ? [{ source: artistSourceId(profile.biographySource ?? "unknown"), text: profile.biography }] : [];
}

export function imageOptions(profile: Pick<ArtistProfile, "imageUrl" | "images"> | null | undefined): ArtistImageOption[] {
  if (!profile) return [];
  const listed = (profile.images ?? []).filter(option => option.url);
  if (listed.length) return listed;
  return profile.imageUrl ? [{ source: "unknown", url: profile.imageUrl }] : [];
}

/** The per-artist choice wins when that source still has data; otherwise the global order decides. */
function pick<T extends { source: string }>(options: readonly T[], order: readonly string[], choice?: string | null): T | undefined {
  const chosen = choice ? options.find(option => option.source === choice) : undefined;
  if (chosen) return chosen;
  return options.reduce<T | undefined>((best, option) =>
    !best || rank(order, option.source) < rank(order, best.source) ? option : best, undefined);
}

export function selectBiography(profile: ArtistProfile | null | undefined, order: readonly string[] | null | undefined, choice?: string | null) {
  const options = biographyOptions(profile);
  return { options, selected: pick(options, effectiveOrder(order, DEFAULT_BIOGRAPHY_ORDER), choice) };
}

export function selectImage(profile: ArtistProfile | null | undefined, order: readonly string[] | null | undefined, choice?: string | null) {
  const options = imageOptions(profile);
  return { options, selected: pick(options, effectiveOrder(order, DEFAULT_IMAGE_ORDER), choice) };
}

export type ArtistSourcePrefs = {
  biographyOrder?: readonly string[] | null; imageOrder?: readonly string[] | null;
  biographyChoice?: string | null; imageChoice?: string | null;
};

/**
 * The single place the displayed biography and photo are chosen: returns the
 * profile with `biography`, `biographySource` and `imageUrl` set from the user's
 * order (or the per-artist choice). Profiles without alternatives are unchanged.
 */
export function applyArtistSources(profile: ArtistProfile | null, prefs: ArtistSourcePrefs): ArtistProfile | null {
  if (!profile) return profile;
  const bio = selectBiography(profile, prefs.biographyOrder, prefs.biographyChoice).selected;
  const image = selectImage(profile, prefs.imageOrder, prefs.imageChoice).selected;
  return {
    ...profile,
    biography: bio ? bio.text : profile.biography,
    biographySource: bio ? (bio.source === "unknown" ? profile.biographySource : artistSourceName(bio.source)) : profile.biographySource,
    imageUrl: image ? image.url : profile.imageUrl,
  };
}

/** The Wikipedia page for the artist when known, whichever biography is displayed. */
export function wikipediaUrl(profile: Pick<ArtistProfile, "links" | "biographies"> | null | undefined): string | null {
  if (!profile) return null;
  const fromBiography = profile.biographies?.find(option => option.source === "wikipedia" && option.url)?.url;
  if (fromBiography && isWikipediaUrl(fromBiography)) return fromBiography;
  return profile.links.find(item => isWikipediaUrl(item.url))?.url ?? null;
}

function isWikipediaUrl(raw: string): boolean {
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && (url.hostname === "wikipedia.org" || url.hostname.endsWith(".wikipedia.org"));
  } catch {
    return false;
  }
}

const storageKey = "burrata.artist.source-choices.v1";
type Choices = Record<string, { biography?: string; image?: string }>;

function readChoices(): Choices {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    return value && typeof value === "object" && !Array.isArray(value) ? value as Choices : {};
  } catch {
    return {};
  }
}

/** Remembered per-artist source choice, keyed by the canonical artist key ("musicbrainz:<id>"). */
export function readArtistSourceChoice(artistKey: string, kind: "biography" | "image"): string | null {
  const value = readChoices()[artistKey]?.[kind];
  return typeof value === "string" ? value : null;
}

export function saveArtistSourceChoice(artistKey: string, kind: "biography" | "image", source: string | null) {
  try {
    const all = readChoices();
    const entry = { ...(all[artistKey] ?? {}) };
    if (source) entry[kind] = source; else delete entry[kind];
    if (Object.keys(entry).length) all[artistKey] = entry; else delete all[artistKey];
    localStorage.setItem(storageKey, JSON.stringify(all));
  } catch {
    // Source choices are optional when browser storage is unavailable.
  }
}

/** Monochrome needs the artist's identity along with a release; a search result carries it only in its credits. */
export function releaseArtist(release: ArtistReleaseRef, artist?: ArtistRef): ArtistRef | undefined {
  if (artist || release.release.provider !== "monochrome") return artist;
  return release.credits.find(credit => credit.artist)?.artist ?? undefined;
}
