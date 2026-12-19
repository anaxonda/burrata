import { artistCatalogKey } from "./artist-catalog";
import type { ArtistProfile, ArtistProvider, ArtistRef } from "./artist-types";

export const identityProviders: readonly ArtistProvider[] = [
  "musicbrainz", "youtube-music", "spotify", "bandcamp", "discogs", "monochrome",
];

export type ArtistLinkingEvidence =
  | { rule: "X"; sources?: string[] }
  | { rule: "I" | "E1"; isrcs?: string[] }
  | { rule: "R1" | "R2" | "E2"; releases?: string[] }
  | { rule: "T2" | "T3" | "E3"; recordings?: string[] }
  | { rule: "U"; reason?: string }
  | { rule: "M"; matches?: string[] };

export type ArtistCorroboration =
  | { status: "linked"; artist: ArtistRef; evidence: ArtistLinkingEvidence }
  | { status: "possible"; artists: ArtistRef[] }
  | { status: "autoLinkRemoved"; artist: ArtistRef; candidates: ArtistRef[] }
  | { status: "contradictionAutoUnlinked"; artist: ArtistRef; reasons: string[] }
  | { status: "manuallyLinked"; artist: ArtistRef }
  | { status: "notLinked" | "manuallyUnlinked" };

export interface AutoArtistLinkRecord {
  artist: ArtistRef;
  evidence: ArtistLinkingEvidence;
  verifiedAt?: number;
  settingsSignature?: string;
}

export interface ArtistOverrides {
  links: ArtistRef[];
  unlinks: ArtistRef[];
  autoLinks?: AutoArtistLinkRecord[];
}

export type ArtistOverrideDecision = "link" | "unlink" | "clear";

export function evidenceKindLabel(kind: string): string {
  switch (kind) {
    case "X":
      return "Linked via cross-reference (X)";
    case "I":
    case "E1":
      return "Linked via shared ISRC (I)";
    case "R1":
      return "Linked via shared release title (R1)";
    case "R2":
    case "E2":
      return "Linked via shared releases (R2)";
    case "T2":
      return "Linked via shared track titles (T2)";
    case "T3":
    case "E3":
      return "Linked via shared recordings (T3)";
    case "U":
      return "Linked via unique artist name (U)";
    case "M":
      return "Linked by matching releases (M)";
    case "manual":
      return "Linked manually";
    case "musicbrainz":
      return "Linked via MusicBrainz (X)";
    default:
      return `Linked (${kind})`;
  }
}

export function evidenceTooltip(providerName: string, evidence?: ArtistLinkingEvidence | string | null): string {
  const kind = typeof evidence === "string" ? evidence : evidence?.rule;
  if (!kind) return `${providerName}: Linked`;
  return `${providerName}: ${evidenceKindLabel(kind)}`;
}

export function artistCorroborationSeed(profile: ArtistProfile) {
  const artist = profile.artist.artist;
  const releases = (profile.releases?.items ?? [])
    .filter(row => row.release.provider === artist.provider && row.title.length <= 1024)
    .slice(0, 100)
    .map(row => ({
      title: row.title, year: row.year, trackCount: row.trackCount,
      single: row.primaryType?.toLowerCase() === "single",
    }));
  const recordings = (profile.topTracks ?? []).filter(track =>
    (track.provider === artist.provider || (artist.provider === "youtube-music" && track.provider === "youtube"))
    && track.title.length <= 1024,
  ).slice(0, 100).map(track => {
    const provenance = track.provenance as { releaseId?: unknown; albumBrowseId?: unknown } | null;
    const release = [provenance?.releaseId, provenance?.albumBrowseId, track.album]
      .find(id => typeof id === "string" && !!id.trim() && id.length <= 1024);
    return {
      title: track.title, durationSeconds: track.durationSeconds,
      isrc: track.isrc && track.isrc.length <= 32 ? track.isrc : undefined,
      releaseId: release,
    };
  });
  const externalUrls = (profile.links ?? [])
    .map(link => link.url)
    .filter(url => typeof url === "string" && url.length <= 512)
    .slice(0, 64);
  const genres = [...(profile.genres ?? []), ...(profile.tags ?? [])]
    .filter(value => typeof value === "string" && value.length <= 128)
    .slice(0, 32);
  return {
    artist, name: profile.artist.name,
    aliases: artist.provider === "musicbrainz" ? profile.aliases.filter(alias => alias.length <= 512).slice(0, 32) : [],
    catalog: {
      releases,
      recordings,
      externalUrls,
      country: profile.artist.country ?? undefined,
      genres,
    },
  };
}

export type ArtistCorroborationSeed = ReturnType<typeof artistCorroborationSeed>;
export type ArtistCorroborationLookup = (
  seed: ArtistCorroborationSeed,
  provider: ArtistProvider,
  signal: AbortSignal,
) => Promise<ArtistCorroboration>;

export function corroborationMatchesRoute(profile: ArtistProfile, selected: ArtistRef): boolean {
  return profile.artist.artistType !== "Label" && artistCatalogKey(profile.artist.artist) === artistCatalogKey(selected);
}
